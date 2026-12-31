//! Configuration files, read and edited in place.
//!
//! Important decision: values come only from files on the shell's filesystem,
//! its environment and the command line. Host configuration, credential
//! helpers and includes outside that filesystem do not exist here.

use std::path::{Path, PathBuf};

use bashkit::vfs_join;

use crate::error::{GitError, Res, bail};
use crate::host::Host;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Scope {
    System,
    Global,
    Local,
    Worktree,
    Command,
}

/// Where a value was read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Source {
    File(String),
    Stdin,
    Blob(String),
    CommandLine,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(name) => write!(f, "in file {name}"),
            Self::Stdin => f.write_str("in standard input"),
            Self::Blob(name) => write!(f, "in blob {name}"),
            Self::CommandLine => f.write_str("in command line "),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) scope: Scope,
    pub(crate) from: Source,
    pub(crate) line: usize,
    /// `section.sub.name`: section and name in lower case.
    pub(crate) key: String,
    /// `None` for a name without `=`, which means true.
    pub(crate) value: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Config {
    pub(crate) entries: Vec<Entry>,
    /// `--no-advice`
    no_advice: bool,
}

/// Section and name of a key in lower case, the part between as it is.
pub(crate) fn canonical_key(key: &str) -> Option<String> {
    let first = key.find('.')?;
    let last = key.rfind('.')?;
    let (section, name) = (&key[..first], &key[last + 1..]);
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !word(section) || !word(name) || !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    if key[first..=last].contains('\n') {
        return None;
    }
    Some(format!(
        "{}{}{}",
        section.to_ascii_lowercase(),
        &key[first..=last],
        name.to_ascii_lowercase()
    ))
}

pub(crate) fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Some(true),
        "false" | "no" | "off" | "" => Some(false),
        _ => parse_int(value).map(|n| n != 0),
    }
}

/// A number with an optional k, m or g.
pub(crate) fn parse_int(value: &str) -> Option<i64> {
    parse_number(value).ok()
}

/// The error is git's word for what is wrong.
pub(crate) fn parse_number(value: &str) -> Result<i64, &'static str> {
    let unit = |_| "invalid unit";
    let text = value.trim_start();
    let (sign, digits) = match text.strip_prefix('-') {
        Some(t) => (-1, t),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, digits) = match digits.strip_prefix("0x").or(digits.strip_prefix("0X")) {
        Some(d) => (16, d),
        None if digits.len() > 1 && digits.starts_with('0') => (8, digits),
        None => (10, digits),
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    let (digits, tail) = digits.split_at(end);
    let factor = match tail {
        "" => 1,
        "k" | "K" => 1i128 << 10,
        "m" | "M" => 1 << 20,
        "g" | "G" => 1 << 30,
        _ => return Err("invalid unit"),
    };
    if digits.is_empty() {
        return Err("invalid unit");
    }
    if digits.len() > 30 {
        return Err("out of range");
    }
    let number = i128::from_str_radix(digits, radix).map_err(unit)? * factor * sign;
    i64::try_from(number).map_err(|_| "out of range")
}

enum What {
    /// A header. `[a.b]` is the old way to write `[a "b"]`, for any case.
    Section,
    Value(Option<String>),
    Comment,
}

/// One item of a file with the range of bytes it came from. A value has the
/// rest of its line, too.
struct Item {
    /// Of a header `section.sub`, of a value `section.sub.name`.
    key: String,
    what: What,
    line: usize,
    range: std::ops::Range<usize>,
}

impl Item {
    fn is_section(&self) -> bool {
        matches!(self.what, What::Section)
    }
}

/// The header that `bytes` start with: its name, where it ends, and whether
/// it is of the old kind.
fn header(bytes: &[u8]) -> Option<(String, usize, bool)> {
    let blank = |at: usize| bytes.get(at).is_some_and(|b| *b == b' ' || *b == b'\t');
    let mut at = 1;
    let mut name = String::new();
    while let Some(&b) = bytes.get(at)
        && (b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        name.push(b.to_ascii_lowercase() as char);
        at += 1;
    }
    let mut dotted = name.contains('.');
    if blank(at) {
        while blank(at) {
            at += 1;
        }
        if bytes.get(at) != Some(&b'"') {
            return None;
        }
        at += 1;
        let mut sub = Vec::new();
        loop {
            match bytes.get(at)? {
                b'\n' => return None,
                b'"' => break,
                b'\\' => {
                    at += 1;
                    sub.push(*bytes.get(at).filter(|b| **b != b'\n')?);
                }
                b => sub.push(*b),
            }
            at += 1;
        }
        at += 1;
        name.push('.');
        name.push_str(&String::from_utf8_lossy(&sub));
        dotted = false;
    }
    (!name.is_empty() && bytes.get(at) == Some(&b']')).then_some((name, at + 1, dotted))
}

