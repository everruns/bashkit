//! Options as git's commands take them: long and short, joined or apart,
//! negated with `--no-`, shortened as long as they stay unique.

use crate::error::{GitError, Res};

/// The options of one command. Words apart by spaces:
/// `a|all` a flag, `m|message=` with a value, `u|untracked-files?` with an
/// optional value (joined only), `contains+` with a value unless it is the
/// last argument, `v` a short flag, `#` allows `-<number>`.
/// `!` at the end: there is no `--no-` form.
pub(crate) type Spec<'a> = &'a str;

#[derive(Clone, Copy, PartialEq)]
enum Takes {
    Nothing,
    Value,
    Maybe,
    /// The next argument, if there is one.
    Next,
}

struct Option_<'a> {
    short: Option<char>,
    long: &'a str,
    takes: Takes,
    negates: bool,
}

fn options<'a>(spec: Spec<'a>) -> impl Iterator<Item = Option_<'a>> {
    spec.split_whitespace().filter(|w| *w != "#").map(|word| {
        let (word, negates) = match word.strip_suffix('!') {
            Some(w) => (w, false),
            None => (word, true),
        };
        let (word, takes) = if let Some(w) = word.strip_suffix('=') {
            (w, Takes::Value)
        } else if let Some(w) = word.strip_suffix('?') {
            (w, Takes::Maybe)
        } else if let Some(w) = word.strip_suffix('+') {
            (w, Takes::Next)
        } else {
            (word, Takes::Nothing)
        };
        let (short, long) = match word.split_once('|') {
            Some((s, l)) => (s.chars().next(), l),
            None if word.chars().count() == 1 => (word.chars().next(), word),
            None => (None, word),
        };
        Option_ {
            short,
            long,
            takes,
            negates,
        }
    })
}

/// What was given, in order. An option is known by its long name, or by its
/// letter when it has no other.
#[derive(Debug, Default, Clone)]
pub(crate) struct Parsed {
    pub(crate) given: Vec<(String, Option<String>)>,
    pub(crate) args: Vec<String>,
    /// How many of `args` stood before each of `given`.
    pub(crate) before: Vec<usize>,
    /// How many of `args` stood before `--`, if that was given.
    pub(crate) dashdash: Option<usize>,
}

/// How an unknown option is reported.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unknown {
    Error,
    /// Commands of the `log` family.
    Unrecognized,
    /// Leave everything from the first non-option on alone.
    StopAtArg,
}

impl Parsed {
    pub(crate) fn has(&self, name: &str) -> bool {
        let no = format!("no-{name}");
        self.given
            .iter()
            .rev()
            .find(|(n, _)| n == name || *n == no)
            .is_some_and(|(n, _)| n == name)
    }

    /// `Some(false)` for `--no-name`.
    pub(crate) fn flag(&self, name: &str) -> Option<bool> {
        let no = format!("no-{name}");
        self.given
            .iter()
            .rev()
            .find(|(n, _)| n == name || *n == no)
            .map(|(n, _)| n == name)
    }

    pub(crate) fn count(&self, name: &str) -> usize {
        let no = format!("no-{name}");
        self.given.iter().fold(0, |count, (n, _)| match n {
            n if n == name => count + 1,
            n if *n == no => 0,
            _ => count,
        })
    }

    /// `-v` and `-q`, where each starts over from the other.
    pub(crate) fn verbosity(&self) -> i32 {
        self.given
            .iter()
            .fold(0, |level, (name, _)| match name.as_str() {
                "verbose" => level.max(0) + 1,
                "quiet" => level.min(0) - 1,
                "no-verbose" | "no-quiet" => 0,
                _ => level,
            })
    }

    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        let no = format!("no-{name}");
        self.given
            .iter()
            .rev()
            .find(|(n, _)| n == name || *n == no)
            .and_then(|(_, v)| v.as_deref())
    }

    pub(crate) fn values(&self, name: &str) -> Vec<String> {
        let no = format!("no-{name}");
        let mut out = Vec::new();
        for (n, v) in &self.given {
            if *n == no {
                out.clear();
            } else if n == name {
                out.extend(v.clone());
            }
        }
        out
    }

    /// The last of several options that exclude each other.
    pub(crate) fn last_of(&self, names: &[&str]) -> Option<&str> {
        self.given
            .iter()
            .rev()
            .find(|(n, _)| names.contains(&n.as_str()))
            .map(|(n, _)| n.as_str())
    }

    pub(crate) fn number(&self, name: &str) -> Res<Option<i64>> {
        match self.value(name) {
            None => Ok(None),
            Some(v) => crate::config::parse_int(v).map(Some).ok_or_else(|| {
                GitError::error(129, format!("option `{name}' expects an integer value"))
            }),
        }
    }

    /// Arguments before and after `--`.
    pub(crate) fn split(&self) -> (&[String], &[String]) {
        self.args.split_at(self.dashdash.unwrap_or(self.args.len()))
    }

    pub(crate) fn exclusive(&self, names: &[&str]) -> Res<()> {
        let mut on = names.iter().filter(|n| self.has(n));
        if let (Some(a), Some(b)) = (on.next(), on.next()) {
            return Err(GitError::fatal(format!(
                "options '--{b}' and '--{a}' cannot be used together"
            )));
        }
        Ok(())
    }
}

