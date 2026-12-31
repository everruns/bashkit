//! Commits as text: `--pretty`, `--format` and decorations.

use std::collections::HashMap;

use crate::date::Format as DateFormat;
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::object::{Commit, Ident, subject};
use crate::repo::Repo;
use crate::trailer::Rules;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    Oneline,
    Short,
    Medium,
    Full,
    Fuller,
    Reference,
    /// Whether lines that look like the start of a mail are quoted.
    Email(bool),
    Raw,
    /// The text, and whether each entry ends in a line end (`tformat`) or
    /// they are only set apart by one (`format`).
    User(String, bool),
}

impl Style {
    pub(crate) fn parse(repo: &Repo, name: &str) -> Res<Self> {
        if let Some(text) = name.strip_prefix("format:") {
            return Ok(Self::User(text.into(), false));
        }
        if let Some(text) = name.strip_prefix("tformat:") {
            return Ok(Self::User(text.into(), true));
        }
        if name.is_empty() || name.contains('%') {
            return Ok(Self::User(name.into(), true));
        }
        // The shortest name that starts so, of git's own and of `pretty.*`.
        let own = [
            "raw",
            "medium",
            "short",
            "email",
            "mboxrd",
            "fuller",
            "full",
            "oneline",
            "reference",
        ];
        let mut names: Vec<(&str, Option<&str>)> = own.iter().map(|n| (*n, None)).collect();
        for entry in &repo.config.entries {
            let Some(alias) = entry
                .key
                .strip_prefix("pretty.")
                .filter(|a| !own.contains(a))
            else {
                continue;
            };
            let Some(value) = entry.value.as_deref() else {
                return Err(crate::config::missing_value(
                    &entry.key,
                    &entry.from,
                    entry.line,
                ));
            };
            match names.iter_mut().find(|n| n.0 == alias) {
                Some(known) => known.1 = Some(value),
                None => names.push((alias, Some(value))),
            }
        }
        let mut sought = name;
        for _ in 0..names.len() {
            let lower = sought.to_ascii_lowercase();
            let mut found: Option<&(&str, Option<&str>)> = None;
            for known in names
                .iter()
                .filter(|n| n.0.to_ascii_lowercase().starts_with(&lower))
            {
                if found.is_none_or(|f| f.0.len() > known.0.len()) {
                    found = Some(known);
                }
            }
            match found {
                None => bail!("invalid --pretty format: {name}"),
                Some((own, None)) => return Ok(Self::named(own)),
                Some((_, Some(value))) => {
                    if let Some(text) = value.strip_prefix("format:") {
                        return Ok(Self::User(text.into(), false));
                    }
                    if let Some(text) = value.strip_prefix("tformat:") {
                        return Ok(Self::User(text.into(), true));
                    }
                    if value.contains('%') {
                        return Ok(Self::User((*value).into(), true));
                    }
                    sought = value;
                }
            }
        }
        bail!("invalid --pretty format: '{name}' references an alias which points to itself")
    }

    fn named(name: &str) -> Self {
        match name {
            "oneline" => Self::Oneline,
            "short" => Self::Short,
            "full" => Self::Full,
            "fuller" => Self::Fuller,
            "reference" => Self::Reference,
            "email" => Self::Email(false),
            "mboxrd" => Self::Email(true),
            "raw" => Self::Raw,
            _ => Self::Medium,
        }
    }

    /// Whether entries are set apart by a line end instead of ended by one.
    pub(crate) fn separates(&self) -> bool {
        !matches!(self, Self::Oneline | Self::Reference | Self::User(_, true))
    }
}

/// What a walk over a reflog adds to an entry.
#[derive(Clone, Debug, Default)]
pub(crate) struct LogRef {
    pub(crate) name: String,
    pub(crate) n: usize,
    pub(crate) message: String,
    pub(crate) who: Ident,
    pub(crate) dated: bool,
}

pub(crate) struct Printer<'a> {
    pub(crate) repo: &'a Repo,
    pub(crate) style: Style,
    pub(crate) date: DateFormat,
    pub(crate) abbrev: usize,
    pub(crate) abbrev_commit: bool,
    pub(crate) decorate: Option<Decorations>,
    pub(crate) color: bool,
    pub(crate) show_parents: bool,
    pub(crate) show_children: Option<HashMap<Oid, Vec<Oid>>>,
    pub(crate) mailmap: Mailmap,
    pub(crate) use_mailmap: bool,
    /// Reference and tree of each set of notes to show.
    pub(crate) notes: Vec<(String, Oid)>,
    pub(crate) expand_tabs: usize,
    pub(crate) trailers: Rules,
    pub(crate) paint: Paint,
    /// Width of the picture to the left, for `%<|(N)`.
    pub(crate) graph_width: usize,
    /// `rev-list` knows fewer placeholders.
    pub(crate) plumbing: bool,
    /// What `%S` shows.
    pub(crate) source: Option<std::sync::Arc<str>>,
    /// `--source`
    pub(crate) show_source: bool,
}

/// Escape sequences of what is shown in color.
pub(crate) struct Paint {
    commit: String,
    head: String,
    branch: String,
    remote: String,
    tag: String,
    stash: String,
    plain: String,
    selected: String,
    matched: String,
    /// What `--author`, `--committer` and `--grep` looked for.
    pub(crate) sought: [Vec<regex::Regex>; 3],
}

impl Paint {
    pub(crate) fn load(repo: &Repo) -> Res<Self> {
        let slot = |key: &str, default: &str| -> Res<String> {
            let Some(entry) = repo.config.entries.iter().rev().find(|e| e.key == key) else {
                return Ok(default.to_string());
            };
            let Some(value) = &entry.value else {
                return Err(crate::config::missing_value(key, &entry.from, entry.line));
            };
            match color_code(value) {
                Some(code) => Ok(code),
                None => Err(GitError::Exit {
                    code: 128,
                    message: format!(
                        "error: invalid color value: {value}\nfatal: {}\n",
                        match &entry.from {
                            crate::config::Source::CommandLine =>
                                format!("unable to parse '{key}' from command-line config"),
                            crate::config::Source::File(file) => format!(
                                "bad config variable '{key}' in file '{file}' at line {}",
                                entry.line
                            ),
                            from =>
                                format!("bad config variable '{key}' {from} at line {}", entry.line),
                        }
                    ),
                }),
            }
        };
        let commit = slot("diff.color.commit", "\x1b[33m")?;
        let matched = slot("color.grep.match", "\x1b[1;31m")?;
        Ok(Self {
            commit: slot("color.diff.commit", &commit)?,
            head: slot("color.decorate.head", "\x1b[1;36m")?,
            branch: slot("color.decorate.branch", "\x1b[1;32m")?,
            remote: slot("color.decorate.remotebranch", "\x1b[1;31m")?,
            tag: slot("color.decorate.tag", "\x1b[1;33m")?,
            stash: slot("color.decorate.stash", "\x1b[1;35m")?,
            plain: "\x1b[m".into(),
            selected: slot("color.grep.selected", "")?,
            matched: slot("color.grep.matchselected", &matched)?,
            sought: Default::default(),
        })
    }

