//! Trailers: the `Key: value` lines that end a commit message.

use crate::config::Config;
use crate::error::{GitError, Res};
use crate::host::Host;
use crate::repo::Repo;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Where {
    End,
    After,
    Before,
    Start,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Exists {
    AddIfDifferentNeighbor,
    AddIfDifferent,
    Add,
    Replace,
    Nothing,
}

/// What happens with a new trailer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Act {
    place: Where,
    exists: Exists,
    /// Add it when there is none with the same key.
    missing: bool,
}

const DEFAULT: Act = Act {
    place: Where::End,
    exists: Exists::AddIfDifferentNeighbor,
    missing: true,
};

impl Act {
    /// Set one of `where`, `ifexists` and `ifmissing`. `false`: no such value.
    fn set(&mut self, name: &str, value: &str) -> bool {
        let value = value.to_ascii_lowercase();
        match (name, value.as_str()) {
            ("where", "after") => self.place = Where::After,
            ("where", "before") => self.place = Where::Before,
            ("where", "end") => self.place = Where::End,
            ("where", "start") => self.place = Where::Start,
            ("ifexists", "addifdifferent") => self.exists = Exists::AddIfDifferent,
            ("ifexists", "addifdifferentneighbor") => self.exists = Exists::AddIfDifferentNeighbor,
            ("ifexists", "add") => self.exists = Exists::Add,
            ("ifexists", "replace") => self.exists = Exists::Replace,
            ("ifexists", "donothing") => self.exists = Exists::Nothing,
            ("ifmissing", "add") => self.missing = true,
            ("ifmissing", "donothing") => self.missing = false,
            _ => return false,
        }
        true
    }
}

/// `trailer.<name>.*`
#[derive(Clone, Debug)]
struct Known {
    name: String,
    key: Option<String>,
    command: Option<String>,
    cmd: Option<String>,
    act: Act,
}

impl Known {
    /// Whether a key typed as `key` means this one. A part of it is enough.
    fn is(&self, key: &str) -> bool {
        let key = key.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        let starts = |full: &str| {
            full.get(..key.len())
                .is_some_and(|f| f.eq_ignore_ascii_case(key))
        };
        starts(&self.name) || self.key.as_deref().is_some_and(starts)
    }
}

/// How trailers look and what is known about their keys.
#[derive(Clone, Debug)]
pub(crate) struct Rules {
    separators: String,
    known: Vec<Known>,
    act: Act,
    comment: String,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            separators: ":".into(),
            known: Vec::new(),
            act: DEFAULT,
            comment: "#".into(),
        }
    }
}

/// A line of the block: a trailer, or a line of text without a key.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Item {
    pub(crate) key: Option<String>,
    pub(crate) value: String,
}

/// Where a message has its trailers.
#[derive(Debug)]
pub(crate) struct Block {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) items: Vec<Item>,
}

