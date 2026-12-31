//! Patterns: wildmatch, `.gitignore` files and `.gitattributes`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bashkit::vfs_join;

use crate::error::Res;
use crate::host::{Host, lock};

/// Match a glob. With `by_path`, `*` and `?` stop at `/` and `**` does not.
///
/// THREAT[TM-GIT-019]: linear memory and at most `pattern x text` steps, so a
/// pattern from a repository cannot blow up.
pub(crate) fn wildmatch(pattern: &str, text: &str, by_path: bool, fold: bool) -> bool {
    let fold_case = |s: &str| -> Vec<char> {
        if fold {
            s.chars().map(|c| c.to_ascii_lowercase()).collect()
        } else {
            s.chars().collect()
        }
    };
    let text = fold_case(text);
    let Some(tokens) = tokens(&fold_case(pattern), by_path) else {
        return false;
    };
    // `reach[i]`: the tokens so far can match the first `i` characters.
    let mut reach = vec![false; text.len() + 1];
    reach[0] = true;
    for token in &tokens {
        let mut next = vec![false; text.len() + 1];
        match token {
            Token::Star { slashes } => {
                let mut open = false;
                for i in 0..=text.len() {
                    if i > 0 && !slashes && text[i - 1] == '/' {
                        open = false;
                    }
                    open |= reach[i];
                    next[i] = open;
                }
            }
            // `**/`: nothing, or any directories.
            Token::Dirs => {
                let mut open = false;
                for i in 0..=text.len() {
                    if reach[i] {
                        next[i] = true;
                    }
                    if open && i > 0 && text[i - 1] == '/' {
                        next[i] = true;
                    }
                    open |= reach[i];
                }
            }
            one => {
                for i in 0..text.len() {
                    if reach[i] && one.matches(text[i], by_path) {
                        next[i + 1] = true;
                    }
                }
            }
        }
        if !next.contains(&true) {
            return false;
        }
        reach = next;
    }
    reach[text.len()]
}

enum Token {
    Char(char),
    Any,
    Star { slashes: bool },
    Dirs,
    Set { not: bool, items: Vec<SetItem> },
}

enum SetItem {
    Range(char, char),
    Class(fn(&char) -> bool),
}

impl Token {
    fn matches(&self, c: char, by_path: bool) -> bool {
        match self {
            Self::Char(p) => *p == c,
            Self::Any => !(by_path && c == '/'),
            Self::Set { not, items } => {
                let hit = items.iter().any(|item| match item {
                    SetItem::Range(a, b) => (*a..=*b).contains(&c),
                    SetItem::Class(test) => test(&c),
                });
                hit != *not && !(by_path && c == '/')
            }
            _ => false,
        }
    }
}

/// `None`: a pattern that matches nothing, such as an open `[`.
fn tokens(p: &[char], by_path: bool) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < p.len() {
        match p[i] {
            '\\' => {
                i += 1;
                out.push(Token::Char(*p.get(i)?));
            }
            '?' => out.push(Token::Any),
            '*' => {
                let start = i;
                while p.get(i + 1) == Some(&'*') {
                    i += 1;
                }
                let double = i > start;
                let starts = start == 0 || p[start - 1] == '/';
                match p.get(i + 1) {
                    Some('/') if by_path && double && starts => {
                        i += 1;
                        out.push(Token::Dirs);
                    }
                    None if by_path && double && starts => out.push(Token::Star { slashes: true }),
                    _ => out.push(Token::Star { slashes: !by_path }),
                }
            }
            '[' => {
                i += 1;
                let not = matches!(p.get(i), Some('!' | '^'));
                if not {
                    i += 1;
                }
                let mut items = Vec::new();
                let first = i;
                loop {
                    let c = *p.get(i)?;
                    if c == ']' && i > first {
                        break;
                    }
                    if c == '[' && p.get(i + 1) == Some(&':') {
                        let end = (i + 2..p.len())
                            .find(|n| p[*n] == ':' && p.get(n + 1) == Some(&']'))?;
                        let name: String = p[i + 2..end].iter().collect();
                        items.push(SetItem::Class(match name.as_str() {
                            "alnum" => |c| c.is_ascii_alphanumeric(),
                            "alpha" => |c| c.is_ascii_alphabetic(),
                            "blank" => |c| *c == ' ' || *c == '\t',
                            "cntrl" => |c| c.is_ascii_control(),
                            "digit" => |c| c.is_ascii_digit(),
                            "graph" => |c| c.is_ascii_graphic(),
                            "lower" => |c| c.is_ascii_lowercase(),
                            "print" => |c| c.is_ascii_graphic() || *c == ' ',
                            "punct" => |c| c.is_ascii_punctuation(),
                            "space" => |c| c.is_ascii_whitespace() || *c == '\u{b}',
                            "upper" => |c| c.is_ascii_uppercase(),
                            "xdigit" => |c| c.is_ascii_hexdigit(),
                            _ => return None,
                        }));
                        i = end + 2;
                        continue;
                    }
                    let mut low = c;
                    if c == '\\' {
                        i += 1;
                        low = *p.get(i)?;
                    }
                    if p.get(i + 1) == Some(&'-') && p.get(i + 2).is_some_and(|c| *c != ']') {
                        i += 2;
                        let mut high = p[i];
                        if high == '\\' {
                            i += 1;
                            high = *p.get(i)?;
                        }
                        items.push(SetItem::Range(low, high));
                    } else {
                        items.push(SetItem::Range(low, low));
                    }
                    i += 1;
                }
                out.push(Token::Set { not, items });
            }
            c => out.push(Token::Char(c)),
        }
        i += 1;
    }
    Some(out)
}

