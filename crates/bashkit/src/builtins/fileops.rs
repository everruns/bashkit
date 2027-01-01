//! File operation builtins - mkdir, rm, cp, mv, touch, chmod
// Decision: touch delegates mtime changes to the filesystem layer so `touch`
// and `touch -t` stay consistent across in-memory, overlay, and realfs backends.
// THREAT[TM-INF-018]: timezone-naive `touch -t` stamps are UTC; host-local
// conversion would leak process timezone through a later `date -r`.

use super::clap_cache::cached_command;
use crate::time_compat::{SandboxClock, SystemTime, WallClock};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use std::io::ErrorKind;
use std::path::Path;

use super::arg_parser::{OptArg, gnu_getopt};
use super::limits::MKTEMP_MAX_ATTEMPTS;
use super::overwrite::{Answers, Overwrite, option_word, unsupported};
use super::{Builtin, Context, resolve_file_operand, resolve_path};
use crate::error::{Error, Result, io_error_reason};
use crate::fs::{FileType, Metadata, vfs_join};
use crate::interpreter::ExecResult;

/// The mkdir builtin - create directories.
///
/// Usage: mkdir [-pv] [-m MODE] DIRECTORY...
///
/// Options:
///   -m   Set the mode, as in chmod
///   -v   Print a line for each created directory
///   -p   Create parent directories as needed, no error if existing
pub struct Mkdir;

#[async_trait]
impl Builtin for Mkdir {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: mkdir [OPTION]... DIRECTORY...\nCreate the DIRECTORY(ies), if they do not already exist.\n\n  -m, --mode=MODE\tset file mode (as in chmod)\n  -p, --parents\t\tno error if existing, make parent directories as needed\n  -v, --verbose\t\tprint a message for each created directory\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n",
            Some("mkdir (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        if ctx.args.is_empty() {
            return Ok(ExecResult::err("mkdir: missing operand\n".to_string(), 1));
        }

        let (opts, dirs) = match gnu_getopt("mkdir", ctx.args, "m:pvZ", MKDIR_LONG, true, 1) {
            Ok(parsed) => parsed,
            Err(usage) => return Ok(usage),
        };
        let mut recursive = false;
        let mut verbose = false;
        let mut mode = None;
        for opt in opts {
            match (opt.key, opt.value) {
                ('p', _) => recursive = true,
                ('v', _) => verbose = true,
                ('m', Some(spec)) => {
                    let umask = super::shellenv::current_umask(ctx.variables);
                    let Some(bits) = super::chmod::apply_mode(&spec, 0o777, true, umask) else {
                        return Ok(ExecResult::err(
                            format!("mkdir: invalid mode '{spec}'\n"),
                            1,
                        ));
                    };
                    mode = Some(bits);
                }
                // -Z: without SELinux GNU does nothing either.
                _ => {}
            }
        }

        if dirs.is_empty() {
            return Ok(ExecResult::err("mkdir: missing operand\n".to_string(), 1));
        }

        let mut out = String::new();
        let mut errors = super::OperandErrors::default();
        for dir in &dirs {
            let Some(path) = resolve_file_operand(ctx.cwd, dir) else {
                errors.add(ExecResult::err(
                    "mkdir: cannot create directory '': No such file or directory\n",
                    1,
                ));
                continue;
            };

            // Check if already exists
            if ctx.fs.exists(&path).await.unwrap_or(false) {
                // Check if it's a directory or something else (file/symlink)
                if let Ok(meta) = ctx.fs.stat(&path).await
                    && meta.file_type.is_dir()
                {
                    if !recursive {
                        errors.add(ExecResult::err(
                            format!("mkdir: cannot create directory '{}': File exists\n", dir),
                            1,
                        ));
                        continue;
                    }
                    // With -p, existing directory is not an error
                    continue;
                }
                // File or symlink exists - always an error
                errors.add(ExecResult::err(
                    format!("mkdir: cannot create directory '{}': File exists\n", dir),
                    1,
                ));
                continue;
            }

            // With -p -v every directory that gets created is named.
            let mut created = Vec::new();
            if verbose && recursive {
                for (end, _) in dir.trim_end_matches('/').match_indices('/') {
                    let parent = &dir[..end];
                    if !parent.is_empty()
                        && !parent.ends_with('/')
                        && !ctx
                            .fs
                            .exists(&resolve_path(ctx.cwd, parent))
                            .await
                            .unwrap_or(false)
                    {
                        created.push(parent);
                    }
                }
            }

            let mut made = ctx.fs.mkdir(&path, recursive).await;
            if let (Ok(()), Some(mode)) = (&made, mode) {
                made = ctx.fs.chmod(&path, mode).await;
            }
            if let Err(e) = made {
                errors.add(ExecResult::err(
                    format!(
                        "mkdir: cannot create directory '{}': {}\n",
                        dir,
                        crate::error::io_error_reason(&e)
                    ),
                    1,
                ));
                continue;
            }
            for name in created.into_iter().chain([dir.as_str()]) {
                if verbose {
                    out.push_str(&format!("mkdir: created directory '{name}'\n"));
                }
            }
        }

        Ok(errors.finish(ExecResult::ok(out)))
    }
}

const MKDIR_LONG: &[(&str, OptArg, char)] = &[
    ("context", OptArg::Optional, 'Z'),
    ("mode", OptArg::Required, 'm'),
    ("parents", OptArg::No, 'p'),
    ("verbose", OptArg::No, 'v'),
];

/// The rm builtin - remove files or directories.
///
/// Usage: rm [-rdf] FILE...
///
/// Options:
///   -r, -R   Remove directories and their contents recursively
///   -f       Ignore nonexistent files, never prompt
///   -d       Remove empty directories
///   -i       Ask before every removal
///   -I       Ask once before removing more than three files or recursively
pub struct Rm;

/// When `rm` asks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prompt {
    Never,
    Once,
    Always,
}

#[async_trait]
impl Builtin for Rm {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: rm [OPTION]... [FILE]...\nRemove (unlink) the FILE(s).\n\n  -f\t\tignore nonexistent files and arguments, never prompt\n  -i\t\tprompt before every removal (not for the contents of directories)\n  -I\t\tprompt once before removing more than three files, or recursively\n      --interactive[=WHEN]\tprompt never, once (-I) or always (-i)\n  -r, -R\tremove directories and their contents recursively\n  -d, --dir\tremove empty directories\n  -v, --verbose\tprint the name of each removed file\n      --no-preserve-root\tdo not treat '/' specially\n      --preserve-root\tdo not remove '/' (default)\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n",
            Some("rm (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        if ctx.args.is_empty() {
            return Ok(ExecResult::err("rm: missing operand\n".to_string(), 1));
        }

        // Reject unknown options like GNU rm; parse short bundles per-char.
        // '--' ends option parsing; a lone '-' is a file operand.
        let mut recursive = false;
        let mut remove_dirs = false;
        let mut force = false;
        // Of -f, -i, -I and --interactive the last one counts.
        let mut prompt = Prompt::Never;
        let mut preserve_root = true;
        let mut verbose = false;
        let mut files: Vec<&String> = Vec::new();
        let mut opts_done = false;
        for arg in ctx.args {
            if opts_done {
                files.push(arg);
            } else if arg == "--" {
                opts_done = true;
            } else if let Some(long) = arg.strip_prefix("--") {
                match long.split('=').next().unwrap_or("") {
                    "recursive" => recursive = true,
                    "force" => (force, prompt) = (true, Prompt::Never),
                    "no-preserve-root" => preserve_root = false,
                    "preserve-root" => preserve_root = true,
                    "dir" => remove_dirs = true,
                    "interactive" => {
                        let when = long.split_once('=').map_or("always", |(_, when)| when);
                        let valid: &[&[&str]] =
                            &[&["never", "no", "none"], &["once"], &["always", "yes"]];
                        prompt = match option_word("rm", "--interactive", when, valid) {
                            Ok("never") => Prompt::Never,
                            Ok("once") => Prompt::Once,
                            Ok(_) => Prompt::Always,
                            Err(usage) => return Ok(usage),
                        };
                        force &= prompt == Prompt::Never;
                    }
                    "verbose" => verbose = true,
                    // A recursive removal does not enter other mounts.
                    "one-file-system" => {}
                    _ => return Ok(super::invalid_option("rm", arg, 1)),
                }
            } else if arg.starts_with('-') && arg.len() > 1 {
                for c in arg[1..].chars() {
                    match c {
                        'r' | 'R' => recursive = true,
                        'f' => (force, prompt) = (true, Prompt::Never),
                        'd' => remove_dirs = true,
                        'i' => (force, prompt) = (false, Prompt::Always),
                        'I' => (force, prompt) = (false, Prompt::Once),
                        'v' => verbose = true,
                        _ => return Ok(super::invalid_option("rm", &format!("-{c}"), 1)),
                    }
                }
            } else {
                files.push(arg);
            }
        }

