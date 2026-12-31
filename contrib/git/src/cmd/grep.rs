//! `grep`, and the patterns that `log` shares with it.

use std::sync::Arc;

use regex::bytes::{Regex as Bytes, RegexBuilder as BytesBuilder};

use crate::args::{Parsed, Unknown, parse, usage};
use crate::diff::{is_binary, list_tree};
use crate::error::{GitError, Res, bail, fatal};
use crate::hash::Oid;
use crate::host::Host;
use crate::ignore::Ignore;
use crate::index::Index;
use crate::patch::Finder;
use crate::repo::{Globals, Repo};
use crate::work::{AT_ONCE, Untracked};

/// A pattern in the syntax of the `regex` crate. `kind`: the option that
/// names the syntax it is in.
pub(crate) fn translate(pattern: &str, kind: &str) -> String {
    match kind {
        "fixed-strings" => return regex::escape(pattern),
        "perl-regexp" => return pattern.to_string(),
        _ => {}
    }
    let extended = kind == "extended-regexp";
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    // A `*` with nothing before it stands for itself.
    let mut start = true;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        let was_start = std::mem::replace(&mut start, false);
        match c {
            '\\' => {
                let Some(&next) = chars.get(i) else {
                    out.push_str("\\\\");
                    break;
                };
                i += 1;
                match next {
                    '(' | '|' if !extended => {
                        out.push(next);
                        start = true;
                    }
                    ')' | '{' | '}' | '+' | '?' if !extended => out.push(next),
                    '<' => out.push_str(r"\b{start}"),
                    '>' => out.push_str(r"\b{end}"),
                    'w' | 'W' | 's' | 'S' | 'b' | 'B' => {
                        out.push('\\');
                        out.push(next);
                    }
                    '`' => out.push_str(r"\A"),
                    '\'' => out.push_str(r"\z"),
                    c => out.push_str(&regex::escape(&c.to_string())),
                }
            }
            '[' => i = bracket(&chars, i, &mut out),
            '*' if was_start && !extended => out.push_str(r"\*"),
            '(' | '|' if extended => {
                out.push(c);
                start = true;
            }
            '^' => {
                let anchor = extended || was_start;
                out.push_str(if anchor { "^" } else { r"\^" });
                start = anchor;
            }
            '$' => {
                let last = i == chars.len()
                    || (chars[i] == '\\' && matches!(chars.get(i + 1), Some(')' | '|')));
                out.push_str(if extended || last { "$" } else { r"\$" });
            }
            '{' if extended => {
                // A brace that counts nothing is only a brace.
                let end = chars[i..].iter().position(|c| *c == '}');
                let counts = end.is_some_and(|e| {
                    e > 0
                        && chars[i..i + e]
                            .iter()
                            .all(|c| c.is_ascii_digit() || *c == ',')
                });
                out.push_str(if counts { "{" } else { r"\{" });
            }
            '(' | ')' | '{' | '}' | '+' | '?' | '|' if !extended => {
                out.push('\\');
                out.push(c);
            }
            '.' | '*' | '+' | '?' | ')' | '}' => out.push(c),
            c => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    out
}

/// Copy a bracket expression. Gives the position after it.
fn bracket(chars: &[char], from: usize, out: &mut String) -> usize {
    let mut i = from;
    let mut set = String::from("[");
    if chars.get(i) == Some(&'^') {
        set.push('^');
        i += 1;
    }
    let first = i;
    while let Some(&c) = chars.get(i) {
        if c == ']' && i > first {
            out.push_str(&set);
            out.push(']');
            return i + 1;
        }
        if c == '[' && chars.get(i + 1) == Some(&':') {
            let rest: String = chars[i..].iter().collect();
            if let Some(end) = rest.find(":]") {
                set.push_str(&rest[..end + 2]);
                i += rest[..end + 2].chars().count();
                continue;
            }
        }
        if c == '-' {
            // A range only between two characters.
            let edge = i == first || chars.get(i + 1) == Some(&']');
            set.push_str(if edge { r"\-" } else { "-" });
        } else if "[]\\&~^".contains(c) {
            set.push('\\');
            set.push(c);
        } else {
            set.push(c);
        }
        i += 1;
    }
    out.push_str(r"\[");
    from
}

const SIZE: usize = 2 << 20;

pub(crate) fn compile(pattern: &str, fold: bool) -> Res<regex::Regex> {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(fold)
        .size_limit(SIZE)
        .build()
        .map_err(|e| bad(pattern, &e))
}

/// An extended expression, as `regcomp` takes it.
pub(crate) fn extended(pattern: &str) -> Res<regex::Regex> {
    compile(&translate(pattern, "extended-regexp"), false)
}

fn bad(pattern: &str, error: &regex::Error) -> GitError {
    let why = match error {
        regex::Error::CompiledTooBig(_) => "Regular expression too big".to_string(),
        _ if pattern.contains("(?") => "look-around and backreferences are not supported".into(),
        e => e
            .to_string()
            .lines()
            .last()
            .unwrap_or("")
            .trim_start_matches("error: ")
            .to_string(),
    };
    fatal!("command line, '{pattern}': {why}")
}

enum Expr {
    Match(usize),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

/// Columns of the first match, of patterns and of those behind `--not`.
type Columns = [Option<usize>; 2];

impl Expr {
    fn eval(&self, line: &[u8], regexes: &[Bytes], columns: &mut Columns) -> bool {
        match self {
            Self::Match(n) => {
                let found = regexes[*n].find(line).map(|m| m.start());
                if let Some(at) = found {
                    columns[0] = Some(columns[0].map_or(at, |c| c.min(at)));
                }
                found.is_some()
            }
            Self::Not(e) => {
                columns.swap(0, 1);
                let hit = !e.eval(line, regexes, columns);
                columns.swap(0, 1);
                hit
            }
            Self::And(a, b) => a.eval(line, regexes, columns) && b.eval(line, regexes, columns),
            Self::Or(a, b) => {
                let first = a.eval(line, regexes, columns);
                b.eval(line, regexes, columns) || first
            }
        }
    }
}

/// The words of `-e a --and \( -e b --or -e c \)`.
#[derive(Clone, Debug, PartialEq)]
enum Token {
    Pattern(usize),
    And,
    Or,
    Not,
    Open,
    Close,
}

fn expression(tokens: &[Token], at: &mut usize, depth: usize) -> Res<Option<Expr>> {
    if depth > 50 {
        bail!("pattern expression is nested too deep");
    }
    let left = conjunction(tokens, at, depth)?;
    let Some(left) = left else { return Ok(None) };
    if matches!(tokens.get(*at), None | Some(Token::Close)) {
        return Ok(Some(left));
    }
    if tokens[*at] == Token::Or {
        *at += 1;
    }
    // Not nested in fact, so without a limit of its own: turned into a loop
    // by the caller's list of alternatives.
    let mut all = vec![left];
    loop {
        match conjunction(tokens, at, depth)? {
            Some(next) => all.push(next),
            None => bail!("not a pattern expression {}", word(tokens.get(*at))),
        }
        match tokens.get(*at) {
            None | Some(Token::Close) => break,
            Some(Token::Or) => *at += 1,
            _ => {}
        }
    }
    let all = all.into_iter();
    Ok(all.reduce(|a, b| Expr::Or(Box::new(a), Box::new(b))))
}

fn word(token: Option<&Token>) -> &'static str {
    match token {
        Some(Token::And) => "--and",
        Some(Token::Or) => "--or",
        Some(Token::Not) => "--not",
        Some(Token::Open) => "(",
        Some(Token::Close) => ")",
        _ => "",
    }
}

fn conjunction(tokens: &[Token], at: &mut usize, depth: usize) -> Res<Option<Expr>> {
    let mut left = term(tokens, at, depth)?;
    while tokens.get(*at) == Some(&Token::And) {
        let Some(first) = left else {
            bail!("--and not preceded by pattern expression");
        };
        *at += 1;
        let Some(next) = term(tokens, at, depth)? else {
            bail!("--and not followed by pattern expression");
        };
        left = Some(Expr::And(Box::new(first), Box::new(next)));
    }
    Ok(left)
}

fn term(tokens: &[Token], at: &mut usize, depth: usize) -> Res<Option<Expr>> {
    if depth > 50 {
        bail!("pattern expression is nested too deep");
    }
    Ok(match tokens.get(*at) {
        Some(Token::Pattern(n)) => {
            *at += 1;
            Some(Expr::Match(*n))
        }
        Some(Token::Not) => {
            *at += 1;
            if *at == tokens.len() {
                bail!("--not not followed by pattern expression");
            }
            match term(tokens, at, depth + 1)? {
                Some(e) => Some(Expr::Not(Box::new(e))),
                None => bail!("--not followed by non pattern expression"),
            }
        }
        Some(Token::Open) => {
            *at += 1;
            let inner = expression(tokens, at, depth + 1)?;
            if tokens.get(*at) != Some(&Token::Close) {
                bail!("unmatched ( for expression group");
            }
            *at += 1;
            inner
        }
        _ => None,
    })
}

/// The colors, all empty where there are none.
#[derive(Default)]
struct Colors {
    on: bool,
    context: String,
    file: String,
    function: String,
    line: String,
    column: String,
    match_context: String,
    match_selected: String,
    selected: String,
    mark: String,
}

impl Colors {
    fn new(config: &crate::config::Config) -> Res<Self> {
        let get = |names: &[&str], usual: &str| -> Res<String> {
            // The one that comes last, as each replaces the one before.
            let found = config
                .entries
                .iter()
                .rev()
                .find(|e| names.iter().any(|n| e.key == format!("color.grep.{n}")));
            let Some(spec) = found.and_then(|e| e.value.as_deref()) else {
                return Ok(usual.to_string());
            };
            match crate::pretty::color_code(spec) {
                Some(code) => Ok(code),
                None => bail!("bad config variable 'color.grep.{}'", names[0]),
            }
        };
        Ok(Self {
            on: true,
            context: get(&["context"], "")?,
            file: get(&["filename"], "\x1b[35m")?,
            function: get(&["function"], "")?,
            line: get(&["linenumber"], "\x1b[32m")?,
            column: get(&["column"], "\x1b[32m")?,
            match_context: get(&["matchcontext", "match"], "\x1b[1;31m")?,
            match_selected: get(&["matchselected", "match"], "\x1b[1;31m")?,
            selected: get(&["selected"], "")?,
            mark: get(&["separator"], "\x1b[36m")?,
        })
    }
}

fn paint(out: &mut Vec<u8>, color: &str, text: &[u8]) {
    if color.is_empty() {
        out.extend_from_slice(text);
    } else {
        out.extend_from_slice(color.as_bytes());
        out.extend_from_slice(text);
        out.extend_from_slice(b"\x1b[m");
    }
}

/// What is shown of one file.
struct Page<'a> {
    grep: &'a Grep,
    name: &'a str,
    lines: &'a [&'a [u8]],
    finder: &'a Finder,
    out: Vec<u8>,
    /// Counted from 1.
    last_shown: usize,
}