pub(crate) fn has_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?', '[', '\\'])
}

// ---- .gitignore ----

#[derive(Debug)]
pub(crate) struct Rule {
    /// As written in the file.
    pub(crate) text: String,
    pub(crate) line: usize,
    pub(crate) source: Arc<str>,
    pub(crate) negated: bool,
    pattern: String,
    /// Directory of the file, "" or "a/b/".
    base: String,
    only_dirs: bool,
    /// Matches the file name anywhere below `base`.
    by_name: bool,
    literal: bool,
}

impl Rule {
    pub(crate) fn parse(line: &str, number: usize, source: &Arc<str>, base: &str) -> Option<Self> {
        let text = line.strip_suffix('\r').unwrap_or(line);
        let mut pattern = text.to_string();
        // Spaces at the end count only after a backslash.
        while pattern.ends_with(' ') {
            let kept = pattern[..pattern.len() - 1]
                .chars()
                .rev()
                .take_while(|c| *c == '\\')
                .count();
            if kept % 2 == 1 {
                break;
            }
            pattern.pop();
        }
        if pattern.is_empty() || pattern.starts_with('#') {
            return None;
        }
        let shown = pattern.clone();
        let negated = pattern.starts_with('!');
        if negated {
            pattern.remove(0);
        }
        let only_dirs = pattern.ends_with('/');
        if only_dirs {
            pattern.pop();
        }
        let by_name = !pattern.contains('/');
        if pattern.starts_with('/') {
            pattern.remove(0);
        }
        if pattern.is_empty() {
            return None;
        }
        Some(Self {
            text: shown,
            line: number,
            source: source.clone(),
            negated,
            literal: !has_glob(&pattern),
            pattern,
            base: base.to_string(),
            only_dirs,
            by_name,
        })
    }

    pub(crate) fn matches(&self, path: &str, is_dir: bool, fold: bool) -> bool {
        if self.only_dirs && !is_dir {
            return false;
        }
        let Some(rest) = path.strip_prefix(&self.base) else {
            return false;
        };
        let subject = if self.by_name {
            rest.rsplit('/').next().unwrap_or(rest)
        } else {
            rest
        };
        if self.literal {
            return if fold {
                self.pattern.eq_ignore_ascii_case(subject)
            } else {
                self.pattern == subject
            };
        }
        wildmatch(&self.pattern, subject, true, fold)
    }
}

/// The rules in effect, read as directories are visited.
pub(crate) struct Ignore {
    host: Arc<Host>,
    root: std::path::PathBuf,
    /// Weakest first: `core.excludesFile`, then `info/exclude`.
    common: Vec<Vec<Arc<Rule>>>,
    /// From the command line, strongest of all.
    given: Vec<Arc<Rule>>,
    per_dir: Mutex<HashMap<String, Arc<Vec<Arc<Rule>>>>>,
    known: Mutex<HashMap<String, Option<Arc<Rule>>>>,
    fold: bool,
    /// The file with rules in each directory, `.gitignore` as a rule.
    pub(crate) file: Option<String>,
}

fn parse_rules(text: &[u8], source: &str, base: &str) -> Vec<Arc<Rule>> {
    let source: Arc<str> = source.into();
    let text = String::from_utf8_lossy(text);
    text.trim_start_matches('\u{feff}')
        .split('\n')
        .enumerate()
        .filter_map(|(n, line)| Rule::parse(line, n + 1, &source, base).map(Arc::new))
        .collect()
}