        if files.is_empty() {
            // GNU rm: `-f` with no operands is not an error.
            if force {
                return Ok(ExecResult::ok(String::new()));
            }
            return Ok(ExecResult::err("rm: missing operand\n".to_string(), 1));
        }

        // GNU rm reports each failing operand and goes on with the rest;
        // the status is 1 if any operand failed.
        let mut out = String::new();
        let mut stderr = String::new();
        let mut failed = false;
        let mut answers = Answers::default();
        if prompt == Prompt::Once && (recursive || files.len() > 3) {
            let question = format!(
                "rm: remove {} argument{}{}",
                files.len(),
                if files.len() == 1 { "" } else { "s" },
                if recursive { " recursively" } else { "" },
            );
            if !answers.ask(&ctx, &mut stderr, &question) {
                files.clear();
            }
        }
        for file in files {
            // THREAT[TM-FS-018]: Inspect the operand before normalization
            // erases the difference between an empty name, dot, and a path.
            if file.is_empty() {
                stderr.push_str("rm: cannot remove '': No such file or directory\n");
                failed = true;
                continue;
            }
            if matches!(
                file.trim_end_matches(std::path::is_separator)
                    .rsplit(std::path::is_separator)
                    .next(),
                Some("." | "..")
            ) {
                stderr.push_str(&format!(
                    "rm: refusing to remove '.' or '..' directory: skipping '{file}'\n"
                ));
                failed = true;
                continue;
            }
            let path = resolve_path(ctx.cwd, file);

            // Decision: GNU rm's --preserve-root failsafe (on by default).
            // `rm -rf /` used to exit 0 and silently do nothing, which reads
            // as success to an agent. Refuse like GNU, even with -f; the
            // check is on the resolved path, after rejecting final dot components.
            if recursive && preserve_root && path == Path::new("/") {
                stderr.push_str(&format!(
                    "rm: it is dangerous to operate recursively on '{}'\n\
                     rm: use --no-preserve-root to override this failsafe\n",
                    file
                ));
                failed = true;
                continue;
            }

            // lstat: rm acts on a link itself (dangling links included).
            let meta = match ctx.fs.lstat(&path).await {
                Ok(meta) => meta,
                Err(Error::Io(e)) if force && e.kind() == ErrorKind::NotFound => continue,
                Err(e @ Error::Io(_)) => {
                    stderr.push_str(&format!(
                        "rm: cannot remove '{file}': {}\n",
                        io_error_reason(&e)
                    ));
                    failed = true;
                    continue;
                }
                Err(e) => return Err(e),
            };

            // `link/` is what the link leads to, and that is not removed.
            if file.ends_with('/') && !meta.file_type.is_dir() {
                stderr.push_str(&format!("rm: cannot remove '{file}': Not a directory\n"));
                failed = true;
                continue;
            }

            // -d allows empty directories; only -r permits their contents.
            if meta.file_type.is_dir() && !recursive && !remove_dirs {
                stderr.push_str(&format!("rm: cannot remove '{}': Is a directory\n", file));
                failed = true;
                continue;
            }

            if prompt == Prompt::Always {
                let kind = match meta.file_type {
                    FileType::Directory => match ctx.fs.read_dir(&path).await {
                        Ok(entries) if entries.is_empty() => "directory",
                        // Not removed below either.
                        _ if !recursive => "",
                        _ => {
                            stderr.push_str(&format!(
                                "rm: cannot remove '{file}': -i for the contents of a directory is not supported by bashkit\n"
                            ));
                            failed = true;
                            continue;
                        }
                    },
                    FileType::Symlink => "symbolic link",
                    FileType::Fifo => "fifo",
                    FileType::File if meta.size == 0 => "regular empty file",
                    FileType::File => "regular file",
                };
                let question = format!("rm: remove {kind} '{file}'");
                if !kind.is_empty() && !answers.ask(&ctx, &mut stderr, &question) {
                    continue;
                }
            }

            // -f ignores absent operands, including a disappearance after
            // lstat. Denials and host failures must never read as success.
            let removed = match verbose {
                true => removed_lines(&ctx, &path, file, &meta, recursive).await?,
                false => String::new(),
            };
            match ctx.fs.remove(&path, recursive).await {
                Ok(()) => out.push_str(&removed),
                Err(Error::Io(e)) if force && e.kind() == ErrorKind::NotFound => {}
                Err(e @ Error::Io(_)) => {
                    stderr.push_str(&format!(
                        "rm: cannot remove '{file}': {}\n",
                        io_error_reason(&e)
                    ));
                    failed = true;
                }
                Err(e) => return Err(e),
            }
        }

        // Questions alone are no failure, whatever the answer was.
        let mut result = ExecResult::err(stderr, i32::from(failed));
        result.stdout = out.into();
        Ok(result)
    }
}

/// What `rm -v` prints for `path`, shown as `name`: the contents of a
/// directory come before the directory.
async fn removed_lines(
    ctx: &Context<'_>,
    path: &Path,
    name: &str,
    meta: &Metadata,
    recursive: bool,
) -> Result<String> {
    // Last line first, so that each directory is met before its contents.
    let mut lines = Vec::new();
    let mut todo = vec![(path.to_path_buf(), name.to_string(), meta.file_type)];
    while let Some((path, name, kind)) = todo.pop() {
        ctx.consume_budget_work(1)?;
        if !kind.is_dir() {
            lines.push(format!("removed '{name}'\n"));
            continue;
        }
        lines.push(format!("removed directory '{name}'\n"));
        if !recursive {
            continue;
        }
        let mut entries = ctx.fs.read_dir(&path).await.unwrap_or_default();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries {
            todo.push((
                vfs_join(&path, &entry.name),
                format!("{}/{}", name.trim_end_matches('/'), entry.name),
                entry.metadata.file_type,
            ));
        }
    }
    lines.reverse();
    Ok(lines.concat())
}

/// The cp builtin - copy files and directories.
///
/// Usage: cp [-inrTuv] SOURCE... DEST
///        cp [-inru] -t DIRECTORY SOURCE...
pub struct Cp;