    /// Mark what a pattern found.
    fn mark(&self, line: &str, patterns: &[regex::Regex], on: bool) -> String {
        let first = |at: usize| {
            patterns
                .iter()
                .filter_map(|r| r.find_at(line, at))
                .min_by_key(|m| (m.start(), usize::MAX - m.end()))
        };
        if !on || patterns.is_empty() {
            return line.to_string();
        }
        let part = |out: &mut String, color: &str, text: &str| {
            out.push_str(color);
            out.push_str(text);
            if !color.is_empty() {
                out.push_str("\x1b[m");
            }
        };
        let mut out = String::new();
        let mut at = 0;
        while let Some(m) = first(at).filter(|m| !m.is_empty()) {
            part(&mut out, &self.selected, &line[at..m.start()]);
            part(&mut out, &self.matched, m.as_str());
            at = m.end();
        }
        match at {
            0 => out.push_str(line),
            _ => part(&mut out, &self.selected, &line[at..]),
        }
        out
    }
}

/// The texts between the names of `%(decorate)`.
struct Between {
    prefix: String,
    suffix: String,
    separator: String,
    pointer: String,
    tag: String,
}

impl Default for Between {
    fn default() -> Self {
        Self {
            prefix: " (".into(),
            suffix: ")".into(),
            separator: ", ".into(),
            pointer: " -> ".into(),
            tag: "tag: ".into(),
        }
    }
}

/// Which references are shown next to commits.
#[derive(Debug, Default)]
pub(crate) struct Chosen {
    only: Vec<String>,
    not: Vec<String>,
    /// `log.excludeDecoration`: `only` wins over these.
    config: Vec<String>,
}

impl Chosen {
    pub(crate) fn new(repo: &Repo, given: &crate::args::Parsed) -> Self {
        // `refs/` may be left out, as in `heads/*`.
        let full = |p: &str| match p == "HEAD" || p.starts_with("refs/") {
            true => p.to_string(),
            false => format!("refs/{p}"),
        };
        let mut out = Self::default();
        let mut usual = true;
        for (name, value) in &given.given {
            let value = value.as_deref().unwrap_or("");
            match name.as_str() {
                "decorate-refs" => out.only.push(full(value)),
                "decorate-refs-exclude" => out.not.push(full(value)),
                "clear-decorations" => {
                    out = Self::default();
                    usual = false;
                }
                _ => {}
            }
        }
        out.config = repo.config.all("log.excludedecoration").map(full).collect();
        usual &= repo.config.get("log.initialdecorationset") != Some("all");
        if usual && out.only.is_empty() && out.not.is_empty() && out.config.is_empty() {
            out.only = [
                "HEAD",
                "refs/heads/",
                "refs/remotes/",
                "refs/stash",
                "refs/tags/",
            ]
            .map(str::to_string)
            .to_vec();
        }
        out
    }

    fn has(&self, name: &str) -> bool {
        let hit = |patterns: &[String]| {
            patterns.iter().any(|p| match crate::ignore::has_glob(p) {
                true => crate::ignore::wildmatch(p, name, false, false),
                false => name
                    .strip_prefix(p.trim_end_matches('/'))
                    .is_some_and(|r| r.is_empty() || r.starts_with('/')),
            })
        };
        !hit(&self.not)
            && if self.only.is_empty() {
                !hit(&self.config)
            } else {
                hit(&self.only)
            }
    }
}

/// The names shown next to a commit.
#[derive(Default)]
pub(crate) struct Decorations {
    pub(crate) by_oid: HashMap<Oid, Vec<(char, String)>>,
    branch: Option<String>,
    full: bool,
}

impl Decorations {
    pub(crate) async fn load(repo: &Repo, full: bool, chosen: &Chosen) -> Res<Self> {
        let mut by_oid: HashMap<Oid, Vec<(char, String)>> = HashMap::new();
        let packed = repo.packed_refs().await?;
        if let Some(head) = repo.head().await?
            && chosen.has("HEAD")
        {
            by_oid.insert(head, vec![('H', "HEAD".into())]);
        }
        // The last one comes first, as git lists them.
        for (name, oid) in repo.list_refs("refs/").await?.into_iter().rev() {
            if !chosen.has(&name) {
                continue;
            }
            let (kind, target) = if name.starts_with("refs/tags/") {
                let peeled = match packed.get(&name) {
                    Some((o, Some(peeled))) if *o == oid => *peeled,
                    _ => repo.peel(oid).await.unwrap_or(oid),
                };
                ('t', peeled)
            } else if name.starts_with("refs/heads/") {
                ('h', oid)
            } else if name.starts_with("refs/remotes/") {
                ('r', oid)
            } else if name == "refs/stash" {
                ('s', oid)
            } else {
                (' ', oid)
            };
            by_oid.entry(target).or_default().push((kind, name));
        }
        Ok(Self {
            by_oid,
            branch: repo.head_ref().await?,
            full,
        })
    }

    /// `HEAD -> main, tag: v1`
    pub(crate) fn plain(&self, oid: &Oid) -> String {
        let (names, on_branch) = self.names(oid);
        let mut out = String::new();
        for (n, (kind, name)) in names.iter().enumerate() {
            out.push_str(match n {
                0 => "",
                1 if on_branch => " -> ",
                _ => ", ",
            });
            if *kind == 't' {
                out.push_str("tag: ");
            }
            out.push_str(name);
        }
        out
    }