/// Every section header, value and comment of a file.
fn scan(text: &str, file: &Source) -> Res<Vec<Item>> {
    let bytes = text.as_bytes();
    let mut items = Vec::new();
    let mut section = String::new();
    let mut at = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut line = 1;
    let bad = |line: usize| GitError::fatal(format!("bad config line {line} {file}"));
    while at < bytes.len() {
        match bytes[at] {
            b'\n' => {
                line += 1;
                at += 1;
            }
            b' ' | b'\t' | b'\r' => at += 1,
            b'#' | b';' => {
                let start = at;
                while at < bytes.len() && bytes[at] != b'\n' {
                    at += 1;
                }
                items.push(Item {
                    key: String::new(),
                    what: What::Comment,
                    line,
                    range: start..at,
                });
            }
            b'[' => {
                let (name, len, _) = header(&bytes[at..]).ok_or_else(|| bad(line))?;
                items.push(Item {
                    key: name.clone(),
                    what: What::Section,
                    line,
                    range: at..at + len,
                });
                at += len;
                section = name;
            }
            b if b.is_ascii_alphabetic() && !section.is_empty() => {
                let start = at;
                while bytes
                    .get(at)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-')
                {
                    at += 1;
                }
                let key = format!("{section}.{}", text[start..at].to_ascii_lowercase());
                while bytes.get(at).is_some_and(|b| *b == b' ' || *b == b'\t') {
                    at += 1;
                }
                let value = match bytes.get(at) {
                    Some(b'=') => {
                        at += 1;
                        let (value, end, lines) =
                            scan_value(bytes, at).map_err(|lines| bad(line + lines))?;
                        at = end;
                        line += lines;
                        Some(value)
                    }
                    None | Some(b'\n') => None,
                    Some(b'\r') if bytes.get(at + 1) == Some(&b'\n') => None,
                    _ => return Err(bad(line)),
                };
                at = bytes[at..]
                    .iter()
                    .position(|b| *b == b'\n')
                    .map_or(bytes.len(), |n| at + n + 1);
                items.push(Item {
                    key,
                    what: What::Value(value),
                    line,
                    range: start..at,
                });
                line += 1;
            }
            _ => return Err(bad(line)),
        }
    }
    Ok(items)
}

/// A value from after its `=` to the end of its line: the value, where it
/// ends, and how many line ends it spans. The error is their number so far.
fn scan_value(bytes: &[u8], mut at: usize) -> Result<(String, usize, usize), usize> {
    let mut out: Vec<u8> = Vec::new();
    let mut quoted = false;
    let mut lines = 0;
    // Spaces at the end do not count, unless quoted.
    let mut keep = 0;
    let mut started = false;
    while let Some(&b) = bytes.get(at) {
        match b {
            b'\n' if quoted => return Err(lines),
            b'\n' => break,
            b'\r' if matches!(bytes.get(at + 1), None | Some(b'\n')) => {}
            b' ' | b'\t' if !quoted => {
                if started {
                    out.push(b);
                }
            }
            b'#' | b';' if !quoted => {
                while at < bytes.len() && bytes[at] != b'\n' {
                    at += 1;
                }
                break;
            }
            b'"' => {
                quoted = !quoted;
                started = true;
                keep = out.len();
            }
            b'\\' => {
                at += 1;
                let c = match bytes.get(at).ok_or(lines)? {
                    b'\n' => {
                        lines += 1;
                        at += 1;
                        continue;
                    }
                    b't' => b'\t',
                    b'b' => 8,
                    b'n' => b'\n',
                    c @ (b'\\' | b'"') => *c,
                    _ => return Err(lines),
                };
                started = true;
                out.push(c);
                keep = out.len();
            }
            _ => {
                started = true;
                out.push(b);
                keep = out.len();
            }
        }
        at += 1;
    }
    if quoted {
        return Err(lines);
    }
    out.truncate(keep);
    Ok((String::from_utf8_lossy(&out).into_owned(), at, lines))
}

fn quote_value(value: &str) -> String {
    let quotes = value.starts_with([' ', '\t'])
        || value.ends_with([' ', '\t'])
        || value.contains(['#', ';', '\r']);
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    if quotes { format!("\"{out}\"") } else { out }
}