impl Page<'_> {
    fn mark(&mut self, sign: char) {
        if self.grep.nul {
            self.out.push(0);
        } else {
            let text = [sign as u8];
            paint(&mut self.out, &self.grep.colors.mark, &text);
        }
    }

    fn head(&mut self, n: usize, column: usize, sign: char) {
        let grep = self.grep;
        if grep.heading && self.last_shown == 0 {
            paint(&mut self.out, &grep.colors.file, self.name.as_bytes());
            self.out.push(b'\n');
        }
        self.last_shown = n;
        if !grep.heading && grep.names {
            paint(&mut self.out, &grep.colors.file, self.name.as_bytes());
            self.mark(sign);
        }
        if grep.number {
            paint(&mut self.out, &grep.colors.line, n.to_string().as_bytes());
            self.mark(sign);
        }
        if grep.column && column > 0 {
            let text = column.to_string();
            paint(&mut self.out, &grep.colors.column, text.as_bytes());
            self.mark(sign);
        }
    }

    fn between(&mut self) {
        paint(&mut self.out, &self.grep.colors.mark, b"--");
        self.out.push(b'\n');
    }

    fn line(&mut self, n: usize, column: usize, sign: char) {
        let grep = self.grep;
        if grep.break_ && self.last_shown == 0 {
            self.out.push(b'\n');
        } else if (grep.before > 0 || grep.after > 0 || grep.whole_function)
            && (self.last_shown == 0 || n > self.last_shown + 1)
        {
            self.between();
        }
        if !grep.only {
            self.head(n, column, sign);
        }
        let line = self.lines[n - 1];
        let (found, plain) = match sign {
            ':' => (&grep.colors.match_selected, &grep.colors.selected),
            '=' => (&grep.colors.match_context, &grep.colors.function),
            _ => (&grep.colors.match_context, &grep.colors.context),
        };
        let mut at = 0;
        while (grep.colors.on || grep.only) && at < line.len() {
            let next = grep
                .regexes
                .iter()
                .filter_map(|r| r.find_at(line, at))
                .min_by_key(|m| (m.start(), std::cmp::Reverse(m.end())));
            let Some(next) = next.filter(|m| !m.is_empty()) else {
                break;
            };
            if grep.only {
                self.head(n, next.start() + 1, sign);
            } else if next.start() > at {
                paint(&mut self.out, plain, &line[at..next.start()]);
            }
            paint(&mut self.out, found, next.as_bytes());
            if grep.only {
                self.out.push(b'\n');
            }
            at = next.end();
        }
        if !grep.only {
            if at < line.len() {
                paint(&mut self.out, plain, &line[at..]);
            }
            self.out.push(b'\n');
        }
    }

    fn is_function(&self, n: usize) -> bool {
        self.finder.find(self.lines[n - 1]).is_some()
    }

    fn function_line(&mut self, before: usize) {
        for n in (self.last_shown + 1..before).rev() {
            if self.is_function(n) {
                self.line(n, 0, '=');
                break;
            }
        }
    }

    fn above(&mut self, hit: usize) {
        let grep = self.grep;
        let near = hit
            .saturating_sub(grep.before)
            .max(self.last_shown + 1)
            .max(1);
        let mut from = near;
        let mut function = 0;
        let mut wants_function = grep.function;
        // Lines right above a function belong to it.
        let mut wants_comment = false;
        if grep.whole_function {
            if self.is_function(hit) {
                wants_comment = true;
            } else {
                wants_function = true;
            }
            from = self.last_shown + 1;
        }
        let mut n = hit;
        while n > from {
            n -= 1;
            if wants_comment && (blank(self.lines[n - 1]) || self.is_function(n)) {
                wants_comment = false;
                from = near;
                if n < from {
                    n += 1;
                    break;
                }
            }
            if wants_function && self.is_function(n) {
                function = n;
                wants_function = false;
                if grep.whole_function {
                    wants_comment = true;
                } else {
                    from = near;
                }
            }
        }
        if grep.function && wants_function {
            self.function_line(n);
        }
        for n in n..hit {
            self.line(n, 0, if n == function { '=' } else { '-' });
        }
    }
}

