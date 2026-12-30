//! What `cp` and `mv` do with a file that is there already, and the questions
//! that they and `rm` ask.
//!
//! Important decision: an option that protects files is done or refused, never
//! ignored. `mv -n` that overwrites loses data without a word. The options of
//! both commands meet here, so that one cannot forget what the other does.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use super::arg_parser::{OptArg, ParsedOpt};
use super::{Context, resolve_file_operand};
use crate::error::{Error, Result, io_error_reason};
use crate::fs::{Metadata, vfs_join};
use crate::interpreter::ExecResult;

/// `cp: --backup: option not supported by bashkit`, for the option `key`.
pub(crate) fn unsupported(cmd: &str, longs: &[(&str, OptArg, char)], key: char) -> ExecResult {
    let long = longs.iter().find(|l| l.2 == key).map_or("", |l| l.0);
    ExecResult::err(
        format!("{cmd}: --{long}: option not supported by bashkit\n"),
        1,
    )
}

/// `value` as one of `valid` (synonyms in one entry) or an unambiguous prefix.
#[allow(clippy::result_large_err)]
pub(crate) fn option_word<'v>(
    cmd: &str,
    option: &str,
    value: &str,
    valid: &[&[&'v str]],
) -> std::result::Result<&'v str, ExecResult> {
    let starts = |words: &&&[&str]| words.iter().any(|w| w.starts_with(value));
    let mut hits = valid.iter().filter(starts);
    let (first, more) = (hits.next(), hits.next().is_some());
    let exact = valid.iter().find(|words| words.contains(&value));
    if let Some(words) = exact.or(first.filter(|_| !more)) {
        return Ok(words[0]);
    }
    let what = if more { "ambiguous" } else { "invalid" };
    let list: String = valid
        .iter()
        .map(|words| format!("  - '{}'\n", words.join("', '")))
        .collect();
    Err(ExecResult::err(
        format!(
            "{cmd}: {what} argument '{value}' for '{option}'\nValid arguments are:\n{list}\
             Try '{cmd} --help' for more information.\n"
        ),
        1,
    ))
}

/// Questions on stderr, with their answers on stdin.
#[derive(Default)]
pub(crate) struct Answers {
    /// Bytes of stdin read so far.
    read: usize,
}

impl Answers {
    /// Ask `question`. Yes is a line that starts with `y` or `Y`, as in GNU;
    /// the end of the input is no.
    pub(crate) fn ask(&mut self, ctx: &Context<'_>, stderr: &mut String, question: &str) -> bool {
        stderr.push_str(question);
        stderr.push_str("? ");
        let input = ctx.stdin_bytes().unwrap_or_default();
        let rest = &input[self.read.min(input.len())..];
        let line = rest.iter().position(|b| *b == b'\n');
        self.read += line.map_or(rest.len(), |end| end + 1);
        // The next reader of a shared stdin goes on after the answers.
        if let Some(used) = ctx.shell.as_ref().and_then(|s| s.stdin_consumed.as_ref()) {
            used.store(self.read, Ordering::Release);
        }
        matches!(rest.first(), Some(b'y' | b'Y'))
    }
}

/// `--update[=WHICH]`: which existing files are written over.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Update {
    #[default]
    All,
    None,
    NoneFail,
    Older,
}

/// The options about existing files, and what was reported on the way.
#[derive(Default)]
pub(crate) struct Overwrite {
    cmd: &'static str,
    update: Update,
    no_clobber: bool,
    ask: bool,
    /// `cp --remove-destination`: replace a link, do not write through it.
    pub(crate) replace_links: bool,
    /// `-t DIR`
    target_dir: Option<String>,
    /// `-T`
    no_target_dir: bool,
    answers: Answers,
    stderr: String,
    failed: bool,
}

/// Where the operands of `cp` or `mv` go.
pub(crate) struct Destination {
    path: PathBuf,
    shown: String,
    is_dir: bool,
}

impl Destination {
    /// The path for `name` and how messages show it.
    pub(crate) fn of(&self, name: &str) -> (PathBuf, String) {
        if self.is_dir {
            let dir = self.shown.trim_end_matches('/');
            (vfs_join(&self.path, name), format!("{dir}/{name}"))
        } else {
            (self.path.clone(), self.shown.clone())
        }
    }
}

impl Overwrite {
    pub(crate) fn new(cmd: &'static str) -> Self {
        Self {
            cmd,
            ..Self::default()
        }
    }