fn header_line(section: &str) -> String {
    match section.split_once('.') {
        Some((section, sub)) => format!(
            "[{section} \"{}\"]",
            sub.replace('\\', "\\\\").replace('"', "\\\"")
        ),
        None => format!("[{section}]"),
    }
}

/// What to do with the values of a key in a file.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Edit<'a> {
    /// Replace the only matching value or add one.
    Set(&'a str),
    Add(&'a str),
    ReplaceAll(&'a str),
    Unset,
    UnsetAll,
}

/// Change `key` in the text of a file. `matches` picks among its values;
/// `comment` goes behind a new one. `Err(5)`: nothing to change, `Err(-5)`:
/// too much.
pub(crate) fn edit(
    text: &str,
    file: &str,
    key: &str,
    change: Edit<'_>,
    comment: &str,
    matches: &(dyn Fn(&str) -> bool + Send + Sync),
) -> Res<Result<String, i32>> {
    let items = scan(text, &Source::File(file.into()))?;
    // As typed for what is written, folded for what is looked up.
    let (typed_section, name) = key.rsplit_once('.').unwrap_or((key, ""));
    let folded = canonical_key(key).unwrap_or(key.into());
    let (section, folded_name) = folded.rsplit_once('.').unwrap_or((&folded, ""));
    let mine: Vec<bool> = items
        .iter()
        .scan(false, |inside, item| {
            if item.is_section() {
                *inside = item.key == section;
            }
            Some(*inside)
        })
        .collect();
    let mut hits: Vec<usize> = Vec::new();
    if !matches!(change, Edit::Add(_)) {
        for (n, item) in items.iter().enumerate() {
            if let What::Value(value) = &item.what
                && mine[n]
                && item
                    .key
                    .rsplit_once('.')
                    .is_some_and(|k| k.1 == folded_name)
                && matches(value.as_deref().unwrap_or(""))
            {
                hits.push(n);
            }
        }
    }
    if hits.len() > 1 && matches!(change, Edit::Set(_) | Edit::Unset) {
        return Ok(Err(-5));
    }
    let value = match change {
        Edit::Set(v) | Edit::Add(v) | Edit::ReplaceAll(v) => Some(v),
        Edit::Unset | Edit::UnsetAll if hits.is_empty() => return Ok(Err(5)),
        Edit::Unset | Edit::UnsetAll => None,
    };
    let mut out = String::with_capacity(text.len() + 64);
    let copy = |out: &mut String, part: &str| {
        out.push_str(part);
        if !part.is_empty() && !part.ends_with('\n') {
            out.push('\n');
        }
    };
    let mut done = 0;
    if hits.is_empty() {
        // After the last item of the last section with this name.
        let last = (0..items.len())
            .rev()
            .find(|n| mine[*n] && !matches!(items[*n].what, What::Comment));
        let mut end = last.map_or(text.len(), |n| items[n].range.end);
        if text[end..].starts_with('\n') && !text[..end].ends_with('\n') {
            end += 1;
        }
        copy(&mut out, &text[..end]);
        done = end;
        if last.is_none() {
            out.push_str(&header_line(typed_section));
            out.push('\n');
        }
    }
    let mut n = 0;
    while n < hits.len() {
        let mut range = items[hits[n]].range.clone();
        n += 1;
        if value.is_none()
            && let Some((whole, more)) = emptied_section(text, &items, &mine, &hits[n - 1..])
        {
            range = whole;
            n += more;
        }
        let part = text[done..range.start].trim_end_matches([' ', '\t', '\r', '\x0b', '\x0c']);
        copy(&mut out, part);
        done = range.end;
    }
    if let Some(value) = value {
        out.push_str(&format!("\t{name} = {}{comment}\n", quote_value(value)));
    }
    out.push_str(&text[done..]);
    Ok(Ok(out))
}

/// When the value `hits[0]` goes and nothing is left of its section, not even
/// a comment: the range of all of it, and how many more of `hits` that has.
fn emptied_section(
    text: &str,
    items: &[Item],
    mine: &[bool],
    hits: &[usize],
) -> Option<(std::ops::Range<usize>, usize)> {
    let first = *hits.first()?;
    let mut start = 0;
    let mut in_section = false;
    for n in (0..first).rev() {
        match items[n].what {
            What::Comment => return None,
            What::Section if mine[n] => in_section = true,
            What::Value(_) if !in_section => return None,
            _ => {
                start = items[n].range.end;
                break;
            }
        }
    }
    let mut more = 0;
    let mut end = text.len();
    for n in first + 1..items.len() {
        match items[n].what {
            What::Comment => return None,
            What::Section if mine[n] => {}
            What::Section => {
                end = items[n].range.start;
                break;
            }
            What::Value(_) if hits.get(more + 1) == Some(&n) => more += 1,
            What::Value(_) => return None,
        }
    }
    Some((start..end, more))
}

/// Rename or remove whole sections, line by line. `None`: there is no such
/// section.
pub(crate) fn edit_section(
    text: &str,
    file: &str,
    section: &str,
    new_name: Option<&str>,
) -> Res<Option<String>> {
    const MAX_LINE: usize = 512 * 1024;
    let mut out = String::new();
    let mut found = false;
    let mut removing = false;
    for (n, line) in text.split_inclusive('\n').enumerate() {
        if line.len() >= MAX_LINE {
            return Err(GitError::error(
                255,
                format!(
                    "refusing to work with overly long line in '{file}' on line {}",
                    n + 1
                ),
            ));
        }
        let body = line.trim_start();
        let mut rest = line;
        if body.starts_with('[') {
            removing = false;
            if let Some((name, end, dotted)) = header(body.as_bytes())
                && (name == section || dotted && name.eq_ignore_ascii_case(section))
            {
                found = true;
                let Some(new) = new_name else {
                    removing = true;
                    continue;
                };
                out.push_str(&header_line(new));
                out.push('\n');
                rest = body[end..].trim_start();
                if !rest.is_empty() {
                    out.push('\t');
                }
            }
        }
        if !removing {
            out.push_str(rest);
        }
    }
    Ok(found.then_some(out))
}

/// The text with each part of a section repeated under another name.
pub(crate) fn copy_section(
    text: &str,
    file: &str,
    section: &str,
    name: &str,
) -> Res<Option<String>> {
    let items = scan(text, &Source::File(file.into()))?;
    let mut out = String::new();
    let mut done = 0;
    for (n, item) in items.iter().enumerate() {
        if !item.is_section() || item.key != section {
            continue;
        }
        let end = items[n + 1..]
            .iter()
            .find(|i| i.is_section())
            .map_or(text.len(), |i| i.range.start);
        // Comments right above the next header stay with it.
        out.push_str(&text[done..end]);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&header_line(name));
        out.push_str(&text[item.range.end..end]);
        done = end;
    }
    out.push_str(&text[done..]);
    Ok((done > 0).then_some(out))
}

impl Config {
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.key == key)
            .map(|e| e.value.as_deref().unwrap_or("true"))
    }

    pub(crate) fn all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> {
        self.entries
            .iter()
            .filter(move |e| e.key == key)
            .map(|e| e.value.as_deref().unwrap_or("true"))
    }

    pub(crate) fn bool(&self, key: &str) -> Option<bool> {
        if self.no_advice && key.starts_with("advice.") {
            return Some(false);
        }
        parse_bool(self.get(key)?)
    }

    pub(crate) fn int(&self, key: &str) -> Option<i64> {
        parse_int(self.get(key)?)
    }

    /// The middle parts of `section.<sub>.name`, in order.
    pub(crate) fn subsections(&self, section: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for entry in &self.entries {
            if let Some(rest) = entry
                .key
                .strip_prefix(section)
                .and_then(|r| r.strip_prefix('.'))
                && let Some((sub, _)) = rest.rsplit_once('.')
                && !out.iter().any(|s| s == sub)
            {
                out.push(sub.to_string());
            }
        }
        out
    }

    /// Everything that counts here: the files of the system, the user, the
    /// repository and the worktree, then the environment and `git -c`.
    pub(crate) async fn everything(
        host: &Host,
        place: Option<&Place>,
        given: &[(String, Option<String>)],
    ) -> Res<Self> {
        let mut loader = Loader {
            host,
            place,
            urls: None,
            asks_for_urls: false,
            config: Self::default(),
        };
        loader.everything(given).await?;
        if loader.asks_for_urls {
            // `includeIf.hasconfig` looks at all of the configuration first.
            let urls = loader
                .config
                .entries
                .iter()
                .filter(|e| is_remote_url(&e.key));
            loader.urls = Some(urls.filter_map(|e| e.value.clone()).collect());
            loader.config = Self::default();
            loader.everything(given).await?;
        }
        loader.config.no_advice = host.var("GIT_ADVICE").and_then(parse_bool) == Some(false);
        Ok(loader.config)
    }

    /// One file, or `None` when it is not there.
    pub(crate) async fn one_file(
        host: &Host,
        place: Option<&Place>,
        path: &Path,
        name: &str,
        scope: Scope,
        includes: bool,
    ) -> Res<Option<Self>> {
        let Some(bytes) = host.read_opt(path).await? else {
            return Ok(None);
        };
        Self::one_text(
            host,
            place,
            &bytes,
            Source::File(name.into()),
            scope,
            includes,
        )
        .await
        .map(Some)
    }

    pub(crate) async fn one_text(
        host: &Host,
        place: Option<&Place>,
        bytes: &[u8],
        from: Source,
        scope: Scope,
        includes: bool,
    ) -> Res<Self> {
        let items = scan(&String::from_utf8_lossy(bytes), &from)?;
        let mut loader = Loader {
            host,
            place,
            urls: None,
            asks_for_urls: false,
            config: Self::default(),
        };
        if includes {
            loader.take(items, from, scope, 0, false).await?;
        } else {
            for item in items {
                if let What::Value(value) = item.what {
                    loader.config.entries.push(Entry {
                        scope,
                        from: from.clone(),
                        line: item.line,
                        key: item.key,
                        value,
                    });
                }
            }
        }
        Ok(loader.config)
    }
}