fn blank(line: &[u8]) -> bool {
    line.iter().all(u8::is_ascii_whitespace)
}

struct Grep {
    regexes: Vec<Bytes>,
    expr: Expr,
    every: bool,
    invert: bool,
    number: bool,
    column: bool,
    only: bool,
    count: bool,
    list: Option<bool>,
    quiet: bool,
    text: bool,
    skip_binary: bool,
    before: usize,
    after: usize,
    function: bool,
    whole_function: bool,
    names: bool,
    heading: bool,
    break_: bool,
    nul: bool,
    max: usize,
    max_depth: Option<usize>,
    full: bool,
    colors: Colors,
    shown: std::sync::atomic::AtomicBool,
}

const OPTIONS: &str = "# cached! no-index! index untracked! exclude-standard recurse-submodules parent-basename= \
    v|invert-match i|ignore-case w|word-regexp a|text I! textconv r|recursive max-depth= E|extended-regexp! \
    G|basic-regexp! F|fixed-strings! P|perl-regexp! n|line-number column h! H! full-name l|files-with-matches \
    name-only L|files-without-match z|null o|only-matching c|count color? break heading C|context= \
    B|before-context= A|after-context= threads= p|show-function W|function-context f= e= and! or! not! (! )! \
    q|quiet all-match! O|open-files-in-pager? m|max-count= ext-grep";

