//! The four kinds of objects, and file names as they appear in them.
//!
//! Important decision: names are `String` everywhere, because that is what a
//! bashkit filesystem uses. Bytes that are not UTF-8 become characters of a
//! private range, one per byte ([`name_from_bytes`]), so that reading and
//! writing a tree or an index never changes a name.

use std::borrow::Cow;
use std::fmt;

use crate::error::{Res, bail, fatal};
use crate::hash::Oid;
use crate::host::Lease;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub(crate) enum Kind {
    Commit,
    Tree,
    Blob,
    Tag,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Tree => "tree",
            Self::Blob => "blob",
            Self::Tag => "tag",
        }
    }

    pub(crate) fn parse(name: &[u8]) -> Option<Self> {
        Some(match name {
            b"commit" => Self::Commit,
            b"tree" => Self::Tree,
            b"blob" => Self::Blob,
            b"tag" => Self::Tag,
            _ => return None,
        })
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

/// An object in memory.
pub(crate) struct Object {
    pub(crate) kind: Kind,
    pub(crate) data: Vec<u8>,
    #[allow(dead_code)]
    pub(crate) lease: Lease,
}

// ---- names ----

const RAW: u32 = 0x10_FF00;

/// A name from a tree, an index or a pack, without loss.
pub(crate) fn name_from_bytes(bytes: &[u8]) -> String {
    if let Ok(name) = std::str::from_utf8(bytes)
        && !name.contains(|c| c as u32 >= RAW)
    {
        return name.to_string();
    }
    let mut out = String::new();
    let raw = |out: &mut String, bytes: &[u8]| {
        out.extend(bytes.iter().filter_map(|b| char::from_u32(RAW + *b as u32)));
    };
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c as u32 >= RAW {
                raw(&mut out, c.encode_utf8(&mut [0; 4]).as_bytes());
            } else {
                out.push(c);
            }
        }
        raw(&mut out, chunk.invalid());
    }
    out
}

/// The bytes that [`name_from_bytes`] made the name from.
pub(crate) fn name_to_bytes(name: &str) -> Cow<'_, [u8]> {
    if !name.contains(|c| c as u32 >= RAW) {
        return Cow::Borrowed(name.as_bytes());
    }
    let mut out = Vec::with_capacity(name.len());
    for c in name.chars() {
        match (c as u32).checked_sub(RAW) {
            Some(b) => out.push(b as u8),
            None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    Cow::Owned(out)
}

/// Text that may hold bytes that are not UTF-8, without loss.
pub(crate) fn text(bytes: &[u8]) -> String {
    name_from_bytes(bytes)
}

/// The bytes that [`text`] made it from.
pub(crate) fn bytes(text: &str) -> Vec<u8> {
    name_to_bytes(text).into_owned()
}

/// `text` in another encoding. `None`: it is UTF-8 or nobody knows it.
pub(crate) fn in_encoding(text: &str, encoding: &str) -> Option<Vec<u8>> {
    let encoding = encoding_rs::Encoding::for_label(encoding.trim().as_bytes())?;
    if encoding == encoding_rs::UTF_8 || text.contains(|c| c as u32 >= RAW) {
        return None;
    }
    let (out, _, lost) = encoding.encode(text);
    (!lost).then(|| out.into_owned())
}

/// `'text'` for the shell.
pub(crate) fn sq(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''").replace('!', "'\\!'"))
}

/// The name as git prints it: in quotes with escapes when it holds bytes that
/// would garble a listing.
pub(crate) fn quote(name: &str, high_bytes: bool) -> String {
    let bytes = name_to_bytes(name);
    let special =
        |b: u8| b < 0x20 || b == b'"' || b == b'\\' || b == 0x7f || (high_bytes && b >= 0x80);
    if !bytes.iter().any(|b| special(*b)) && std::str::from_utf8(&bytes).is_ok() {
        return name.to_string();
    }
    let mut out = vec![b'"'];
    for &b in bytes.iter() {
        match b {
            7 => out.extend(b"\\a"),
            8 => out.extend(b"\\b"),
            9 => out.extend(b"\\t"),
            10 => out.extend(b"\\n"),
            11 => out.extend(b"\\v"),
            12 => out.extend(b"\\f"),
            13 => out.extend(b"\\r"),
            b'"' => out.extend(b"\\\""),
            b'\\' => out.extend(b"\\\\"),
            b if special(b) => out.extend(format!("\\{b:03o}").bytes()),
            b => out.push(b),
        }
    }
    out.push(b'"');
    String::from_utf8(out).unwrap_or_else(|_| quote(name, true))
}

/// Undo [`quote`]: the name and how much of the text it took.
pub(crate) fn unquote(text: &[u8]) -> Option<(Vec<u8>, usize)> {
    if text.first() != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 1;
    loop {
        match *text.get(i)? {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                let c = *text.get(i)?;
                out.push(match c {
                    b'a' => 7,
                    b'b' => 8,
                    b't' => 9,
                    b'n' => 10,
                    b'v' => 11,
                    b'f' => 12,
                    b'r' => 13,
                    b'"' | b'\\' => c,
                    b'0'..=b'3' => {
                        let digits = text.get(i..i + 3)?;
                        i += 2;
                        u8::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok()?
                    }
                    _ => return None,
                });
            }
            c => out.push(c),
        }
        i += 1;
    }
}