    /// Kind and name of each reference at a commit. `true`: `HEAD` is on the
    /// second one.
    fn names(&self, oid: &Oid) -> (Vec<(char, String)>, bool) {
        let mut out = Vec::new();
        let empty = Vec::new();
        let names = self.by_oid.get(oid).unwrap_or(&empty);
        let show = |name: &str| {
            if self.full {
                name.to_string()
            } else {
                crate::refs::pretty(name).to_string()
            }
        };
        let at_head = names.first().is_some_and(|n| n.0 == 'H');
        let current = self
            .branch
            .as_ref()
            .filter(|b| at_head && names.iter().any(|(_, n)| n == *b));
        for (kind, name) in names.iter().filter(|(_, n)| Some(n) != current) {
            out.push((*kind, show(name)));
            if *kind == 'H'
                && let Some(branch) = current
            {
                out.push(('h', show(branch)));
            }
        }
        (out, current.is_some())
    }
}

/// Whether a format has one of these placeholders, given without the `%`.
pub(crate) fn asks_for(text: &str, names: &[&str]) -> bool {
    text.match_indices('%').any(|(at, _)| {
        let rest = text[at + 1..].trim_start_matches(['+', '-', ' ']);
        // An escaped `%%` is not looked at closely: asking for too much does no harm.
        names.iter().any(|n| rest.starts_with(n))
    })
}

/// The note on an object. Large sets of notes spread over directories.
pub(crate) async fn note_in(repo: &Repo, tree: Oid, oid: &Oid) -> Res<Option<String>> {
    let hex = oid.hex();
    for cuts in [&[][..], &[2], &[2, 4], &[2, 4, 6]] {
        let mut path = String::new();
        let mut at = 0;
        for cut in cuts {
            path.push_str(&hex[at..*cut]);
            path.push('/');
            at = *cut;
        }
        path.push_str(&hex[at..]);
        if let Some((_, blob)) = repo.lookup(tree, &path).await? {
            return Ok(Some(
                String::from_utf8_lossy(&repo.odb.blob(&blob).await?.data).into_owned(),
            ));
        }
    }
    Ok(None)
}

/// `.mailmap`: other names and addresses of the same people.
#[derive(Default)]
pub(crate) struct Mailmap(Vec<MailRule>);

struct MailRule {
    name: Option<String>,
    email: Option<String>,
    old_name: Option<String>,
    old_email: String,
}

impl Mailmap {
    pub(crate) async fn load(repo: &Repo) -> Res<Self> {
        let mut out = Self::default();
        if let Some(top) = &repo.work_tree {
            let path = bashkit::vfs_join(top, ".mailmap");
            if repo
                .host
                .lstat(&path)
                .await?
                .is_some_and(|m| m.file_type.is_file())
                && let Some(text) = repo.host.read_opt(&path).await?
            {
                out.add(&String::from_utf8_lossy(&text));
            }
        }
        let blob = repo
            .config
            .get("mailmap.blob")
            .or(repo.work_tree.is_none().then_some("HEAD:.mailmap"));
        if let Some(name) = blob
            && let Some(oid) = repo.try_rev(name).await?
        {
            let object = repo.odb.read(&oid).await?;
            match object.kind {
                crate::object::Kind::Blob => out.add(&String::from_utf8_lossy(&object.data)),
                _ => {
                    repo.host
                        .err(format!("error: mailmap is not a blob: {name}\n"))
                        .await?
                }
            }
        }
        if let Some(path) = repo.config.get("mailmap.file")
            && let Some(text) = repo
                .host
                .read_opt(
                    &repo
                        .host
                        .resolve(&crate::config::expand_home(&repo.host, path)),
                )
                .await?
        {
            out.add(&String::from_utf8_lossy(&text));
        }
        Ok(out)
    }

    fn add(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut people = Vec::new();
            let mut rest = line;
            while let (Some(open), Some(close)) = (rest.find('<'), rest.find('>')) {
                if close < open {
                    break;
                }
                people.push((
                    rest[..open].trim().to_string(),
                    rest[open + 1..close].trim().to_string(),
                ));
                rest = &rest[close + 1..];
            }
            let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
            match &people[..] {
                [(name, email)] => self.0.push(MailRule {
                    name: some(name),
                    email: None,
                    old_name: None,
                    old_email: email.clone(),
                }),
                [(name, email), (old_name, old_email)] => self.0.push(MailRule {
                    name: some(name),
                    email: some(email),
                    old_name: some(old_name),
                    old_email: old_email.clone(),
                }),
                _ => {}
            }
        }
    }

    pub(crate) fn map(&self, who: &Ident) -> Ident {
        let mut out = who.clone();
        let hit = |r: &&MailRule| r.old_email.eq_ignore_ascii_case(&who.email);
        let by_name = self.0.iter().rev().filter(hit).find(|r| {
            r.old_name
                .as_ref()
                .is_some_and(|n| n.eq_ignore_ascii_case(&who.name))
        });
        if let Some(rule) = by_name.or_else(|| {
            self.0
                .iter()
                .rev()
                .filter(hit)
                .find(|r| r.old_name.is_none())
        }) {
            if let Some(name) = &rule.name {
                out.name = name.clone();
            }
            if let Some(email) = &rule.email {
                out.email = email.clone();
            }
        }
        out
    }
}

const CODES: [(&str, &str); 9] = [
    ("reset", "0"),
    ("black", "30"),
    ("red", "31"),
    ("green", "32"),
    ("yellow", "33"),
    ("blue", "34"),
    ("magenta", "35"),
    ("cyan", "36"),
    ("white", "37"),
];

/// `bold red blue`: the escape sequence. Also takes `#rrggbb`, `#rgb`,
/// numbers up to 255 and `no-bold`.
pub(crate) fn color_code(spec: &str) -> Option<String> {
    const ATTRS: [(&str, u32, u32); 7] = [
        ("bold", 1, 22),
        ("dim", 2, 22),
        ("italic", 3, 23),
        ("ul", 4, 24),
        ("blink", 5, 25),
        ("reverse", 7, 27),
        ("strike", 9, 29),
    ];
    let mut words = spec.split_ascii_whitespace().peekable();
    if words.peek().is_none() {
        return Some(String::new());
    }
    let mut codes: Vec<String> = Vec::new();
    let mut attrs = std::collections::BTreeSet::new();
    let mut colors: Vec<Option<String>> = Vec::new();
    for word in words {
        if word.eq_ignore_ascii_case("reset") {
            if codes.is_empty() {
                codes.push(String::new());
            }
            continue;
        }
        if colors.len() < 2
            && let Some(color) = one_color(word, if colors.is_empty() { 0 } else { 10 })
        {
            colors.push(color);
            continue;
        }
        let (name, not) = match word.strip_prefix("no") {
            Some(n) => (n.strip_prefix('-').unwrap_or(n), true),
            None => (word, false),
        };
        let attr = ATTRS.iter().find(|a| a.0 == name)?;
        attrs.insert(if not { attr.2 } else { attr.1 });
    }
    codes.extend(attrs.iter().map(u32::to_string));
    codes.extend(colors.into_iter().flatten());
    if codes.is_empty() {
        return Some(String::new());
    }
    Some(format!("\x1b[{}m", codes.join(";")))
}