/// Take apart `-e a --and -e b` with their order.
fn read(args: &[String]) -> Res<(Parsed, Vec<Token>, Vec<String>)> {
    // `\(` and `\)` arrive as arguments of their own; mark them as options.
    let mut patterns = Vec::new();
    let mut tokens = Vec::new();
    let mut rest = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut pattern = |tokens: &mut Vec<Token>, text: &str| {
            for line in text.split('\n') {
                patterns.push(line.to_string());
                tokens.push(Token::Pattern(patterns.len() - 1));
            }
        };
        match arg.as_str() {
            "--" => {
                rest.push(arg.clone());
                rest.extend(args.by_ref().cloned());
            }
            "--and" => tokens.push(Token::And),
            "--or" => tokens.push(Token::Or),
            "--not" => tokens.push(Token::Not),
            "(" => tokens.push(Token::Open),
            ")" => tokens.push(Token::Close),
            "-e" => match args.next() {
                Some(text) => pattern(&mut tokens, text),
                None => return Err(GitError::error(129, "switch `e' requires a value")),
            },
            // Options whose value is the next argument.
            "-A" | "-B" | "-C" | "-m" | "-f" | "--context" | "--before-context"
            | "--after-context" | "--max-depth" | "--max-count" | "--threads" => {
                rest.push(arg.clone());
                rest.extend(args.next().cloned());
            }
            a if a.starts_with("-e") && a.len() > 2 => pattern(&mut tokens, &a[2..]),
            // `-ne pattern`
            a if a.len() > 2
                && a.starts_with('-')
                && !a.starts_with("--")
                && a.ends_with('e')
                && a[1..a.len() - 1]
                    .chars()
                    .all(|c| "viwaIrEGFPnhHlLzocpWq".contains(c)) =>
            {
                rest.push(a[..a.len() - 1].to_string());
                match args.next() {
                    Some(text) => pattern(&mut tokens, text),
                    None => return Err(GitError::error(129, "switch `e' requires a value")),
                }
            }
            _ => rest.push(arg.clone()),
        }
    }
    Ok((
        parse("grep", OPTIONS, &rest, Unknown::Error)?,
        tokens,
        patterns,
    ))
}