impl Ignore {
    pub(crate) async fn load(
        repo: &crate::repo::Repo,
        standard: bool,
        given: &[String],
    ) -> Res<Self> {
        let host = &repo.host;
        let mut common = Vec::new();
        if standard {
            let global = match repo.config.get("core.excludesfile") {
                Some(path) => Some(crate::config::expand_home(host, path)),
                None => match host.var_set("XDG_CONFIG_HOME") {
                    Some(xdg) => Some(format!("{xdg}/git/ignore")),
                    None => host
                        .var_set("HOME")
                        .map(|h| format!("{h}/.config/git/ignore")),
                },
            };
            if let Some(path) = global
                && let Some(text) = host.read_opt(&host.resolve(&path)).await?
            {
                common.push(parse_rules(&text, &path, ""));
            }
            let info = vfs_join(&repo.common_dir, "info/exclude");
            if let Some(text) = host.read_opt(&info).await? {
                common.push(parse_rules(&text, &repo.show_git_path("info/exclude"), ""));
            }
        }
        let source: Arc<str> = "".into();
        Ok(Self {
            host: host.clone(),
            root: repo.work_tree.clone().unwrap_or_default(),
            common,
            given: given
                .iter()
                .filter_map(|g| Rule::parse(g, 0, &source, "").map(Arc::new))
                .collect(),
            per_dir: Mutex::default(),
            known: Mutex::default(),
            fold: repo.config.bool("core.ignorecase") == Some(true),
            file: standard.then(|| ".gitignore".to_string()),
        })
    }

    /// `dir`: "" or "a/b/".
    async fn rules(&self, dir: &str) -> Res<Arc<Vec<Arc<Rule>>>> {
        if let Some(rules) = lock(&self.per_dir).get(dir) {
            return Ok(rules.clone());
        }
        let name = format!("{dir}{}", self.file.as_deref().unwrap_or(".gitignore"));
        let path = vfs_join(&self.root, &name);
        let mut rules = Vec::new();
        // A symlink could point anywhere, so git does not follow it either.
        if self.file.is_some()
            && self
                .host
                .lstat(&path)
                .await?
                .is_some_and(|m| m.file_type.is_file())
            && let Some(text) = self.host.read_opt(&path).await?
        {
            rules = parse_rules(&text, &name, dir);
        }
        let rules = Arc::new(rules);
        lock(&self.per_dir).insert(dir.to_string(), rules.clone());
        Ok(rules)
    }

    /// The rule that decides about exactly this path, not its parents.
    async fn decide(&self, path: &str, is_dir: bool) -> Res<Option<Arc<Rule>>> {
        self.host.tick(1).await?;
        let find = |rules: &[Arc<Rule>]| {
            rules
                .iter()
                .rev()
                .find(|r| r.matches(path, is_dir, self.fold))
                .cloned()
        };
        if let Some(rule) = find(&self.given) {
            return Ok(Some(rule));
        }
        let mut dir = match path.rfind('/') {
            Some(at) => path[..=at].to_string(),
            None => String::new(),
        };
        loop {
            let rules = self.rules(&dir).await?;
            self.host.tick(rules.len() as u64 / 8).await?;
            if let Some(rule) = find(&rules) {
                return Ok(Some(rule));
            }
            if dir.is_empty() {
                break;
            }
            dir = match dir[..dir.len() - 1].rfind('/') {
                Some(at) => dir[..=at].to_string(),
                None => String::new(),
            };
        }
        Ok(self.common.iter().rev().find_map(|rules| find(rules)))
    }

    /// The rule for a path, taking its parents into account: below an ignored
    /// directory everything is ignored.
    pub(crate) async fn rule_for(&self, path: &str, is_dir: bool) -> Res<Option<Arc<Rule>>> {
        for (at, _) in path.match_indices('/') {
            let parent = &path[..at];
            let known = lock(&self.known).get(parent).cloned();
            let rule = match known {
                Some(rule) => rule,
                None => {
                    let rule = self.decide(parent, true).await?;
                    lock(&self.known).insert(parent.to_string(), rule.clone());
                    rule
                }
            };
            if rule.as_ref().is_some_and(|r| !r.negated) {
                return Ok(rule);
            }
        }
        self.decide(path, is_dir).await
    }

    pub(crate) async fn is_ignored(&self, path: &str, is_dir: bool) -> Res<bool> {
        Ok(self
            .rule_for(path, is_dir)
            .await?
            .is_some_and(|r| !r.negated))
    }
}