#[async_trait]
impl Builtin for Cp {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: cp [OPTION]... SOURCE... DEST\n  or:  cp [OPTION]... -t DIRECTORY SOURCE...\nCopy SOURCE to DEST, or multiple SOURCE(s) to DIRECTORY.\n\n  -i, --interactive\task before overwriting (overrides an earlier -n)\n  -n, --no-clobber\tdo not overwrite an existing file (overrides an earlier -i)\n  -r, -R\t\tcopy directories recursively\n  -t, --target-directory=DIR\tcopy all SOURCE arguments into DIR\n  -T, --no-target-directory\ttreat DEST as a normal file\n      --update[=WHICH]\toverwrite which existing files:\n\t\t\tall, none, none-fail or older (default)\n  -u\t\t\tlike --update=older\n  -v, --verbose\t\tprint the name of each copied file\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n",
            Some("cp (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        let (opts, mut sources) = match gnu_getopt("cp", ctx.args, CP_SHORT, CP_LONG, true, 1) {
            Ok(parsed) => parsed,
            Err(usage) => return Ok(usage),
        };
        let mut overwrite = Overwrite::new("cp");
        let mut recursive = false;
        for opt in &opts {
            match overwrite.option(opt) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(failed) => return Ok(failed),
            }
            match opt.key {
                'a' | 'r' | 'R' => recursive = true,
                'f' => overwrite.forced = true,
                'l' => overwrite.makes_link = Some("hard"),
                's' => overwrite.makes_link = Some("symbolic"),
                'v' => overwrite.verbose = true,
                // Ignored: they change the new copy (a link or its file,
                // the times), never what happens to another file.
                'd' | 'H' | 'L' | 'P' | 'p' | 'x' | 'Z' => {}
                key => return Ok(unsupported("cp", CP_LONG, key)),
            }
        }
        let dest = match overwrite
            .destination(&ctx, &mut sources, |_| {
                "cannot create regular file '': No such file or directory".to_string()
            })
            .await
        {
            Ok(dest) => dest,
            Err(failed) => return Ok(failed),
        };

        for source in &sources {
            let Some(src_path) = resolve_file_operand(ctx.cwd, source) else {
                overwrite.fail("cannot stat '': No such file or directory");
                continue;
            };
            // Path::file_name normalizes away a trailing dot, but cp treats
            // source/. as the directory's contents, including with a final slash.
            let contents_only = source
                .rsplit(std::path::is_separator)
                .find(|component| !component.is_empty())
                == Some(".");
            let filename = if contents_only {
                ".".to_string()
            } else {
                last_component(source)
            };
            let (final_dest, shown) = dest.of(&filename);

            let meta = match ctx.fs.stat(&src_path).await {
                Ok(meta) => meta,
                Err(e) => {
                    overwrite.fail(format!("cannot stat '{source}': {}", io_error_reason(&e)));
                    continue;
                }
            };
            if meta.file_type.is_dir() {
                if !recursive {
                    overwrite.fail(format!("-r not specified; omitting directory '{source}'"));
                    continue;
                }
                if final_dest.starts_with(&src_path) {
                    overwrite.fail(format!(
                        "cannot copy a directory, '{source}', into itself, '{shown}'"
                    ));
                    continue;
                }
                let (from, to) = ((source.as_str(), &*src_path), (&*shown, &*final_dest));
                if overwrite.refuses_link(&ctx, from, to).await {
                    continue;
                }
                overwrite.tree = Some((src_path.clone(), source.clone()));
                if let Err(msg) =
                    copy_tree(&ctx, &src_path, &final_dest, shown, &mut overwrite).await?
                {
                    overwrite.fail(msg);
                }
                continue;
            }

            if let Some(why) = dest.refuses_file() {
                overwrite.fail(format!("cannot create regular file '{shown}': {why}"));
                continue;
            }
            let (from, to) = ((source.as_str(), &*src_path), (&*shown, &*final_dest));
            if overwrite.refuses_same_file(&ctx, from, to, true).await {
                continue;
            }
            let there = overwrite.look_for_file(&ctx, &shown, &final_dest).await;
            let from = (source.as_str(), &*src_path, &meta);
            if !overwrite.allows(&ctx, from, (&shown, &final_dest), there) {
                continue;
            }
            match ctx.fs.copy(&src_path, &final_dest).await {
                Ok(()) => {
                    overwrite.copied(source, &shown);
                    overwrite.wrote(&src_path, final_dest);
                }
                Err(e) => {
                    overwrite.fail(format!("cannot copy '{source}': {}", io_error_reason(&e)));
                }
            }
        }

        let copied = std::mem::take(&mut overwrite.copied);
        Ok(overwrite.finish(copied))
    }
}

const CP_SHORT: &str = "abdfHilLnPprRsS:t:TuvxZ";
/// `A`, `D` and `Q` are keys only, for long options without a short one.
const CP_LONG: &[(&str, OptArg, char)] = &[
    ("archive", OptArg::No, 'a'),
    ("attributes-only", OptArg::No, 'A'),
    ("backup", OptArg::Optional, 'b'),
    ("copy-contents", OptArg::No, 'p'),
    ("dereference", OptArg::No, 'L'),
    ("no-dereference", OptArg::No, 'P'),
    ("force", OptArg::No, 'f'),
    ("interactive", OptArg::No, 'i'),
    ("link", OptArg::No, 'l'),
    ("no-clobber", OptArg::No, 'n'),
    ("one-file-system", OptArg::No, 'x'),
    ("parents", OptArg::No, 'Q'),
    ("preserve", OptArg::Optional, 'p'),
    ("no-preserve", OptArg::Required, 'p'),
    ("recursive", OptArg::No, 'r'),
    ("reflink", OptArg::Optional, 'p'),
    ("remove-destination", OptArg::No, 'D'),
    ("sparse", OptArg::Required, 'p'),
    ("strip-trailing-slashes", OptArg::No, 'p'),
    ("suffix", OptArg::Required, 'S'),
    ("symbolic-link", OptArg::No, 's'),
    ("target-directory", OptArg::Required, 't'),
    ("no-target-directory", OptArg::No, 'T'),
    ("update", OptArg::Optional, 'u'),
    ("verbose", OptArg::No, 'v'),
    ("context", OptArg::Optional, 'Z'),
];

/// The name that `source` gets in a target directory.
fn last_component(source: &str) -> String {
    Path::new(source)
        .file_name()
        .map_or_else(|| source.to_string(), |s| s.to_string_lossy().into_owned())
}

/// Make a link to `target` at `dst`. A file that is there stays if the link
/// cannot be made, as on a mount that refuses the target.
async fn place_link(ctx: &Context<'_>, target: &Path, dst: &Path) -> Result<()> {
    match ctx.fs.lstat(dst).await {
        Err(_) => return ctx.fs.symlink(target, dst).await,
        Ok(there) if there.file_type.is_symlink() => {
            // It may be the source itself, by another path.
            if ctx.fs.read_link(dst).await.is_ok_and(|t| t == target) {
                return Ok(());
            }
        }
        Ok(_) => {}
    }
    let parent = dst.parent().unwrap_or(Path::new("/"));
    let beside = vfs_join(parent, format!(".cp-{}", mktemp_random(0, 10)));
    ctx.fs.symlink(target, &beside).await?;
    // A mounted directory does not rename over a link.
    let mut placed = ctx.fs.remove(dst, false).await;
    if placed.is_ok() {
        placed = ctx.fs.rename(&beside, dst).await;
    }
    if placed.is_err() {
        let _ = ctx.fs.remove(&beside, false).await;
    }
    placed
}

/// Future returned by [`copy_tree`]: outer `Err` aborts, inner `Err` is a
/// user-facing message.
pub(crate) type CopyTreeFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<std::result::Result<(), String>>> + Send + 'a>,
>;

/// Recursively copy `src` to `dst` (GNU `cp -R` without `-L`: symlinks are
/// recreated, not followed). The outer error is cancellation/budget; the
/// inner one is a user-facing message for the first failed entry. `shown` is
/// `dst` in messages; `overwrite` decides on files that are there already.
pub(crate) fn copy_tree<'a>(
    ctx: &'a Context<'_>,
    src: &'a Path,
    dst: &'a Path,
    shown: String,
    overwrite: &'a mut Overwrite,
) -> CopyTreeFuture<'a> {
    copy_tree_entry(ctx, src, dst, shown, overwrite, None)
}