impl Grep {
    async fn new(
        host: &Host,
        config: &crate::config::Config,
        given: &mut Parsed,
        mut tokens: Vec<Token>,
        mut patterns: Vec<String>,
    ) -> Res<Self> {
        for file in given.values("f") {
            let text = match file.as_str() {
                "-" => host.read_stdin().await?,
                path => match host.read_opt(&host.resolve(path)).await? {
                    Some(text) => text,
                    None => bail!("cannot open '{path}': No such file or directory"),
                },
            };
            for line in String::from_utf8_lossy(&text).lines() {
                if line.is_empty() {
                    continue;
                }
                tokens.push(Token::Pattern(patterns.len()));
                patterns.push(line.to_string());
            }
        }
        if tokens.is_empty() && given.values("f").is_empty() {
            if given.args.is_empty() || given.dashdash == Some(0) && given.args.is_empty() {
                bail!("no pattern given");
            }
            let first = given.args.remove(0);
            given.dashdash = given.dashdash.map(|n| n.saturating_sub(1));
            for line in first.split('\n') {
                tokens.push(Token::Pattern(patterns.len()));
                patterns.push(line.to_string());
            }
        }
        let kind = given
            .last_of(&[
                "extended-regexp",
                "basic-regexp",
                "fixed-strings",
                "perl-regexp",
            ])
            .or(match config.get("grep.patterntype") {
                Some("extended") => Some("extended-regexp"),
                Some("fixed") => Some("fixed-strings"),
                Some("perl") => Some("perl-regexp"),
                Some("basic") => Some("basic-regexp"),
                None | Some("default") => {
                    (config.bool("grep.extendedregexp") == Some(true)).then_some("extended-regexp")
                }
                Some(other) => bail!("bad grep.patterntype argument: {other}"),
            })
            .unwrap_or("basic-regexp");
        let mut regexes = Vec::new();
        for pattern in &patterns {
            let mut text = translate(pattern, kind);
            if given.has("word-regexp") {
                text = format!(r"\b{{start-half}}(?:{text})\b{{end-half}}");
            }
            regexes.push(
                BytesBuilder::new(&text)
                    .case_insensitive(given.has("ignore-case"))
                    // `file` looks at whole texts too.
                    .multi_line(true)
                    .size_limit(SIZE)
                    .build()
                    .map_err(|e| bad(pattern, &e))?,
            );
        }
        let every = given.has("all-match");
        let mut at = 0;
        let expr = match tokens.is_empty() {
            true => Expr::Not(Box::new(Expr::Or(
                Box::new(Expr::Match(0)),
                Box::new(Expr::Not(Box::new(Expr::Match(0)))),
            ))),
            false => match expression(&tokens, &mut at, 0)? {
                Some(e) => e,
                None => bail!(
                    "incomplete pattern expression group: {}",
                    word(tokens.get(at))
                ),
            },
        };
        if at < tokens.len() {
            bail!(
                "incomplete pattern expression group: {}",
                word(tokens.get(at))
            );
        }
        if regexes.is_empty() {
            regexes.push(Bytes::new("").map_err(|e| bad("", &e))?);
        }
        let number = |name: &str| -> Res<Option<usize>> {
            let Some(text) = given.value(name) else {
                return Ok(None);
            };
            match crate::config::parse_int(text).and_then(|n| usize::try_from(n).ok()) {
                Some(n) => Ok(Some(n)),
                None => Err(GitError::error(
                    129,
                    format!(
                        "switch `{}' expects a non-negative integer value with an optional k/m/g suffix",
                        name[..1].to_uppercase()
                    ),
                )),
            }
        };
        let both = match given.last_of(&["context", "#"]) {
            Some(name) => number(name)?,
            None => None,
        };
        let list = match given.last_of(&["files-with-matches", "name-only", "files-without-match"])
        {
            Some("files-without-match") => Some(false),
            Some(_) => Some(true),
            None => None,
        };
        let wants_color = match given.last_of(&["color", "no-color"]) {
            Some("color") => !matches!(given.value("color"), Some("never" | "auto")),
            Some(_) => false,
            None => matches!(
                config.get("color.grep").or(config.get("color.ui")),
                Some("always")
            ),
        };
        let colors = match wants_color {
            true => Colors::new(config)?,
            false => Colors::default(),
        };
        Ok(Self {
            regexes,
            expr,
            every,
            invert: given.has("invert-match"),
            number: given
                .flag("line-number")
                .or(config.bool("grep.linenumber"))
                .unwrap_or(false),
            column: given
                .flag("column")
                .or(config.bool("grep.column"))
                .unwrap_or(false),
            only: given.has("only-matching") && !given.has("invert-match"),
            count: given.has("count"),
            list,
            quiet: given.has("quiet"),
            text: given.has("text"),
            skip_binary: given.has("I"),
            before: number("before-context")?.or(both).unwrap_or(0),
            after: number("after-context")?.or(both).unwrap_or(0),
            function: given.has("show-function"),
            whole_function: given.has("function-context"),
            names: given.last_of(&["h", "H"]) != Some("h"),
            heading: given.has("heading"),
            break_: given.has("break"),
            nul: given.has("null"),
            max: given
                .number("max-count")?
                .map_or(usize::MAX, |n| if n < 0 { usize::MAX } else { n as usize }),
            max_depth: match given.last_of(&["recursive", "no-recursive", "max-depth"]) {
                Some("no-recursive") => Some(0),
                Some("max-depth") => given
                    .number("max-depth")?
                    .and_then(|n| usize::try_from(n).ok()),
                _ => None,
            },
            full: given
                .flag("full-name")
                .or(config.bool("grep.fullname"))
                .unwrap_or(false),
            colors,
            shown: false.into(),
        })
    }