/// The code of a color, `Some(None)` for `normal`. `add`: 10 for a background.
fn one_color(word: &str, add: u32) -> Option<Option<String>> {
    let lower = word.to_ascii_lowercase();
    if lower == "normal" || lower == "-1" {
        return Some(None);
    }
    if let Some(hex) = lower.strip_prefix('#')
        && (hex.len() == 6 || hex.len() == 3)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let wide = hex.len() / 3;
        let part = |n: usize| {
            let v = u32::from_str_radix(&hex[n * wide..(n + 1) * wide], 16).unwrap_or(0);
            if wide == 1 { v * 17 } else { v }
        };
        return Some(Some(format!(
            "{};2;{};{};{}",
            38 + add,
            part(0),
            part(1),
            part(2)
        )));
    }
    let named = |name: &str| {
        CODES[1..]
            .iter()
            .find(|(n, _)| *n == name)?
            .1
            .parse::<u32>()
            .ok()
    };
    let code = match lower.strip_prefix("bright") {
        Some(name) => named(name).map(|c| c + 60),
        None if lower == "default" => Some(39),
        None => named(&lower),
    };
    if let Some(code) = code {
        return Some(Some((code + add).to_string()));
    }
    match lower.parse::<u32>().ok()? {
        n @ 0..8 => Some(Some((n + 30 + add).to_string())),
        n @ 8..16 => Some(Some((n - 8 + 90 + add).to_string())),
        n @ 16..256 => Some(Some(format!("{};5;{n}", 38 + add))),
        _ => None,
    }
}

/// Width on a terminal; East Asian wide characters and emoji take two cells.
pub(crate) fn width(text: &str) -> usize {
    let mut total = 0;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        total += match c as u32 {
            0..=0x1f | 0x7f..=0x9f => 0,
            0x300..=0x36f | 0x200b..=0x200f | 0xfe00..=0xfe0f => 0,
            0x1100..=0x115f
            | 0x2e80..=0x303e
            | 0x3041..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe6f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f300..=0x1f64f
            | 0x1f900..=0x1f9ff
            | 0x20000..=0x3fffd => 2,
            _ => 1,
        };
    }
    total
}

#[derive(Clone, Copy, PartialEq)]
enum Pad {
    Left,
    Right,
    RightSteal,
    Both,
}

#[derive(Clone, Copy, PartialEq)]
enum Trunc {
    No,
    Left,
    Middle,
    Right,
}