    /// Take `opt` if it is one of `-i`, `-n`, `-t`, `-T` and `-u`.
    #[allow(clippy::result_large_err)]
    pub(crate) fn option(&mut self, opt: &ParsedOpt) -> std::result::Result<bool, ExecResult> {
        match (opt.key, opt.value.as_deref()) {
            ('i', _) => (self.ask, self.no_clobber) = (true, false),
            ('n', _) => (self.ask, self.no_clobber) = (false, true),
            ('T', _) => self.no_target_dir = true,
            ('t', Some(dir)) => {
                if self.target_dir.replace(dir.to_string()).is_some() {
                    return Err(self.error("multiple target directories specified"));
                }
            }
            ('u', None) => self.update = Update::Older,
            ('u', Some(which)) => {
                let valid: &[&[&str]] = &[&["all"], &["none"], &["none-fail"], &["older"]];
                self.update = match option_word(self.cmd, "--update", which, valid)? {
                    "none" => Update::None,
                    "none-fail" => Update::NoneFail,
                    "older" => Update::Older,
                    _ => Update::All,
                };
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// `mv -f`: undo `-i` and `-n`. `cp -f` does not.
    pub(crate) fn force(&mut self) {
        (self.ask, self.no_clobber) = (false, false);
    }

    /// `cp -l` and `cp -s` make no link over an existing file.
    pub(crate) fn keep_existing(&mut self) {
        if self.update == Update::All {
            self.update = Update::NoneFail;
        }
    }

    /// Whether an existing file is treated in another way than plain `cp` and
    /// `mv` do, so that a copy has to look for it first.
    pub(crate) fn looks_first(&self) -> bool {
        self.no_clobber || self.ask || self.replace_links || self.update != Update::All
    }

    fn error(&self, message: &str) -> ExecResult {
        ExecResult::err(format!("{}: {message}\n", self.cmd), 1)
    }

    /// Take the destination off `operands`, which leaves the sources.
    /// `empty_dest` is the message for an empty name.
    #[allow(clippy::result_large_err)]
    pub(crate) async fn destination(
        &self,
        ctx: &Context<'_>,
        operands: &mut Vec<String>,
        empty_dest: impl Fn(&str) -> String,
    ) -> std::result::Result<Destination, ExecResult> {
        if operands.is_empty() {
            return Err(self.error("missing file operand"));
        }
        if let Some(dir) = &self.target_dir {
            if self.no_target_dir {
                return Err(self.error(
                    "cannot combine --target-directory (-t) and --no-target-directory (-T)",
                ));
            }
            let reason = match resolve_file_operand(ctx.cwd, dir) {
                None => "No such file or directory".to_string(),
                Some(path) => match ctx.fs.stat(&path).await {
                    Ok(meta) if meta.file_type.is_dir() => {
                        return Ok(Destination {
                            path,
                            shown: dir.clone(),
                            is_dir: true,
                        });
                    }
                    Ok(_) => "Not a directory".to_string(),
                    Err(e) => io_error_reason(&e),
                },
            };
            return Err(self.error(&format!("target directory '{dir}': {reason}")));
        }
        if operands.len() < 2 {
            return Err(self.error("missing destination file operand"));
        }
        if self.no_target_dir && operands.len() > 2 {
            return Err(self.error(&format!("extra operand '{}'", operands[2])));
        }
        let shown = operands.pop().unwrap_or_default();
        let Some(path) = resolve_file_operand(ctx.cwd, &shown) else {
            return Err(self.error(&empty_dest(&operands[0])));
        };
        let is_dir =
            !self.no_target_dir && ctx.fs.stat(&path).await.is_ok_and(|m| m.file_type.is_dir());
        if operands.len() > 1 && !is_dir {
            return Err(self.error(&format!("target '{shown}' is not a directory")));
        }
        Ok(Destination {
            path,
            shown,
            is_dir,
        })
    }

    /// Whether to write `source` to `dst`. If not, what there is to say has
    /// been said. `there` is what a look at `dst` gave.
    pub(crate) async fn allows(
        &mut self,
        ctx: &Context<'_>,
        source: (&str, &Metadata),
        dst: (&str, &Path),
        there: Result<Metadata>,
    ) -> bool {
        let (shown, path) = dst;
        let there = match there {
            Ok(there) => there,
            Err(Error::Io(e)) if e.kind() == ErrorKind::NotFound => return true,
            // Without an option the write itself says what is wrong.
            Err(_) if !self.looks_first() => return true,
            Err(e) => {
                self.fail(format!(
                    "failed to access '{shown}': {}",
                    io_error_reason(&e)
                ));
                return false;
            }
        };
        let source_is_dir = source.1.file_type.is_dir();
        match self.update {
            _ if self.no_clobber => return false,
            Update::None => return false,
            Update::NoneFail => {
                self.fail(format!("not replacing '{shown}'"));
                return false;
            }
            Update::Older if !source_is_dir && there.modified >= source.1.modified => {
                return false;
            }
            Update::Older | Update::All => {}
        }
        if self.ask {
            let question = format!("{}: overwrite '{shown}'", self.cmd);
            if !self.answers.ask(ctx, &mut self.stderr, &question) {
                self.failed = true;
                return false;
            }
        }
        if there.file_type.is_dir() != source_is_dir {
            let (kind, other) = if source_is_dir {
                ("non-directory", "directory")
            } else {
                ("directory", "non-directory")
            };
            self.fail(format!(
                "cannot overwrite {kind} '{shown}' with {other} '{}'",
                source.0
            ));
            return false;
        }
        if self.replace_links
            && let Ok(meta) = ctx.fs.lstat(path).await
            && meta.file_type.is_symlink()
            && let Err(e) = ctx.fs.remove(path, false).await
        {
            self.fail(format!("cannot remove '{shown}': {}", io_error_reason(&e)));
            return false;
        }
        true
    }

    /// Report `message`; the command fails, but goes on.
    pub(crate) fn fail(&mut self, message: impl AsRef<str>) {
        self.stderr
            .push_str(&format!("{}: {}\n", self.cmd, message.as_ref()));
        self.failed = true;
    }

    pub(crate) fn finish(self, stdout: String) -> ExecResult {
        let mut result = ExecResult::ok(stdout);
        result.stderr = self.stderr.into();
        result.exit_code = i32::from(self.failed);
        result
    }
}