    /// Search one file. `name`: as printed. `text`: what the attributes say
    /// about it, if they do.
    async fn file(
        &self,
        host: &Host,
        name: &str,
        data: &[u8],
        text: Option<bool>,
        finder: &Finder,
    ) -> Res<bool> {
        host.tick(1 + data.len() as u64 / 256 * self.regexes.len() as u64)
            .await?;
        let binary = !self.text && !text.unwrap_or_else(|| !is_binary(data));
        if binary && self.skip_binary {
            return Ok(false);
        }
        // Most files have no match: look at the whole text first.
        let simple = !self.invert && matches!(self.expr, Expr::Match(_));
        if simple
            && self.regexes[0]
                .as_str()
                .starts_with(|c: char| c.is_alphanumeric())
            && !self.regexes[0].is_match(data)
        {
            return self.no_match(host, name).await;
        }
        let mut lines: Vec<&[u8]> = data.split(|b| *b == b'\n').collect();
        if data.ends_with(b"\n") || data.is_empty() {
            lines.pop();
        }
        let _lease = host.lease(lines.len() * 16)?;
        if self.every
            && !self
                .regexes
                .iter()
                .all(|r| lines.iter().any(|l| r.is_match(l)))
        {
            return self.no_match(host, name).await;
        }
        let mut page = Page {
            grep: self,
            name,
            lines: &lines,
            finder,
            out: Vec::new(),
            last_shown: 0,
        };
        let marks = self.before > 0 || self.after > 0 || self.break_ || self.whole_function;
        let (mut count, mut last_hit) = (0, 0);
        let mut in_function = false;
        let mut looked = 0;
        for n in 1..=lines.len() {
            let mut columns = [None, None];
            let hit = self.expr.eval(lines[n - 1], &self.regexes, &mut columns) != self.invert;
            if self.list == Some(false) {
                if hit {
                    return Ok(false);
                }
                continue;
            }
            if hit && count < self.max {
                count += 1;
                if self.quiet {
                    return Ok(true);
                }
                if self.list.is_some() {
                    host.out(self.name_line(name)).await?;
                    return Ok(true);
                }
                if self.count {
                    continue;
                }
                if binary {
                    page.out.extend_from_slice(b"Binary file ");
                    paint(&mut page.out, &self.colors.file, name.as_bytes());
                    page.out.extend_from_slice(b" matches\n");
                    last_hit = n;
                    break;
                }
                if self.before > 0 || self.whole_function {
                    page.above(n);
                } else if self.function {
                    page.function_line(n);
                }
                page.line(n, columns[usize::from(self.invert)].unwrap_or(0) + 1, ':');
                last_hit = n;
                in_function = self.whole_function;
            } else {
                if in_function && looked < n {
                    // Empty lines at the end are not part of a function.
                    looked = n;
                    while looked <= lines.len() && blank(lines[looked - 1]) {
                        looked += 1;
                    }
                    in_function = looked <= lines.len() && !page.is_function(looked);
                }
                if in_function || last_hit > 0 && n <= last_hit + self.after {
                    page.line(n, columns[0].map_or(0, |c| c + 1), '-');
                }
            }
            if page.out.len() > 1 << 16 {
                self.flush(host, &mut page.out, marks).await?;
            }
        }
        if self.quiet && self.list.is_none() {
            return Ok(false);
        }
        if self.list == Some(false) {
            return self.no_match(host, name).await;
        }
        if self.count && count > 0 {
            if self.names {
                paint(&mut page.out, &self.colors.file, name.as_bytes());
                page.mark(':');
            }
            page.out.extend_from_slice(format!("{count}\n").as_bytes());
            host.out(page.out).await?;
            return Ok(true);
        }
        self.flush(host, &mut page.out, marks).await?;
        Ok(last_hit > 0)
    }

    /// Upstream puts a mark before each file and then takes away the first
    /// line of all, whatever that is.
    async fn flush(&self, host: &Host, out: &mut Vec<u8>, marks: bool) -> Res<()> {
        if out.is_empty() {
            return Ok(());
        }
        let mut text = std::mem::take(out);
        if marks && !self.shown.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let end = text.iter().position(|b| *b == b'\n').map_or(0, |n| n + 1);
            text.drain(..end);
        }
        host.out(text).await
    }

    fn name_line(&self, name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        paint(&mut out, &self.colors.file, name.as_bytes());
        out.push(if self.nul { 0 } else { b'\n' });
        out
    }

    async fn finder(&self, repo: &Repo, path: &str) -> Res<Finder> {
        match self.function || self.whole_function {
            true => repo.function_finder(path).await,
            false => Ok(Finder::default()),
        }
    }

    async fn no_match(&self, host: &Host, name: &str) -> Res<bool> {
        if self.list == Some(false) {
            if !self.quiet {
                host.out(self.name_line(name)).await?;
            }
            return Ok(true);
        }
        Ok(false)
    }
}

/// Whether a file is text, where attributes say so.
async fn is_text(repo: &Repo, path: &str) -> Res<Option<bool>> {
    Ok(match repo.attrs_of(path).await?.get("diff") {
        Some(crate::ignore::Attr::Set) => Some(true),
        Some(crate::ignore::Attr::Unset) => Some(false),
        Some(crate::ignore::Attr::Value(driver)) => repo
            .config
            .bool(&format!("diff.{driver}.binary"))
            .map(|b| !b),
        _ => None,
    })
}

fn no_path(path: &str) -> GitError {
    GitError::fatal(format!(
        "{path}: no such path in the working tree.\nUse 'git <command> -- <path>...' to specify paths that do not exist locally."
    ))
}

/// One of these at a time.
fn alone(given: &Parsed) -> Res<()> {
    let found: Vec<&str> = ["no-index", "untracked", "cached"]
        .into_iter()
        .filter(|o| given.has(o))
        .collect();
    match found[..] {
        [a, b] => bail!("options '--{a}' and '--{b}' cannot be used together"),
        [a, b, c] => bail!("options '--{a}', '--{b}', and '--{c}' cannot be used together"),
        _ => Ok(()),
    }
}

