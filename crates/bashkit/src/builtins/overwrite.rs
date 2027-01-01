//! What `cp` and `mv` do with a file that is there already, and the questions
//! that they and `rm` ask.
//!
//! Important decision: an option that protects files is done or refused, never
//! ignored. `mv -n` that overwrites loses data without a word. The options of
//! both commands meet here, so that one cannot forget what the other does.

use std::collections::HashMap;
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
    /// `cp -l` or `-s`: `hard` or `symbolic`.
    pub(crate) makes_link: Option<&'static str>,
    /// `cp -f`
    pub(crate) forced: bool,
    /// `cp -v`
    pub(crate) verbose: bool,
    /// What `-v` printed.
    pub(crate) copied: String,
    /// The operand whose tree is being copied: its path, and as it was given.
    pub(crate) tree: Option<(PathBuf, String)>,
    /// `-t DIR`
    target_dir: Option<String>,
    /// `-T`
    no_target_dir: bool,
    /// Files written by this command, each with its source.
    made: HashMap<PathBuf, PathBuf>,
    answers: Answers,
    stderr: String,
    failed: bool,
}

/// Whether `name` means the directory that a link leads to, not the link.
fn names_directory(name: &str) -> bool {
    matches!(name.rsplit('/').next(), Some("" | "." | ".."))
}

/// The path of the entry `path` itself: links on the way are resolved, one at
/// its end is not.
async fn entry(ctx: &Context<'_>, path: &Path) -> Option<PathBuf> {
    let (dir, name) = (path.parent()?, path.file_name()?);
    let dir = crate::fs::canonicalize(ctx.fs.as_ref(), dir).await.ok()?;
    Some(vfs_join(&dir, name.to_string_lossy().as_ref()))
}

/// Where the operands of `cp` or `mv` go.
pub(crate) struct Destination {
    path: PathBuf,
    shown: String,
    is_dir: bool,
    /// `nosuch/`: only a directory can get this name.
    only_dir: bool,
}