// ---- .gitattributes ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Attr {
    Set,
    Unset,
    Value(String),
}

impl Attr {
    pub(crate) fn show(this: Option<&Attr>) -> &str {
        match this {
            None => "unspecified",
            Some(Self::Set) => "set",
            Some(Self::Unset) => "unset",
            Some(Self::Value(v)) => v,
        }
    }
}

struct AttrRule {
    rule: Rule,
    attrs: Vec<(String, Option<Attr>)>,
}

/// Attributes of the working tree, or of the index when that has no file.
pub(crate) struct Attributes {
    host: Arc<Host>,
    root: Option<std::path::PathBuf>,
    common: Vec<Arc<Vec<AttrRule>>>,
    info: Option<Arc<Vec<AttrRule>>>,
    macros: Mutex<HashMap<String, Vec<(String, Option<Attr>)>>>,
    per_dir: Mutex<HashMap<String, Arc<Vec<AttrRule>>>>,
    /// The names, in the order they came up in.
    order: Mutex<Vec<String>>,
    /// The `.gitattributes` files of the index or a tree, by path, when those
    /// count and not the ones in the working tree.
    stored: Option<HashMap<String, Vec<u8>>>,
}

fn parse_attr(word: &str) -> Option<(String, Option<Attr>)> {
    let (name, value) = if let Some(name) = word.strip_prefix('-') {
        (name, Some(Attr::Unset))
    } else if let Some(name) = word.strip_prefix('!') {
        (name, None)
    } else if let Some((name, value)) = word.split_once('=') {
        (name, Some(Attr::Value(value.into())))
    } else {
        (word, Some(Attr::Set))
    };
    (!name.is_empty()).then(|| (name.to_string(), value))
}

impl Attributes {
    /// `stored`: see there.
    pub(crate) async fn load(
        repo: &crate::repo::Repo,
        stored: Option<HashMap<String, Vec<u8>>>,
    ) -> Res<Self> {
        let this = Self {
            order: Mutex::new(
                ["binary", "diff", "merge", "text"]
                    .map(String::from)
                    .to_vec(),
            ),
            stored,
            host: repo.host.clone(),
            root: repo.work_tree.clone(),
            common: Vec::new(),
            info: None,
            macros: Mutex::new(HashMap::from([(
                "binary".to_string(),
                ["diff", "merge", "text"]
                    .map(|n| (n.to_string(), Some(Attr::Unset)))
                    .to_vec(),
            )])),
            per_dir: Mutex::default(),
        };
        let host = &repo.host;
        let mut common = Vec::new();
        let global = match repo.config.get("core.attributesfile") {
            Some(path) => Some(crate::config::expand_home(host, path)),
            None => match host.var_set("XDG_CONFIG_HOME") {
                Some(xdg) => Some(format!("{xdg}/git/attributes")),
                None => host
                    .var_set("HOME")
                    .map(|h| format!("{h}/.config/git/attributes")),
            },
        };
        if let Some(path) = global
            && let Some(text) = host.read_opt(&host.resolve(&path)).await?
        {
            common.push(Arc::new(this.parse(&text, "")));
        }
        let info = host
            .read_opt(&vfs_join(&repo.common_dir, "info/attributes"))
            .await?
            .map(|text| Arc::new(this.parse(&text, "")));
        // Macros of the top directory apply everywhere.
        this.rules("").await?;
        Ok(Self {
            common,
            info,
            ..this
        })
    }