pub(crate) async fn grep(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let (mut given, tokens, patterns) = read(args)?;
    if given.has("open-files-in-pager") {
        bail!("option '-O' is not supported");
    }
    let repo = &*repo;
    let grep = Grep::new(&repo.host, &repo.config, &mut given, tokens, patterns).await?;
    let everywhere = given.has("no-index");
    // Trees come before paths.
    let mut trees: Vec<(String, Oid)> = Vec::new();
    let end = given.dashdash.unwrap_or(given.args.len());
    let revs = !everywhere && !given.has("untracked");
    if !revs && given.dashdash.is_some_and(|n| n > 0) {
        bail!("--no-index or --untracked cannot be used with revs");
    }
    let mut at = 0;
    while at < end && revs {
        let arg = &given.args[at];
        let Some(oid) = repo.try_rev(arg).await? else {
            if given.dashdash.is_some() {
                bail!("unable to resolve revision: {arg}");
            }
            break;
        };
        trees.push((arg.clone(), oid));
        at += 1;
    }
    let mut paths = given.args[at..].to_vec();
    if given.dashdash.is_none() {
        for (n, path) in paths.iter().enumerate() {
            let full = repo.host.resolve(path);
            if !crate::ignore::has_glob(path)
                && !path.starts_with(':')
                && repo.host.lstat(&full).await?.is_none()
            {
                return Err(if revs && n == 0 {
                    super::revargs::unknown(path)
                } else {
                    no_path(path)
                });
            }
        }
    }
    if paths.is_empty() && !repo.prefix.is_empty() {
        paths.push(".".into());
    }
    let spec = repo.pathspec(&paths)?;
    if grep.max == 0 {
        return Ok(1);
    }
    alone(&given)?;
    let wanted = |path: &str| spec.matches_near(path, grep.max_depth);
    let show = |path: &str| {
        let name = if grep.full {
            path.to_string()
        } else {
            crate::repo::relative(&repo.prefix, path)
        };
        if grep.nul { name } else { repo.quote(&name) }
    };
    let mut hit = false;
    if revs && given.flag("exclude-standard").is_some() {
        bail!("--[no-]exclude-standard cannot be used for tracked contents");
    }
    if !trees.is_empty() {
        if given.has("cached") {
            bail!("both --cached and trees are given");
        }
        for (name, oid) in &trees {
            let header = repo.odb.header(oid).await?;
            if header.is_some_and(|h| h.0 == crate::object::Kind::Blob) {
                let data = repo.odb.blob(oid).await?;
                let finder = Finder::default();
                hit |= grep
                    .file(&repo.host, name, &data.data, None, &finder)
                    .await?;
                if hit && grep.quiet {
                    return Ok(0);
                }
                continue;
            }
            for side in list_tree(repo, repo.tree_of(*oid).await?, "").await? {
                if !is_file(side.mode) || !wanted(&side.path) {
                    continue;
                }
                let blob = repo.odb.blob(&side.oid).await?;
                let shown = format!("{name}:{}", show(&side.path));
                let text = is_text(repo, &side.path).await?;
                let finder = grep.finder(repo, &side.path).await?;
                hit |= grep
                    .file(&repo.host, &shown, &blob.data, text, &finder)
                    .await?;
                if hit && grep.quiet {
                    return Ok(0);
                }
            }
        }
        return Ok(i32::from(!hit));
    }
    let mut files: Vec<(String, Option<Oid>)> = Vec::new();
    if everywhere {
        let ignore = match given.has("exclude-standard") {
            true => Some(Ignore::load(repo, true, &[]).await?),
            false => None,
        };
        let top = repo.top()?.to_path_buf();
        for path in all_files(&repo.host, &top, "").await? {
            let left_out = match &ignore {
                Some(ignore) => ignore.is_ignored(&path, false).await?,
                None => false,
            };
            if wanted(&path) && !left_out {
                files.push((path, None));
            }
        }
    } else {
        let index = Index::load(repo).await?;
        let cached = given.has("cached");
        for entry in &index.entries {
            repo.host.tick(1).await?;
            if !is_file(entry.mode) || !wanted(&entry.path) {
                continue;
            }
            if files.last().is_some_and(|f| *f.0 == *entry.path) {
                continue;
            }
            let from_index = cached || entry.has(crate::index::ASSUME_VALID);
            if from_index && (entry.stage > 0 || entry.has(crate::index::INTENT))
                || !cached && entry.has(crate::index::SKIP_WORKTREE)
            {
                continue;
            }
            files.push((entry.path.to_string(), from_index.then_some(entry.oid)));
        }
        if given.has("untracked") {
            let standard = given.flag("exclude-standard") != Some(false);
            let ignore = Ignore::load(repo, standard, &[]).await?;
            let options = Untracked {
                all: true,
                ..Default::default()
            };
            for path in repo.untracked(&index, &spec, &ignore, options).await?.0 {
                if wanted(&path) {
                    files.push((path, None));
                }
            }
            files.sort();
        }
    }
    for some in files.chunks(AT_ONCE) {
        let paths: Vec<&str> = some
            .iter()
            .filter(|f| f.1.is_none())
            .map(|f| &*f.0)
            .collect();
        let mut read = repo.read_work_files(&paths).await?.into_iter();
        for (path, oid) in some {
            let data = match oid {
                Some(oid) => repo.odb.blob(oid).await?.data.clone(),
                None => match read.next().flatten() {
                    Some(data) => data,
                    None => continue,
                },
            };
            let _lease = repo.host.lease(data.len())?;
            let text = is_text(repo, path).await?;
            let finder = grep.finder(repo, path).await?;
            hit |= grep
                .file(&repo.host, &show(path), &data, text, &finder)
                .await?;
            if hit && grep.quiet {
                return Ok(0);
            }
        }
    }
    Ok(i32::from(!hit))
}