/// The repository that conditional includes ask about.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    pub(crate) git_dir: PathBuf,
    pub(crate) common_dir: PathBuf,
    /// The repository's own file as messages name it.
    pub(crate) shown: String,
    pub(crate) work_tree: Option<PathBuf>,
}

struct Loader<'a> {
    host: &'a Host,
    place: Option<&'a Place>,
    /// The remotes' URLs, once they are known.
    urls: Option<Vec<String>>,
    asks_for_urls: bool,
    config: Config,
}

fn is_remote_url(key: &str) -> bool {
    key.strip_prefix("remote.")
        .is_some_and(|k| k.ends_with(".url"))
}

impl Loader<'_> {
    async fn everything(&mut self, given: &[(String, Option<String>)]) -> Res<()> {
        let host = self.host;
        if host.var("GIT_CONFIG_NOSYSTEM").and_then(parse_bool) != Some(true) {
            let path = host
                .var_set("GIT_CONFIG_SYSTEM")
                .unwrap_or("/etc/gitconfig");
            self.file(&host.resolve(path), path, Scope::System, 0, false)
                .await?;
        }
        for path in global_files(host) {
            let name = path.display().to_string();
            self.file(&path, &name, Scope::Global, 0, false).await?;
        }
        if let Some(place) = self.place {
            self.file(
                &vfs_join(&place.common_dir, "config"),
                &place.shown,
                Scope::Local,
                0,
                false,
            )
            .await?;
            if self.config.bool("extensions.worktreeconfig") == Some(true) {
                let shown = match place.git_dir == place.common_dir {
                    true => format!("{}.worktree", place.shown),
                    false => vfs_join(&place.git_dir, "config.worktree")
                        .display()
                        .to_string(),
                };
                self.file(
                    &vfs_join(&place.git_dir, "config.worktree"),
                    &shown,
                    Scope::Worktree,
                    0,
                    false,
                )
                .await?;
            }
        }
        let command = from_environment(host).and_then(|mut all| {
            for (key, value) in given {
                all.push((parameter_key(key)?, value.clone()));
            }
            Ok(all)
        });
        let command = command.map_err(|text| GitError::Exit {
            code: 128,
            message: format!("error: {text}\nfatal: unable to parse command-line config\n"),
        })?;
        let items = command
            .into_iter()
            .map(|(key, value)| Item {
                key,
                what: What::Value(value),
                line: 0,
                range: 0..0,
            })
            .collect();
        self.take(items, Source::CommandLine, Scope::Command, 0, false)
            .await
    }

    async fn file(
        &mut self,
        path: &Path,
        name: &str,
        scope: Scope,
        depth: usize,
        by_url: bool,
    ) -> Res<()> {
        let Some(bytes) = self.host.read_opt(path).await? else {
            return Ok(());
        };
        let from = Source::File(name.into());
        let items = scan(&String::from_utf8_lossy(&bytes), &from)?;
        Box::pin(self.take(items, from, scope, depth, by_url)).await
    }

    /// Keep the values, with those of an included file right behind the one
    /// that names it.
    async fn take(
        &mut self,
        items: Vec<Item>,
        from: Source,
        scope: Scope,
        depth: usize,
        by_url: bool,
    ) -> Res<()> {
        self.host.tick(items.len() as u64).await?;
        for item in items {
            let What::Value(value) = item.what else {
                continue;
            };
            if by_url && is_remote_url(&item.key) {
                bail!(
                    "remote URLs cannot be configured in file directly or indirectly included by includeIf.hasconfig:remote.*.url"
                );
            }
            let condition = item
                .key
                .strip_prefix("includeif.")
                .and_then(|k| k.strip_suffix(".path"));
            let mut by_url = by_url;
            let wanted = match condition {
                None => item.key == "include.path",
                Some(condition) => {
                    by_url |= condition.starts_with("hasconfig:");
                    self.applies(condition, &from).await?
                }
            };
            let (key, line) = (item.key, item.line);
            self.config.entries.push(Entry {
                scope,
                from: from.clone(),
                line,
                key: key.clone(),
                value: value.clone(),
            });
            if !wanted {
                continue;
            }
            let Some(target) = value else {
                return Err(missing_value(&key, &from, line));
            };
            let target = target
                .strip_prefix(":(optional)")
                .unwrap_or(&target)
                .to_string();
            let Some(target) = expand(self.host, &target) else {
                bail!("could not expand include path '{target}'");
            };
            let shown = match (&from, target.starts_with('/')) {
                (_, true) => target,
                (Source::File(name), false) => match name.rfind('/') {
                    Some(n) => format!("{}/{target}", &name[..n]),
                    None => target,
                },
                _ => {
                    return Err(GitError::Exit {
                        code: 128,
                        message: format!(
                            "error: relative config includes must come from files\n{}",
                            match from {
                                Source::CommandLine =>
                                    "fatal: unable to parse command-line config\n",
                                _ => "",
                            }
                        ),
                    });
                }
            };
            let path = self.host.resolve(&shown);
            if depth >= 10 && self.host.exists(&path).await? {
                bail!(
                    "exceeded maximum include depth (10) while including\n\t{shown}\nfrom\n\t{}\nThis might be due to circular includes.",
                    match &from {
                        Source::File(name) => name,
                        _ => "the command line",
                    }
                );
            }
            self.file(&path, &shown, scope, depth + 1, by_url).await?;
        }
        Ok(())
    }

    async fn applies(&mut self, condition: &str, from: &Source) -> Res<bool> {
        let Some((kind, pattern)) = condition.split_once(':') else {
            return Ok(false);
        };
        let whole = |p: &str| {
            if p.ends_with('/') {
                format!("{p}**")
            } else {
                p.to_string()
            }
        };
        let (kind, fold) = match kind.strip_suffix("/i") {
            Some(k) => (k, true),
            None => (kind, false),
        };
        let subject = match (kind, self.place) {
            ("gitdir", Some(place)) => Some(place.git_dir.clone()),
            ("worktree", Some(place)) => place.work_tree.clone(),
            ("onbranch", Some(place)) if !fold => {
                let head = self
                    .host
                    .read_opt(&vfs_join(&place.git_dir, "HEAD"))
                    .await?
                    .unwrap_or_default();
                let head = String::from_utf8_lossy(&head).into_owned();
                return Ok(head
                    .trim_end()
                    .strip_prefix("ref: refs/heads/")
                    .is_some_and(|b| crate::ignore::wildmatch(&whole(pattern), b, true, false)));
            }
            ("hasconfig", _) if !fold => {
                let Some(pattern) = pattern.strip_prefix("remote.*.url:") else {
                    return Ok(false);
                };
                if self.urls.is_none() {
                    // Only looks for remotes in there, which are not allowed.
                    self.asks_for_urls = true;
                    return Ok(true);
                }
                return Ok(self
                    .urls
                    .iter()
                    .flatten()
                    .any(|u| crate::ignore::wildmatch(pattern, u, true, false)));
            }
            _ => None,
        };
        let Some(subject) = subject else {
            return Ok(false);
        };
        let real = self.host.real_path(&subject).await?.display().to_string();
        let subject = subject.display().to_string();
        let pattern = expand(self.host, pattern).unwrap_or(pattern.into());
        if let Some(rest) = pattern.strip_prefix("./") {
            let Source::File(name) = from else {
                return Err(GitError::error(
                    128,
                    "relative config include conditionals must come from files",
                ));
            };
            let subject = real;
            let file = self.host.real_path(&self.host.resolve(name)).await?;
            let dir = format!("{}/", file.parent().unwrap_or(Path::new("/")).display());
            return Ok(match fold {
                true => subject
                    .get(..dir.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(&dir)),
                false => subject.starts_with(&dir),
            } && crate::ignore::wildmatch(
                &whole(rest),
                &subject[dir.len()..],
                true,
                fold,
            ));
        }
        let pattern = if pattern.starts_with('/') {
            pattern
        } else {
            format!("**/{pattern}")
        };
        let pattern = whole(&pattern);
        Ok([&real, &subject]
            .iter()
            .any(|s| crate::ignore::wildmatch(&pattern, s, true, fold)))
    }
}