// ---- trees ----

pub(crate) const MODE_FILE: u32 = 0o100644;
pub(crate) const MODE_EXEC: u32 = 0o100755;
pub(crate) const MODE_LINK: u32 = 0o120000;
pub(crate) const MODE_TREE: u32 = 0o040000;
pub(crate) const MODE_GITLINK: u32 = 0o160000;

pub(crate) fn mode_kind(mode: u32) -> Kind {
    match mode {
        MODE_TREE => Kind::Tree,
        MODE_GITLINK => Kind::Commit,
        _ => Kind::Blob,
    }
}

/// The mode as an index holds it. Old trees have 100664 and the like.
pub(crate) fn canonical_mode(mode: u32) -> u32 {
    match mode & 0o170000 {
        0o100000 if mode & 0o100 != 0 => MODE_EXEC,
        0o100000 => MODE_FILE,
        MODE_LINK => MODE_LINK,
        MODE_TREE => MODE_TREE,
        _ => MODE_GITLINK,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TreeEntry {
    pub(crate) mode: u32,
    pub(crate) name: String,
    pub(crate) oid: Oid,
}

impl TreeEntry {
    pub(crate) fn is_tree(&self) -> bool {
        self.mode == MODE_TREE
    }

    /// The order of names in a tree: a directory sorts as if it ended in `/`.
    pub(crate) fn sort_key(&self) -> Vec<u8> {
        let mut key = name_to_bytes(&self.name).into_owned();
        if self.is_tree() {
            key.push(b'/');
        }
        key
    }
}

pub(crate) fn parse_tree(mut data: &[u8]) -> Res<Vec<TreeEntry>> {
    let mut entries = Vec::new();
    while let Some((mode, name, oid)) = next_entry(&mut data)? {
        entries.push(TreeEntry {
            mode,
            name: name_from_bytes(name),
            oid,
        });
    }
    Ok(entries)
}

/// One entry, without a parse of the whole tree.
pub(crate) fn find_in_tree(mut data: &[u8], name: &str) -> Res<Option<(u32, Oid)>> {
    let wanted = name_to_bytes(name);
    while let Some((mode, name, oid)) = next_entry(&mut data)? {
        if name == &wanted[..] {
            return Ok(Some((mode, oid)));
        }
    }
    Ok(None)
}

fn next_entry<'a>(data: &mut &'a [u8]) -> Res<Option<(u32, &'a [u8], Oid)>> {
    if data.is_empty() {
        return Ok(None);
    }
    let bad = || fatal!("corrupt tree object");
    let space = data
        .iter()
        .take(8)
        .position(|b| *b == b' ')
        .ok_or_else(bad)?;
    let nul = space + memchr::memchr(0, &data[space..]).ok_or_else(bad)?;
    if space == 0 || space > 7 || nul == space + 1 {
        return Err(bad());
    }
    let mut mode = 0;
    for digit in &data[..space] {
        if !(b'0'..=b'7').contains(digit) {
            return Err(bad());
        }
        mode = mode * 8 + (digit - b'0') as u32;
    }
    let oid = Oid::from_bytes(&data[nul + 1..]).ok_or_else(bad)?;
    let name = &data[space + 1..nul];
    *data = &data[nul + 21..];
    Ok(Some((mode, name, oid)))
}

/// The content of a tree object. Sorts the entries.
pub(crate) fn encode_tree(entries: &mut [TreeEntry]) -> Vec<u8> {
    entries.sort_by_cached_key(TreeEntry::sort_key);
    let mut out = Vec::with_capacity(entries.len() * 40);
    for entry in entries.iter() {
        out.extend_from_slice(format!("{:o} ", entry.mode).as_bytes());
        out.extend_from_slice(&name_to_bytes(&entry.name));
        out.push(0);
        out.extend_from_slice(&entry.oid.0);
    }
    out
}

// ---- commits and tags ----

/// `Name <mail> 1700000000 +0100`
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct Ident {
    pub(crate) name: String,
    pub(crate) email: String,
    pub(crate) time: i64,
    /// Minutes east of UTC.
    pub(crate) zone: i32,
}

impl Ident {
    pub(crate) fn parse(line: &str) -> Self {
        let open = line.find('<').unwrap_or(line.len());
        let close = line.rfind('>').unwrap_or(line.len());
        let name = line[..open].trim().to_string();
        let email = line
            .get(open + 1..close)
            .unwrap_or("")
            .split('>')
            .next()
            .unwrap_or("")
            .to_string();
        let mut rest = line.get(close + 1..).unwrap_or("").split_whitespace();
        let time = rest.next().and_then(|t| t.parse().ok());
        let zone = rest
            .next()
            .and_then(parse_zone)
            .filter(|_| time.is_some())
            .unwrap_or(0);
        let time = time.unwrap_or(0);
        Self {
            name,
            email,
            time,
            zone,
        }
    }

    /// `Name <mail>`
    pub(crate) fn person(&self) -> String {
        format!("{} <{}>", self.name, self.email)
    }
}

impl fmt::Display for Ident {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} <{}> {} {}",
            self.name,
            self.email,
            self.time,
            zone_text(self.zone)
        )
    }
}