impl Destination {
    /// Why a file cannot go there, as for `mv a nosuch/`.
    pub(crate) fn refuses_file(&self) -> Option<&'static str> {
        self.only_dir.then_some("Not a directory")
    }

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

    /// Whether an existing file is treated in another way than plain `cp` and
    /// `mv` do, so that a copy has to look for it first.
    pub(crate) fn looks_first(&self) -> bool {
        self.no_clobber || self.ask || self.makes_link.is_some() || self.update != Update::All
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
                            only_dir: false,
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
        let found = match self.no_target_dir {
            true => None,
            false => ctx.fs.stat(&path).await.ok().map(|m| m.file_type),
        };
        // `stat` follows links. Below a mount at `/a/b` without an `/a` it
        // does not, and `mv -n a link` would take a directory for a file that
        // is there, and do nothing without a word.
        if self.looks_first() && found.is_some_and(|f| f.is_symlink()) {
            return Err(self.error(&format!("cannot tell where the link '{shown}' leads")));
        }
        // `mv a b/` must not take the place of a file `b`.
        let mut only_dir = false;
        if names_directory(&shown) {
            match ctx.fs.stat(&path).await {
                Ok(meta) if !meta.file_type.is_dir() && !meta.file_type.is_symlink() => {
                    return Err(self.error(&format!("cannot stat '{shown}': Not a directory")));
                }
                Ok(_) => {}
                Err(_) => only_dir = true,
            }
        }
        let is_dir = found.is_some_and(|f| f.is_dir());
        if operands.len() > 1 && !is_dir {
            return Err(self.error(&format!("target '{shown}' is not a directory")));
        }
        Ok(Destination {
            path,
            shown,
            is_dir,
            only_dir,
        })
    }

    /// What is at `path`, itself and not what a link leads to, unless `shown`
    /// ends in `/`, `.` or `..`.
    pub(crate) async fn look(ctx: &Context<'_>, shown: &str, path: &Path) -> Result<Metadata> {
        if names_directory(shown) {
            Self::look_through(ctx, path).await
        } else {
            ctx.fs.lstat(path).await
        }
    }

    /// The file behind a link, or a link that leads nowhere.
    pub(crate) async fn look_through(ctx: &Context<'_>, path: &Path) -> Result<Metadata> {
        match ctx.fs.stat(path).await {
            Ok(meta) => Ok(meta),
            Err(_) => ctx.fs.lstat(path).await,
        }
    }

    /// The same for a file that is copied: `cp` writes it through a link, but
    /// a link that `-l` or `-s` makes would take the place of the old one.
    pub(crate) async fn look_for_file(
        &self,
        ctx: &Context<'_>,
        shown: &str,
        path: &Path,
    ) -> Result<Metadata> {
        if self.makes_link.is_some() {
            Self::look(ctx, shown, path).await
        } else {
            Self::look_through(ctx, path).await
        }
    }

    /// `cp -aT link/ dst`: the source is a directory, but bashkit copies and
    /// moves the link. That must not take the place of what is at `dst`.
    pub(crate) async fn refuses_link(
        &mut self,
        ctx: &Context<'_>,
        source: (&str, &Path),
        dst: (&str, &Path),
    ) -> bool {
        let refuses = names_directory(source.0)
            && ctx
                .fs
                .lstat(source.1)
                .await
                .is_ok_and(|m| m.file_type.is_symlink())
            && ctx.fs.lstat(dst.1).await.is_ok()
            // The same link already, as after an earlier copy.
            && ctx.fs.read_link(source.1).await.ok() != ctx.fs.read_link(dst.1).await.ok();
        if refuses {
            self.fail(format!(
                "cannot overwrite '{}' with the link '{}'",
                dst.0, source.0
            ));
        }
        refuses
    }

    /// `mv link target`, `cp a ./a`: both names are one file, which would be
    /// lost, or replaced by a link to itself. `follows` says that the file
    /// behind a link is written, and not the link itself.
    pub(crate) async fn refuses_same_file(
        &mut self,
        ctx: &Context<'_>,
        source: (&str, &Path),
        dst: (&str, &Path),
        follows: bool,
    ) -> bool {
        // An existing file is not touched then, whatever it is.
        let keeps = self.no_clobber || matches!(self.update, Update::None | Update::NoneFail);
        if keeps || self.makes_link.is_some() {
            return false;
        }
        let Ok(there) = ctx.fs.lstat(dst.1).await else {
            return false;
        };
        let same = source.1 == dst.1 || {
            let from = crate::fs::canonicalize(ctx.fs.as_ref(), source.1).await;
            let to = if follows || !there.file_type.is_symlink() {
                crate::fs::canonicalize(ctx.fs.as_ref(), dst.1).await
            } else {
                // `mv a link` replaces the link: only the link itself is the same.
                match (entry(ctx, source.1).await, entry(ctx, dst.1).await) {
                    (Some(from), Some(to)) => return self.fail_same(from == to, source.0, dst.0),
                    _ => return false,
                }
            };
            matches!((from, to), (Ok(from), Ok(to)) if from == to)
        };
        self.fail_same(same, source.0, dst.0)
    }

    fn fail_same(&mut self, same: bool, source: &str, dst: &str) -> bool {
        if same {
            self.fail(format!("'{source}' and '{dst}' are the same file"));
        }
        same
    }

    /// Remember that this command wrote `source` to `dst`.
    /// Note the copy of `source` for `-v`.
    pub(crate) fn copied(&mut self, source: &str, shown: &str) {
        if self.verbose {
            self.copied.push_str(&format!("'{source}' -> '{shown}'\n"));
        }
    }

    /// The same for an entry of a tree.
    pub(crate) fn copied_in_tree(&mut self, source: &Path, shown: &str) {
        let name = match &self.tree {
            Some((root, name)) if self.verbose => match source.strip_prefix(root) {
                Ok(rest) if rest.as_os_str().is_empty() => name.clone(),
                Ok(rest) => vfs_join(Path::new(name.as_str()), rest)
                    .to_string_lossy()
                    .into_owned(),
                Err(_) => source.to_string_lossy().into_owned(),
            },
            _ => return,
        };
        self.copied(&name, shown);
    }

    pub(crate) fn wrote(&mut self, source: &Path, dst: PathBuf) {
        self.made.insert(dst, source.to_path_buf());
    }

    /// Whether to write `source` to `dst`. If not, what there is to say has
    /// been said. `there` is what a look at `dst` gave.
    pub(crate) fn allows(
        &mut self,
        ctx: &Context<'_>,
        source: (&str, &Path, &Metadata),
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
        let source_is_dir = source.2.file_type.is_dir();
        match self.update {
            _ if self.no_clobber => return false,
            Update::None => return false,
            Update::NoneFail => {
                self.fail(format!("not replacing '{shown}'"));
                return false;
            }
            Update::Older if !source_is_dir && there.modified >= source.2.modified => {
                return false;
            }
            Update::Older | Update::All => {}
        }
        // The copy that stands for the new link would go through the old one.
        if self.makes_link.is_some()
            && there.file_type.is_symlink()
            && !source.2.file_type.is_symlink()
        {
            self.fail(format!(
                "replacing the link '{shown}' with -l or -s is not supported by bashkit"
            ));
            return false;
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
        // `mv a s/a d`: the second would take the place of the first.
        if !source_is_dir && let Some(first) = self.made.get(path) {
            // `cp a a d` is no loss.
            if first != source.1 {
                self.fail(format!(
                    "will not overwrite just-created '{shown}' with '{}'",
                    source.0
                ));
            }
            return false;
        }
        // A yes to `-i` replaces for `-l`, but not for `-s`.
        if let Some(kind) = self.makes_link
            && !(self.forced || self.ask && kind == "hard")
        {
            self.fail(format!(
                "cannot create {kind} link '{shown}' to '{}': File exists",
                source.0
            ));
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