/// git's complaint about a name without `=` where a value is needed.
pub(crate) fn missing_value(key: &str, from: &Source, line: usize) -> GitError {
    bad_value(&format!("missing value for '{key}'"), key, from, line)
}

/// The same with another reason.
pub(crate) fn bad_value(why: &str, key: &str, from: &Source, line: usize) -> GitError {
    let place = match from {
        Source::CommandLine => format!("unable to parse '{key}' from command-line config"),
        Source::File(name) => {
            format!("bad config variable '{key}' in file '{name}' at line {line}")
        }
        Source::Stdin => format!("bad config variable '{key}' in file '' at line {line}"),
        Source::Blob(name) => {
            format!("bad config variable '{key}' in file '{name}' at line {line}")
        }
    };
    GitError::Exit {
        code: 128,
        message: format!("error: {why}\nfatal: {place}\n"),
    }
}

/// Why `key` is not a key, with git's exit code.
pub(crate) fn key_problem(key: &str) -> (i32, String) {
    match key.rfind('.') {
        None => (1, format!("key does not contain a section: {key}")),
        Some(0) => (2, format!("key does not contain a section: {key}")),
        Some(n) if n + 1 == key.len() => (2, format!("key does not contain variable name: {key}")),
        _ if key.contains('\n') => (1, format!("invalid key (newline): {key}")),
        _ => (1, format!("invalid key: {key}")),
    }
}