impl Printer<'_> {
    pub(crate) async fn hex(&self, oid: &Oid) -> Res<String> {
        if self.abbrev_commit {
            self.repo.odb.abbrev(oid, self.abbrev).await
        } else {
            Ok(oid.hex())
        }
    }

    fn paint(&self, code: &str, text: &str, on: bool) -> String {
        if on {
            format!("{code}{text}\x1b[m")
        } else {
            text.into()
        }
    }

    fn person(&self, who: &Ident) -> Ident {
        if self.use_mailmap {
            self.mailmap.map(who)
        } else {
            who.clone()
        }
    }

    /// ` (HEAD -> main, tag: v1)`
    pub(crate) fn decoration(&self, oid: &Oid) -> String {
        self.names(oid, &Between::default(), self.color)
    }

    fn names(&self, oid: &Oid, between: &Between, color: bool) -> String {
        let (names, at_head) = self
            .decorate
            .as_ref()
            .map(|d| d.names(oid))
            .unwrap_or_default();
        let mut out = String::new();
        if names.is_empty() {
            return out;
        }
        let paint = &self.paint;
        let code = |kind: char| match kind {
            'H' => &paint.head,
            'h' => &paint.branch,
            'r' => &paint.remote,
            't' => &paint.tag,
            's' => &paint.stash,
            _ => &paint.plain,
        };
        let mut lead = &between.prefix;
        for (n, (kind, name)) in names.iter().enumerate() {
            if n == 1 && at_head {
                out.push_str(&self.paint(&paint.commit, &between.pointer, color));
            } else if !lead.is_empty() {
                out.push_str(&self.paint(&paint.commit, lead, color));
            }
            if *kind == 't' && !between.tag.is_empty() {
                out.push_str(&self.paint(&paint.tag, &between.tag, color));
            }
            out.push_str(&self.paint(code(*kind), name, color));
            lead = &between.separator;
        }
        if !between.suffix.is_empty() {
            out.push_str(&self.paint(&paint.commit, &between.suffix, color));
        }
        out
    }

    /// The text of a commit, without the line end that follows it.
    pub(crate) async fn show(
        &self,
        oid: &Oid,
        commit: &Commit,
        mark: &str,
        log: Option<&LogRef>,
    ) -> Res<String> {
        if let Style::User(text, _) = &self.style {
            return self.expand(text, oid, commit, mark, log).await;
        }
        let mut id = format!("{mark}{}", self.hex(oid).await?);
        if self.show_parents {
            for parent in &commit.parents {
                id.push(' ');
                id.push_str(&self.hex(parent).await?);
            }
        }
        if let Some(children) = &self.show_children {
            for child in children.get(oid).into_iter().flatten() {
                id.push(' ');
                id.push_str(&self.hex(child).await?);
            }
        }
        let reflog = log.map(|l| self.selector(l, true));
        let mut names = self.decoration(oid);
        if let Some(source) = self.source.as_ref().filter(|_| self.show_source) {
            names.insert_str(0, &format!("\t{source}"));
        }
        if self.style == Style::Oneline {
            let what = match (log, &reflog) {
                (Some(log), Some(selector)) => format!("{selector}: {}", log.message),
                _ => subject(&commit.message),
            };
            return Ok(format!(
                "{}{names} {what}",
                self.paint(&self.paint.commit, &id, self.color)
            ));
        }
        if self.style == Style::Reference {
            let who = &commit.author;
            return Ok(format!(
                "{} ({}, {})",
                self.paint(
                    &self.paint.commit,
                    &self.repo.odb.abbrev(oid, self.abbrev).await?,
                    self.color
                ),
                subject(&commit.message),
                self.date.show(self.repo, who.time, who.zone)
            ));
        }
        let author = self.person(&commit.author);
        let committer = self.person(&commit.committer);
        let date = |who: &Ident| self.date.show(self.repo, who.time, who.zone);
        if let Style::Email(mboxrd) = self.style {
            let envelope = crate::cmd::format::Envelope {
                tag: "PATCH".into(),
                mboxrd,
                ..Default::default()
            };
            return Ok(envelope.write(self.repo, oid, commit));
        }
        let mut out = format!(
            "{}{names}\n",
            self.paint(&self.paint.commit, &format!("commit {id}"), self.color)
        );
        if let (Some(log), Some(selector)) = (log, &reflog) {
            out.push_str(&format!(
                "Reflog: {selector} ({})\nReflog message: {}\n",
                log.who.person(),
                log.message
            ));
        }
        if self.style == Style::Raw {
            out.push_str(&format!("tree {}\n", commit.tree));
            for parent in &commit.parents {
                out.push_str(&format!("parent {parent}\n"));
            }
            out.push_str(&format!(
                "author {}\ncommitter {}\n",
                commit.author, commit.committer
            ));
            for (key, value) in &commit.extra {
                out.push_str(&format!("{key} {}\n", value.replace('\n', "\n ")));
            }
        } else {
            if commit.parents.len() > 1 {
                out.push_str("Merge:");
                for parent in &commit.parents {
                    out.push(' ');
                    out.push_str(&self.repo.odb.abbrev(parent, self.abbrev).await?);
                }
                out.push('\n');
            }
            let author_shown = self
                .paint
                .mark(&author.person(), &self.paint.sought[0], self.color);
            let committer_shown =
                self.paint
                    .mark(&committer.person(), &self.paint.sought[1], self.color);
            match self.style {
                Style::Fuller => out.push_str(&format!(
                    "Author:     {}\nAuthorDate: {}\nCommit:     {}\nCommitDate: {}\n",
                    author_shown,
                    date(&author),
                    committer_shown,
                    date(&committer)
                )),
                Style::Full => out.push_str(&format!(
                    "Author: {}\nCommit: {}\n",
                    author_shown, committer_shown
                )),
                Style::Short => out.push_str(&format!("Author: {}\n", author_shown)),
                _ => out.push_str(&format!(
                    "Author: {}\nDate:   {}\n",
                    author_shown,
                    date(&author)
                )),
            }
        }
        out.push('\n');
        let body = out.len();
        let mut first = true;
        for line in commit.message.split_inclusive('\n') {
            let line = line.trim_end_matches(|c: char| c.is_ascii_whitespace());
            if line.is_empty() {
                if first {
                    continue;
                }
                if self.style == Style::Short {
                    break;
                }
            }
            first = false;
            let line = expand_tabs(
                line,
                if self.style == Style::Raw {
                    0
                } else {
                    self.expand_tabs
                },
            );
            out.push_str(&format!(
                "    {}\n",
                self.paint.mark(&line, &self.paint.sought[2], self.color)
            ));
        }
        let end = out
            .trim_end_matches(|c: char| c.is_ascii_whitespace())
            .len();
        out.truncate(end.max(body.saturating_sub(1)));
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if out.len() < body {
            out.push('\n');
        }
        for (name, tree) in &self.notes {
            let Some(text) = note_in(self.repo, *tree, oid).await? else {
                continue;
            };
            let title = match name.as_str() {
                "refs/notes/commits" => "Notes:".to_string(),
                name => format!(
                    "Notes ({}):",
                    name.strip_prefix("refs/notes/").unwrap_or(name)
                ),
            };
            out.push_str(&format!("\n{title}\n"));
            out.push_str(&crate::cmd::notes_text(&text));
        }
        Ok(out)
    }

    async fn note(&self, oid: &Oid) -> Res<String> {
        let mut out = String::new();
        for (_, tree) in &self.notes {
            out.push_str(&note_in(self.repo, *tree, oid).await?.unwrap_or_default());
        }
        Ok(out)
    }

    fn selector(&self, log: &LogRef, full: bool) -> String {
        let name = if full {
            &log.name
        } else {
            crate::refs::short(&log.name)
        };
        if log.dated {
            format!(
                "{name}@{{{}}}",
                self.date.show(self.repo, log.who.time, log.who.zone)
            )
        } else {
            format!("{name}@{{{}}}", log.n)
        }
    }

    pub(crate) async fn expand(
        &self,
        format: &str,
        oid: &Oid,
        commit: &Commit,
        mark: &str,
        log: Option<&LogRef>,
    ) -> Res<String> {
        let mut out = String::new();
        let mut rest = format;
        let mut pad: PadSpec = None;
        // Where the text began that `%w` wraps, and how.
        let mut wrap = (0, [0; 3]);
        let mut auto = false;
        while let Some(at) = rest.find('%') {
            out.push_str(&rest[..at]);
            rest = &rest[at + 1..];
            if let Some(next) = rest.strip_prefix('%') {
                out.push('%');
                rest = next;
                continue;
            }
            // A sign before the placeholder changes what is around it.
            let sign = rest.chars().next().filter(|c| matches!(c, '+' | '-' | ' '));
            let body = if sign.is_some() { &rest[1..] } else { rest };
            if pad.is_none() {
                let columns = || {
                    self.repo
                        .host
                        .var("COLUMNS")
                        .and_then(|c| c.parse().ok())
                        .unwrap_or(80)
                };
                if let Some((next, used)) = parse_pad(body, columns) {
                    pad = Some(next);
                    rest = &body[used..];
                    continue;
                }
            }
            if sign.is_none()
                && let Some((next, used)) = parse_wrap(body)
            {
                if next != wrap.1 {
                    wrap_from(&mut out, wrap);
                    wrap = (out.len(), next);
                }
                rest = &body[used..];
                continue;
            }
            let start = out.len();
            let used = match pad.take() {
                None => {
                    let (text, used) = self
                        .placeholder(body, oid, commit, mark, log, &mut auto, out.is_empty())
                        .await?;
                    out.push_str(&text);
                    used
                }
                Some(mut spec) => {
                    if spec.column {
                        let line = out.rsplit('\n').next().unwrap_or("");
                        spec.width -= (width(line) + self.graph_width) as isize;
                    }
                    let mut text = String::new();
                    let mut used = 0;
                    // Colors before the text do not count.
                    loop {
                        let one = self
                            .placeholder(
                                &body[used..],
                                oid,
                                commit,
                                mark,
                                log,
                                &mut auto,
                                text.is_empty(),
                            )
                            .await?;
                        let color = body[used..].starts_with('C');
                        text.push_str(&one.0);
                        used += one.1;
                        if !color || !body[used..].starts_with('%') {
                            break;
                        }
                        used += 1;
                    }
                    add_padded(&mut out, text, spec);
                    used
                }
            };
            if used == 0 {
                out.push('%');
                continue;
            }
            rest = &body[used..];
            let empty = out.len() == start;
            match sign {
                Some('+') if !empty => out.insert(start.min(out.len()), '\n'),
                Some(' ') if !empty => out.insert(start.min(out.len()), ' '),
                Some('-') if empty => out.truncate(out.trim_end_matches('\n').len()),
                _ => {}
            }
        }
        out.push_str(rest);
        wrap_from(&mut out, wrap);
        Ok(out)
    }

    /// The text of a placeholder and how much of the format it took: 0 when
    /// it is none.
    #[allow(clippy::too_many_arguments)]
    async fn placeholder(
        &self,
        text: &str,
        oid: &Oid,
        commit: &Commit,
        mark: &str,
        log: Option<&LogRef>,
        auto: &mut bool,
        first: bool,
    ) -> Res<(String, usize)> {
        let odb = &self.repo.odb;
        let none = Ok((String::new(), 0));
        let mut chars = text.chars();
        let (Some(c), next) = (chars.next(), chars.next()) else {
            return none;
        };
        let next = next.filter(char::is_ascii);
        let colored = |s: String| self.paint(&self.paint.commit, &s, *auto);
        let one = match c {
            'n' => "\n".into(),
            'H' => colored(oid.hex()),
            'h' => colored(odb.abbrev(oid, self.abbrev).await?),
            'T' => commit.tree.hex(),
            't' => odb.abbrev(&commit.tree, self.abbrev).await?,
            'P' => commit
                .parents
                .iter()
                .map(Oid::hex)
                .collect::<Vec<_>>()
                .join(" "),
            'p' => {
                let mut all = Vec::new();
                for parent in &commit.parents {
                    all.push(odb.abbrev(parent, self.abbrev).await?);
                }
                all.join(" ")
            }
            's' => commit.subject(),
            'f' => file_name(
                commit
                    .message
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or(""),
            ),
            'b' => commit.body().to_string(),
            'B' => commit.message.clone(),
            'e' => commit
                .extra
                .iter()
                .find(|e| e.0 == "encoding")
                .map_or("", |e| &e.1)
                .into(),
            'N' if !self.plumbing => self.note(oid).await?,
            'S' => match &self.source {
                Some(source) if !self.plumbing => source.to_string(),
                _ => return none,
            },
            'm' => if mark.is_empty() { ">" } else { mark }.into(),
            'd' => self.names(oid, &Between::default(), *auto),
            'D' => self.names(
                oid,
                &Between {
                    prefix: String::new(),
                    suffix: String::new(),
                    ..Default::default()
                },
                *auto,
            ),
            'x' => {
                let byte = text.get(1..3).and_then(|h| u8::from_str_radix(h, 16).ok());
                return Ok(
                    byte.map_or_else(|| (String::new(), 0), |b| (crate::object::text(&[b]), 3))
                );
            }
            'a' | 'c' => {
                let who = if c == 'a' {
                    &commit.author
                } else {
                    &commit.committer
                };
                let part = next.and_then(|n| self.ident_part(who, n as u8));
                return Ok(part.map_or_else(|| (String::new(), 0), |s| (s, 2)));
            }
            'g' => {
                let part = next.map_or(0, |n| n as u8);
                if !b"dDsnNeE".contains(&part) {
                    return none;
                }
                let Some(log) = log else {
                    return Ok((String::new(), 2));
                };
                let s = match part {
                    b'd' => self.selector(log, false),
                    b'D' => self.selector(
                        &LogRef {
                            name: self
                                .repo
                                .full_ref(&log.name)
                                .await?
                                .unwrap_or(log.name.clone()),
                            ..log.clone()
                        },
                        true,
                    ),
                    b's' => log.message.clone(),
                    c => self.ident_part(&log.who, c).unwrap_or_default(),
                };
                return Ok((s, 2));
            }
            'G' => {
                let signed = commit.extra.iter().any(|e| e.0 == "gpgsig");
                // Signatures are not checked here: `E` is git's letter for that.
                return Ok(match next {
                    Some('?') => (if signed { "E" } else { "N" }.into(), 2),
                    Some('G' | 'S' | 'K' | 'F' | 'P') => (String::new(), 2),
                    Some('T') => ("undefined".into(), 2),
                    _ => (String::new(), 0),
                });
            }
            'C' => {
                if text.starts_with("C(auto)") {
                    *auto = self.color;
                    return Ok((
                        if self.color && !first {
                            "\x1b[m".into()
                        } else {
                            String::new()
                        },
                        7,
                    ));
                }
                let (code, used) = if let Some(spec) = text.strip_prefix("C(") {
                    let Some(end) = spec.find(')') else {
                        return none;
                    };
                    let (on, name) = match (
                        spec[..end].strip_prefix("always,"),
                        spec[..end].strip_prefix("auto,"),
                    ) {
                        (Some(name), _) => (true, name),
                        (_, Some(name)) => (self.color, name),
                        _ => (self.color, &spec[..end]),
                    };
                    if !on {
                        (String::new(), end + 3)
                    } else {
                        let Some(code) = color_code(name) else {
                            return Err(GitError::Exit {
                                code: 128,
                                message: format!(
                                    "error: invalid color value: {name}\nfatal: unable to parse --pretty format\n"
                                ),
                            });
                        };
                        (code, end + 3)
                    }
                } else {
                    let Some(name) = ["red", "green", "blue", "reset"]
                        .iter()
                        .find(|n| text[1..].starts_with(*n))
                    else {
                        return none;
                    };
                    (
                        color_code(name).filter(|_| self.color).unwrap_or_default(),
                        1 + name.len(),
                    )
                };
                *auto = false;
                return Ok((code, used));
            }
            '(' => return self.long_placeholder(text, oid, commit, *auto).await,
            _ => return none,
        };
        Ok((one, 1))
    }

    /// `%(trailers:...)` and others in parentheses.
    async fn long_placeholder(
        &self,
        text: &str,
        oid: &Oid,
        commit: &Commit,
        auto: bool,
    ) -> Res<(String, usize)> {
        let none = Ok((String::new(), 0));
        let Some(end) = text.find(')') else {
            return none;
        };
        let (name, options) = text[1..end].split_once(':').unwrap_or((&text[1..end], ""));
        let mut options =
            options
                .split(',')
                .filter(|o| !o.is_empty())
                .map(|o| match o.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (o, None),
                });
        let shown = match name {
            "trailers" => {
                let all = text[1..end].split_once(':').map_or("", |s| s.1);
                match self
                    .trailers
                    .placeholder(commit.message.trim_start_matches('\n'), all)
                {
                    Ok(shown) => shown,
                    Err(_) => return none,
                }
            }
            "decorate" => {
                let mut between = Between::default();
                for (name, value) in options {
                    let slot = match name {
                        "prefix" => &mut between.prefix,
                        "suffix" => &mut between.suffix,
                        "separator" => &mut between.separator,
                        "pointer" => &mut between.pointer,
                        "tag" => &mut between.tag,
                        _ => return none,
                    };
                    *slot = crate::trailer::literal(value.unwrap_or(""));
                }
                self.names(oid, &between, auto)
            }
            "describe" => {
                let mut how = crate::cmd::describe::Options::default();
                let known = options.all(|(name, value)| {
                    match (name, value) {
                        ("tags", v) => match v.map_or(Some(true), crate::config::parse_bool) {
                            Some(on) => how.level = u8::from(on),
                            None => return false,
                        },
                        ("abbrev", Some(v)) => match v.parse() {
                            Ok(n) => how.abbrev = Some(n),
                            Err(_) => return false,
                        },
                        ("exclude", Some(v)) if !v.is_empty() => how.not.push(v.into()),
                        ("match", Some(v)) if !v.is_empty() => how.only.push(v.into()),
                        _ => return false,
                    }
                    true
                });
                if !known {
                    return none;
                }
                crate::cmd::describe::describe(self.repo, *oid, &how)
                    .await?
                    .unwrap_or_default()
            }
            _ => return none,
        };
        Ok((shown, end + 1))
    }

    fn ident_part(&self, who: &Ident, part: u8) -> Option<String> {
        use crate::date::Style as D;
        let date = |style: D| {
            DateFormat {
                style,
                local: false,
            }
            .show(self.repo, who.time, who.zone)
        };
        Some(match part {
            b'n' => who.name.clone(),
            b'e' => who.email.clone(),
            b'l' => who.email.split('@').next().unwrap_or("").into(),
            b'N' => self.mailmap.map(who).name,
            b'E' => self.mailmap.map(who).email,
            b'L' => self
                .mailmap
                .map(who)
                .email
                .split('@')
                .next()
                .unwrap_or("")
                .into(),
            b'd' => self.date.show(self.repo, who.time, who.zone),
            b'D' => date(D::Rfc),
            b'r' => date(D::Relative),
            b't' => who.time.to_string(),
            b'i' => date(D::Iso),
            b'I' => date(D::IsoStrict),
            b's' => date(D::Short),
            b'h' => date(D::Human),
            _ => return None,
        })
    }
}

