//! `apply`: read a patch and make its changes.
//!
//! Everything is worked out in memory first. Files, index and objects are
//! only touched when every part of the patch fits, or with `--reject`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::files::refresh_entry;
use crate::args::{Parsed, Unknown, parse};
use crate::diff::split_lines;
use crate::error::{GitError, Res, bail};
use crate::hash::{Oid, object_id};
use crate::host::Lease;
use crate::index::{Entry, INTENT, Index, safe_path};
use crate::merge::{Favor, TextOptions, merge_text};
use crate::object::{
    Kind, MODE_FILE, MODE_GITLINK, MODE_LINK, canonical_mode, name_from_bytes, unquote,
};
use crate::repo::Repo;
use crate::ws::{self, Rule};

const SPEC: &str = "exclude=! include=! p= no-add! stat allow-binary-replacement binary numstat summary check index \
    N|intent-to-add cached unsafe-paths apply 3|3way ours! theirs! union! build-fake-ancestor= z! C= whitespace= \
    ignore-space-change ignore-whitespace R|reverse unidiff-zero reject allow-overlap v|verbose q|quiet \
    inaccurate-eof recount directory= allow-empty add!";

/// What to do about whitespace errors.
#[derive(Clone, Copy, PartialEq)]
enum Errors {
    Ignore,
    Warn,
    Refuse,
    Fix,
}

#[derive(Clone, Default)]
struct Hunk {
    old: (usize, usize),
    new: (usize, usize),
    leading: usize,
    trailing: usize,
    /// Its text with the `@@` line, and the number of that line.
    text: std::ops::Range<usize>,
    line: usize,
    rejected: bool,
}

/// One half of a binary patch.
#[derive(Clone)]
struct Blob {
    delta: bool,
    data: Vec<u8>,
}

#[derive(Clone, Default)]
struct Patch {
    old_name: Option<String>,
    new_name: Option<String>,
    old_mode: u32,
    new_mode: u32,
    is_new: Option<bool>,
    is_delete: Option<bool>,
    is_rename: bool,
    is_copy: bool,
    is_binary: bool,
    from_top: bool,
    score: u32,
    old_oid: String,
    new_oid: String,
    hunks: Vec<Hunk>,
    blobs: Vec<Blob>,
    added: usize,
    deleted: usize,
    rule: Option<Rule>,
    crlf: bool,
    rejected: bool,
    result: Vec<u8>,
    /// Stages after a three-way merge with conflicts.
    stages: Option<[Oid; 3]>,
    extension_line: usize,
}

impl Patch {
    fn name(&self) -> &str {
        self.new_name
            .as_deref()
            .or(self.old_name.as_deref())
            .unwrap_or("")
    }
    fn new_file(&self) -> bool {
        self.is_new == Some(true)
    }
    fn deletes(&self) -> bool {
        self.is_delete == Some(true)
    }
    fn reverse(&mut self) {
        std::mem::swap(&mut self.old_name, &mut self.new_name);
        std::mem::swap(&mut self.old_mode, &mut self.new_mode);
        std::mem::swap(&mut self.is_new, &mut self.is_delete);
        std::mem::swap(&mut self.added, &mut self.deleted);
        std::mem::swap(&mut self.old_oid, &mut self.new_oid);
        for hunk in &mut self.hunks {
            std::mem::swap(&mut hunk.old, &mut hunk.new);
        }
        self.blobs.reverse();
    }
}

struct Line {
    text: Vec<u8>,
    patched: bool,
    common: bool,
}

type Image = Vec<Line>;

fn image(data: &[u8]) -> Image {
    split_lines(data)
        .into_iter()
        .map(|l| Line {
            text: l.to_vec(),
            patched: false,
            common: false,
        })
        .collect()
}

fn joined(image: &Image) -> Vec<u8> {
    let mut out = Vec::with_capacity(image.iter().map(|l| l.text.len()).sum());
    for line in image {
        out.extend_from_slice(&line.text);
    }
    out
}

/// A file as earlier patches of the same run have left it.
#[derive(Clone)]
enum Known {
    Gone,
    ToGo,
    Content(Arc<Vec<u8>>, u32),
}

struct State<'a> {
    /// `am` gave an index, and wants the made-up ancestor in it.
    swapped: bool,
    fake: Option<Index>,
    repo: &'a Repo,
    in_repo: bool,
    prefix: String,
    strip: usize,
    strip_known: bool,
    root: String,
    limits: Vec<(bool, String)>,
    check: bool,
    apply: bool,
    use_index: bool,
    /// Also files outside of the working tree, never together with the index.
    unsafe_paths: bool,
    cached: bool,
    intent: bool,
    threeway: bool,
    favor: Favor,
    reject: bool,
    reverse: bool,
    no_add: bool,
    zero: bool,
    overlap: bool,
    inaccurate_eof: bool,
    recount: bool,
    context: usize,
    errors: Errors,
    squelch: usize,
    ignore_space: bool,
    /// -1 silent, 0 normal, 1 verbose.
    loud: i32,
    input: String,
    line: usize,
    found: usize,
    fixed: usize,
    known: HashMap<String, Known>,
    links_gone: HashSet<String>,
    links_here: HashSet<String>,
}

fn dev_null(name: &[u8]) -> bool {
    name.strip_prefix(b"/dev/null")
        .is_some_and(|r| r.first().is_none_or(u8::is_ascii_whitespace))
}

fn line_len(data: &[u8]) -> usize {
    data.iter()
        .position(|b| *b == b'\n')
        .map_or(data.len(), |n| n + 1)
}

/// `a//b` to `a/b`.
fn squash(name: &[u8]) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(name.len());
    for b in name {
        if *b != b'/' || out.last() != Some(&b'/') {
            out.push(*b);
        }
    }
    name_from_bytes(&out)
}

/// `a/b/c` without its first `strip` directories.
fn skip_dirs(name: &[u8], strip: usize) -> Option<&[u8]> {
    if strip == 0 {
        return (name.first() != Some(&b'/')).then_some(name);
    }
    let mut left = strip;
    for (n, b) in name.iter().enumerate() {
        if *b == b'/' {
            left -= 1;
            if left == 0 {
                return if n == 0 { None } else { Some(&name[n + 1..]) };
            }
        }
    }
    None
}

/// The length of a timestamp, as `diff` writes it behind a name.
fn stamp_len(line: &[u8]) -> usize {
    static STAMP: std::sync::LazyLock<Option<regex::bytes::Regex>> = std::sync::LazyLock::new(
        || {
            regex::bytes::Regex::new(
            r"(?-u)(?:[ \t]+(?:\d\d)?\d\d-\d\d-\d\d(?:[ ]\d\d:\d\d(?::\d\d(?:\.\d+)?)?(?: ?[-+]\d\d:?\d\d)?)?)$",
        )
        .ok()
        },
    );
    let end = line
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(0, |n| n + 1);
    let tail = end.saturating_sub(64);
    match STAMP.as_ref().and_then(|s| s.find(&line[tail..end])) {
        Some(m) => line.len() - tail - m.start(),
        None => 0,
    }
}