fn parameter_key(key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("empty config key".into());
    }
    canonical_key(key).ok_or_else(|| key_problem(key).1)
}

type Pair = (String, Option<String>);

/// `GIT_CONFIG_COUNT` with its variables, then `GIT_CONFIG_PARAMETERS`.
fn from_environment(host: &Host) -> Result<Vec<Pair>, String> {
    let mut out = Vec::new();
    if let Some(count) = host.var("GIT_CONFIG_COUNT") {
        if !count.bytes().all(|b| b.is_ascii_digit()) {
            return Err("bogus count in GIT_CONFIG_COUNT".into());
        }
        let count = if count.is_empty() {
            0
        } else {
            count.parse().unwrap_or(u64::MAX)
        };
        if count > i32::MAX as u64 {
            return Err("too many entries in GIT_CONFIG_COUNT".into());
        }
        // Ends at the first one missing, so the environment bounds it.
        for n in 0..count {
            let key = host
                .var(&format!("GIT_CONFIG_KEY_{n}"))
                .ok_or(format!("missing config key GIT_CONFIG_KEY_{n}"))?;
            let value = host
                .var(&format!("GIT_CONFIG_VALUE_{n}"))
                .ok_or(format!("missing config value GIT_CONFIG_VALUE_{n}"))?;
            out.push((parameter_key(key)?, Some(value.to_string())));
        }
    }
    let mut rest = host.var("GIT_CONFIG_PARAMETERS").unwrap_or("");
    let bogus = || "bogus format in GIT_CONFIG_PARAMETERS".to_string();
    while !rest.is_empty() {
        let (word, after) = unquote_step(rest).ok_or_else(bogus)?;
        rest = after;
        let ends = |t: &str| t.is_empty() || t.starts_with(char::is_whitespace);
        if ends(rest) {
            // The older form, `'key=value'`.
            let (key, value) = match word.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (word.as_str(), None),
            };
            if key.trim().is_empty() {
                return Err(format!("bogus config parameter: {word}"));
            }
            out.push((parameter_key(key)?, value));
        } else {
            rest = rest.strip_prefix('=').ok_or_else(bogus)?;
            let mut value = None;
            if rest.starts_with('\'') {
                let (v, after) = unquote_step(rest).ok_or_else(bogus)?;
                (value, rest) = (Some(v), after);
            }
            if !ends(rest) {
                return Err(bogus());
            }
            out.push((parameter_key(&word)?, value));
        }
        rest = rest.trim_start();
    }
    Ok(out)
}