/// [`copy_tree`] for an entry whose `lstat` metadata may already be known
/// from its parent's listing (saves one round trip per entry).
fn copy_tree_entry<'a>(
    ctx: &'a Context<'_>,
    src: &'a Path,
    dst: &'a Path,
    shown: String,
    overwrite: &'a mut Overwrite,
    known: Option<Metadata>,
) -> CopyTreeFuture<'a> {
    Box::pin(async move {
        ctx.consume_budget_work(1)?;
        let meta = match known {
            Some(m) => m,
            None => match ctx.fs.lstat(src).await {
                Ok(m) => m,
                Err(e) => return Ok(Err(format!("cannot stat '{}': {e}", src.display()))),
            },
        };
        if meta.file_type.is_dir() {
            // Not through a link: what it leads to is another directory.
            match Overwrite::look(ctx, &shown, dst).await {
                Ok(m) if m.file_type.is_dir() => {}
                Ok(_) => {
                    return Ok(Err(format!(
                        "cannot overwrite non-directory '{shown}' with directory '{}'",
                        src.display()
                    )));
                }
                Err(_) => {
                    if let Err(e) = ctx.fs.mkdir(dst, false).await {
                        return Ok(Err(format!(
                            "cannot create directory '{}': {e}",
                            dst.display()
                        )));
                    }
                    let _ = ctx.fs.chmod(dst, meta.mode).await;
                    overwrite.copied_in_tree(src, &shown);
                }
            }
            let mut entries = match ctx.fs.read_dir(src).await {
                Ok(e) => e,
                Err(e) => return Ok(Err(format!("cannot access '{}': {e}", src.display()))),
            };
            if overwrite.looks_first() {
                // A filesystem lists in any order. Each answer to `-i` must
                // meet the same file every time.
                entries.sort_by(|a, b| a.name.cmp(&b.name));
            }
            for entry in entries {
                let from = vfs_join(src, &entry.name);
                let to = vfs_join(dst, &entry.name);
                let shown = format!("{shown}/{}", entry.name);
                if let Err(msg) =
                    copy_tree_entry(ctx, &from, &to, shown, overwrite, Some(entry.metadata)).await?
                {
                    return Ok(Err(msg));
                }
            }
            return Ok(Ok(()));
        }
        // A link is copied as a link, so the types always count: some
        // filesystems put a link in the place of a whole directory.
        let is_link = meta.file_type.is_symlink();
        if is_link || overwrite.looks_first() {
            let there = if is_link {
                Overwrite::look(ctx, &shown, dst).await
            } else {
                overwrite.look_for_file(ctx, &shown, dst).await
            };
            let name = src.to_string_lossy();
            // `cp -rT s d` with a link `s/f` to `d/f`. A second copy meets the
            // same link, which is no loss.
            if is_link
                && there.as_ref().is_ok_and(|m| !m.file_type.is_symlink())
                && overwrite
                    .refuses_same_file(ctx, (&name, src), (&shown, dst), false)
                    .await
            {
                return Ok(Ok(()));
            }
            if !overwrite.allows(ctx, (&name, src, &meta), (&shown, dst), there) {
                return Ok(Ok(()));
            }
        }
        if meta.file_type.is_symlink() {
            let target = match ctx.fs.read_link(src).await {
                Ok(t) => t,
                Err(e) => {
                    return Ok(Err(format!(
                        "cannot read symbolic link '{}': {e}",
                        src.display()
                    )));
                }
            };
            if let Err(e) = place_link(ctx, &target, dst).await {
                return Ok(Err(format!("cannot create symbolic link '{shown}': {e}")));
            }
        } else if let Err(e) = ctx.fs.copy(src, dst).await {
            return Ok(Err(format!(
                "cannot copy '{}': {}",
                src.display(),
                io_error_reason(&e)
            )));
        }
        overwrite.copied_in_tree(src, &shown);
        Ok(Ok(()))
    })
}

/// The mv builtin - move (rename) files.
///
/// Usage: mv [-finTuv] SOURCE... DEST
///        mv [-finuv] -t DIRECTORY SOURCE...
pub struct Mv;

const MV_SHORT: &str = "bfinS:t:TuvZ";
const MV_LONG: &[(&str, OptArg, char)] = &[
    ("backup", OptArg::Optional, 'b'),
    ("context", OptArg::No, 'Z'),
    ("force", OptArg::No, 'f'),
    ("interactive", OptArg::No, 'i'),
    ("no-clobber", OptArg::No, 'n'),
    ("no-target-directory", OptArg::No, 'T'),
    ("strip-trailing-slashes", OptArg::No, 'Z'),
    ("suffix", OptArg::Required, 'S'),
    ("target-directory", OptArg::Required, 't'),
    ("update", OptArg::Optional, 'u'),
    ("verbose", OptArg::No, 'v'),
];

#[async_trait]
impl Builtin for Mv {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: mv [OPTION]... SOURCE... DEST\n  or:  mv [OPTION]... -t DIRECTORY SOURCE...\nRename SOURCE to DEST, or move SOURCE(s) to DIRECTORY.\n\n  -f, --force\tdo not ask before overwriting\n  -i, --interactive\task before overwriting\n  -n, --no-clobber\tdo not overwrite an existing file\n\t\t\tof -f, -i and -n, the last one counts\n  -t, --target-directory=DIR\tmove all SOURCE arguments into DIR\n  -T, --no-target-directory\ttreat DEST as a normal file\n      --update[=WHICH]\toverwrite which existing files:\n\t\t\tall, none, none-fail or older (default)\n  -u\t\t\tlike --update=older\n  -v, --verbose\t\tprint the name of each moved file\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n",
            Some("mv (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        let (opts, mut sources) = match gnu_getopt("mv", ctx.args, MV_SHORT, MV_LONG, true, 1) {
            Ok(parsed) => parsed,
            Err(usage) => return Ok(usage),
        };
        let mut overwrite = Overwrite::new("mv");
        let mut verbose = false;
        for opt in &opts {
            match overwrite.option(opt) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(failed) => return Ok(failed),
            }
            match opt.key {
                'f' => overwrite.force(),
                'v' => verbose = true,
                // GNU does nothing for -Z without SELinux either, and
                // operands lose their trailing slashes in any case.
                'Z' => {}
                key => return Ok(unsupported("mv", MV_LONG, key)),
            }
        }
        let dest = match overwrite
            .destination(&ctx, &mut sources, |source| {
                format!("cannot move '{source}' to '': No such file or directory")
            })
            .await
        {
            Ok(dest) => dest,
            Err(failed) => return Ok(failed),
        };

        let mut out = String::new();
        for source in &sources {
            let Some(src_path) = resolve_file_operand(ctx.cwd, source) else {
                overwrite.fail("cannot stat '': No such file or directory");
                continue;
            };
            let meta = match ctx.fs.lstat(&src_path).await {
                Ok(meta) => meta,
                Err(e) => {
                    overwrite.fail(format!("cannot stat '{source}': {}", io_error_reason(&e)));
                    continue;
                }
            };
            let (final_dest, shown) = dest.of(&last_component(source));
            let to = (&*shown, &*final_dest);
            if overwrite.refuses_link(&ctx, (source, &src_path), to).await {
                continue;
            }
            if let Some(why) = dest.refuses_file().filter(|_| !meta.file_type.is_dir()) {
                overwrite.fail(format!("cannot move '{source}' to '{shown}': {why}"));
                continue;
            }
            let from = (source.as_str(), &*src_path);
            if overwrite.refuses_same_file(&ctx, from, to, false).await {
                continue;
            }
            let there = Overwrite::look(&ctx, &shown, &final_dest).await;
            let from = (source.as_str(), &*src_path, &meta);
            if !overwrite.allows(&ctx, from, (&shown, &final_dest), there) {
                continue;
            }
            match ctx.fs.rename(&src_path, &final_dest).await {
                Ok(()) => {
                    if verbose {
                        out.push_str(&format!("renamed '{source}' -> '{shown}'\n"));
                    }
                    overwrite.wrote(&src_path, final_dest);
                }
                Err(e) => overwrite.fail(format!(
                    "cannot move '{source}' to '{shown}': {}",
                    io_error_reason(&e)
                )),
            }
        }

        Ok(overwrite.finish(out))
    }
}

/// The touch builtin - change file timestamps or create empty files.
///
/// Usage: touch FILE...
#[derive(Default)]
pub struct Touch {
    clock: SandboxClock,
}

impl Touch {
    /// Touch builtin parsing `-d` dates against `clock` (shared with `date`).
    pub(crate) fn with_clock(clock: SandboxClock) -> Self {
        Self { clock }
    }
}