/// `+0130` as minutes.
pub(crate) fn parse_zone(text: &str) -> Option<i32> {
    let (sign, digits) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    if digits.len() != 4 {
        return None;
    }
    let value: i32 = digits.parse().ok()?;
    Some(sign * (value / 100 * 60 + value % 100))
}

pub(crate) fn zone_text(zone: i32) -> String {
    let sign = if zone < 0 { '-' } else { '+' };
    let zone = zone.abs();
    format!("{sign}{:02}{:02}", zone / 60, zone % 60)
}

#[derive(Clone, Debug)]
pub(crate) struct Commit {
    pub(crate) tree: Oid,
    pub(crate) parents: Vec<Oid>,
    pub(crate) author: Ident,
    pub(crate) committer: Ident,
    /// Other headers, with their continuation lines.
    pub(crate) extra: Vec<(String, String)>,
    pub(crate) message: String,
}

/// Header lines and the body of a commit or tag.
fn headers(data: &[u8]) -> (Vec<(String, String)>, &[u8]) {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let end = rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len());
        let line = &rest[..end];
        rest = rest.get(end + 1..).unwrap_or(&[]);
        if line.is_empty() {
            break;
        }
        let line = text(line);
        if let Some(more) = line.strip_prefix(' ') {
            if let Some(last) = out.last_mut() {
                last.1.push('\n');
                last.1.push_str(more);
            }
        } else {
            let (key, value) = line.split_once(' ').unwrap_or((&line, ""));
            out.push((key.to_string(), value.to_string()));
        }
    }
    (out, rest)
}

/// Text in the encoding that the commit names.
fn decode(bytes: &[u8], encoding: Option<&str>) -> String {
    let known = encoding.and_then(|e| encoding_rs::Encoding::for_label(e.trim().as_bytes()));
    match known.filter(|e| *e != encoding_rs::UTF_8) {
        Some(encoding) => encoding.decode_without_bom_handling(bytes).0.into_owned(),
        None => text(bytes),
    }
}

/// Nothing but blanks, with or without its line end.
pub(crate) fn is_blank_line(line: &[u8]) -> bool {
    line.iter().all(u8::is_ascii_whitespace)
}

impl Commit {
    pub(crate) fn parse(data: &[u8]) -> Res<Self> {
        let (headers, body) = headers(data);
        let encoding = headers
            .iter()
            .find(|(k, _)| k == "encoding")
            .map(|(_, v)| v.clone());
        let mut commit = Self {
            tree: Oid::ZERO,
            parents: Vec::new(),
            author: Ident::default(),
            committer: Ident::default(),
            extra: Vec::new(),
            message: decode(body, encoding.as_deref()),
        };
        // Names in another encoding were already made lossy above; read them
        // again from the bytes.
        let ident = |key: &str, value: &str| match &encoding {
            Some(_) => data
                .split(|b| *b == b'\n')
                .find_map(|l| l.strip_prefix(format!("{key} ").as_bytes()))
                .map(|l| Ident::parse(&decode(l, encoding.as_deref())))
                .unwrap_or_default(),
            None => Ident::parse(value),
        };
        for (key, value) in headers {
            match key.as_str() {
                "tree" => {
                    commit.tree = Oid::parse(&value).ok_or_else(|| fatal!("bad tree in commit"))?;
                }
                "parent" => commit
                    .parents
                    .push(Oid::parse(&value).ok_or_else(|| fatal!("bad parent in commit"))?),
                "author" => commit.author = ident("author", &value),
                "committer" => commit.committer = ident("committer", &value),
                _ => commit.extra.push((key, value)),
            }
        }
        if commit.tree.is_zero() {
            bail!("commit object has no tree");
        }
        Ok(commit)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = format!("tree {}\n", self.tree);
        for parent in &self.parents {
            out.push_str(&format!("parent {parent}\n"));
        }
        out.push_str(&format!(
            "author {}\ncommitter {}\n",
            self.author, self.committer
        ));
        for (key, value) in &self.extra {
            out.push_str(&format!("{key} {}\n", value.replace('\n', "\n ")));
        }
        out.push('\n');
        out.push_str(&self.message);
        bytes(&out)
    }