/// One `'word'` as `sq` writes it, and what follows.
fn unquote_step(text: &str) -> Option<(String, &str)> {
    let mut rest = text.strip_prefix('\'')?;
    let mut out = String::new();
    loop {
        let end = rest.find('\'')?;
        out.push_str(&rest[..end]);
        rest = &rest[end + 1..];
        let Some(next) = rest.strip_prefix('\\') else {
            return Some((out, rest));
        };
        // `'\''` and `'\!'`: a character outside of the quotes.
        let c = next.chars().next().filter(|c| matches!(c, '\'' | '!'))?;
        {
            let more = next[1..].strip_prefix('\'')?;
            out.push(c);
            rest = more;
        }
    }
}

/// What `git -c` hands on to the commands it starts.
pub(crate) fn to_environment(host: &Host, given: &[Pair]) -> String {
    let mut out = host.var("GIT_CONFIG_PARAMETERS").unwrap_or("").to_string();
    for (key, value) in given {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&crate::object::sq(key));
        out.push('=');
        if let Some(value) = value {
            out.push_str(&crate::object::sq(value));
        }
    }
    out
}

pub(crate) fn home(host: &Host) -> Option<PathBuf> {
    host.var_set("HOME").map(|h| host.resolve(h))
}

/// The files of `--global`, the one to write last.
pub(crate) fn global_files(host: &Host) -> Vec<PathBuf> {
    if let Some(path) = host.var("GIT_CONFIG_GLOBAL") {
        return if path.is_empty() {
            vec![]
        } else {
            vec![host.resolve(path)]
        };
    }
    let mut out = Vec::new();
    if let Some(xdg) = host.var_set("XDG_CONFIG_HOME") {
        out.push(vfs_join(&host.resolve(xdg), "git/config"));
    } else if let Some(home) = home(host) {
        out.push(vfs_join(&home, ".config/git/config"));
    }
    if let Some(home) = home(host) {
        out.push(vfs_join(&home, ".gitconfig"));
    }
    out
}