/// `[[CC]YY]MMDDhhmm[.ss]` in the sandbox `TZ`.
fn parse_touch_timestamp(
    raw: &str,
    clock: WallClock,
    tz: Option<&String>,
) -> std::result::Result<SystemTime, String> {
    let (main, seconds) = match raw.split_once('.') {
        Some((main, seconds)) => {
            if seconds.len() != 2 || !seconds.chars().all(|ch| ch.is_ascii_digit()) {
                return Err(format!("touch: invalid date format '{}'\n", raw));
            }
            let seconds = seconds
                .parse::<u32>()
                .map_err(|_| format!("touch: invalid date format '{}'\n", raw))?;
            (main, seconds)
        }
        None => (raw, 0),
    };

    if !main.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(format!("touch: invalid date format '{}'\n", raw));
    }

    let year = match main.len() {
        8 => clock.now().year(),
        10 => {
            let yy = main[0..2]
                .parse::<i32>()
                .map_err(|_| format!("touch: invalid date format '{}'\n", raw))?;
            if yy >= 69 { 1900 + yy } else { 2000 + yy }
        }
        12 => main[0..4]
            .parse::<i32>()
            .map_err(|_| format!("touch: invalid date format '{}'\n", raw))?,
        _ => return Err(format!("touch: invalid date format '{}'\n", raw)),
    };

    let offset = main.len() - 8;
    let month = main[offset..offset + 2]
        .parse::<u32>()
        .map_err(|_| format!("touch: invalid date format '{}'\n", raw))?;
    let day = main[offset + 2..offset + 4]
        .parse::<u32>()
        .map_err(|_| format!("touch: invalid date format '{}'\n", raw))?;
    let hour = main[offset + 4..offset + 6]
        .parse::<u32>()
        .map_err(|_| format!("touch: invalid date format '{}'\n", raw))?;
    let minute = main[offset + 6..offset + 8]
        .parse::<u32>()
        .map_err(|_| format!("touch: invalid date format '{}'\n", raw))?;

    let naive = NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(hour, minute, seconds))
        .ok_or_else(|| format!("touch: invalid date format '{}'\n", raw))?;

    let fields = [
        naive.year().into(),
        naive.month().into(),
        naive.day().into(),
        naive.hour().into(),
        naive.minute().into(),
        naive.second().into(),
    ];
    // Without a value it is a time that the zone skips.
    let utc = super::Date::with_clock(clock)
        .mktime(tz, fields)
        .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0))
        .ok_or_else(|| format!("touch: invalid date format '{}'\n", raw))?;
    Ok(crate::time_compat::from_chrono(utc))
}

const TOUCH_HELP: &str = "Usage: touch [OPTION]... FILE...\nUpdate the access and modification times of each FILE to the current time.\nA FILE argument that does not exist is created empty, unless -c is supplied.\n\n  -a\t\t\tchange only the access time (same as -m: the VFS keeps one timestamp)\n  -c, --no-create\tdo not create any files\n  -d, --date=STRING\tparse STRING and use it instead of current time\n  -f\t\t\t(ignored)\n  -h, --no-dereference\taffect each symbolic link instead of any referenced file\n  -m\t\t\tchange only the modification time\n  -r, --reference=FILE\tuse this file's times instead of current time\n  -t STAMP\t\tuse [[CC]YY]MMDDhhmm[.ss] instead of current time\n      --time=WORD\tchange the specified time (accepted)\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n";

#[async_trait]
impl Builtin for Touch {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) =
            super::check_help_version(ctx.args, TOUCH_HELP, Some("touch (bashkit) 0.1"))
        {
            return Ok(r);
        }

        let fail = |msg: String| Ok(ExecResult::err(msg, 1));
        let mut files = Vec::new();
        let date = super::Date::with_clock(self.clock.wall());
        let mut target_time = self.clock.file_time();
        let mut no_create = false;
        let mut reference: Option<String> = None;
        let mut args = ctx.args.iter();
        while let Some(arg) = args.next() {
            let a = arg.as_str();
            if a == "--" {
                files.extend(args.by_ref());
                break;
            }
            if !a.starts_with('-') || a == "-" {
                files.push(arg);
                continue;
            }
            if let Some(long) = a.strip_prefix("--") {
                let (key, inline) = match long.split_once('=') {
                    Some((k, v)) => (k, Some(v.to_string())),
                    None => (long, None),
                };
                let mut value = || inline.clone().or_else(|| args.next().cloned());
                match key {
                    "no-create" => no_create = true,
                    "no-dereference" => {}
                    "time" => {
                        value();
                    }
                    "date" => {
                        let Some(v) = value() else {
                            return fail("touch: option '--date' requires an argument\n".into());
                        };
                        match date.parse_date(ctx.env.get("TZ"), &v) {
                            Ok(dt) => target_time = crate::time_compat::from_chrono(dt),
                            Err(_) => return fail(format!("touch: invalid date format '{v}'\n")),
                        }
                    }
                    "reference" => reference = value(),
                    _ => return fail(format!("touch: unrecognized option '{a}'\n")),
                }
                continue;
            }
            let chars: Vec<char> = a[1..].chars().collect();
            for (idx, c) in chars.iter().enumerate() {
                let rest: String = chars[idx + 1..].iter().collect();
                let mut value = || {
                    if rest.is_empty() {
                        args.next().cloned()
                    } else {
                        Some(rest.clone())
                    }
                };
                match c {
                    'a' | 'm' | 'f' | 'h' => continue,
                    'c' => {
                        no_create = true;
                        continue;
                    }
                    'd' => {
                        let Some(v) = value() else {
                            return fail("touch: option requires an argument -- 'd'\n".into());
                        };
                        match date.parse_date(ctx.env.get("TZ"), &v) {
                            Ok(dt) => target_time = crate::time_compat::from_chrono(dt),
                            Err(_) => return fail(format!("touch: invalid date format '{v}'\n")),
                        }
                    }
                    't' => {
                        let Some(v) = value() else {
                            return fail("touch: option requires an argument -- 't'\n".into());
                        };
                        match parse_touch_timestamp(&v, self.clock.wall(), ctx.env.get("TZ")) {
                            Ok(parsed) => target_time = parsed,
                            Err(err) => return fail(err),
                        }
                    }
                    'r' => {
                        let Some(v) = value() else {
                            return fail("touch: option requires an argument -- 'r'\n".into());
                        };
                        reference = Some(v);
                    }
                    other => return fail(format!("touch: invalid option -- '{other}'\n")),
                }
                break;
            }
        }

        if let Some(r) = reference {
            if r.is_empty() {
                return fail(
                    "touch: failed to get attributes of '': No such file or directory\n".into(),
                );
            }
            match ctx.fs.stat(&resolve_path(ctx.cwd, &r)).await {
                Ok(meta) => target_time = meta.modified,
                Err(_) => {
                    return fail(format!(
                        "touch: failed to get attributes of '{r}': No such file or directory\n"
                    ));
                }
            }
        }

        if files.is_empty() {
            return fail("touch: missing file operand\n".to_string());
        }

        let mut errors = super::OperandErrors::default();
        for file in files {
            let Some(path) = resolve_file_operand(ctx.cwd, file) else {
                if no_create {
                    continue;
                }
                errors.add(fail(
                    "touch: cannot touch '': No such file or directory\n".into(),
                )?);
                continue;
            };

            if !ctx.fs.exists(&path).await.unwrap_or(false) {
                if no_create {
                    continue;
                }
                if let Err(e) = ctx.fs.write_file(&path, &[]).await {
                    errors.add(fail(format!(
                        "touch: cannot touch '{}': {}\n",
                        file,
                        crate::error::io_error_reason(&e)
                    ))?);
                    continue;
                }
            }

            if let Err(e) = ctx.fs.set_modified_time(&path, target_time).await {
                errors.add(fail(format!(
                    "touch: cannot touch '{}': {}\n",
                    file,
                    crate::error::io_error_reason(&e)
                ))?);
                continue;
            }
        }

        Ok(errors.finish(ExecResult::ok(String::new())))
    }
}