/// One given with `--trailer`.
#[derive(Clone, Debug)]
pub(crate) struct Given {
    pub(crate) text: String,
    /// `where`, `ifexists` and `ifmissing` as given before it.
    pub(crate) act: Vec<(&'static str, String)>,
}

struct Argument {
    key: String,
    value: String,
    act: Act,
    command: Option<String>,
    cmd: Option<String>,
}

/// What `format` prints.
#[derive(Clone, Default, Debug)]
pub(crate) struct Form {
    pub(crate) only: bool,
    pub(crate) unfold: bool,
    pub(crate) trim_empty: bool,
    pub(crate) key_only: bool,
    pub(crate) value_only: bool,
    pub(crate) keys: Vec<String>,
    pub(crate) separator: Option<String>,
    pub(crate) pair: Option<String>,
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// The place of the character that ends the key.
fn separator(line: &str, separators: &str) -> Option<usize> {
    let mut space = false;
    for (n, c) in line.char_indices() {
        if separators.contains(c) {
            // `https://...` is no trailer.
            return (space || !line[n..].starts_with("://")).then_some(n);
        }
        if !space && (c.is_ascii_alphanumeric() || c == '-') {
            continue;
        }
        if n > 0 && (c == ' ' || c == '\t') {
            space = true;
            continue;
        }
        break;
    }
    None
}

fn unfolded(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some((line, next)) = rest.split_once('\n') {
        out.push_str(line);
        out.push(' ');
        rest = next.trim_start();
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// How much of a message comes before comments, blank lines, a list of
/// conflicts or the scissors line at its end.
fn without_tail(text: &str, comment: &str) -> usize {
    let scissors = format!("{comment} {}\n", crate::cmd::commit::SCISSORS);
    let limit = if text.starts_with(&scissors) {
        0
    } else {
        text.find(&format!("\n{scissors}"))
            .map_or(text.len(), |n| n + 1)
    };
    let mut tail = None;
    let mut conflicts = false;
    let mut at = 0;
    for line in text[..limit].split_inclusive('\n') {
        if line.starts_with(comment) || line == "\n" {
            tail.get_or_insert(at);
        } else if line == "Conflicts:\n" {
            conflicts = true;
            tail.get_or_insert(at);
        } else if !(conflicts && line.starts_with('\t')) {
            tail = None;
            conflicts = false;
        }
        at += line.len();
    }
    // A message of nothing but comments keeps them.
    tail.filter(|t| *t > 0).unwrap_or(limit)
}

impl Rules {
    pub(crate) fn load(config: &Config) -> Res<(Self, String)> {
        let mut out = Self::default();
        let mut warnings = String::new();
        if let Some(c) = config
            .get("core.commentstring")
            .or(config.get("core.commentchar"))
            .filter(|c| *c != "auto" && !c.is_empty())
        {
            out.comment = c.into();
        }
        let named = |key: &str| key.strip_prefix("trailer.").map(str::to_string);
        let unknown =
            |value: &str, key: &str| format!("warning: unknown value '{value}' for key '{key}'\n");
        for entry in &config.entries {
            let Some(name) = named(&entry.key).filter(|n| !n.contains('.')) else {
                continue;
            };
            let value = entry.value.as_deref();
            match (name.as_str(), value) {
                ("separators", None) => {
                    return Err(crate::config::missing_value(
                        &entry.key,
                        &entry.from,
                        entry.line,
                    ));
                }
                ("separators", Some(v)) => out.separators = v.into(),
                ("where" | "ifexists" | "ifmissing", Some(v)) if !out.act.set(&name, v) => {
                    warnings.push_str(&unknown(v, &entry.key))
                }
                _ => {}
            }
        }
        for entry in &config.entries {
            let Some(rest) = named(&entry.key) else {
                continue;
            };
            let Some((name, field)) = rest.rsplit_once('.') else {
                continue;
            };
            if !["key", "command", "cmd", "where", "ifexists", "ifmissing"].contains(&field) {
                continue;
            }
            let at = match out
                .known
                .iter()
                .position(|k| k.name.eq_ignore_ascii_case(name))
            {
                Some(at) => at,
                None => {
                    out.known.push(Known {
                        name: name.into(),
                        key: None,
                        command: None,
                        cmd: None,
                        act: out.act,
                    });
                    out.known.len() - 1
                }
            };
            let known = &mut out.known[at];
            let slot = match field {
                "key" => &mut known.key,
                "command" => &mut known.command,
                "cmd" => &mut known.cmd,
                _ => {
                    if let Some(v) = &entry.value
                        && !known.act.set(field, v)
                    {
                        warnings.push_str(&unknown(v, &entry.key));
                    }
                    continue;
                }
            };
            if slot.is_some() {
                warnings.push_str(&format!("warning: more than one {}\n", entry.key));
            }
            let Some(value) = &entry.value else {
                return Err(crate::config::missing_value(
                    &entry.key,
                    &entry.from,
                    entry.line,
                ));
            };
            *slot = Some(value.clone());
        }
        Ok((out, warnings))
    }

    /// Find the trailers. `divider`: a line `---` ends the message.
    pub(crate) fn find(&self, text: &str, divider: bool) -> Block {
        let mut end = text.len();
        if divider {
            let mut at = 0;
            for line in text.split_inclusive('\n') {
                if line
                    .strip_prefix("---")
                    .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_whitespace()))
                {
                    end = at;
                    break;
                }
                at += line.len();
            }
        }
        end = without_tail(&text[..end], &self.comment);
        let text = &text[..end];
        let start = self.start(text);
        let mut items: Vec<Item> = Vec::new();
        // Whether a line that starts with a space goes on with the last one.
        let mut open = false;
        let mut raw: Vec<(String, bool)> = Vec::new();
        for line in text[start..].split_inclusive('\n') {
            if open && line.starts_with(|c: char| c.is_ascii_whitespace()) {
                if let Some(last) = raw.last_mut() {
                    last.0.push_str(line);
                }
                continue;
            }
            open = separator(line, &self.separators).is_some_and(|n| n > 0);
            raw.push((line.to_string(), open));
        }
        for (line, _) in raw {
            if line.starts_with(&self.comment) {
                continue;
            }
            items.push(
                match separator(&line, &self.separators).filter(|n| *n > 0) {
                    Some(at) => {
                        let len = line[at..].chars().next().map_or(1, char::len_utf8);
                        let key = line[..at].trim();
                        let full = self
                            .known
                            .iter()
                            .find(|k| k.is(key))
                            .and_then(|k| k.key.clone());
                        Item {
                            key: Some(full.unwrap_or_else(|| key.into())),
                            value: line[at + len..].trim().into(),
                        }
                    }
                    None => Item {
                        key: None,
                        value: line.strip_suffix('\n').unwrap_or(&line).into(),
                    },
                },
            );
        }
        Block { start, end, items }
    }

    /// Where the last paragraph starts if it holds trailers.
    fn start(&self, text: &str) -> usize {
        let mut lines: Vec<(usize, &str)> = Vec::new();
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            lines.push((at, line));
            at += line.len();
        }
        // The first paragraph is the title.
        let title = lines
            .iter()
            .position(|(_, l)| !l.starts_with(&self.comment) && blank(l))
            .unwrap_or(lines.len());
        let (mut good, mut other, mut maybe) = (0, 0, 0);
        let mut sure = false;
        let mut only_blank = true;
        for (n, (_, line)) in lines.iter().enumerate().skip(title).rev() {
            if line.starts_with(&self.comment) {
                other += maybe;
                maybe = 0;
                continue;
            }
            if blank(line) {
                if only_blank {
                    continue;
                }
                other += maybe;
                let found = (sure && good * 3 >= other) || (good > 0 && other == 0);
                return if found {
                    lines.get(n + 1).map_or(text.len(), |l| l.0)
                } else {
                    text.len()
                };
            }
            only_blank = false;
            if line.starts_with("Signed-off-by: ")
                || line.starts_with("(cherry picked from commit ")
            {
                good += 1;
                maybe = 0;
                sure = true;
                continue;
            }
            let space = line.starts_with(|c: char| c.is_ascii_whitespace());
            match separator(line, &self.separators) {
                Some(at) if at > 0 && !space => {
                    good += 1;
                    maybe = 0;
                    sure |= self.known.iter().any(|k| k.is(&line[..at]));
                }
                _ if space => maybe += 1,
                _ => {
                    other += 1 + maybe;
                    maybe = 0;
                }
            }
        }
        text.len()
    }