/// `None`: there is no home to put for `~`.
pub(crate) fn expand(host: &Host, path: &str) -> Option<String> {
    let rest = match path.strip_prefix('~') {
        Some("") => "",
        Some(rest) if rest.starts_with('/') => rest,
        Some(_) => return None,
        None => return Some(path.to_string()),
    };
    host.var_set("HOME")
        .map(|home| format!("{}{rest}", home.trim_end_matches('/')))
}

/// The same, with the path as it is where there is no home.
pub(crate) fn expand_home(host: &Host, path: &str) -> String {
    expand(host, path).unwrap_or(path.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(text: &str) -> Vec<(String, Option<String>)> {
        scan(text, &Source::File("f".into()))
            .unwrap()
            .into_iter()
            .filter_map(|i| match i.what {
                What::Value(v) => Some((i.key, v)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn values() {
        let text =
            "[Core]\n\tBare = false # no\n\tx\n[remote \"Or\\\"i\"]\n url = \" a \" b\\\n c;d\n";
        assert_eq!(
            get(text),
            [
                ("core.bare".into(), Some("false".into())),
                ("core.x".into(), None),
                ("remote.Or\"i.url".into(), Some(" a  b c".into())),
            ]
        );
        assert!(scan("[a\n", &Source::File("f".into())).is_err());
        assert!(scan("x = 1\n", &Source::File("f".into())).is_err());
        assert!(scan("[a]\nb = \"x\n", &Source::File("f".into())).is_err());
    }

    #[test]
    fn edits_keep_the_rest() {
        let any = |_: &str| true;
        let text = "# top\n[user]\n\tname = A\n\n[core]\n\tbare = false\n";
        let set = |text: &str, key: &str, e| edit(text, "f", key, e, "", &any).unwrap();
        let out = set(text, "user.email", Edit::Set("a@b")).unwrap();
        assert_eq!(
            out,
            "# top\n[user]\n\tname = A\n\temail = a@b\n\n[core]\n\tbare = false\n"
        );
        let out = set(&out, "user.name", Edit::Set("x # y")).unwrap();
        assert!(out.contains("\tname = \"x # y\"\n"));
        let out = set(&out, "core.bare", Edit::Unset).unwrap();
        assert!(!out.contains("core"));
        assert_eq!(set(&out, "core.bare", Edit::Unset), Err(5));
        let out = set("", "a.B c.d", Edit::Add("1")).unwrap();
        assert_eq!(out, "[a \"B c\"]\n\td = 1\n");
    }

    #[test]
    fn keys() {
        assert_eq!(canonical_key("Core.Bare").as_deref(), Some("core.bare"));
        assert_eq!(canonical_key("A.B.C.D").as_deref(), Some("a.B.C.d"));
        assert_eq!(canonical_key("nodot"), None);
        assert_eq!(canonical_key("a.1b"), None);
        assert_eq!(parse_int("2k"), Some(2048));
        assert_eq!(parse_int("x"), None);
    }
}