fn expand_tabs(line: &str, size: usize) -> String {
    if size == 0 || !line.contains('\t') {
        return line.to_string();
    }
    let mut out = String::new();
    let mut col = 0;
    for part in line.split_inclusive('\t') {
        let text = part.strip_suffix('\t');
        let body = text.unwrap_or(part);
        out.push_str(body);
        col += width(body);
        if text.is_some() {
            let gap = size - col % size;
            out.push_str(&" ".repeat(gap));
            col += gap;
        }
    }
    out
}

/// A subject as part of a file name.
pub(crate) fn file_name(subject: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in subject.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            if c == '.' && out.ends_with('.') {
                continue;
            }
            out.push(c);
        } else {
            gap = true;
        }
    }
    out.trim_end_matches(['.', '-']).to_string()
}

type PadSpec = Option<Padding>;

#[derive(Clone, Copy)]
struct Padding {
    kind: Pad,
    width: isize,
    trunc: Trunc,
    /// The width is a column of the line.
    column: bool,
}

/// Most cells that a format can ask for. THREAT[TM-GIT-026]: a few characters
/// of a format must not make a large output.
const MOST: isize = 16 * 1024;

/// `<(20)`, `>|(30,trunc)`, `><(10)`.
fn parse_pad(text: &str, columns: impl Fn() -> isize) -> Option<(Padding, usize)> {
    let (kind, mut used) = if text.starts_with("><") {
        (Pad::Both, 2)
    } else if text.starts_with(">>") {
        (Pad::RightSteal, 2)
    } else if text.starts_with('>') {
        (Pad::Right, 1)
    } else if text.starts_with('<') {
        (Pad::Left, 1)
    } else {
        return None;
    };
    let column = text[used..].starts_with('|');
    used += usize::from(column);
    let args = text[used..].strip_prefix('(')?;
    let end = args.find(')')?;
    let mut parts = args[..end].splitn(2, ',');
    let mut width: isize = parts.next()?.trim().parse().ok()?;
    if width == 0 || width.abs() > MOST {
        return None;
    }
    if width < 0 && column {
        width += columns();
    }
    if width < 0 {
        return None;
    }
    let trunc = match parts.next() {
        None => Trunc::No,
        Some("trunc") => Trunc::Right,
        Some("ltrunc") => Trunc::Left,
        Some("mtrunc") => Trunc::Middle,
        Some(_) => return None,
    };
    Some((
        Padding {
            kind,
            width,
            trunc,
            column,
        },
        used + end + 2,
    ))
}