    pub(crate) fn format(&self, items: &[Item], form: &Form) -> String {
        let mut out = String::new();
        let between = |out: &mut String| {
            if let Some(s) = form.separator.as_ref().filter(|_| !out.is_empty()) {
                out.push_str(s);
            }
        };
        for item in items {
            let Some(key) = &item.key else {
                if form.only {
                    continue;
                }
                between(&mut out);
                out.push_str(&item.value);
                match form.separator {
                    Some(_) => out.truncate(out.trim_end().len()),
                    None => out.push('\n'),
                }
                continue;
            };
            if form.trim_empty && item.value.is_empty() {
                continue;
            }
            if !form.keys.is_empty() && !form.keys.iter().any(|k| k.eq_ignore_ascii_case(key)) {
                continue;
            }
            between(&mut out);
            if !form.value_only {
                out.push_str(key);
            }
            if !form.key_only && !form.value_only {
                match &form.pair {
                    Some(pair) => out.push_str(pair),
                    None => {
                        if !key.trim_end().ends_with(|c| self.separators.contains(c)) {
                            out.extend(self.separators.chars().next());
                            out.push(' ');
                        }
                    }
                }
            }
            if !form.key_only {
                out.push_str(&if form.unfold {
                    unfolded(&item.value)
                } else {
                    item.value.clone()
                });
            }
            if form.separator.is_none() {
                out.push('\n');
            }
        }
        out
    }