/// The ln builtin - create links.
///
/// Usage: ln [-sfnTv] TARGET LINK_NAME
///        ln [-sfnv] TARGET... DIRECTORY
///
/// Options:
///   -s   Create symbolic link (default in Bashkit; hard links not supported in VFS)
///   -f   Force: remove existing destination files
///   -n   Treat a symlink to a directory as the link to replace
///   -T   Always treat LINK_NAME as the link itself
///   -v   Print each link made
///
/// Note: In Bashkit's virtual filesystem, all links are symbolic.
/// Hard links are not supported; `-s` is implied.
pub struct Ln;

/// Decision: GNU `ln` destination rules, symbolic links only (L-FS-001).
/// A destination that is a directory (following a symlink unless `-n`)
/// receives `DIR/basename(TARGET)`; `-n` treats a symlink to a directory as
/// the link to replace (the `ln -sfn releases/v2 current` idiom); `-T` always
/// treats the destination as the link name. A real directory is never
/// replaced, so `-f` cannot orphan its children (issue #1577).
#[async_trait]
impl Builtin for Ln {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: ln [OPTION]... TARGET LINK_NAME\n  or:  ln [OPTION]... TARGET... DIRECTORY\nCreate a link to TARGET with the name LINK_NAME, or links in DIRECTORY.\n\n  -s, --symbolic\t\tmake symbolic links instead of hard links\n  -f, --force\t\t\tremove existing destination files\n  -n, --no-dereference\t\ttreat LINK_NAME as a normal file if it is a\n\t\t\t\tsymbolic link to a directory\n  -T, --no-target-directory\ttreat LINK_NAME as a normal file always\n  -v, --verbose\t\t\tprint name of each linked file\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n",
            Some("ln (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        let mut force = false;
        let mut symbolic = false;
        let mut no_deref = false;
        let mut no_target_dir = false;
        let mut verbose = false;
        let mut files: Vec<&str> = Vec::new();
        let mut opts_done = false;

        for arg in ctx.args.iter() {
            if opts_done || arg == "-" || !arg.starts_with('-') {
                files.push(arg);
            } else if arg == "--" {
                opts_done = true;
            } else if let Some(long) = arg.strip_prefix("--") {
                match long {
                    "symbolic" => symbolic = true,
                    "logical" | "physical" => {}
                    "force" => force = true,
                    "no-dereference" => no_deref = true,
                    "no-target-directory" => no_target_dir = true,
                    "verbose" => verbose = true,
                    _ => return Ok(super::invalid_option("ln", arg, 1)),
                }
            } else {
                for c in arg[1..].chars() {
                    match c {
                        // symbolic: always symbolic in the VFS; -L/-P only
                        // matter for hard links.
                        's' => symbolic = true,
                        'L' | 'P' => {}
                        'f' => force = true,
                        'n' => no_deref = true,
                        'T' => no_target_dir = true,
                        'v' => verbose = true,
                        _ => return Ok(super::invalid_option("ln", &format!("-{c}"), 1)),
                    }
                }
            }
        }

        if files.len() < 2 {
            return Ok(ExecResult::err("ln: missing file operand\n".to_string(), 1));
        }

        let (targets, dest) = files.split_at(files.len() - 1);
        let dest = dest[0];
        let Some(dest_path) = resolve_file_operand(ctx.cwd, dest) else {
            return Ok(ExecResult::err(
                "ln: failed to create symbolic link '': No such file or directory\n",
                1,
            ));
        };

        let into_dir = if no_target_dir {
            if targets.len() > 1 {
                return Ok(ExecResult::err(
                    format!("ln: extra operand '{}'\n", dest),
                    1,
                ));
            }
            false
        } else {
            let meta = if no_deref {
                ctx.fs.lstat(&dest_path).await
            } else {
                ctx.fs.stat(&dest_path).await
            };
            matches!(meta, Ok(m) if m.file_type.is_dir())
        };
        if targets.len() > 1 && !into_dir {
            return Ok(ExecResult::err(
                format!("ln: target '{}' is not a directory\n", dest),
                1,
            ));
        }

        let mut out = String::new();
        let mut errors = String::new();
        for target in targets {
            if target.is_empty() {
                errors.push_str("ln: empty target: No such file or directory\n");
                continue;
            }
            // Without -s GNU makes a hard link, which needs an existing
            // TARGET. The VFS links symbolically either way, but a missing
            // TARGET still fails as in GNU (#3158), not as a dangling link.
            if !symbolic
                && !ctx
                    .fs
                    .exists(&vfs_join(ctx.cwd, target))
                    .await
                    .unwrap_or(false)
            {
                errors.push_str(&format!(
                    "ln: failed to access '{target}': No such file or directory\n"
                ));
                continue;
            }
            // Linking to it anyway would claim a hard link that no system
            // makes, so the script would go on as if it had one.
            if !symbolic
                && let Ok(meta) = ctx.fs.stat(&vfs_join(ctx.cwd, target)).await
                && meta.file_type.is_dir()
            {
                errors.push_str(&format!(
                    "ln: {target}: hard link not allowed for directory\n"
                ));
                continue;
            }
            let (link_name, link_path) = if into_dir {
                let base = target
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(target);
                let shown = if dest.ends_with('/') {
                    format!("{dest}{base}")
                } else {
                    format!("{dest}/{base}")
                };
                (shown, vfs_join(&dest_path, base))
            } else {
                (dest.to_string(), dest_path.clone())
            };

            if let Ok(meta) = ctx.fs.lstat(&link_path).await {
                if !force {
                    errors.push_str(&format!(
                        "ln: failed to create symbolic link '{}': File exists\n",
                        link_name
                    ));
                    continue;
                }
                if meta.file_type.is_dir() {
                    errors.push_str(&format!(
                        "ln: '{}': cannot overwrite directory\n",
                        link_name
                    ));
                    continue;
                }
                if let Err(e) = ctx.fs.remove(&link_path, false).await {
                    errors.push_str(&format!("ln: cannot remove '{}': {}\n", link_name, e));
                    continue;
                }
            }

            if let Err(e) = ctx.fs.symlink(Path::new(target), &link_path).await {
                errors.push_str(&format!(
                    "ln: failed to create symbolic link '{}': {}\n",
                    link_name, e
                ));
                continue;
            }
            if verbose {
                out.push_str(&format!("'{}' -> '{}'\n", link_name, target));
            }
        }

        if errors.is_empty() {
            Ok(ExecResult::ok(out))
        } else {
            let mut r = ExecResult::err(errors, 1);
            r.stdout = out.into();
            Ok(r)
        }
    }
}

/// The chown builtin - change file ownership (no-op in VFS).
///
/// Usage: chown [-R] OWNER[:GROUP] FILE...
///
/// In the virtual filesystem there are no real UIDs/GIDs, so chown is a no-op
/// that simply validates arguments and succeeds silently.
pub struct Chown;

#[async_trait]
impl Builtin for Chown {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: chown [OPTION]... OWNER[:GROUP] FILE...\nChange file owner and group.\n\n  -R, --recursive\toperate on files and directories recursively\n      --help\t\tdisplay this help and exit\n      --version\t\toutput version information and exit\n",
            Some("chown (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        // Ownership does not change in the VFS, so no option has an effect.
        let (opts, positional) =
            match gnu_getopt("chown", ctx.args, "RcfhvHLP", CHOWN_LONG, true, 1) {
                Ok(parsed) => parsed,
                Err(usage) => return Ok(usage),
            };
        let reference = opts.into_iter().rev().find(|opt| opt.key == 'r');
        let reference = reference.and_then(|opt| opt.value);

        if let Some(file) = &reference
            && !ctx
                .fs
                .exists(&resolve_path(ctx.cwd, file))
                .await
                .unwrap_or(false)
        {
            return Ok(ExecResult::err(
                format!("chown: failed to get attributes of '{file}': No such file or directory\n"),
                1,
            ));
        }
        // The owner is taken but not applied. `--reference` stands for it.
        let owners = usize::from(reference.is_none());
        if positional.len() <= owners {
            return Ok(ExecResult::err("chown: missing operand\n".to_string(), 1));
        }

        // Validate that target files exist
        let mut errors = super::OperandErrors::default();
        for file in &positional[owners..] {
            let path = resolve_path(ctx.cwd, file);
            if !ctx.fs.exists(&path).await.unwrap_or(false) {
                errors.add(ExecResult::err(
                    format!(
                        "chown: cannot access '{}': No such file or directory\n",
                        file
                    ),
                    1,
                ));
                continue;
            }
        }

        Ok(errors.finish(ExecResult::ok(String::new())))
    }
}