/// `w(72,4,9)`
fn parse_wrap(text: &str) -> Option<([usize; 3], usize)> {
    let args = text.strip_prefix("w(")?;
    let end = args.find(')')?;
    let mut out = [0; 3];
    if end > 0 {
        let parts: Vec<&str> = args[..end].split(',').collect();
        if parts.len() > 3 {
            return None;
        }
        for (slot, part) in out.iter_mut().zip(parts) {
            *slot = match part.trim_start() {
                "" => 0,
                number => number.parse().ok().filter(|n| *n <= MOST as usize)?,
            };
        }
    }
    Some((out, end + 3))
}

/// Put `..` in place of `cells` cells from column `at`.
fn cut_out(text: &str, at: isize, cells: isize) -> String {
    let mut out = String::new();
    let mut column = 0;
    let mut dots = false;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let len = escape_len(rest).unwrap_or(c.len_utf8());
        let wide = if len > c.len_utf8() {
            0
        } else {
            width(&rest[..len]) as isize
        };
        if wide > 0 && (at..at + cells).contains(&column) {
            if !dots {
                out.push_str("..");
                dots = true;
            }
        } else {
            out.push_str(&rest[..len]);
        }
        column += wide;
        rest = &rest[len..];
    }
    out
}

/// Length of a color sequence that starts the text.
fn escape_len(text: &str) -> Option<usize> {
    let rest = text.strip_prefix("\x1b[")?;
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != ';')?;
    rest[end..].starts_with('m').then_some(end + 3)
}