pub(crate) fn usage(command: &str, detail: &str) -> GitError {
    GitError::Exit {
        code: 129,
        message: format!("{detail}usage: git {command} [<options>] [<args>]\n"),
    }
}

pub(crate) fn parse(command: &str, spec: Spec, args: &[String], unknown: Unknown) -> Res<Parsed> {
    let all: Vec<Option_> = options(spec).collect();
    let numbers = spec.split_whitespace().any(|w| w == "#");
    let mut out = Parsed::default();
    let mut at = 0;
    let fail = |arg: &str, letter: Option<char>| match unknown {
        Unknown::Unrecognized => GitError::fatal(format!("unrecognized argument: {arg}")),
        _ => usage(
            command,
            &match letter {
                Some(c) => format!("error: unknown switch `{c}'\n"),
                // Those that hand the option on to the revision parser.
                None if matches!(command, "blame" | "annotate" | "shortlog") => {
                    format!("error: unknown option `{arg}'\n")
                }
                None => format!("error: unknown option `{}'\n", arg.trim_start_matches("--")),
            },
        ),
    };
    while at < args.len() {
        let arg = &args[at];
        at += 1;
        if arg == "--" {
            out.dashdash = Some(out.args.len());
            out.args.extend_from_slice(&args[at..]);
            break;
        }
        if arg == "--end-of-options" {
            out.args.extend_from_slice(&args[at..]);
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            out.args.push(arg.clone());
            if unknown == Unknown::StopAtArg {
                out.args.extend_from_slice(&args[at..]);
                break;
            }
            continue;
        }
        if arg == "-h" && !all.iter().any(|o| o.short == Some('h')) {
            return Err(help(command, spec));
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let (option, negated) = find_long(&all, name).map_err(|other| match other {
                Some((a, b)) => usage(
                    command,
                    &format!("error: ambiguous option: {name} (could be --{a} or --{b})\n"),
                ),
                None => fail(arg, None),
            })?;
            let value = match (option.takes, negated, value) {
                (Takes::Nothing, _, Some(_)) | (_, true, Some(_)) => {
                    let shown = if negated {
                        format!("no-{}", option.long)
                    } else {
                        option.long.into()
                    };
                    return Err(GitError::error(
                        129,
                        format!("option `{shown}' takes no value"),
                    ));
                }
                (Takes::Value, false, None) => {
                    let Some(next) = args.get(at) else {
                        return Err(GitError::error(
                            129,
                            format!("option `{}' requires a value", option.long),
                        ));
                    };
                    at += 1;
                    Some(next.clone())
                }
                (Takes::Next, false, None) => {
                    at += 1;
                    args.get(at - 1).cloned()
                }
                (_, _, value) => value,
            };
            let name = match negated {
                true => format!("no-{}", option.long),
                false => option.long.to_string(),
            };
            out.given.push((name, value));
            out.before.push(out.args.len());
            continue;
        }
        let rest = &arg[1..];
        if numbers && rest.bytes().all(|b| b.is_ascii_digit()) {
            out.given.push(("#".into(), Some(rest.into())));
            out.before.push(out.args.len());
            continue;
        }
        for (n, c) in rest.char_indices() {
            let Some(option) = all.iter().find(|o| o.short == Some(c)) else {
                return Err(fail(arg, Some(c)));
            };
            let tail = &rest[n + c.len_utf8()..];
            let value = match option.takes {
                Takes::Nothing => {
                    out.given.push((option.long.to_string(), None));
                    out.before.push(out.args.len());
                    continue;
                }
                Takes::Maybe | Takes::Next => (!tail.is_empty()).then(|| tail.to_string()),
                Takes::Value if !tail.is_empty() => Some(tail.to_string()),
                Takes::Value => {
                    let Some(next) = args.get(at) else {
                        return Err(GitError::error(
                            129,
                            format!("switch `{c}' requires a value"),
                        ));
                    };
                    at += 1;
                    Some(next.clone())
                }
            };
            out.given.push((option.long.to_string(), value));
            out.before.push(out.args.len());
            break;
        }
    }
    Ok(out)
}