fn is_file(mode: u32) -> bool {
    mode & 0o170000 == 0o100000
}

/// All files below a directory, in order, but those of repositories.
async fn all_files(host: &Host, dir: &std::path::Path, name: &str) -> Res<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), name.to_string())];
    while let Some((path, name)) = stack.pop() {
        for entry in host.list(&path).await? {
            host.tick(1).await?;
            if entry.name == ".git" || entry.metadata.file_type.is_symlink() {
                continue;
            }
            let name = crate::index::join(&name, &entry.name);
            if entry.metadata.file_type.is_dir() {
                stack.push((bashkit::vfs_join(&path, &entry.name), name));
            } else {
                out.push(name);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Without a repository.
pub(crate) async fn no_index(host: &Arc<Host>, args: &[String], globals: &Globals) -> Res<i32> {
    let (mut given, tokens, patterns) = read(args)?;
    if !given.has("no-index") && globals.git_dir.is_some() {
        return Err(usage("grep", ""));
    }
    let config = crate::config::Config::everything(host, None, &globals.config).await?;
    if !given.has("no-index") && config.bool("grep.fallbacktonoindex") != Some(true) {
        bail!("not a git repository (or any of the parent directories): .git");
    }
    let grep = Grep::new(host, &config, &mut given, tokens, patterns).await?;
    if given.dashdash.is_some_and(|n| n > 0) {
        bail!("--no-index or --untracked cannot be used with revs");
    }
    let mut starts = Vec::new();
    for arg in &given.args {
        if given.dashdash.is_none()
            && !crate::ignore::has_glob(arg)
            && host.lstat(&host.resolve(arg)).await?.is_none()
        {
            return Err(no_path(arg));
        }
        match crate::pathspec::normalize("", arg) {
            Some(path) if !arg.starts_with('/') => starts.push(path),
            _ => bail!("'{arg}' is outside the directory tree"),
        }
    }
    if starts.is_empty() {
        starts.push(String::new());
    }
    if grep.max == 0 {
        return Ok(1);
    }
    alone(&given)?;
    let near = |below: &str| {
        let depth = below.trim_start_matches('/').matches('/').count();
        grep.max_depth.is_none_or(|most| depth <= most)
    };
    let mut hit = false;
    for path in all_files(host, &host.resolve("."), "").await? {
        let wanted = starts.iter().any(|start| {
            if start.is_empty() || *start == path {
                return near(if start.is_empty() { &path } else { "" });
            }
            match path.strip_prefix(start.as_str()) {
                Some(below) if below.starts_with('/') => near(below),
                _ => {
                    crate::ignore::has_glob(start)
                        && crate::ignore::wildmatch(start, &path, false, false)
                }
            }
        });
        if !wanted {
            continue;
        }
        let data = host.read(&host.resolve(&path)).await?;
        let _lease = host.lease(data.len())?;
        hit |= grep
            .file(host, &path, &data, None, &Finder::default())
            .await?;
        if hit && grep.quiet {
            return Ok(0);
        }
    }
    Ok(i32::from(!hit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(pattern: &str, kind: &str, text: &str) -> bool {
        compile(&translate(pattern, kind), false)
            .unwrap()
            .is_match(text)
    }

    #[test]
    fn basic_patterns() {
        let kind = "basic-regexp";
        assert!(hit("a(b)", kind, "a(b)"));
        assert!(hit(r"\(ab\)\{2\}", kind, "abab"));
        assert!(!hit(r"\(ab\)\{2\}", kind, "ab"));
        assert!(hit("*x", kind, "*x"));
        assert!(hit(r"a\|b", kind, "b"));
        assert!(!hit("a|b", kind, "b"));
        assert!(hit("a+", kind, "a+") && !hit("a+", kind, "aa"));
        assert!(hit("a$b^c", kind, "a$b^c"));
        assert!(hit("[]a]", kind, "]") && hit("[^]]", kind, "a"));
        assert!(hit(r"[\]", kind, "\\"));
        assert!(hit("[[:digit:]-]", kind, "-"));
        assert!(hit(r"\<ab\>", kind, "x ab y") && !hit(r"\<ab\>", kind, "xab"));
        assert!(hit("[ab", kind, "[ab"));
    }

    #[test]
    fn extended_patterns() {
        let kind = "extended-regexp";
        assert!(hit("^(ab|c)+$", kind, "abc"));
        assert!(hit("a{2}", kind, "aa") && hit("a{x", kind, "a{x"));
        assert!(hit(r"a\.b", kind, "a.b") && !hit(r"a\.b", kind, "axb"));
        assert!(hit("a.b", "fixed-strings", "a.b") && !hit("a.b", "fixed-strings", "axb"));
    }
}