/// The time zero in any zone: `diff -N` marks a missing file with it.
fn epoch(line: &[u8]) -> bool {
    let line = String::from_utf8_lossy(line);
    let Some((_, stamp)) = line.trim_end_matches('\n').rsplit_once('\t') else {
        return false;
    };
    let (day, rest) = match (
        stamp.strip_prefix("1969-12-31 "),
        stamp.strip_prefix("1970-01-01 "),
    ) {
        (Some(rest), _) => (24 * 60, rest),
        (_, Some(rest)) => (0, rest),
        _ => return false,
    };
    let Some((clock, zone)) = rest.split_once(' ') else {
        return false;
    };
    let mut parts = clock.split(':');
    let (Some(h), Some(m), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (whole, fraction) = s.split_once('.').unwrap_or((s, "0"));
    if whole != "00" || !fraction.bytes().all(|b| b == b'0') {
        return false;
    }
    let (Ok(h), Ok(m)) = (h.parse::<i32>(), m.parse::<i32>()) else {
        return false;
    };
    match crate::object::parse_zone(&zone.replace(':', "")) {
        Some(zone) => h * 60 + m - zone == day,
        None => false,
    }
}

impl State<'_> {
    async fn say(&self, level: i32, text: impl AsRef<str>) -> Res<()> {
        if self.loud >= level {
            self.repo.host.err(text.as_ref()).await?;
        }
        Ok(())
    }

    async fn error(&self, text: impl std::fmt::Display) -> Res<()> {
        self.say(0, format!("error: {text}\n")).await
    }

    /// A name of a header line. `ends` stops it at the first tab.
    fn find_name(&self, line: &[u8], default: Option<&str>, strip: usize) -> Option<String> {
        let mut text = &line[..line.iter().position(|b| *b == b'\n').unwrap_or(line.len())];
        let quoted;
        if text.first() == Some(&b'"')
            && let Some((name, _)) = unquote(text)
        {
            quoted = name;
            let name = skip_dirs(&quoted, strip)?;
            return Some(format!("{}{}", self.root, squash(name)));
        }
        if let Some(tab) = text.iter().position(|b| *b == b'\t') {
            text = &text[..tab];
        }
        self.common_name(text, default, strip)
    }

    fn common_name(&self, text: &[u8], default: Option<&str>, strip: usize) -> Option<String> {
        let mut left = strip;
        let mut start = (strip == 0).then_some(0);
        for (n, b) in text.iter().enumerate() {
            if *b == b'/' && left > 0 {
                left -= 1;
                if left == 0 {
                    start = Some(n + 1);
                }
            }
        }
        let name = start.map(|s| &text[s..]).filter(|n| !n.is_empty());
        let Some(name) = name else {
            return default.map(str::to_string);
        };
        let name = squash(name);
        match default {
            // The shorter one, when the other only has something behind it.
            Some(d) if d.len() < name.len() && name.starts_with(d) => Some(d.to_string()),
            _ => Some(format!("{}{name}", self.root)),
        }
    }

    fn traditional_name(&self, line: &[u8], default: Option<&str>, strip: usize) -> Option<String> {
        let text = &line[..line.iter().position(|b| *b == b'\n').unwrap_or(line.len())];
        if text.first() == Some(&b'"') && unquote(text).is_some() {
            return self.find_name(line, default, strip);
        }
        match stamp_len(text) {
            0 => self.find_name(line, default, strip),
            n => self.common_name(&text[..text.len() - n], default, strip),
        }
    }

    fn guess_strip(&self, line: &[u8]) -> Option<usize> {
        if dev_null(line) {
            return None;
        }
        let name = self.traditional_name(line, None, 0)?;
        let Some((_, rest)) = name.split_once('/') else {
            return Some(0);
        };
        if self.prefix.is_empty() {
            return None;
        }
        let dirs = self.prefix.matches('/').count();
        if name.starts_with(&self.prefix) {
            Some(dirs)
        } else if rest.starts_with(&self.prefix) {
            Some(dirs + 1)
        } else {
            None
        }
    }

    async fn traditional(&mut self, first: &[u8], second: &[u8], patch: &mut Patch) -> Res<bool> {
        let (first, second) = (&first[4..], &second[4..]);
        if !self.strip_known {
            let (p, q) = (self.guess_strip(first), self.guess_strip(second));
            let p = p.or(q);
            if let Some(n) = p
                && p == q
            {
                self.strip = n;
                self.strip_known = true;
            }
        }
        let name;
        if dev_null(first) {
            name = self.traditional_name(second, None, self.strip);
            (patch.is_new, patch.is_delete) = (Some(true), Some(false));
            patch.new_name = name.clone();
        } else if dev_null(second) {
            name = self.traditional_name(first, None, self.strip);
            (patch.is_new, patch.is_delete) = (Some(false), Some(true));
            patch.old_name = name.clone();
        } else {
            let one = self.traditional_name(first, None, self.strip);
            name = self.traditional_name(second, one.as_deref(), self.strip);
            if epoch(first) {
                (patch.is_new, patch.is_delete) = (Some(true), Some(false));
                patch.new_name = name.clone();
            } else if epoch(second) {
                (patch.is_new, patch.is_delete) = (Some(false), Some(true));
                patch.old_name = name.clone();
            } else {
                patch.old_name = name.clone();
                patch.new_name = name.clone();
            }
        }
        if name.is_none() {
            self.error(format!(
                "unable to find filename in patch at {}:{}",
                self.input, self.line
            ))
            .await?;
        }
        Ok(name.is_some())
    }

    /// The name in `diff --git a/x b/x`, if it is the same on both sides.
    fn header_name(&self, line: &[u8]) -> Option<String> {
        let text = line.strip_prefix(b"diff --git ")?;
        let text = text.strip_suffix(b"\n").unwrap_or(text);
        if text.first() == Some(&b'"') {
            let (first, used) = unquote(text)?;
            let first = skip_dirs(&first, self.strip)?.to_vec();
            let rest = text[used..].trim_ascii_start();
            let quoted;
            let second = if rest.first() == Some(&b'"') {
                quoted = unquote(rest)?.0;
                skip_dirs(&quoted, self.strip)?
            } else {
                skip_dirs(rest, self.strip)?
            };
            return (first == second).then(|| name_from_bytes(&first));
        }
        let name = skip_dirs(text, self.strip)?;
        if let Some(at) = name.iter().position(|b| *b == b'"') {
            let (second, _) = unquote(&name[at..])?;
            let second = skip_dirs(&second, self.strip)?;
            return (name.starts_with(second)
                && second.len() < at
                && name[second.len()].is_ascii_whitespace())
            .then(|| name_from_bytes(second));
        }
        // Half of the rest, with one space between: only one place fits.
        for (at, b) in name.iter().enumerate() {
            if matches!(b, b' ' | b'\t')
                && let Some(second) = skip_dirs(&name[at + 1..], self.strip)
                && second.len() == at
                && second == &name[..at]
            {
                return Some(name_from_bytes(second));
            }
        }
        None
    }

    /// The header of a `diff --git` patch. Gives its length.
    async fn git_header(&mut self, data: &[u8], patch: &mut Patch) -> Res<Option<usize>> {
        patch.is_new = Some(false);
        patch.is_delete = Some(false);
        let mut at = line_len(data);
        let default = self
            .header_name(&data[..at])
            .map(|n| format!("{}{n}", self.root));
        self.line += 1;
        let less = self.strip.saturating_sub(1);
        while at < data.len() {
            let line = &data[at..at + line_len(&data[at..])];
            if !line.ends_with(b"\n") {
                break;
            }
            let here = format!("{}:{}", self.input, self.line);
            let mode = |text: &[u8]| -> Result<u32, String> {
                let text = String::from_utf8_lossy(text);
                let word = text.trim_end();
                u32::from_str_radix(word, 8)
                    .map(canonical_mode)
                    .map_err(|_| format!("invalid mode at {here}: {text}"))
            };
            let after = |name: &str| line.strip_prefix(name.as_bytes());
            let mut problem = None;
            if after("@@ -").is_some() {
                break;
            } else if let Some(rest) = after("--- ").or(after("+++ ")) {
                let old = line[0] == b'-';
                let missing = if old {
                    patch.new_file()
                } else {
                    patch.deletes()
                };
                let have = if old {
                    patch.old_name.clone()
                } else {
                    patch.new_name.clone()
                };
                let side = if old { "old" } else { "new" };
                match have {
                    None if !missing => {
                        let name = if dev_null(rest) {
                            None
                        } else {
                            self.find_name(rest, None, self.strip)
                        };
                        if old {
                            patch.old_name = name;
                        } else {
                            patch.new_name = name;
                        }
                    }
                    Some(name) if missing => {
                        problem = Some(format!(
                            "git apply: bad git-diff - expected /dev/null, got {name} at {here}"
                        ));
                    }
                    Some(name)
                        if self.find_name(rest, None, self.strip).as_ref() != Some(&name) =>
                    {
                        problem = Some(format!(
                            "git apply: bad git-diff - inconsistent {side} filename at {here}"
                        ));
                    }
                    None if !dev_null(rest) => {
                        problem = Some(format!(
                            "git apply: bad git-diff - expected /dev/null at {here}"
                        ));
                    }
                    _ => {}
                }
            } else if let Some(rest) = after("old mode ") {
                match mode(rest) {
                    Ok(m) => patch.old_mode = m,
                    Err(e) => problem = Some(e),
                }
            } else if let Some(rest) = after("new mode ") {
                match mode(rest) {
                    Ok(m) => patch.new_mode = m,
                    Err(e) => problem = Some(e),
                }
            } else if let Some(rest) = after("deleted file mode ") {
                patch.is_delete = Some(true);
                patch.old_name = default.clone();
                match mode(rest) {
                    Ok(m) => patch.old_mode = m,
                    Err(e) => problem = Some(e),
                }
            } else if let Some(rest) = after("new file mode ") {
                patch.is_new = Some(true);
                patch.new_name = default.clone();
                match mode(rest) {
                    Ok(m) => patch.new_mode = m,
                    Err(e) => problem = Some(e),
                }
            } else if let Some(rest) = after("copy from ") {
                patch.is_copy = true;
                patch.old_name = self.find_name(rest, None, less);
            } else if let Some(rest) = after("copy to ") {
                patch.is_copy = true;
                patch.new_name = self.find_name(rest, None, less);
            } else if let Some(rest) = after("rename from ").or(after("rename old ")) {
                patch.is_rename = true;
                patch.old_name = self.find_name(rest, None, less);
            } else if let Some(rest) = after("rename to ").or(after("rename new ")) {
                patch.is_rename = true;
                patch.new_name = self.find_name(rest, None, less);
            } else if let Some(rest) = after("similarity index ").or(after("dissimilarity index "))
            {
                let text = String::from_utf8_lossy(rest);
                let n = text.trim_end().trim_end_matches('%').parse().unwrap_or(0);
                if n <= 100 {
                    patch.score = n;
                }
            } else if let Some(rest) = after("index ") {
                let text = String::from_utf8_lossy(rest);
                let text = text.trim_end_matches('\n');
                let (ids, bits) = text
                    .split_once(' ')
                    .map_or((text, None), |(a, b)| (a, Some(b)));
                if let Some((one, two)) = ids.split_once("..")
                    && one.len() <= 40
                    && two.len() <= 40
                {
                    patch.old_oid = one.into();
                    patch.new_oid = two.into();
                    if let Some(bits) = bits {
                        match mode(bits.as_bytes()) {
                            Ok(m) => patch.old_mode = m,
                            Err(_) => problem = Some(format!("invalid mode at {here}: {bits}\n")),
                        }
                    }
                }
            } else {
                break;
            }
            if let Some(problem) = problem {
                self.error(problem).await?;
                return Ok(None);
            }
            let kinds = [
                patch.new_file(),
                patch.deletes(),
                patch.is_rename,
                patch.is_copy,
            ];
            match kinds.iter().filter(|k| **k).count() {
                0 => {}
                1 if patch.extension_line == 0 => patch.extension_line = self.line,
                1 => {}
                _ => {
                    self.error(format!(
                        "inconsistent header lines {} and {}",
                        patch.extension_line, self.line
                    ))
                    .await?;
                    return Ok(None);
                }
            }
            at += line.len();
            self.line += 1;
        }
        let here = format!("{}:{}", self.input, self.line);
        if patch.old_name.is_none() && patch.new_name.is_none() {
            let Some(name) = default else {
                let s = if self.strip == 1 { "" } else { "s" };
                self.error(format!(
                    "git diff header lacks filename information when removing {} leading pathname component{s} at {here}",
                    self.strip
                ))
                .await?;
                return Ok(None);
            };
            patch.old_name = Some(name.clone());
            patch.new_name = Some(name);
        }
        let mut problem = None;
        if patch.new_name.is_none() && !patch.deletes()
            || patch.old_name.is_none() && !patch.new_file()
        {
            problem = Some(format!(
                "git diff header lacks filename information at {here}"
            ));
        } else if patch.new_file() && patch.old_name.is_some() {
            problem = Some(format!(
                "git diff header has \"---\" before \"new file mode\" at {}:{}",
                self.input, patch.extension_line
            ));
        } else if patch.deletes() && patch.new_name.is_some() {
            problem = Some(format!(
                "git diff header has \"+++\" before \"deleted file mode\" at {}:{}",
                self.input, patch.extension_line
            ));
        }
        if let Some(problem) = problem {
            self.error(problem).await?;
            return Ok(None);
        }
        patch.from_top = true;
        Ok(Some(at))
    }

    /// Find the next patch. `Ok(None)`: there is no more. Gives where it
    /// starts and where its hunks do.
    async fn find_header(&mut self, data: &[u8], patch: &mut Patch) -> Res<Option<usize>> {
        let mut at = 0;
        while at < data.len() {
            let len = line_len(&data[at..]);
            let line = &data[at..at + len];
            let next = at + len;
            if len >= 6 {
                if line.starts_with(b"@@ -") && hunk_header(line).is_some() {
                    self.error(format!(
                        "patch fragment without header at {}:{}: {}",
                        self.input,
                        self.line,
                        String::from_utf8_lossy(&line[..len - 1])
                    ))
                    .await?;
                    return Err(GitError::silent(128));
                }
                if len > 11 && line.starts_with(b"diff --git ") {
                    let first = self.line;
                    let Some(used) = self.git_header(&data[at..], patch).await? else {
                        return Err(GitError::silent(128));
                    };
                    if used <= len {
                        self.error(format!(
                            "corrupt patch: empty \"diff --git\" header at {}:{first}",
                            self.input
                        ))
                        .await?;
                        return Err(GitError::silent(128));
                    }
                    return Ok(Some(at + used));
                }
                if data.len() - at < len + 6 {
                    break;
                }
                if line.starts_with(b"--- ") && data[next..].starts_with(b"+++ ") {
                    let len = line_len(&data[next..]);
                    if data[next + len..].starts_with(b"@@ -") && data.len() - next >= len + 14 {
                        if !self
                            .traditional(line, &data[next..next + len], patch)
                            .await?
                        {
                            return Err(GitError::silent(128));
                        }
                        self.line += 2;
                        return Ok(Some(next + len));
                    }
                }
            }
            at = next;
            self.line += 1;
            if self.line.is_multiple_of(256) {
                self.repo.host.tick(4).await?;
            }
        }
        Ok(None)
    }

    async fn whitespace(&mut self, found: u32, line: &[u8], number: usize) -> Res<()> {
        if found == 0 {
            return Ok(());
        }
        self.found += 1;
        if self.squelch != 0 && self.squelch < self.found {
            return Ok(());
        }
        let mut text = format!("{}:{number}: {}.\n", self.input, ws::describe(found)).into_bytes();
        text.extend_from_slice(line.strip_suffix(b"\n").unwrap_or(line));
        text.push(b'\n');
        if self.loud >= 0 {
            self.repo.host.err(text).await?;
        }
        Ok(())
    }

    /// One hunk at `at`. Gives where it ends.
    async fn read_hunk(&mut self, data: &[u8], at: usize, patch: &mut Patch) -> Res<Option<usize>> {
        let first = &data[at..at + line_len(&data[at..])];
        let Some((old, new)) = hunk_header(first) else {
            return Ok(None);
        };
        let mut hunk = Hunk {
            old,
            new,
            line: self.line,
            ..Hunk::default()
        };
        let mut pos = at + first.len();
        if self.recount {
            self.recounted(&data[pos..], &mut hunk).await?;
        }
        let mut rule = patch.rule.unwrap_or(Rule::NONE);
        let mode = if self.reverse || patch.new_mode == 0 {
            patch.old_mode
        } else {
            patch.new_mode
        };
        if mode == MODE_LINK {
            rule.bits &= !ws::INCOMPLETE;
        }
        let (mut left_old, mut left_new) = (hunk.old.1, hunk.new.1);
        self.line += 1;
        let (mut added, mut deleted) = (0, 0);
        while pos < data.len() && (left_old > 0 || left_new > 0) {
            let len = line_len(&data[pos..]);
            let mut line = &data[pos..pos + len];
            if !line.ends_with(b"\n") {
                return Ok(None);
            }
            let mut next = pos + len;
            let number = self.line;
            if no_newline(&data[next..]) {
                line = &line[..len - 1];
                next += line_len(&data[next..]);
                self.line += 1;
            }
            let crlf = line.ends_with(b"\r\n");
            match line.first() {
                None | Some(b'\n' | b' ') => {
                    if left_old == 0 || left_new == 0 {
                        return Ok(None);
                    }
                    left_old -= 1;
                    left_new -= 1;
                    if added + deleted == 0 {
                        hunk.leading += 1;
                    }
                    hunk.trailing += 1;
                    patch.crlf |= crlf;
                    if !self.reverse && self.errors == Errors::Fix {
                        let body = line.get(1..).unwrap_or(b"\n");
                        self.whitespace(rule.check(body), body, number).await?;
                    }
                }
                Some(sign @ (b'-' | b'+')) => {
                    let adds = (*sign == b'+') != self.reverse;
                    let left = if *sign == b'+' {
                        &mut left_new
                    } else {
                        &mut left_old
                    };
                    if *left == 0 {
                        return Ok(None);
                    }
                    *left -= 1;
                    if *sign == b'+' {
                        added += 1;
                    } else {
                        deleted += 1;
                    }
                    hunk.trailing = 0;
                    if adds {
                        if self.errors != Errors::Ignore {
                            self.whitespace(rule.check(&line[1..]), &line[1..], number)
                                .await?;
                        }
                    } else {
                        patch.crlf |= crlf;
                    }
                }
                _ => return Ok(None),
            }
            pos = next;
            self.line += 1;
            if self.line.is_multiple_of(256) {
                self.repo.host.tick(8).await?;
            }
        }
        if left_old > 0 || left_new > 0 || !self.recount && added + deleted == 0 {
            return Ok(None);
        }
        // `diff` may tell of the missing newline behind the last line.
        if no_newline(&data[pos..]) {
            pos += line_len(&data[pos..]);
            self.line += 1;
        }
        patch.added += added;
        patch.deleted += deleted;
        hunk.text = at..pos;
        patch.hunks.push(hunk);
        Ok(Some(pos))
    }

    async fn recounted(&self, data: &[u8], hunk: &mut Hunk) -> Res<()> {
        let (mut old, mut new, mut at) = (0, 0, 0);
        while at < data.len() {
            let line = &data[at..at + line_len(&data[at..])];
            match line[0] {
                b' ' | b'\n' => (old, new) = (old + 1, new + 1),
                b'-' => old += 1,
                b'+' => new += 1,
                b'\\' => {}
                b'@' if line.starts_with(b"@@ ") => break,
                b'd' if line.starts_with(b"diff ") => break,
                _ => {
                    let text = String::from_utf8_lossy(line).into_owned();
                    return self
                        .say(0, format!("warning: recount: unexpected line: {text}\n"))
                        .await;
                }
            }
            at += line.len();
        }
        (hunk.old.1, hunk.new.1) = (old, new);
        Ok(())
    }

    async fn read_blob(&mut self, data: &[u8], at: &mut usize) -> Res<Option<Blob>> {
        let line = &data[*at..*at + line_len(&data[*at..])];
        let (delta, size) = match (line.strip_prefix(b"delta "), line.strip_prefix(b"literal ")) {
            (Some(n), _) => (true, n),
            (_, Some(n)) => (false, n),
            _ => return Ok(None),
        };
        let size = String::from_utf8_lossy(size)
            .trim()
            .parse::<usize>()
            .unwrap_or(0);
        if size as u64 > self.repo.host.settings.max_object_bytes {
            self.error("patch too large").await?;
            return Err(GitError::silent(128));
        }
        *at += line.len();
        self.line += 1;
        let mut packed = Vec::new();
        loop {
            let line = &data[*at..*at + line_len(&data[*at..])];
            self.line += 1;
            if line == b"\n" {
                *at += 1;
                break;
            }
            let text = line.strip_suffix(b"\n").unwrap_or(line);
            let Some(part) = crate::patch::decode85(text) else {
                self.corrupt_blob(text).await?;
                return Err(GitError::silent(128));
            };
            packed.extend(part);
            *at += line.len();
            self.repo.host.tick(1).await?;
        }
        let _lease = self.repo.host.lease(size)?;
        match crate::odb::inflate_exact(&packed, size) {
            Ok((data, _)) => Ok(Some(Blob { delta, data })),
            Err(_) => {
                self.corrupt_blob(b"").await?;
                Err(GitError::silent(128))
            }
        }
    }

    async fn corrupt_blob(&self, text: &[u8]) -> Res<()> {
        self.error(format!(
            "corrupt binary patch at {}:{}: {}",
            self.input,
            self.line - 1,
            String::from_utf8_lossy(text)
        ))
        .await
    }

    fn wanted(&self, patch: &Patch) -> bool {
        let name = patch.name();
        if !name
            .strip_prefix(&self.prefix)
            .is_some_and(|r| !r.is_empty())
        {
            return false;
        }
        for (include, pattern) in &self.limits {
            if crate::ignore::wildmatch(pattern, name, false, false) {
                return *include;
            }
        }
        !self.limits.iter().any(|l| l.0)
    }

    /// All patches of one input.
    async fn read_patches(&mut self, data: &[u8]) -> Res<Option<Vec<Patch>>> {
        let mut list = Vec::new();
        let mut skipped = false;
        let mut at = 0;
        while at < data.len() {
            let mut patch = Patch::default();
            let Some(used) = self.find_header(&data[at..], &mut patch).await? else {
                break;
            };
            at += used;
            if !self.prefix.is_empty() && !patch.from_top {
                for name in [&mut patch.old_name, &mut patch.new_name]
                    .into_iter()
                    .flatten()
                {
                    *name = format!("{}{name}", self.prefix);
                }
            }
            if self.wanted(&patch) {
                patch.rule = Some(self.repo.whitespace_rule(patch.name()).await?);
            }
            let begin = at;
            while data[at..].starts_with(b"@@ -") {
                match self.read_hunk(data, at, &mut patch).await? {
                    Some(end) => at = end,
                    None => {
                        self.error(format!("corrupt patch at {}:{}", self.input, self.line))
                            .await?;
                        return Err(GitError::silent(128));
                    }
                }
            }
            let sum = |f: fn(&Hunk) -> usize| patch.hunks.iter().map(f).sum::<usize>();
            let (old, new) = (sum(|h| h.old.1), sum(|h| h.new.1));
            let context = sum(|h| h.leading + h.trailing);
            if patch.is_new.is_none() && (old > 0 || patch.hunks.len() > 1) {
                patch.is_new = Some(false);
            }
            if patch.is_delete.is_none() && (new > 0 || patch.hunks.len() > 1) {
                patch.is_delete = Some(false);
            }
            if patch.new_file() && old > 0 {
                self.error(format!("new file {} depends on old contents", patch.name()))
                    .await?;
                return Err(GitError::silent(128));
            }
            if patch.deletes() && new > 0 {
                self.error(format!("deleted file {} still has contents", patch.name()))
                    .await?;
                return Err(GitError::silent(128));
            }
            if patch.is_delete == Some(false) && new == 0 && context > 0 {
                self.say(
                    0,
                    format!(
                        "** warning: file {} becomes empty but is not deleted\n",
                        patch.name()
                    ),
                )
                .await?;
            }
            if at == begin {
                let line = &data[at..at + line_len(&data[at..])];
                if line == b"GIT binary patch\n" {
                    self.line += 1;
                    at += line.len();
                    // Trouble in here ends the input, but what came before
                    // counts.
                    let mut blob = async |at: &mut usize| match self.read_blob(data, at).await {
                        Err(GitError::Exit { message, .. }) if message.is_empty() => Ok(None),
                        found => found.map(Some),
                    };
                    let Some(forward) = blob(&mut at).await? else {
                        break;
                    };
                    let backward = match forward {
                        Some(_) => blob(&mut at).await?,
                        None => Some(None),
                    };
                    let Some(backward) = backward else {
                        break;
                    };
                    let Some(forward) = forward else {
                        self.error(format!(
                            "unrecognized binary patch at {}:{}",
                            self.input,
                            self.line - 1
                        ))
                        .await?;
                        break;
                    };
                    patch.blobs.push(forward);
                    patch.blobs.extend(backward);
                    patch.is_binary = true;
                } else if line.ends_with(b" differ\n")
                    && (line.starts_with(b"Binary files ") || line.starts_with(b"Files "))
                {
                    self.line += 1;
                    at += line.len();
                    patch.is_binary = true;
                }
                let meta = patch.is_rename
                    || patch.is_copy
                    || patch.new_file()
                    || patch.is_delete != Some(false)
                    || patch.old_mode != 0
                        && patch.new_mode != 0
                        && patch.old_mode != patch.new_mode;
                if (self.apply || self.check) && !patch.is_binary && !meta {
                    self.error(format!(
                        "patch with only garbage at {}:{}",
                        self.input, self.line
                    ))
                    .await?;
                    return Err(GitError::silent(128));
                }
            }
            if self.reverse {
                patch.reverse();
            }
            if self.wanted(&patch) {
                if self.reverse {
                    list.insert(0, patch);
                } else {
                    list.push(patch);
                }
            } else {
                self.say(1, format!("Skipped patch '{}'.\n", self.label(&patch)))
                    .await?;
                skipped = true;
            }
        }
        Ok((!list.is_empty() || skipped).then_some(list))
    }

    fn label(&self, patch: &Patch) -> String {
        match (&patch.old_name, &patch.new_name) {
            (Some(old), Some(new)) if old != new => {
                format!("{} => {}", self.repo.quote(old), self.repo.quote(new))
            }
            _ => self.repo.quote(patch.name()),
        }
    }

    // ---- fitting ----

    fn same_line(&self, ours: &[u8], theirs: &[u8], rule: Rule) -> bool {
        if ours == theirs {
            return true;
        }
        if self.ignore_space {
            let words = |l: &'_ [u8]| -> Vec<u8> {
                let end = l
                    .iter()
                    .rposition(|b| !matches!(b, b'\r' | b'\n'))
                    .map_or(0, |n| n + 1);
                let mut out: Vec<u8> = Vec::with_capacity(end);
                for b in &l[..end] {
                    match b.is_ascii_whitespace() {
                        true if out.last() == Some(&b' ') => {}
                        true => out.push(b' '),
                        false => out.push(*b),
                    }
                }
                out
            };
            return words(ours) == words(theirs);
        }
        self.errors == Errors::Fix && rule.fix(ours).0 == rule.fix(theirs).0
    }

    /// Whether `old` is at `at`. In a loose match the context of both sides
    /// takes the form that the file has.
    fn matches(
        &self,
        image: &Image,
        old: &mut Image,
        new: &mut Image,
        at: usize,
        rule: Rule,
        start: bool,
        end: bool,
    ) -> bool {
        let fits = old.len() + at <= image.len();
        let limit = if fits {
            old.len()
        } else if self.errors == Errors::Fix && rule.bits & ws::AT_EOF != 0 {
            image.len() - at
        } else {
            return false;
        };
        if fits && end && old.len() + at != image.len() || start && at > 0 {
            return false;
        }
        let mut exact = fits;
        for (have, want) in image[at..].iter().zip(old[..limit].iter()) {
            if have.patched || !self.same_line(&have.text, &want.text, rule) {
                return false;
            }
            exact &= have.text == want.text;
        }
        if exact {
            return true;
        }
        if !fits && old[..limit].iter().all(|l| ws::is_blank(&l.text))
            || !old[limit..].iter().all(|l| ws::is_blank(&l.text))
        {
            return false;
        }
        for (n, line) in old.iter_mut().enumerate() {
            if self.ignore_space {
                if n < limit {
                    line.text = image[at + n].text.clone();
                }
            } else {
                line.text = rule.fix(&line.text).0;
            }
        }
        // Common lines stand in the same order on both sides.
        let mut common = old.iter().filter(|l| l.common);
        for line in new.iter_mut().filter(|l| l.common) {
            if let Some(from) = common.next() {
                line.text = from.text.clone();
            }
        }
        true
    }

    async fn find_place(
        &self,
        image: &Image,
        (old, new): (&mut Image, &mut Image),
        line: usize,
        rule: Rule,
        (mut start, end): (bool, bool),
    ) -> Res<Option<usize>> {
        if self.overlap && start && end && image.len() != old.len() {
            start = false;
        }
        let line = if start {
            0
        } else if end {
            image.len().checked_sub(old.len()).unwrap_or(image.len())
        } else {
            line.min(image.len())
        };
        let (mut back, mut on) = (line, line);
        let mut at = line;
        let mut turn = 0usize;
        loop {
            if turn.is_multiple_of(64) {
                self.repo.host.tick(1 + old.len() as u64 / 16).await?;
            }
            if self.matches(image, old, new, at, rule, start, end) {
                return Ok(Some(at));
            }
            if back == 0 && on == image.len() || start {
                return Ok(None);
            }
            if turn % 2 == 1 && back > 0 || on == image.len() {
                back -= 1;
                at = back;
            } else {
                on += 1;
                at = on;
            }
            turn += 1;
        }
    }

    async fn fit_hunk(
        &mut self,
        image: &mut Image,
        data: &[u8],
        hunk: &Hunk,
        rule: Rule,
        nth: usize,
    ) -> Res<bool> {
        let (mut old, mut new): (Image, Image) = (Vec::new(), Vec::new());
        let mut blank_end = 0;
        let mut blank_at = 0;
        let mut number = hunk.line;
        let mut at = hunk.text.start + line_len(&data[hunk.text.start..]);
        while at < hunk.text.end {
            number += 1;
            let len = line_len(&data[at..]);
            let mut line = &data[at..at + len];
            at += len;
            if no_newline(&data[at..hunk.text.end]) {
                line = &line[..line.len() - 1];
            }
            let sign = match line.first() {
                Some(b'-') if self.reverse => b'+',
                Some(b'+') if self.reverse => b'-',
                Some(b) => *b,
                None => continue,
            };
            let body = if sign == b'\n' { line } else { &line[1..] };
            let put = |to: &mut Image, text: Vec<u8>, common| {
                to.push(Line {
                    text,
                    patched: false,
                    common,
                })
            };
            let blank = rule.bits & ws::AT_EOF != 0 && ws::is_blank(body);
            match sign {
                b'\n' | b' ' => {
                    put(&mut old, body.to_vec(), true);
                    put(&mut new, body.to_vec(), true);
                    if sign == b' ' && !(blank && !body.is_empty()) {
                        blank_end = 0;
                    }
                }
                b'-' => {
                    put(&mut old, body.to_vec(), false);
                    blank_end = 0;
                }
                b'+' if self.no_add => blank_end = 0,
                b'+' => {
                    let mut text = body.to_vec();
                    if self.found > 0 && self.errors == Errors::Fix {
                        let (better, changed) = rule.fix(body);
                        text = better;
                        self.fixed += usize::from(changed);
                    }
                    put(&mut new, text, false);
                    if blank {
                        if blank_end == 0 {
                            blank_at = number;
                        }
                        blank_end += 1;
                    } else {
                        blank_end = 0;
                    }
                }
                _ => {}
            }
        }
        if self.inaccurate_eof
            && let (Some(a), Some(b)) = (old.last_mut(), new.last_mut())
            && a.text.ends_with(b"\n")
            && b.text.ends_with(b"\n")
        {
            a.text.pop();
            b.text.pop();
        }
        let wanted: Vec<u8> = joined(&old);
        let (mut leading, mut trailing) = (hunk.leading, hunk.trailing);
        let mut start = hunk.old.0 == 0 || hunk.old.0 == 1 && !self.zero;
        let mut end = !self.zero && trailing == 0;
        let mut pos = hunk.new.0.saturating_sub(1);
        let place = loop {
            let found = self
                .find_place(image, (&mut old, &mut new), pos, rule, (start, end))
                .await?;
            if found.is_some() || leading <= self.context && trailing <= self.context {
                break found;
            }
            if start || end {
                (start, end) = (false, false);
                continue;
            }
            if leading >= trailing {
                old.remove(0);
                new.remove(0);
                pos = pos.saturating_sub(1);
                leading -= 1;
            }
            if trailing > leading {
                old.pop();
                new.pop();
                trailing -= 1;
            }
        };
        let Some(at) = place else {
            self.say(
                1,
                format!(
                    "error: while searching for:\n{}\n",
                    String::from_utf8_lossy(&wanted)
                ),
            )
            .await?;
            return Ok(false);
        };
        if blank_end > 0 && old.len() + at >= image.len() && self.errors != Errors::Ignore {
            self.whitespace(ws::AT_EOF, b"+", blank_at).await?;
            match self.errors {
                Errors::Fix => new.truncate(new.len().saturating_sub(blank_end)),
                Errors::Refuse => self.apply = false,
                _ => {}
            }
        }
        if at != pos {
            let mut offset = at as i64 - pos as i64;
            if self.reverse {
                offset = -offset;
            }
            let s = if offset == 1 { "" } else { "s" };
            self.say(
                1,
                format!(
                    "Hunk #{nth} succeeded at {} (offset {offset} line{s}).\n",
                    at + 1
                ),
            )
            .await?;
        }
        if (leading, trailing) != (hunk.leading, hunk.trailing) {
            self.say(
                0,
                format!(
                    "Context reduced to ({leading}/{trailing}) to apply fragment at {}\n",
                    at + 1
                ),
            )
            .await?;
        }
        if !self.overlap {
            new.iter_mut().for_each(|l| l.patched = true);
        }
        let gone = old.len().min(image.len() - at);
        image.splice(at..at + gone, new);
        Ok(true)
    }

    async fn fit_binary(&self, data: Vec<u8>, patch: &Patch) -> Res<Option<Vec<u8>>> {
        let name = patch.old_name.as_deref().unwrap_or(patch.name());
        let (Some(old), Some(new)) = (Oid::parse(&patch.old_oid), Oid::parse(&patch.new_oid))
        else {
            self.error(format!(
                "cannot apply binary patch to '{name}' without full index line"
            ))
            .await?;
            return Ok(None);
        };
        if patch.old_name.is_some() {
            let have = object_id("blob", &data).unwrap_or_default();
            if have != old {
                self.error(format!("the patch applies to '{name}' ({have}), which does not match the current contents.")).await?;
                return Ok(None);
            }
        } else if !data.is_empty() {
            self.error(format!(
                "the patch applies to an empty '{name}' but it is not empty"
            ))
            .await?;
            return Ok(None);
        }
        if new.is_zero() {
            return Ok(Some(Vec::new()));
        }
        if self.in_repo
            && let Some(blob) = self.repo.odb.read_opt(&new).await?
        {
            return Ok(Some(blob.data.clone()));
        }
        let result = match patch.blobs.first() {
            None => {
                self.error(format!("missing binary patch data for '{name}'"))
                    .await?;
                None
            }
            Some(_) if self.reverse && patch.blobs.len() < 2 => {
                self.error(format!(
                    "cannot reverse-apply a binary patch without the reverse hunk to '{name}'"
                ))
                .await?;
                None
            }
            Some(blob) if blob.delta => {
                crate::odb::apply_delta(&data, &blob.data, self.repo.host.settings.max_object_bytes)
                    .ok()
            }
            Some(blob) => Some(blob.data.clone()),
        };
        let Some(result) = result else {
            self.error(format!("binary patch does not apply to '{name}'"))
                .await?;
            return Ok(None);
        };
        let have = object_id("blob", &result).unwrap_or_default();
        if have != new {
            self.error(format!(
                "binary patch to '{name}' creates incorrect result (expecting {new}, got {have})"
            ))
            .await?;
            return Ok(None);
        }
        Ok(Some(result))
    }

    async fn fit(
        &mut self,
        content: Vec<u8>,
        input: &[u8],
        patch: &mut Patch,
    ) -> Res<Option<Vec<u8>>> {
        if patch.is_binary {
            return self.fit_binary(content, patch).await;
        }
        let _lease = self.repo.host.lease(content.len() * 2)?;
        let mut lines = image(&content);
        let rule = patch.rule.unwrap_or(Rule::NONE);
        for n in 0..patch.hunks.len() {
            let hunk = patch.hunks[n].clone();
            if !self.fit_hunk(&mut lines, input, &hunk, rule, n + 1).await? {
                let name = patch.old_name.as_deref().unwrap_or(patch.name());
                self.error(format!("patch failed: {name}:{}", hunk.old.0))
                    .await?;
                if !self.reject {
                    return Ok(None);
                }
                patch.hunks[n].rejected = true;
            }
        }
        Ok(Some(joined(&lines)))
    }

    /// Content of a path before this patch.
    async fn current(
        &self,
        index: &Index,
        patch: &Patch,
        path: &str,
        mode: u32,
    ) -> Res<Option<Vec<u8>>> {
        let earlier = if patch.is_copy || patch.is_rename {
            None
        } else {
            self.known.get(path)
        };
        match earlier {
            Some(Known::Gone) => {
                self.error(format!("path {path} has been renamed/deleted"))
                    .await?;
                return Ok(None);
            }
            Some(Known::Content(data, _)) => return Ok(Some(data.to_vec())),
            _ => {}
        }
        if self.use_index {
            let Some(entry) = index.get(path) else {
                return Ok(Some(Vec::new()));
            };
            if entry.mode == MODE_GITLINK {
                return Ok(Some(
                    format!("Subproject commit {}\n", entry.oid).into_bytes(),
                ));
            }
            return Ok(Some(self.repo.odb.blob(&entry.oid).await?.data.clone()));
        }
        if mode == MODE_GITLINK {
            return Ok(Some(Vec::new()));
        }
        if self.repo.blocked_parent(path).await?.is_some() {
            self.error(format!("reading from '{path}' beyond a symbolic link"))
                .await?;
            return Ok(None);
        }
        let data = if patch.crlf && mode != MODE_LINK {
            self.repo.host.read(&self.repo.full(path)).await?
        } else {
            self.repo.read_work_file(path, mode).await?
        };
        Ok(Some(data))
    }

    async fn threeway(
        &mut self,
        index: &Index,
        input: &[u8],
        patch: &mut Patch,
        direct: bool,
    ) -> Res<Option<Vec<u8>>> {
        if patch.deletes()
            || patch.old_mode == MODE_GITLINK
            || patch.new_mode == MODE_GITLINK
            || patch.new_file() && !direct
            || patch.is_rename && patch.added + patch.deleted == 0
        {
            return Ok(None);
        }
        let odb = &self.repo.odb;
        let base = if patch.new_file() {
            Vec::new()
        } else {
            let found = match odb.with_prefix(&patch.old_oid).await {
                Ok(list) if patch.old_oid.len() >= 4 && list.len() == 1 => odb
                    .read_opt(&list[0])
                    .await?
                    .filter(|o| o.kind == Kind::Blob),
                _ => None,
            };
            match found {
                Some(blob) => blob.data.clone(),
                None => {
                    self.error("repository lacks the necessary blob to perform 3-way merge.")
                        .await?;
                    return Ok(None);
                }
            }
        };
        if direct {
            self.say(0, "Performing three-way merge...\n").await?;
        }
        let Some(theirs) = self.fit(base.clone(), input, patch).await? else {
            return Ok(None);
        };
        let path = patch.name().to_string();
        let ours = if patch.new_file() {
            let ours = match (self.known.get(&path), index.get(&path)) {
                (Some(Known::Content(data, _)), _) => Some(data.to_vec()),
                (_, Some(entry)) if entry.mode != MODE_GITLINK => {
                    Some(odb.blob(&entry.oid).await?.data.clone())
                }
                (_, None) if !self.cached => {
                    self.repo.host.read_opt(&self.repo.full(&path)).await?
                }
                _ => None,
            };
            match ours {
                Some(ours) => ours,
                None => {
                    self.error(format!("cannot read the current contents of '{path}'"))
                        .await?;
                    return Ok(None);
                }
            }
        } else {
            let old = patch.old_name.clone().unwrap_or_default();
            match self.current(index, patch, &old, patch.old_mode).await? {
                Some(ours) => ours,
                None => {
                    self.error(format!("cannot read the current contents of '{old}'"))
                        .await?;
                    return Ok(None);
                }
            }
        };
        let (merged, conflicts) = if base == ours {
            (theirs.clone(), 0)
        } else if base == theirs || ours == theirs {
            (ours.clone(), 0)
        } else if [&base, &ours, &theirs]
            .iter()
            .any(|d| crate::diff::is_binary(d))
        {
            self.say(
                0,
                format!("warning: Cannot merge binary files: {path} (ours vs. theirs)\n"),
            )
            .await?;
            (ours.clone(), 1)
        } else {
            let _lease = self
                .repo
                .host
                .lease((base.len() + ours.len() + theirs.len()) * 2)?;
            self.repo
                .host
                .tick((base.len() + ours.len() + theirs.len()) as u64 / 64)
                .await?;
            let options = TextOptions {
                favor: self.favor,
                ..crate::merge::MergeOptions::from_config(self.repo, ["base", "ours", "theirs"])?
                    .text
            };
            merge_text(&base, &ours, &theirs, ["base", "ours", "theirs"], &options)
        };
        if conflicts > 0 {
            let write = async |data: &[u8]| odb.write(Kind::Blob, data).await;
            let base = if patch.new_file() {
                Oid::ZERO
            } else {
                write(&base).await?
            };
            patch.stages = Some([base, write(&ours).await?, write(&theirs).await?]);
            self.say(0, format!("Applied patch to '{path}' with conflicts.\n"))
                .await?;
        } else {
            self.say(0, format!("Applied patch to '{path}' cleanly.\n"))
                .await?;
        }
        Ok(Some(merged))
    }

    async fn beyond_link(&self, index: &Index, path: &str) -> Res<bool> {
        for (at, _) in path.rmatch_indices('/') {
            let dir = &path[..at];
            if self.links_here.contains(dir) {
                return Ok(true);
            }
            if self.links_gone.contains(dir) {
                continue;
            }
            let link = if self.use_index {
                index.get(dir).is_some_and(|e| e.mode == MODE_LINK)
            } else {
                self.repo
                    .host
                    .lstat(&self.repo.full(dir))
                    .await?
                    .is_some_and(|m| m.file_type.is_symlink())
            };
            if link {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Work out one patch. `false`: it does not fit.
    async fn check_patch(
        &mut self,
        index: &mut Index,
        input: &[u8],
        patch: &mut Patch,
    ) -> Res<bool> {
        patch.rejected = true;
        let shown = patch.old_name.clone().unwrap_or(patch.name().to_string());
        // The side it starts from.
        if let Some(old) = patch.old_name.clone() {
            let earlier = if patch.is_copy || patch.is_rename {
                None
            } else {
                self.known.get(&old).cloned()
            };
            let mut mode = 0;
            let mut missing = false;
            match earlier {
                Some(Known::Gone) => {
                    self.error(format!("path {old} has been renamed/deleted"))
                        .await?;
                    return Ok(false);
                }
                Some(Known::Content(_, known)) => mode = known,
                _ => {
                    let mut meta = if self.cached {
                        None
                    } else {
                        self.repo.host.lstat(&self.repo.full(&old)).await?
                    };
                    if self.use_index {
                        match index.get(&old).cloned() {
                            None if patch.is_new.is_none() => missing = true,
                            None => {
                                self.error(format!("{old}: does not exist in index"))
                                    .await?;
                                return Ok(false);
                            }
                            Some(entry) => {
                                if self.cached {
                                    mode = entry.mode;
                                } else {
                                    if meta.is_none() {
                                        // It only is not checked out.
                                        self.repo
                                            .write_work_file(&old, entry.mode, entry.oid)
                                            .await?;
                                        meta = self.repo.host.lstat(&self.repo.full(&old)).await?;
                                    } else if self.repo.is_changed(index, &entry).await? {
                                        self.error(format!("{old}: does not match index")).await?;
                                        return Ok(false);
                                    }
                                    mode = meta.map_or(entry.mode, |m| {
                                        crate::work::mode_of(
                                            &m,
                                            self.repo.keeps(),
                                            Some(entry.mode),
                                        )
                                    });
                                }
                            }
                        }
                    } else {
                        match meta {
                            Some(meta) if meta.file_type.is_dir() => {
                                mode = if patch.old_mode == MODE_GITLINK {
                                    MODE_GITLINK
                                } else {
                                    crate::object::MODE_TREE
                                }
                            }
                            Some(meta) => {
                                let known = index
                                    .get(&old)
                                    .map(|e| e.mode)
                                    .or(Some(patch.old_mode).filter(|m| *m != 0));
                                mode = crate::work::mode_of(&meta, self.repo.keeps(), known);
                            }
                            None if patch.is_new.is_none() => missing = true,
                            None => {
                                self.error(format!("{old}: No such file or directory"))
                                    .await?;
                                return Ok(false);
                            }
                        }
                    }
                }
            }
            if missing {
                (patch.is_new, patch.is_delete) = (Some(true), Some(false));
                patch.old_name = None;
            } else {
                if patch.is_new.is_none() {
                    patch.is_new = Some(false);
                }
                if patch.old_mode == 0 {
                    patch.old_mode = mode;
                }
                if (mode ^ patch.old_mode) & 0o170000 != 0 {
                    self.error(format!("{old}: wrong type")).await?;
                    return Ok(false);
                }
                if mode != patch.old_mode {
                    self.say(
                        0,
                        format!(
                            "warning: {old} has type {mode:o}, expected {:o}\n",
                            patch.old_mode
                        ),
                    )
                    .await?;
                }
                if patch.new_mode == 0 && !patch.deletes() {
                    patch.new_mode = mode;
                }
            }
        }
        // The side it leads to.
        let mut direct = false;
        if let Some(new) = patch.new_name.clone()
            && (patch.new_file() || patch.is_rename || patch.is_copy)
        {
            let exists_ok = matches!(self.known.get(&new), Some(Known::Gone | Known::ToGo));
            let mut problem = None;
            if self.use_index
                && (!exists_ok || !self.cached)
                && let Some(entry) = index.get(&new)
            {
                if !exists_ok && !entry.has(INTENT) {
                    problem = Some(format!("{new}: already exists in index"));
                } else if !self.cached && entry.has(INTENT) {
                    problem = Some(format!("{new}: does not match index"));
                }
            }
            if problem.is_none()
                && !self.cached
                && !exists_ok
                && self
                    .repo
                    .host
                    .lstat(&self.repo.full(&new))
                    .await?
                    .is_some_and(|m| !m.file_type.is_dir())
                && self.repo.blocked_parent(&new).await?.is_none()
            {
                problem = Some(format!("{new}: already exists in working directory"));
            }
            match problem {
                Some(_) if self.threeway => direct = true,
                Some(problem) => {
                    self.error(problem).await?;
                    return Ok(false);
                }
                None => {}
            }
            if patch.new_mode == 0 {
                patch.new_mode = if patch.new_file() {
                    MODE_FILE
                } else {
                    patch.old_mode
                };
            }
        }
        if let (Some(old), Some(new)) = (&patch.old_name, &patch.new_name) {
            if patch.new_mode == 0 {
                patch.new_mode = patch.old_mode;
            }
            if (patch.old_mode ^ patch.new_mode) & 0o170000 != 0 {
                let of = if old == new {
                    String::new()
                } else {
                    format!(" of {old}")
                };
                self.error(format!(
                    "new mode ({:o}) of {new} does not match old mode ({:o}){of}",
                    patch.new_mode, patch.old_mode
                ))
                .await?;
                return Ok(false);
            }
        }
        let old = patch
            .old_name
            .as_ref()
            .filter(|_| !patch.is_copy || patch.deletes());
        for name in old
            .into_iter()
            .chain(patch.new_name.as_ref().filter(|_| !patch.deletes()))
        {
            if !self.unsafe_paths && !safe_path(name) {
                self.error(format!("invalid path '{name}'")).await?;
                return Err(GitError::silent(128));
            }
        }
        if !patch.deletes()
            && let Some(new) = &patch.new_name
            && self.beyond_link(index, new).await?
        {
            self.error(format!("affected file '{new}' is beyond a symbolic link"))
                .await?;
            return Ok(false);
        }
        let content = match &patch.old_name {
            Some(old) => self.current(index, patch, old, patch.old_mode).await?,
            None => Some(Vec::new()),
        };
        let mut result = None;
        if let Some(content) = content {
            if self.threeway {
                result = self.threeway(index, input, patch, direct).await?;
                if result.is_none() && !direct {
                    self.say(0, "Falling back to direct application...\n")
                        .await?;
                }
            }
            if result.is_none() && !direct {
                result = self.fit(content, input, patch).await?;
            }
        }
        let Some(result) = result else {
            self.error(format!("{shown}: patch does not apply")).await?;
            return Ok(false);
        };
        let result = Arc::new(result);
        if let Some(new) = &patch.new_name {
            self.known
                .insert(new.clone(), Known::Content(result.clone(), patch.new_mode));
        }
        if let Some(old) = &patch.old_name
            && (patch.new_name.is_none() || patch.is_rename)
        {
            self.known.insert(old.clone(), Known::Gone);
        }
        if patch.deletes() && !result.is_empty() {
            self.error("removal patch leaves file contents").await?;
            self.error(format!("{shown}: patch does not apply")).await?;
            return Ok(false);
        }
        patch.result = result.to_vec();
        patch.rejected = false;
        Ok(true)
    }

    // ---- results ----

    async fn remove(&self, index: &mut Index, patch: &Patch, prune: bool) -> Res<()> {
        let Some(old) = &patch.old_name else {
            return Ok(());
        };
        if self.use_index {
            index.remove(old);
        }
        if !self.cached {
            if prune {
                self.repo.remove_work_file(old).await?;
            } else if patch.new_mode == MODE_LINK || patch.old_mode == MODE_LINK {
                self.repo.host.remove(&self.repo.full(old)).await?;
            }
        }
        Ok(())
    }

    async fn create(&self, index: &mut Index, patch: &Patch) -> Res<()> {
        let path = patch.name();
        let mode = if patch.new_mode == 0 {
            MODE_FILE
        } else {
            patch.new_mode
        };
        let mut entry = Entry::new(path, mode, Oid::ZERO);
        if mode == MODE_GITLINK {
            let text = String::from_utf8_lossy(&patch.result).into_owned();
            match text
                .trim_end()
                .strip_prefix("Subproject commit ")
                .and_then(Oid::parse)
            {
                Some(oid) => entry.oid = oid,
                None => {
                    self.error(format!("corrupt patch for submodule {path}"))
                        .await?;
                    return Err(GitError::silent(128));
                }
            }
        }
        if !self.cached {
            if self.beyond_link(index, path).await? {
                self.error(format!("affected file '{path}' is beyond a symbolic link"))
                    .await?;
                return Err(GitError::silent(128));
            }
            entry = self
                .repo
                .write_work_data(path, mode, entry.oid, &patch.result, self.unsafe_paths)
                .await?;
        }
        if let Some(stages) = patch.stages {
            index.remove(path);
            for (n, oid) in stages.into_iter().enumerate().filter(|s| !s.1.is_zero()) {
                let mut entry = Entry::new(path, mode, oid);
                entry.stage = n as u8 + 1;
                index.put(entry);
            }
            return Ok(());
        }
        if self.use_index || self.intent && patch.new_file() {
            if self.intent && !self.use_index {
                let mut entry = Entry::new(path, mode, Oid::EMPTY_BLOB);
                entry.flags |= INTENT;
                index.put(entry);
                return Ok(());
            }
            if mode != MODE_GITLINK {
                entry.oid = self.repo.odb.write(Kind::Blob, &patch.result).await?;
            }
            index.put(entry);
            if !self.cached
                && let Some(entry) = index.get_mut(path)
            {
                refresh_entry(self.repo, entry).await?;
            }
        }
        Ok(())
    }

    /// The hunks that did not fit, in a file beside. `false`: there were some.
    async fn write_rejects(&self, input: &[u8], patch: &Patch) -> Res<bool> {
        let count = patch.hunks.iter().filter(|h| h.rejected).count();
        if count == 0 {
            self.say(1, format!("Applied patch {} cleanly.\n", self.label(patch)))
                .await?;
            return Ok(true);
        }
        let s = if count == 1 { "" } else { "s" };
        self.say(
            0,
            format!(
                "Applying patch {} with {count} reject{s}...\n",
                self.label(patch)
            ),
        )
        .await?;
        let name = patch.name();
        let mut out = format!("diff a/{name} b/{name}\t(rejected hunks)\n").into_bytes();
        for (n, hunk) in patch.hunks.iter().enumerate() {
            if !hunk.rejected {
                self.say(0, format!("Hunk #{} applied cleanly.\n", n + 1))
                    .await?;
                continue;
            }
            self.say(0, format!("Rejected hunk #{}.\n", n + 1)).await?;
            out.extend_from_slice(&input[hunk.text.clone()]);
            if out.last() != Some(&b'\n') {
                out.push(b'\n');
            }
        }
        let path = self.repo.full(&format!("{name}.rej"));
        self.repo.host.remove(&path).await?;
        self.repo.host.write(&path, &out).await?;
        Ok(false)
    }

    /// One input. Gives whether all went well.
    async fn run(&mut self, index: &mut Index, input: &[u8], given: &Parsed) -> Res<i32> {
        self.line = 1;
        self.known.clear();
        self.links_gone.clear();
        self.links_here.clear();
        let Some(mut list) = self.read_patches(input).await? else {
            if given.has("allow-empty") {
                return Ok(0);
            }
            self.error("No valid patches in input (allow with \"--allow-empty\")")
                .await?;
            return Err(GitError::silent(128));
        };
        if self.found > 0 && self.errors == Errors::Refuse {
            self.apply = false;
        }
        if self.check || self.apply {
            for patch in &list {
                if let Some(old) = &patch.old_name {
                    if patch.old_mode == MODE_LINK && (patch.is_rename || patch.deletes()) {
                        self.links_gone.insert(old.clone());
                    }
                    // Removed later in the same input.
                    if patch.new_name.is_none() || patch.is_rename {
                        self.known.insert(old.clone(), Known::ToGo);
                    }
                }
                if let Some(new) = &patch.new_name
                    && patch.new_mode == MODE_LINK
                {
                    self.links_here.insert(new.clone());
                }
            }
            let mut fine = true;
            for patch in &mut list {
                self.say(1, format!("Checking patch {}...\n", self.label(patch)))
                    .await?;
                fine &= self.check_patch(index, input, patch).await?;
            }
            if !fine && !self.reject {
                return Err(GitError::silent(1));
            }
        }
        if self.apply {
            let mut fine = true;
            for first in [true, false] {
                for patch in &list {
                    if patch.rejected {
                        fine = false;
                        continue;
                    }
                    match (first, patch.deletes()) {
                        (true, true) => self.remove(index, patch, true).await?,
                        (true, false) if !patch.new_file() && !patch.is_copy => {
                            self.remove(index, patch, patch.is_rename).await?
                        }
                        (false, false) => self.create(index, patch).await?,
                        _ => {}
                    }
                    if !first {
                        fine &= self.write_rejects(input, patch).await? && patch.stages.is_none();
                    }
                }
            }
            let mut conflicts: Vec<&str> = list
                .iter()
                .filter(|p| p.stages.is_some())
                .map(Patch::name)
                .collect();
            conflicts.sort_unstable();
            for name in conflicts {
                self.say(0, format!("U {name}\n")).await?;
            }
            if !fine {
                return if self.reject {
                    Err(GitError::silent(1))
                } else {
                    Ok(1)
                };
            }
        }
        if let Some(file) = given.value("build-fake-ancestor") {
            self.fake_ancestor(&list, file).await?;
        }
        if self.loud >= 0 {
            self.report(&list, given).await?;
        }
        Ok(0)
    }

    /// An index of the files as they were before the patch.
    async fn fake_ancestor(&mut self, list: &[Patch], file: &str) -> Res<()> {
        let mut index = Index::default();
        for patch in list.iter().filter(|p| !p.new_file()) {
            let name = patch.old_name.as_deref().unwrap_or(patch.name());
            if patch.old_mode == MODE_GITLINK {
                continue;
            }
            let odb = &self.repo.odb;
            let oid = match Oid::parse(&patch.old_oid) {
                Some(oid) if odb.contains(&oid).await? => Some(oid),
                _ if patch.old_oid.len() >= 4 => {
                    odb.with_prefix(&patch.old_oid).await?.first().copied()
                }
                _ => None,
            };
            let oid = match oid {
                Some(oid) => oid,
                None if patch.added + patch.deleted == 0 => {
                    match Index::load(self.repo).await?.get(name) {
                        Some(entry) => entry.oid,
                        None => {
                            self.error(format!(
                                "mode change for {name}, which is not in current HEAD"
                            ))
                            .await?;
                            return Err(GitError::silent(128));
                        }
                    }
                }
                None => {
                    self.error(format!("sha1 information is lacking or useless ({name})."))
                        .await?;
                    return Err(GitError::silent(128));
                }
            };
            index.put(Entry::new(
                name,
                if patch.old_mode == 0 {
                    MODE_FILE
                } else {
                    patch.old_mode
                },
                oid,
            ));
        }
        if self.swapped {
            self.fake = Some(index);
            return Ok(());
        }
        self.repo
            .host
            .write(&self.repo.host.resolve(file), &index.encode()?)
            .await
    }

    async fn report(&self, list: &[Patch], given: &Parsed) -> Res<()> {
        let mut out = String::new();
        if given.has("stat") {
            let longest = list
                .iter()
                .map(|p| self.repo.quote(p.name()).len())
                .max()
                .unwrap_or(0);
            let most = list.iter().map(|p| p.added + p.deleted).max().unwrap_or(0);
            let width = longest.min(50);
            for patch in list {
                let mut name = self.repo.quote(patch.name());
                if name.len() > width {
                    let mut from = name.len() + 3 - width;
                    while !name.is_char_boundary(from) {
                        from += 1;
                    }
                    let from = name[from..].find('/').map_or(from, |n| from + n);
                    name = format!("...{}", &name[from..]);
                }
                if patch.is_binary {
                    out.push_str(&format!(" {name:<width$} |  Bin\n"));
                    continue;
                }
                let max = if width + most > 70 { 70 - width } else { most };
                let (mut add, mut del) = (patch.added, patch.deleted);
                if let Some(half) = (most > 0).then_some(most / 2) {
                    let total = ((add + del) * max + half) / most;
                    add = (add * max + half) / most;
                    del = total - add;
                }
                out.push_str(&format!(
                    " {name:<width$} |{:>5} {}{}\n",
                    patch.added + patch.deleted,
                    "+".repeat(add),
                    "-".repeat(del)
                ));
            }
            let stats: Vec<crate::patch::Stat> = list
                .iter()
                .map(|p| crate::patch::Stat {
                    name: String::new(),
                    note: "",
                    binary: false,
                    unmerged: false,
                    added: p.added,
                    deleted: p.deleted,
                    changed: true,
                })
                .collect();
            out.push_str(&crate::patch::short_stat(&stats, ""));
        }
        if given.has("numstat") {
            for patch in list {
                if patch.is_binary {
                    out.push_str("-\t-\t");
                } else {
                    out.push_str(&format!("{}\t{}\t", patch.added, patch.deleted));
                }
                if given.has("z") {
                    out.push_str(patch.name());
                    out.push('\0');
                } else {
                    out.push_str(&format!("{}\n", self.repo.quote(patch.name())));
                }
            }
        }
        if given.has("summary") {
            for patch in list {
                let modes = |named: bool| {
                    if patch.old_mode == 0
                        || patch.new_mode == 0
                        || patch.old_mode == patch.new_mode
                    {
                        return String::new();
                    }
                    let name = if named {
                        format!(" {}", patch.name())
                    } else {
                        String::new()
                    };
                    format!(
                        " mode change {:06o} => {:06o}{name}\n",
                        patch.old_mode, patch.new_mode
                    )
                };
                let file = |what: &str, mode: u32, name: &Option<String>| {
                    let mode = if mode == 0 {
                        String::new()
                    } else {
                        format!(" mode {mode:06o}")
                    };
                    format!(" {what}{mode} {}\n", name.as_deref().unwrap_or_default())
                };
                if patch.new_file() {
                    out.push_str(&file("create", patch.new_mode, &patch.new_name));
                } else if patch.deletes() {
                    out.push_str(&file("delete", patch.old_mode, &patch.old_name));
                } else if patch.is_rename || patch.is_copy {
                    let what = if patch.is_rename { "rename" } else { "copy" };
                    let (old, new) = (
                        patch.old_name.as_deref().unwrap_or(""),
                        patch.new_name.as_deref().unwrap_or(""),
                    );
                    let mut same = 0;
                    while let (Some(a), Some(b)) = (old[same..].find('/'), new[same..].find('/'))
                        && old[same..same + a] == new[same..same + b]
                    {
                        same += a + 1;
                    }
                    let names = if same > 0 {
                        format!("{}{{{} => {}}}", &old[..same], &old[same..], &new[same..])
                    } else {
                        format!("{old} => {new}")
                    };
                    out.push_str(&format!(
                        " {what} {names} ({}%)\n{}",
                        patch.score,
                        modes(false)
                    ));
                } else if patch.score > 0 {
                    out.push_str(&format!(
                        " rewrite {} ({}%)\n{}",
                        patch.name(),
                        patch.score,
                        modes(false)
                    ));
                } else {
                    out.push_str(&modes(true));
                }
            }
        }
        self.repo.host.out(out).await
    }
}

fn no_newline(rest: &[u8]) -> bool {
    // The text behind the backslash depends on the language of `diff`.
    rest.starts_with(b"\\ ") && line_len(rest) >= 12
}

/// `@@ -1,2 +3,4 @@`: first line and length of both sides.
fn hunk_header(line: &[u8]) -> Option<((usize, usize), (usize, usize))> {
    fn range(text: &[u8]) -> Option<((usize, usize), &[u8])> {
        fn number(text: &[u8]) -> Option<(usize, &[u8])> {
            let len = text.iter().take_while(|b| b.is_ascii_digit()).count();
            Some((
                std::str::from_utf8(&text[..len]).ok()?.parse().ok()?,
                &text[len..],
            ))
        }
        let (first, rest) = number(text)?;
        match rest.strip_prefix(b",") {
            Some(rest) => number(rest).map(|(len, rest)| ((first, len), rest)),
            None => Some(((first, 1), rest)),
        }
    }
    let (old, rest) = range(line.strip_prefix(b"@@ -")?)?;
    let (new, rest) = range(rest.strip_prefix(b" +")?)?;
    rest.starts_with(b" @@").then_some((old, new))
}

pub(crate) async fn apply(repo: &mut Repo, args: &[String]) -> Res<i32> {
    apply_in(repo, args, true).await
}

/// Outside of a repository, with paths from the current directory.
pub(crate) async fn apply_free(
    host: &Arc<crate::host::Host>,
    globals: &crate::repo::Globals,
    args: &[String],
) -> Res<i32> {
    let repo = super::diffs::scratch(host, globals).await?;
    apply_in(&repo, args, false).await
}

async fn apply_in(repo: &Repo, args: &[String], in_repo: bool) -> Res<i32> {
    let given = parse("apply", SPEC, args, Unknown::Error)?;
    let mut inputs: Vec<(String, Vec<u8>, Lease)> = Vec::new();
    let mut late = None;
    let stdin = async || -> Res<(String, Vec<u8>, Lease)> {
        let data = repo.host.read_stdin().await?;
        let lease = repo.host.lease(data.len())?;
        Ok(("<stdin>".into(), data, lease))
    };
    for arg in &given.args {
        if arg == "-" {
            inputs.push(stdin().await?);
            continue;
        }
        let shown = if arg.starts_with('/') || repo.prefix.is_empty() {
            arg.clone()
        } else {
            format!("{}{arg}", slashed(&repo.prefix))
        };
        match repo.host.read_opt(&repo.host.resolve(arg)).await? {
            Some(data) => {
                let lease = repo.host.lease(data.len())?;
                inputs.push((shown, data, lease));
            }
            None => {
                late = Some(format!(
                    "error: can't open patch '{shown}': No such file or directory\n"
                ));
                break;
            }
        }
    }
    if given.args.is_empty() {
        inputs.push(stdin().await?);
    }
    let code = run(repo, &given, &inputs, in_repo, None).await?;
    match late {
        Some(message) => Err(GitError::Exit { code: 128, message }),
        None => Ok(code),
    }
}

fn slashed(prefix: &str) -> String {
    if prefix.is_empty() || prefix.ends_with('/') {
        prefix.to_string()
    } else {
        format!("{prefix}/")
    }
}

/// Apply one patch text as `am` does. `index` stands in for the real one.
pub(crate) async fn apply_text(
    repo: &Repo,
    args: &[String],
    name: &str,
    data: Vec<u8>,
    index: Option<&mut Index>,
) -> Res<i32> {
    let given = parse("apply", SPEC, args, Unknown::Error)?;
    let lease = repo.host.lease(data.len())?;
    run(
        repo,
        &given,
        &[(name.to_string(), data, lease)],
        true,
        index,
    )
    .await
}

async fn run(
    repo: &Repo,
    given: &Parsed,
    inputs: &[(String, Vec<u8>, Lease)],
    in_repo: bool,
    other: Option<&mut Index>,
) -> Res<i32> {
    let threeway = given.flag("3way") == Some(true);
    let reject = given.flag("reject") == Some(true);
    if reject && threeway {
        return Err(GitError::error(
            128,
            "options '--reject' and '--3way' cannot be used together",
        ));
    }
    for (name, on) in [
        ("--3way", threeway),
        ("--index", given.has("index")),
        ("--cached", given.has("cached")),
    ] {
        if on && !in_repo {
            return Err(GitError::error(
                128,
                format!("'{name}' outside a repository"),
            ));
        }
    }
    let reports = ["stat", "numstat", "summary", "check", "build-fake-ancestor"]
        .iter()
        .any(|n| given.has(n));
    let apply = given.has("apply") || reject || !reports;
    let apply = apply && (given.has("apply") || !reports);
    let use_index = given.has("index") || given.has("cached") || threeway;
    if !in_repo && given.has("cached") {
        return Err(GitError::error(128, "'--cached' outside a repository"));
    }
    let limits = given
        .given
        .iter()
        .filter_map(|(name, value)| match name.as_str() {
            "include" => Some((true, value.clone()?)),
            "exclude" => Some((false, value.clone()?)),
            _ => None,
        })
        .collect();
    let mut errors = Errors::Warn;
    let mut squelch = 5;
    let config = repo.config.get("apply.whitespace");
    let mode = given.value("whitespace").or(config);
    match mode {
        None => {
            if !apply {
                errors = Errors::Ignore;
            }
        }
        Some("warn") => {}
        Some("nowarn") => errors = Errors::Ignore,
        Some("error") => errors = Errors::Refuse,
        Some("error-all") => (errors, squelch) = (Errors::Refuse, 0),
        Some("strip" | "fix") => errors = Errors::Fix,
        Some(other) => {
            return Err(GitError::error(
                129,
                format!("unrecognized whitespace option '{other}'"),
            ));
        }
    }
    let number = |name: &str| -> Res<Option<usize>> {
        match given.value(name) {
            None => Ok(None),
            Some(v) => match v.parse() {
                Ok(n) => Ok(Some(n)),
                Err(_) if name == "p" => {
                    bail!("option -p expects a non-negative integer, got '{v}'")
                }
                Err(_) => Err(GitError::error(
                    129,
                    format!(
                        "switch `{name}' expects a non-negative integer value with an optional k/m/g suffix"
                    ),
                )),
            },
        }
    };
    let root = match given.value("directory") {
        None => String::new(),
        Some(dir) => match crate::pathspec::normalize("", dir) {
            Some(dir) if !dir.is_empty() => format!("{dir}/"),
            Some(_) => String::new(),
            None => {
                return Err(GitError::error(
                    129,
                    format!("unable to normalize directory: '{dir}'"),
                ));
            }
        },
    };
    let strip = number("p")?;
    let ignore_space = match given.last_of(&["ignore-space-change", "ignore-whitespace"]) {
        Some(name) => given.flag(name) != Some(false),
        None => repo.config.get("apply.ignorewhitespace") == Some("change"),
    };
    let mut state = State {
        repo,
        in_repo,
        prefix: slashed(&repo.prefix),
        strip: strip.unwrap_or(1),
        strip_known: strip.is_some(),
        root,
        limits,
        check: given.has("check"),
        apply,
        use_index,
        unsafe_paths: given.has("unsafe-paths") && !use_index,
        cached: given.has("cached"),
        intent: given.has("intent-to-add") && !use_index && in_repo,
        threeway,
        favor: match given.last_of(&["ours", "theirs", "union"]) {
            Some("ours") => Favor::Ours,
            Some("theirs") => Favor::Theirs,
            Some(_) => Favor::Union,
            None => Favor::None,
        },
        reject,
        reverse: given.has("reverse"),
        no_add: given.has("no-add") || given.flag("add") == Some(false),
        zero: given.has("unidiff-zero"),
        overlap: given.has("allow-overlap"),
        inaccurate_eof: given.has("inaccurate-eof"),
        recount: given.has("recount"),
        context: number("C")?.unwrap_or(usize::MAX),
        errors,
        squelch,
        ignore_space,
        loud: match given.last_of(&["verbose", "quiet"]) {
            Some("quiet") => -1,
            Some("verbose") => 1,
            _ => i32::from(reject),
        },
        input: String::new(),
        line: 1,
        found: 0,
        fixed: 0,
        known: HashMap::new(),
        links_gone: HashSet::new(),
        links_here: HashSet::new(),
        swapped: other.is_some(),
        fake: None,
    };
    if [Some("ours"), Some("theirs"), Some("union")]
        .contains(&given.last_of(&["ours", "theirs", "union"]))
        && !threeway
    {
        return Err(GitError::fatal(
            "--ours, --theirs, and --union require --3way",
        ));
    }
    let mut own = Index::default();
    let swapped = other.is_some();
    let index = match other {
        Some(index) => index,
        None => {
            if in_repo {
                own = Index::load(repo).await?;
            }
            &mut own
        }
    };
    let writes = (state.use_index || state.intent) && !swapped;
    let mut code = 0;
    for (name, data, _) in inputs {
        state.input = name.clone();
        code |= state.run(index, data, given).await?;
    }
    if state.found > 0 {
        let s = |n: usize| if n == 1 { "" } else { "s" };
        if state.squelch != 0 && state.squelch < state.found {
            let n = state.found - state.squelch;
            state
                .say(
                    0,
                    format!("warning: squelched {n} whitespace error{}\n", s(n)),
                )
                .await?;
        }
        let n = state.found;
        let adds = if n == 1 { "line adds" } else { "lines add" };
        if state.errors == Errors::Refuse {
            state
                .error(format!("{n} {adds} whitespace errors."))
                .await?;
            return Err(GitError::silent(128));
        }
        if state.fixed > 0 && state.apply {
            let n = state.fixed;
            state
                .say(
                    0,
                    format!(
                        "warning: {n} line{} applied after fixing whitespace errors.\n",
                        s(n)
                    ),
                )
                .await?;
        } else {
            state
                .say(0, format!("warning: {n} {adds} whitespace errors.\n"))
                .await?;
        }
    }
    if let Some(fake) = state.fake.take() {
        *index = fake;
    }
    if writes && state.apply {
        index.save(repo).await?;
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_headers() {
        assert_eq!(skip_dirs(b"a/b/c", 1), Some(&b"b/c"[..]));
        assert_eq!(skip_dirs(b"a/b/c", 0), Some(&b"a/b/c"[..]));
        assert_eq!(skip_dirs(b"/b/c", 1), None);
        assert_eq!(skip_dirs(b"a", 1), None);
        assert_eq!(hunk_header(b"@@ -1,2 +3 @@ fn x\n"), Some(((1, 2), (3, 1))));
        assert_eq!(hunk_header(b"@@ -1,2 +3\n"), None);
        assert_eq!(hunk_header(b"@@ -,2 +3 @@\n"), None);
        assert_eq!(stamp_len(b"a/x\t2020-01-02 03:04:05.123456789 +0200"), 36);
        assert_eq!(stamp_len(b"a/x 2020"), 0);
        assert!(epoch(b"a\t1970-01-01 01:00:00.000000000 +0100\n"));
        assert!(epoch(b"a\t1969-12-31 19:00:00 -0500\n"));
        assert!(!epoch(b"a\t1970-01-01 01:00:00 +0200\n"));
        assert_eq!(crate::object::MODE_EXEC, canonical_mode(0o100775));
    }
}