    /// The text of `%(trailers:OPTIONS)`. `Err`: the option nobody knows.
    pub(crate) fn placeholder(&self, message: &str, options: &str) -> Result<String, String> {
        let mut form = Form::default();
        let mut plain = true;
        for option in options.split(',').filter(|o| !o.is_empty()) {
            let (name, value) = match option.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (option, None),
            };
            let on = || match value {
                None => Some(true),
                Some(v) => crate::config::parse_bool(v),
            };
            let set = match (name, value) {
                ("key", Some(v)) => {
                    form.keys.push(v.strip_suffix(':').unwrap_or(v).to_string());
                    form.only = true;
                    Some(())
                }
                ("separator", v) => {
                    form.separator = Some(literal(v.unwrap_or("")));
                    Some(())
                }
                ("key_value_separator", v) => {
                    form.pair = Some(literal(v.unwrap_or("")));
                    Some(())
                }
                ("only", _) => on().map(|v| form.only = v),
                ("unfold", _) => on().map(|v| form.unfold = v),
                ("keyonly", _) => on().map(|v| form.key_only = v),
                ("valueonly", _) => on().map(|v| form.value_only = v),
                _ => None,
            };
            if set.is_none() {
                return Err(option.to_string());
            }
            plain = form.keys.is_empty()
                && !(form.only
                    || form.unfold
                    || form.key_only
                    || form.value_only
                    || form.separator.is_some()
                    || form.pair.is_some());
        }
        let block = self.find(message, false);
        if plain {
            return Ok(message[block.start..block.end].to_string());
        }
        Ok(self.format(&block.items, &form))
    }

    /// Key and value in one line, for those who only read them.
    pub(crate) fn pairs(&self, message: &str) -> Vec<(String, String)> {
        let block = self.find(message, false);
        block
            .items
            .into_iter()
            .map(|i| (i.key.unwrap_or_default(), unfolded(&i.value)))
            .filter(|p| !p.0.is_empty())
            .collect()
    }

    /// What a `--trailer` argument means. `Err`: the message.
    fn argument(&self, given: &Given) -> Result<Argument, String> {
        let separators = format!("={}", self.separators);
        let (mut key, value) = match separator(&given.text, &separators) {
            Some(0) => {
                return Err(format!(
                    "empty trailer token in trailer '{}'",
                    given.text.trim()
                ));
            }
            Some(at) => {
                let len = given.text[at..].chars().next().map_or(1, char::len_utf8);
                (
                    given.text[..at].trim().to_string(),
                    given.text[at + len..].trim().to_string(),
                )
            }
            None => (given.text.trim().to_string(), String::new()),
        };
        let known = self.known.iter().find(|k| k.is(&key));
        if let Some(full) = known.and_then(|k| k.key.clone()) {
            key = full;
        }
        let mut act = known.map_or(self.act, |k| k.act);
        for (name, value) in &given.act {
            act.set(name, value);
        }
        Ok(Argument {
            key,
            value,
            act,
            command: known.and_then(|k| k.command.clone()),
            cmd: known.and_then(|k| k.cmd.clone()),
        })
    }
}

/// `%n`, `%x2C` and `%%` in the options of a placeholder.
pub(crate) fn literal(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(r) = rest.strip_prefix('n') {
            out.push('\n');
            rest = r;
        } else if let Some(r) = rest.strip_prefix('%') {
            out.push('%');
            rest = r;
        } else if let Some(byte) = rest
            .strip_prefix('x')
            .and_then(|r| r.get(..2))
            .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(byte as char);
            rest = &rest[3..];
        } else {
            out.push('%');
        }
    }
    out.push_str(rest);
    out
}