const CHOWN_LONG: &[(&str, OptArg, char)] = &[
    ("changes", OptArg::No, 'c'),
    ("dereference", OptArg::No, 'd'),
    ("from", OptArg::Required, 'F'),
    ("no-dereference", OptArg::No, 'h'),
    ("no-preserve-root", OptArg::No, 'n'),
    ("preserve-root", OptArg::No, 'n'),
    ("quiet", OptArg::No, 'f'),
    ("recursive", OptArg::No, 'R'),
    ("reference", OptArg::Required, 'r'),
    ("silent", OptArg::No, 'f'),
    ("verbose", OptArg::No, 'v'),
];

/// The mktemp builtin - create temporary files or directories.
///
/// Argument surface is generated from uutils/coreutils' `uu_app()` via
/// the `bashkit-coreutils-port` codegen tool — see
/// `generated/mktemp_args.rs`. Behaviour is implemented locally
/// against the bashkit VFS.
///
/// Options of note:
///   -d, --directory      Create a directory instead of a file.
///   -p / --tmpdir[=DIR]  Prefix dir (defaults to /tmp).
///   -u, --dry-run        Print the would-be path without creating it.
///   --suffix=SUFFIX      Append SUFFIX after the template's `X`s.
///   -q, --quiet          Suppress error diagnostics on failure.
pub struct Mktemp;

/// `len` random `[A-Za-z0-9]` characters, re-seeded per attempt.
fn mktemp_random(attempt: usize, len: usize) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let state = RandomState::new();
    (0..len)
        .map(|i| {
            let mut hasher = state.build_hasher();
            hasher.write_usize(attempt);
            hasher.write_usize(i);
            CHARS[(hasher.finish() % CHARS.len() as u64) as usize] as char
        })
        .collect()
}

/// Split TEMPLATE into (prefix, X count, suffix) the GNU way: without
/// `--suffix`, the suffix is whatever follows the last `X`.
fn mktemp_split<'a>(
    template: &'a str,
    suffix: Option<&'a str>,
) -> std::result::Result<(&'a str, usize, &'a str), String> {
    let (body, suffix) = match suffix {
        Some(suf) => (template, suf),
        None => match template.rfind('X') {
            Some(i) => (&template[..=i], &template[i + 1..]),
            None => (template, ""),
        },
    };
    let xs = body.bytes().rev().take_while(|b| *b == b'X').count();
    if xs < 3 {
        return Err(format!("mktemp: too few X's in template '{template}'\n"));
    }
    Ok((&body[..body.len() - xs], xs, suffix))
}

// Cached `mktemp` arg surface: pre-built once, cloned per invocation.
// See `builtins::clap_cache` for why it is built, not just constructed.
cached_command!(mktemp_cmd, super::generated::mktemp_args::mktemp_command());

#[async_trait]
impl Builtin for Mktemp {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        use std::ffi::OsString;
        use std::path::PathBuf;

        let argv: Vec<OsString> = std::iter::once(OsString::from("mktemp"))
            .chain(ctx.args.iter().map(OsString::from))
            .collect();

        let matches = match mktemp_cmd().try_get_matches_from(argv) {
            Ok(m) => m,
            Err(e) => return Ok(super::coreutils_usage_error("mktemp", e, 1)),
        };

        let create_dir = matches.get_flag("directory");
        let dry_run = matches.get_flag("dry-run");
        let quiet = matches.get_flag("quiet");
        let use_t = matches.get_flag("t");
        // -p and --tmpdir parse to Option<PathBuf>; an empty value means
        // "use $TMPDIR or /tmp".
        let p_value: Option<&Option<PathBuf>> = matches.get_one("p");
        let tmpdir_value: Option<&Option<PathBuf>> = matches.get_one("tmpdir");
        let dir_arg: Option<String> = match (tmpdir_value, p_value) {
            (Some(Some(p)), _) | (_, Some(Some(p))) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        }
        .filter(|d| !d.is_empty());
        let suffix_arg = matches
            .get_one::<OsString>("suffix")
            .map(|s| s.to_string_lossy().into_owned());
        let template_arg: Option<String> = matches
            .get_one::<OsString>("template")
            .map(|s| s.to_string_lossy().into_owned());

        let fail = |msg: String| ExecResult::err(if quiet { String::new() } else { msg }, 1);

        // A bare `--tmpdir` has no value to get, but still asks for the
        // directory: without this the file landed in the current one.
        let tmpdir_given =
            matches.value_source("tmpdir") == Some(clap::parser::ValueSource::CommandLine);
        // GNU: no TEMPLATE implies --tmpdir; -t prefers $TMPDIR over -p.
        let use_dest_dir = template_arg.is_none() || p_value.is_some() || tmpdir_given || use_t;
        let template = template_arg.unwrap_or_else(|| "tmp.XXXXXXXXXX".to_string());
        if suffix_arg.as_deref().is_some_and(|s| s.contains('/')) {
            return Ok(fail(format!(
                "mktemp: invalid suffix '{}', contains directory separator\n",
                suffix_arg.as_deref().unwrap_or_default()
            )));
        }
        let (prefix, xs, suffix) = match mktemp_split(&template, suffix_arg.as_deref()) {
            Ok(parts) => parts,
            Err(msg) => return Ok(fail(msg)),
        };
        let env_tmpdir = ctx.env.get("TMPDIR").filter(|d| !d.is_empty()).cloned();
        let dest_dir = if !use_dest_dir {
            None
        } else if use_t {
            Some(env_tmpdir.or(dir_arg).unwrap_or_else(|| "/tmp".to_string()))
        } else {
            Some(dir_arg.or(env_tmpdir).unwrap_or_else(|| "/tmp".to_string()))
        };
        if dest_dir.is_some() && template.starts_with('/') {
            return Ok(fail(format!(
                "mktemp: invalid template, '{template}'; with --tmpdir, it may not be absolute\n"
            )));
        }
        if use_t && template.contains('/') {
            return Ok(fail(format!(
                "mktemp: invalid template, '{template}', contains directory separator\n"
            )));
        }
        // Sandbox convenience: a VFS without /tmp still gets the default
        // directory (an explicit -p/TMPDIR directory must already exist).
        if dest_dir.as_deref() == Some("/tmp") {
            let tmp = std::path::Path::new("/tmp");
            if !ctx.fs.exists(tmp).await.unwrap_or(false) {
                let _ = ctx.fs.mkdir(tmp, true).await;
            }
        }
        let shown_template = match &dest_dir {
            Some(dir) => format!("{}/{template}", dir.trim_end_matches('/')),
            None => template.clone(),
        };