type Ambiguous = Option<(String, String)>;

fn find_long<'a>(all: &'a [Option_<'a>], name: &str) -> Result<(&'a Option_<'a>, bool), Ambiguous> {
    let named = |o: &&Option_| o.long.len() > 1;
    if let Some(o) = all.iter().filter(named).find(|o| o.long == name) {
        return Ok((o, false));
    }
    let positive = name.strip_prefix("no-");
    if let Some(name) = positive
        && let Some(o) = all
            .iter()
            .filter(named)
            .find(|o| o.long == name && o.negates)
    {
        return Ok((o, true));
    }
    let mut hits: Vec<(&Option_, bool)> = all
        .iter()
        .filter(named)
        .filter(|o| o.long.starts_with(name))
        .map(|o| (o, false))
        .collect();
    if let Some(name) = positive {
        hits.extend(
            all.iter()
                .filter(named)
                .filter(|o| o.negates && o.long.starts_with(name))
                .map(|o| (o, true)),
        );
    }
    match &hits[..] {
        [one] => Ok(*one),
        [a, b, ..] => Err(Some((a.0.long.into(), b.0.long.into()))),
        [] => Err(None),
    }
}

/// `git <command> -h`: the options, made from the spec.
fn help(command: &str, spec: Spec) -> GitError {
    let mut text = format!("usage: git {command} [<options>] [<args>]\n\n");
    for o in options(spec) {
        let value = match o.takes {
            Takes::Nothing => "",
            Takes::Value => " <value>",
            Takes::Maybe => "[=<value>]",
            Takes::Next => " [<value>]",
        };
        let short = o.short.map(|c| format!("-{c}"));
        let name = match (short, o.long.len() > 1) {
            (Some(s), true) => format!("{s}, --{}", o.long),
            (Some(s), false) => s,
            _ => format!("--{}", o.long),
        };
        text.push_str(&format!("    {name}{value}\n"));
    }
    GitError::Exit {
        code: 129,
        message: text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: Spec =
        "a|all m|message= u|untracked? amend edit no-verify v # allow-empty allow-empty-message";

    fn run(args: &[&str]) -> Res<Parsed> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        parse("x", SPEC, &args, Unknown::Error)
    }

    #[test]
    fn forms() {
        let p = run(&[
            "-am",
            "msg",
            "-uno",
            "--amen",
            "--no-edit",
            "file",
            "-3",
            "--",
            "-x",
        ])
        .unwrap();
        assert!(p.has("all") && p.has("amend") && !p.has("edit"));
        assert_eq!(p.flag("edit"), Some(false));
        assert_eq!(p.value("message"), Some("msg"));
        assert_eq!(p.value("untracked"), Some("no"));
        assert_eq!(p.value("#"), Some("3"));
        assert_eq!(
            p.split(),
            (&["file".to_string()][..], &["-x".to_string()][..])
        );
        assert_eq!(
            run(&["-mx", "--message=y"]).unwrap().values("message"),
            ["x", "y"]
        );
        assert_eq!(run(&["-vv"]).unwrap().count("v"), 2);
        assert!(run(&["--no-verify"]).unwrap().has("no-verify"));
    }

    #[test]
    fn mistakes() {
        for bad in [
            &["--nope"][..],
            &["-z"],
            &["-m"],
            &["--message"],
            &["--all=1"],
            &["--a"],
        ] {
            let Err(GitError::Exit { code, .. }) = run(bad) else {
                panic!("{bad:?}");
            };
            assert_eq!(code, 129);
        }
        assert!(run(&["--allow-empty"]).is_ok());
    }
}