fn add_padded(out: &mut String, mut text: String, spec: Padding) {
    let len = width(&text) as isize;
    let mut want = spec.width;
    if spec.kind == Pad::RightSteal {
        // Take the spaces before it, also those behind a color.
        while len > want && out.len() > 1 {
            if out.ends_with(' ') {
                out.pop();
                want += 1;
                continue;
            }
            let Some(at) = out
                .rfind('\x1b')
                .filter(|at| *at > 0 && escape_len(&out[*at..]) == Some(out.len() - at))
            else {
                break;
            };
            let color = out.split_off(at);
            text.insert_str(0, &color);
        }
    }
    if len > want {
        out.push_str(&match spec.trunc {
            Trunc::No => text,
            Trunc::Right => cut_out(&text, want - 2, len - (want - 2)),
            Trunc::Left => cut_out(&text, 0, len - (want - 2)),
            Trunc::Middle => cut_out(&text, want / 2 - 1, len - (want - 2)),
        });
        return;
    }
    let gap = (want - len) as usize;
    let before = match spec.kind {
        Pad::Left => 0,
        Pad::Right | Pad::RightSteal => gap,
        Pad::Both => gap / 2,
    };
    out.push_str(&" ".repeat(before));
    out.push_str(&text);
    out.push_str(&" ".repeat(gap - before));
}

fn wrap_from(out: &mut String, (start, [limit, first, next]): (usize, [usize; 3])) {
    if [limit, first, next] == [0; 3] || start >= out.len() {
        return;
    }
    let text = out.split_off(start);
    out.push_str(&wrap_text(&text, limit, first, next));
}

/// Break lines at blanks so that they fit in `limit` cells. Lines are joined
/// where the next one goes on with a word; `limit` 0 only indents.
pub(crate) fn wrap_text(text: &str, limit: usize, first: usize, next: usize) -> String {
    let mut out = String::new();
    if limit == 0 {
        for (n, line) in text.split_inclusive('\n').enumerate() {
            out.push_str(&" ".repeat(if n == 0 { first } else { next }));
            out.push_str(line);
        }
        return out;
    }
    let white = |c: char| c.is_ascii_whitespace();
    // Start of what is not printed yet: a word, or the blank before it.
    let (mut from, mut at) = (0, 0);
    let mut started = false;
    let (mut column, mut indent) = (first, first);
    loop {
        let end = text[at..].find(white).map_or(text.len(), |n| at + n);
        column += width(&text[at..end]);
        let blank = text[end..].chars().next();
        let mut fresh = false;
        if column <= limit || !started {
            if blank.is_none() && end == from {
                return out;
            }
            if !started {
                out.push_str(&" ".repeat(indent));
            }
            out.push_str(&text[from..end]);
            let Some(blank) = blank else {
                return out;
            };
            from = end;
            started = true;
            at = end + 1;
            if blank == '\t' {
                column |= 7;
            }
            if blank == '\n' {
                from = end + 1;
                match text[from..].chars().next() {
                    Some('\n') => {
                        out.push('\n');
                        fresh = true;
                    }
                    Some(c) if c.is_ascii_alphanumeric() => out.push(' '),
                    _ => fresh = true,
                }
            }
            column += 1;
        } else {
            fresh = true;
        }
        if fresh {
            out.push('\n');
            if text[from..].starts_with(white) {
                from += 1;
            }
            at = from;
            started = false;
            column = next;
            indent = next;
        }
    }
}

/// The `Key: value` lines that end a message.
pub(crate) fn trailer_lines(message: &str) -> Vec<(String, String)> {
    Rules::default().pairs(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces() {
        assert_eq!(file_name("feat: add x, y & z."), "feat-add-x-y-z");
        assert_eq!(
            color_code("bold red blue").as_deref(),
            Some("\x1b[1;31;44m")
        );
        assert_eq!(color_code("nope"), None);
        assert_eq!(width("a\u{4e2d}"), 3);
        assert_eq!(expand_tabs("a\tb", 8), "a       b");
        assert_eq!(wrap_text("aa bb cc", 5, 0, 2), "aa bb\n  cc");
        assert_eq!(wrap_text("a\nb\n* c\n\nd", 9, 1, 2), " a b\n  * c\n\n  d");
        assert_eq!(wrap_text("a\nb", 0, 1, 2), " a\n  b");
        assert_eq!(trailer_lines("s\n\nb\n\nA: 1\nB: 2\n").len(), 2);
        assert!(trailer_lines("s\n\nnot a trailer block\n").is_empty());
        let mut out = String::from("x");
        let spec = |kind, width, trunc| Padding {
            kind,
            width,
            trunc,
            column: false,
        };
        add_padded(&mut out, "abcdef".into(), spec(Pad::Left, 4, Trunc::Right));
        add_padded(&mut out, "z".into(), spec(Pad::Right, 3, Trunc::No));
        assert_eq!(out, "xab..  z");
    }

    #[test]
    fn mailmaps() {
        let mut map = Mailmap::default();
        map.add("New Name <new@x> <old@x>\n# c\nOnly <same@x>\nA <a@x> B <b@x>\n");
        let who = |n: &str, e: &str| Ident {
            name: n.into(),
            email: e.into(),
            ..Default::default()
        };
        assert_eq!(map.map(&who("o", "OLD@x")).person(), "New Name <new@x>");
        assert_eq!(map.map(&who("o", "same@x")).person(), "Only <same@x>");
        assert_eq!(map.map(&who("B", "b@x")).person(), "A <a@x>");
        assert_eq!(map.map(&who("C", "b@x")).person(), "C <b@x>");
    }
}