/// Whether two keys are the same, whatever separator they end in.
fn same_key(a: &str, b: &str) -> bool {
    let bare = |s: &str| {
        s.trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
            .len()
    };
    let len = bare(a).min(bare(b));
    match (a.get(..len), b.get(..len)) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

/// The value that `trailer.<name>.cmd` or `.command` prints.
async fn run(host: &Host, new: &Argument, old: Option<&str>) -> Res<Option<String>> {
    let given = if new.value.is_empty() {
        old.unwrap_or("")
    } else {
        &new.value
    };
    let (script, args) = match (&new.cmd, &new.command) {
        (Some(cmd), _) => (
            format!("{cmd} \"$@\""),
            vec![cmd.clone(), given.to_string()],
        ),
        (None, Some(command)) => (command.replacen("$ARG", given, usize::MAX), Vec::new()),
        (None, None) => return Ok(None),
    };
    let shown = new.cmd.clone().unwrap_or_else(|| script.clone());
    let mut all = vec!["-c".to_string(), script];
    all.extend(args);
    let result = host.shell("sh", all, Vec::new(), &host.cwd, true).await?;
    if let Some(result) = &result {
        host.err(result.stderr.as_bytes()).await?;
    }
    match result.filter(|r| r.exit_code == 0) {
        Some(result) => Ok(Some(
            String::from_utf8_lossy(result.stdout.as_bytes())
                .trim()
                .to_string(),
        )),
        None => {
            host.err(format!("error: running trailer command '{shown}' failed\n"))
                .await?;
            Ok(Some(String::new()))
        }
    }
}

async fn place(host: &Host, items: &mut Vec<Item>, mut new: Argument) -> Res<()> {
    let backwards = matches!(new.act.place, Where::End | Where::After);
    let same = |i: &Item| i.key.as_ref().is_some_and(|k| same_key(k, &new.key));
    let found = if backwards {
        items.iter().rposition(same)
    } else {
        items.iter().position(same)
    };
    let Some(found) = found else {
        if new.act.missing {
            if let Some(value) = run(host, &new, None).await? {
                new.value = value;
            }
            let at = if backwards { items.len() } else { 0 };
            items.insert(
                at,
                Item {
                    key: Some(new.key),
                    value: new.value,
                },
            );
        }
        return Ok(());
    };
    if new.act.exists == Exists::Nothing {
        return Ok(());
    }
    if let Some(value) = run(host, &new, Some(&items[found].value)).await? {
        new.value = value;
    }
    let middle = matches!(new.act.place, Where::After | Where::Before);
    let mut next_to = match (middle, backwards) {
        (true, _) => found,
        (false, true) => items.len() - 1,
        (false, false) => 0,
    };
    let equal = |i: &Item| {
        i.key.as_ref().is_some_and(|k| same_key(k, &new.key))
            && i.value.eq_ignore_ascii_case(&new.value)
    };
    match new.act.exists {
        Exists::AddIfDifferentNeighbor if equal(&items[next_to]) => return Ok(()),
        Exists::AddIfDifferent => {
            let range = if backwards {
                &items[..=found]
            } else {
                &items[found..]
            };
            if range.iter().any(equal) {
                return Ok(());
            }
        }
        _ => {}
    }
    if backwards {
        next_to += 1;
    }
    items.insert(
        next_to,
        Item {
            key: Some(new.key),
            value: new.value,
        },
    );
    if new.act.exists == Exists::Replace {
        items.remove(found + usize::from(next_to <= found));
    }
    Ok(())
}

/// Add trailers to a message and print it as `form` says. `input`: leave out
/// what the configuration adds.
pub(crate) async fn amend(
    host: &Host,
    rules: &Rules,
    text: &str,
    new: &[Given],
    form: &Form,
    divider: bool,
    input: bool,
) -> Res<String> {
    let block = rules.find(text, divider);
    let mut items = block.items;
    if form.only {
        items.retain(|i| i.key.is_some());
    }
    if form.unfold {
        for item in items.iter_mut().filter(|i| i.key.is_some()) {
            item.value = unfolded(&item.value);
        }
    }
    if !input {
        let mut all: Vec<Argument> = Vec::new();
        for known in rules.known.iter().filter(|k| k.command.is_some()) {
            all.push(Argument {
                key: known.key.clone().unwrap_or_else(|| known.name.clone()),
                value: String::new(),
                act: known.act,
                command: known.command.clone(),
                cmd: known.cmd.clone(),
            });
        }
        for given in new {
            match rules.argument(given) {
                Ok(argument) => all.push(argument),
                Err(problem) => host.err(format!("error: {problem}\n")).await?,
            }
        }
        for argument in all {
            host.tick(1 + items.len() as u64).await?;
            place(host, &mut items, argument).await?;
        }
    }
    let mut out = String::new();
    if !form.only {
        let before = &text[..block.start];
        out.push_str(before);
        if !before.split_inclusive('\n').next_back().is_some_and(blank) {
            out.push('\n');
        }
    }
    out.push_str(&rules.format(
        &items,
        &Form {
            unfold: false,
            ..form.clone()
        },
    ));
    if !form.only {
        out.push_str(&text[block.end..]);
    }
    Ok(out)
}

/// Add a `Signed-off-by` line, in a paragraph with other trailers. With
/// `before`, comments at the end stay behind it.
pub(crate) fn sign(repo: &Repo, message: &str, line: &str, before: bool) -> Res<String> {
    let (rules, _) = Rules::load(&repo.config)?;
    let at = if before {
        without_tail(message, &rules.comment)
    } else {
        message.len()
    };
    let (text, rest) = message.split_at(at);
    let mut out = text.to_string();
    if rest.is_empty() && !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    let line = format!("{line}\n");
    let last = if out == line {
        Some(line.clone())
    } else {
        footer(&rules, &out)
    };
    match &last {
        Some(last) if *last == line => {}
        Some(_) => out.push_str(&line),
        None => {
            out.push_str(match out.as_str() {
                "" => "\n\n",
                text if text.len() == 1 || !text.ends_with("\n\n") => "\n",
                _ => "",
            });
            out.push_str(&line);
        }
    }
    Ok(out + rest)
}

/// The last of the trailers of a message.
fn footer(rules: &Rules, message: &str) -> Option<String> {
    let block = rules.find(message, false);
    if block.items.is_empty() {
        return None;
    }
    message[block.start..block.end]
        .split_inclusive('\n')
        .rfind(|l| !l.starts_with(&rules.comment) && !blank(l))
        .map(str::to_string)
}

/// Add the line that tells where a commit was picked from.
pub(crate) fn origin(repo: &Repo, message: &str, line: &str) -> Res<String> {
    let (rules, _) = Rules::load(&repo.config)?;
    let mut out = message.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if footer(&rules, &out).is_none() {
        out.push('\n');
    }
    out.push_str(&format!("{line}\n"));
    Ok(out)
}

/// `--trailer` of `commit`, `tag` and `rebase`.
pub(crate) async fn add(repo: &Repo, message: &str, new: &[String]) -> Res<String> {
    let (rules, warnings) = Rules::load(&repo.config)?;
    repo.host.err(warnings).await?;
    let new: Vec<Given> = new
        .iter()
        .map(|t| Given {
            text: t.clone(),
            act: Vec::new(),
        })
        .collect();
    let mut message = message.to_string();
    if !message.is_empty() && !message.ends_with('\n') {
        message.push('\n');
    }
    amend(
        &repo.host,
        &rules,
        &message,
        &new,
        &Form::default(),
        false,
        false,
    )
    .await
}

pub(crate) async fn interpret(host: &Host, config: &Config, args: &[String]) -> Res<i32> {
    use crate::args::{Unknown, parse, usage};
    let given = parse(
        "interpret-trailers",
        "in-place trim-empty where= no-where! if-exists= no-if-exists! if-missing= no-if-missing! trailer= no-trailer! \
         only-trailers only-input unfold parse! no-divider! divider!",
        args,
        Unknown::Error,
    )?;
    let mut act: Vec<(&'static str, String)> = Vec::new();
    let mut new: Vec<Given> = Vec::new();
    for (name, value) in &given.given {
        let field = match name.trim_start_matches("no-") {
            "where" => "where",
            "if-exists" => "ifexists",
            "if-missing" => "ifmissing",
            "trailer" if name.starts_with("no-") => {
                new.clear();
                continue;
            }
            "trailer" => {
                new.push(Given {
                    text: value.clone().unwrap_or_default(),
                    act: act.clone(),
                });
                continue;
            }
            _ => continue,
        };
        act.retain(|(n, _)| *n != field);
        if let Some(value) = value.as_ref().filter(|_| !name.starts_with("no-")) {
            if !DEFAULT.clone().set(field, value) {
                return Err(crate::error::GitError::silent(129));
            }
            act.push((field, value.clone()));
        }
    }
    let all = given.has("parse");
    let form = Form {
        only: given.has("only-trailers") || all,
        unfold: given.has("unfold") || all,
        trim_empty: given.has("trim-empty"),
        ..Form::default()
    };
    let input = given.has("only-input") || all;
    if input && !new.is_empty() {
        return Err(usage(
            "interpret-trailers",
            "fatal: --trailer with --only-input does not make sense\n\n",
        ));
    }
    let in_place = given.has("in-place");
    if in_place && given.args.is_empty() {
        crate::error::bail!("no input file given for in-place editing");
    }
    let (rules, warnings) = Rules::load(config)?;
    host.err(warnings).await?;
    let divider = given.last_of(&["no-divider", "divider"]) != Some("no-divider");
    let files: Vec<Option<&String>> = if given.args.is_empty() {
        vec![None]
    } else {
        given.args.iter().map(Some).collect()
    };
    for file in files {
        let bytes = match file {
            Some(name) => {
                let path = host.resolve(name);
                match host.stat(&path).await? {
                    None => crate::error::bail!(
                        "could not read input file '{name}': No such file or directory"
                    ),
                    Some(meta) if in_place && !meta.file_type.is_file() => {
                        return Err(GitError::Exit {
                            code: 128,
                            message: format!("error: file {name} is not a regular file\n"),
                        });
                    }
                    Some(meta) if in_place && meta.mode & 0o200 == 0 => {
                        return Err(GitError::Exit {
                            code: 128,
                            message: format!("error: file {name} is not writable by user\n"),
                        });
                    }
                    Some(_) => host.read(&path).await?,
                }
            }
            None => host.read_stdin().await?,
        };
        let mut text = crate::object::text(&bytes);
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let text = amend(host, &rules, &text, &new, &form, divider, input).await?;
        let bytes = crate::object::bytes(&text);
        match file.filter(|_| in_place) {
            Some(path) => host.write(&host.resolve(path), &bytes).await?,
            None => host.out(bytes).await?,
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_block() {
        let rules = Rules::default();
        assert_eq!(
            rules.pairs("s\n\nb\n\nA: 1\nB: 2\n  more\n"),
            [("A".into(), "1".into()), ("B".into(), "2 more".into())]
        );
        assert!(rules.pairs("s\n\nnot a trailer block\n").is_empty());
        assert!(rules.pairs("A: title\n").is_empty());
        // Real trailers next to a few other lines.
        let mixed = "s\n\nSigned-off-by: a <a>\nsome text\nother\n";
        assert_eq!(rules.pairs(mixed).len(), 1);
        assert!(rules.pairs(&format!("{mixed}x\ny\n")).is_empty());
        assert!(rules.pairs("s\n\nsee https://example.com\n").is_empty());
    }

    #[test]
    fn a_tail_is_left_alone() {
        assert_eq!(without_tail("a\n\n# x\n", "#"), 2);
        assert_eq!(without_tail("a\nConflicts:\n\tb\n", "#"), 2);
        assert_eq!(without_tail("a\n", "#"), 2);
    }

    #[test]
    fn placeholder_options() {
        let rules = Rules::default();
        let message = "s\n\nA: 1\nB: 2\n";
        let show = |options: &str| rules.placeholder(message, options);
        assert_eq!(show("").as_deref(), Ok("A: 1\nB: 2\n"));
        assert_eq!(show("key=a").as_deref(), Ok("A: 1\n"));
        assert_eq!(show("key=a,valueonly,separator=%x2C").as_deref(), Ok("1"));
        assert_eq!(
            show("separator=%x2C ,key_value_separator=%n").as_deref(),
            Ok("A\n1, B\n2")
        );
        assert_eq!(show("nope").as_deref(), Err(&"nope".to_string()));
        assert_eq!(literal("%%%x2c%z"), "%,%z");
    }
}