    /// The first paragraph on one line.
    pub(crate) fn subject(&self) -> String {
        subject(&self.message)
    }

    /// Everything after the subject.
    pub(crate) fn body(&self) -> &str {
        body(&self.message)
    }
}

pub(crate) fn subject(message: &str) -> String {
    let mut out = String::new();
    for line in message.trim_start_matches('\n').lines() {
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

pub(crate) fn body(message: &str) -> &str {
    let mut rest = message.trim_start_matches('\n');
    while let Some(end) = rest.find('\n') {
        let line = &rest[..end];
        rest = &rest[end + 1..];
        if line.trim_end().is_empty() {
            return rest.trim_start_matches('\n');
        }
    }
    ""
}

#[derive(Clone, Debug)]
pub(crate) struct Tag {
    pub(crate) target: Oid,
    pub(crate) kind: Kind,
    pub(crate) name: String,
    pub(crate) tagger: Option<Ident>,
    pub(crate) message: String,
}

impl Tag {
    pub(crate) fn parse(data: &[u8]) -> Res<Self> {
        let (headers, body) = headers(data);
        let get = |key: &str| headers.iter().find(|(k, _)| k == key).map(|(_, v)| v);
        let bad = || fatal!("corrupt tag object");
        Ok(Self {
            target: get("object").and_then(|o| Oid::parse(o)).ok_or_else(bad)?,
            kind: get("type")
                .and_then(|t| Kind::parse(t.as_bytes()))
                .ok_or_else(bad)?,
            name: get("tag").cloned().unwrap_or_default(),
            tagger: get("tagger").map(|t| Ident::parse(t)),
            message: text(body),
        })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = format!(
            "object {}\ntype {}\ntag {}\n",
            self.target, self.kind, self.name
        );
        if let Some(tagger) = &self.tagger {
            out.push_str(&format!("tagger {tagger}\n"));
        }
        out.push('\n');
        out.push_str(&self.message);
        bytes(&out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_their_bytes() {
        for bytes in [
            &b"plain"[..],
            "h\u{e9}llo".as_bytes(),
            b"caf\xe9",
            b"\xff\xfe/\x80",
            "\u{10ff80}x".as_bytes(),
        ] {
            assert_eq!(&*name_to_bytes(&name_from_bytes(bytes)), bytes);
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("a b", true), "a b");
        assert_eq!(quote("a\tb\"", true), "\"a\\tb\\\"\"");
        assert_eq!(quote("\u{e9}", true), "\"\\303\\251\"");
        assert_eq!(quote("\u{e9}", false), "\u{e9}");
        let (name, used) = unquote(b"\"\\303\\251\\n\" rest").unwrap();
        assert_eq!((name.as_slice(), used), (&b"\xc3\xa9\n"[..], 12));
        assert!(unquote(b"\"open").is_none());
        assert!(unquote(b"\"\\3").is_none());
    }

    #[test]
    fn trees_sort_directories_with_a_slash() {
        let entry = |mode, name: &str| TreeEntry {
            mode,
            name: name.into(),
            oid: Oid::EMPTY_BLOB,
        };
        let mut entries = vec![
            entry(MODE_TREE, "a"),
            entry(MODE_FILE, "a.c"),
            entry(MODE_FILE, "a0"),
        ];
        let data = encode_tree(&mut entries);
        let names: Vec<_> = parse_tree(&data)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["a.c", "a", "a0"]);
        for cut in 1..data.len() {
            let _ = parse_tree(&data[..cut]);
        }
        assert!(parse_tree(b"100644 a\0short").is_err());
        assert!(parse_tree(b"9 a\0").is_err());
    }

    #[test]
    fn commits_round_trip() {
        let data = format!(
            "tree {0}\nparent {0}\nauthor A B <a@b> 1700000000 -0130\ncommitter C <> 5 +0000\ngpgsig one\n two\n\nsubject\nmore\n\nbody\n",
            Oid::EMPTY_TREE
        );
        let commit = Commit::parse(data.as_bytes()).unwrap();
        assert_eq!(commit.author.zone, -90);
        assert_eq!(commit.subject(), "subject more");
        assert_eq!(commit.body(), "body\n");
        assert_eq!(commit.encode(), data.as_bytes());
    }
}