        for attempt in 0..MKTEMP_MAX_ATTEMPTS {
            let name = format!("{prefix}{}{suffix}", mktemp_random(attempt, xs));
            // Shown as built (relative stays relative); created under cwd.
            let shown = match &dest_dir {
                Some(dir) => format!("{}/{name}", dir.trim_end_matches('/')),
                None => name,
            };
            let full_path = resolve_path(ctx.cwd, &shown);

            if ctx.fs.exists(&full_path).await.unwrap_or(false) {
                continue;
            }
            if dry_run {
                return Ok(ExecResult::ok(format!("{shown}\n")));
            }
            let created = if create_dir {
                ctx.fs.mkdir(&full_path, false).await
            } else {
                ctx.fs.write_file(&full_path, &[]).await
            };
            match created {
                Ok(_) => return Ok(ExecResult::ok(format!("{shown}\n"))),
                Err(_) if ctx.fs.exists(&full_path).await.unwrap_or(false) => continue,
                Err(_) => {
                    let what = if create_dir { "directory" } else { "file" };
                    let parent_missing = match full_path.parent() {
                        Some(p) => !ctx.fs.exists(p).await.unwrap_or(false),
                        None => false,
                    };
                    let reason = if parent_missing {
                        "No such file or directory"
                    } else {
                        "Permission denied"
                    };
                    return Ok(fail(format!(
                        "mktemp: failed to create {what} via template '{shown_template}': {reason}\n"
                    )));
                }
            }
        }

        Ok(fail(format!(
            "mktemp: failed to create file via template '{shown_template}': File exists\n"
        )))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::Chmod;
    use chrono::{Datelike, Timelike};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::{FileSystem, InMemoryFs};

    async fn create_test_ctx() -> (Arc<InMemoryFs>, PathBuf, HashMap<String, String>) {
        let fs = Arc::new(InMemoryFs::new());
        let cwd = PathBuf::from("/home/user");
        let variables = HashMap::new();

        // Create the cwd
        fs.mkdir(&cwd, true).await.unwrap();

        (fs, cwd, variables)
    }

    #[tokio::test]
    async fn test_mkdir_simple() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec!["testdir".to_string()];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Mkdir.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(fs.exists(&cwd.join("testdir")).await.unwrap());
    }

    #[tokio::test]
    async fn test_mkdir_recursive() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec!["-p".to_string(), "a/b/c".to_string()];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Mkdir.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(fs.exists(&cwd.join("a/b/c")).await.unwrap());
    }

    #[tokio::test]
    async fn test_touch_create() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec!["newfile.txt".to_string()];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Touch::default().execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(fs.exists(&cwd.join("newfile.txt")).await.unwrap());
    }

    #[tokio::test]
    async fn test_touch_t_sets_existing_file_mtime() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();
        let file = cwd.join("existing.txt");
        fs.write_file(&file, b"content").await.unwrap();

        let args = vec![
            "-t".to_string(),
            "202604061200.00".to_string(),
            "existing.txt".to_string(),
        ];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Touch::default().execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);

        let metadata = fs.stat(&file).await.unwrap();
        let modified = crate::time_compat::to_chrono_utc(metadata.modified);
        assert_eq!(modified.year(), 2026);
        assert_eq!(modified.month(), 4);
        assert_eq!(modified.day(), 6);
        assert_eq!(modified.hour(), 12);
        assert_eq!(modified.minute(), 0);
        assert_eq!(modified.second(), 0);
    }

    #[tokio::test]
    async fn test_touch_t_rejects_invalid_timestamp() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec![
            "-t".to_string(),
            "not-a-timestamp".to_string(),
            "existing.txt".to_string(),
        ];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Touch::default().execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid date format"));
    }

    #[tokio::test]
    async fn test_rm_file() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        // Create a file first
        fs.write_file(&cwd.join("testfile.txt"), b"content")
            .await
            .unwrap();

        let args = vec!["testfile.txt".to_string()];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Rm.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(!fs.exists(&cwd.join("testfile.txt")).await.unwrap());
    }

    #[tokio::test]
    async fn test_rm_force_nonexistent() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec!["-f".to_string(), "nonexistent".to_string()];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Rm.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0); // No error with -f
    }

    #[tokio::test]
    async fn test_cp_file() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        // Create source file
        fs.write_file(&cwd.join("source.txt"), b"content")
            .await
            .unwrap();

        let args = vec!["source.txt".to_string(), "dest.txt".to_string()];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Cp.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(fs.exists(&cwd.join("dest.txt")).await.unwrap());

        let content = fs.read_file(&cwd.join("dest.txt")).await.unwrap();
        assert_eq!(content, b"content");
    }

    #[tokio::test]
    async fn test_mv_file() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        // Create source file
        fs.write_file(&cwd.join("source.txt"), b"content")
            .await
            .unwrap();

        let args = vec!["source.txt".to_string(), "dest.txt".to_string()];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Mv.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(!fs.exists(&cwd.join("source.txt")).await.unwrap());
        assert!(fs.exists(&cwd.join("dest.txt")).await.unwrap());
    }

    #[tokio::test]
    async fn test_chmod_octal() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        // Create a file
        fs.write_file(&cwd.join("script.sh"), b"#!/bin/bash")
            .await
            .unwrap();

        let args = vec!["755".to_string(), "script.sh".to_string()];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Chmod.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);

        let meta = fs.stat(&cwd.join("script.sh")).await.unwrap();
        assert_eq!(meta.mode, 0o755);
    }

    /// Regression: issue #1577. `ln -f` must never replace a non-empty
    /// directory (on the in-memory VFS that would orphan its children). Like
    /// GNU ln, the link goes inside the directory; with `-T` ln refuses.
    #[tokio::test]
    async fn test_ln_force_over_non_empty_dir_keeps_children() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        // Set up: target file + non-empty destination directory.
        fs.write_file(&cwd.join("target.txt"), b"content")
            .await
            .unwrap();
        fs.mkdir(&cwd.join("destdir"), false).await.unwrap();
        fs.write_file(&cwd.join("destdir/child.txt"), b"x")
            .await
            .unwrap();

        for (flags, want_exit) in [("-sf", 0), ("-sfT", 1)] {
            let args = vec![
                flags.to_string(),
                "target.txt".to_string(),
                "destdir".to_string(),
            ];
            let ctx = Context {
                args: &args,
                env: &env,
                variables: &mut variables,
                cwd: &mut cwd,
                fs: fs.clone(),
                stdin: None,
                #[cfg(feature = "http_client")]
                http_client: None,
                #[cfg(feature = "ssh")]
                ssh_client: None,
                shell: None,
            };
            let result = Ln.execute(ctx).await.unwrap();
            assert_eq!(result.exit_code, want_exit, "ln {flags}");
            assert!(
                fs.exists(&cwd.join("destdir/child.txt")).await.unwrap(),
                "child file must not be orphaned (ln {flags})"
            );
        }
        let link = fs.read_link(&cwd.join("destdir/target.txt")).await.unwrap();
        assert_eq!(link, std::path::PathBuf::from("target.txt"));
    }

    #[test]
    fn test_mktemp_split_template() {
        assert_eq!(
            mktemp_split("/tmp/myapp.XXXXXX", None),
            Ok(("/tmp/myapp.", 6, ""))
        );
        assert_eq!(mktemp_split("aXXXb.txt", None), Ok(("a", 3, "b.txt")));
        assert_eq!(mktemp_split("aXXXX", Some(".c")), Ok(("a", 4, ".c")));
        assert!(mktemp_split("/tmp/myapp", None).is_err());
        assert!(mktemp_split("aXX", None).is_err());
    }

    #[test]
    fn test_mktemp_random_charset() {
        let r = mktemp_random(0, 32);
        assert_eq!(r.len(), 32);
        assert!(r.bytes().all(|b| b.is_ascii_alphanumeric()));
    }

    async fn run_fileop<B: Builtin>(builtin: &B, args: &[&str]) -> ExecResult {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };
        builtin.execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_mkdir_rejects_unknown_option() {
        let result = run_fileop(&Mkdir, &["-Q", "dir"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[tokio::test]
    async fn test_rm_rejects_unknown_option() {
        let result = run_fileop(&Rm, &["-Q", "file"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[tokio::test]
    async fn test_cp_rejects_unknown_option() {
        let result = run_fileop(&Cp, &["-Q", "a", "b"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[tokio::test]
    async fn test_mv_rejects_unknown_option() {
        let result = run_fileop(&Mv, &["-Q", "a", "b"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[tokio::test]
    async fn test_chown_rejects_unknown_option() {
        let result = run_fileop(&Chown, &["-Q", "user", "file"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }
}