    fn parse(&self, text: &[u8], base: &str) -> Vec<AttrRule> {
        let source: Arc<str> = "".into();
        let mut out = Vec::new();
        for (n, line) in String::from_utf8_lossy(text).lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (pattern, rest) = if line.starts_with('"') {
                match crate::object::unquote(line.as_bytes()) {
                    Some((name, used)) => (
                        String::from_utf8_lossy(&name).into_owned(),
                        line.get(used..).unwrap_or(""),
                    ),
                    None => continue,
                }
            } else {
                let end = line.find([' ', '\t']).unwrap_or(line.len());
                (line[..end].to_string(), &line[end..])
            };
            let attrs: Vec<_> = rest.split_whitespace().filter_map(parse_attr).collect();
            {
                let mut order = lock(&self.order);
                let own = pattern.strip_prefix("[attr]");
                for name in own.into_iter().chain(attrs.iter().map(|a| a.0.as_str())) {
                    if !order.iter().any(|n| n == name) {
                        order.push(name.to_string());
                    }
                }
            }
            if let Some(name) = pattern.strip_prefix("[attr]") {
                if base.is_empty() {
                    lock(&self.macros).insert(name.to_string(), attrs);
                }
                continue;
            }
            // Negative patterns are not allowed here.
            if pattern.starts_with('!') {
                continue;
            }
            if let Some(rule) = Rule::parse(&pattern, n + 1, &source, base) {
                out.push(AttrRule { rule, attrs });
            }
        }
        out
    }

    async fn rules(&self, dir: &str) -> Res<Arc<Vec<AttrRule>>> {
        if let Some(rules) = lock(&self.per_dir).get(dir) {
            return Ok(rules.clone());
        }
        let mut rules = Vec::new();
        if let Some(stored) = &self.stored {
            if let Some(text) = stored.get(&format!("{dir}.gitattributes")) {
                rules = self.parse(text, dir);
            }
        } else if let Some(root) = &self.root {
            let path = vfs_join(root, format!("{dir}.gitattributes"));
            if self
                .host
                .lstat(&path)
                .await?
                .is_some_and(|m| m.file_type.is_file())
                && let Some(text) = self.host.read_opt(&path).await?
            {
                rules = self.parse(&text, dir);
            }
        }
        let rules = Arc::new(rules);
        lock(&self.per_dir).insert(dir.to_string(), rules.clone());
        Ok(rules)
    }

    /// Where a name comes in a list.
    pub(crate) fn rank(&self, name: &str) -> usize {
        let order = lock(&self.order);
        order.iter().position(|n| n == name).unwrap_or(order.len())
    }

    /// All attributes of a path.
    pub(crate) async fn of(&self, path: &str) -> Res<HashMap<String, Attr>> {
        // Weakest first; a later rule replaces an earlier one.
        let mut lists = self.common.clone();
        lists.push(self.rules("").await?);
        for (at, _) in path.match_indices('/') {
            lists.push(self.rules(&path[..=at]).await?);
        }
        lists.extend(self.info.clone());
        let mut out: HashMap<String, Option<Attr>> = HashMap::new();
        for list in lists {
            self.host.tick(1 + list.len() as u64 / 8).await?;
            for rule in list.iter() {
                if rule.rule.matches(path, false, false) {
                    for (name, value) in &rule.attrs {
                        if *value == Some(Attr::Set)
                            && let Some(more) = lock(&self.macros).get(name)
                        {
                            out.extend(more.iter().cloned());
                        }
                        out.insert(name.clone(), value.clone());
                    }
                }
            }
        }
        Ok(out.into_iter().filter_map(|(k, v)| Some((k, v?))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        let path = |p, t| wildmatch(p, t, true, false);
        assert!(path("*.rs", "main.rs"));
        assert!(!path("*.rs", "src/main.rs"));
        assert!(wildmatch("*.rs", "src/main.rs", false, false));
        assert!(path("**/foo", "foo"));
        assert!(path("**/foo", "a/b/foo"));
        assert!(!path("**/foo", "a/xfoo"));
        assert!(path("a/**/b", "a/b"));
        assert!(path("a/**/b", "a/x/y/b"));
        assert!(path("a/**", "a/x/y"));
        assert!(!path("a/**", "a"));
        assert!(path("a**b", "axb"));
        assert!(!path("a**b", "a/b"));
        assert!(path("[a-c]?[!x]", "bzy"));
        assert!(path("[[:digit:]]\\*", "5*"));
        assert!(path("[]-]", "]"));
        assert!(!path("[a", "[a"));
        assert!(!path("a?b", "a/b"));
        assert!(wildmatch("FOO", "foo", true, true));
    }

    #[test]
    fn a_hostile_glob_ends_quickly() {
        let pattern = "a*".repeat(200) + "b";
        assert!(!wildmatch(&pattern, &"a".repeat(2000), false, false));
    }

    #[test]
    fn rules() {
        let source: Arc<str> = "x".into();
        let rule = |line, base| Rule::parse(line, 1, &source, base);
        assert!(rule("# c", "").is_none());
        assert!(rule("  ", "").is_none());
        assert!(rule("*.o  ", "").unwrap().matches("a/b.o", false, false));
        assert!(rule("/x", "").unwrap().matches("x", false, false));
        assert!(!rule("/x", "").unwrap().matches("a/x", false, false));
        assert!(!rule("d/", "").unwrap().matches("d", false, false));
        assert!(rule("a/b", "s/").unwrap().matches("s/a/b", false, false));
        assert!(rule("\\#x", "").unwrap().matches("#x", false, false));
        assert!(rule("x\\ ", "").unwrap().matches("x ", false, false));
    }
}
