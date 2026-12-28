//! `chmod` and the file mode syntax shared with `find -perm` and `install`.
//!
//! Decision: [`apply_mode`] follows gnulib's `mode_adjust`: a clause without
//! `ugoa` leaves out the umask bits, `X` looks at directories, and a short
//! octal mode or `=` keeps the set-id bits of a directory.
//! `-R` walks with an explicit stack and never follows a link it meets, so a
//! link to a parent cannot make it loop.

use crate::shared_sort::SharedSort as _;
use async_trait::async_trait;
use std::path::PathBuf;

use super::arg_parser::{OptArg, gnu_getopt};
use super::{Builtin, Context, OperandErrors, resolve_file_operand};
use crate::error::{Error, Result, io_error_reason};
use crate::fs::Metadata;
use crate::interpreter::ExecResult;

const HELP: &str = "Usage: chmod [OPTION]... MODE[,MODE]... FILE...\n  or:  chmod [OPTION]... --reference=RFILE FILE...\nChange the mode of each FILE to MODE.\nMODE can be octal (e.g., 755) or symbolic (e.g., u+x, a+r, go-w).\n\n  -c, --changes\tlike verbose but report only when a change is made\n  -f, --silent, --quiet\tsuppress most error messages\n  -v, --verbose\toutput a diagnostic for every file processed\n      --reference=RFILE\tuse RFILE's mode instead of MODE values\n  -R, --recursive\tchange files and directories recursively\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n";

/// Apply a MODE operand (`755`, `u+x,go-w`, `g=u`, `+644`) to `current`.
/// `None` if it is not a valid mode.
pub(super) fn apply_mode(mode: &str, current: u32, is_dir: bool, umask: u32) -> Option<u32> {
    let octal = |s: &str| {
        s.bytes()
            .all(|b| (b'0'..=b'7').contains(&b))
            .then(|| u32::from_str_radix(s, 8).ok())
            .flatten()
            .filter(|m| *m <= 0o7777)
    };
    let set_id = if is_dir { 0o6000 } else { 0 };
    if mode.starts_with(|c: char| c.is_ascii_digit()) {
        let value = octal(mode)?;
        // `755` keeps a directory's set-id bits, `00755` clears them.
        let kept = if mode.len() < 5 { set_id & !value } else { 0 };
        return Some((current & kept) | value);
    }
    let mut result = current & 0o7777;
    for clause in mode.split(',') {
        let op_at = clause.find(['+', '-', '='])?;
        let (who, mut rest) = clause.split_at(op_at);
        let mut affected = 0;
        for c in who.chars() {
            affected |= match c {
                'u' => 0o4700,
                'g' => 0o2070,
                'o' => 0o1007,
                'a' => 0o7777,
                _ => return None,
            };
        }
        // One clause may hold several actions: `u+r-w`.
        while !rest.is_empty() {
            let (op, tail) = rest.split_at(1);
            let end = tail.find(['+', '-', '=']).unwrap_or(tail.len());
            let (perms, next) = tail.split_at(end);
            rest = next;
            let mut value = 0;
            let mut numeric = false;
            match perms {
                "u" | "g" | "o" => {
                    let shift = match perms {
                        "u" => 6,
                        "g" => 3,
                        _ => 0,
                    };
                    value = ((result >> shift) & 7) * 0o111;
                }
                _ if perms.starts_with(|c: char| c.is_ascii_digit()) => {
                    if !who.is_empty() {
                        return None;
                    }
                    value = octal(perms)?;
                    numeric = true;
                }
                _ => {
                    for c in perms.chars() {
                        value |= match c {
                            'r' => 0o444,
                            'w' => 0o222,
                            'x' => 0o111,
                            'X' if is_dir || result & 0o111 != 0 => 0o111,
                            'X' => 0,
                            's' => 0o6000,
                            't' => 0o1000,
                            _ => return None,
                        };
                    }
                }
            }
            let mentioned = match affected {
                _ if numeric => 0o7777,
                0 => value,
                affected => affected & value,
            };
            let omitted = set_id & !mentioned;
            value &= match affected {
                _ if numeric => 0o7777,
                0 => !umask,
                affected => affected,
            } & !omitted;
            match op {
                "+" => result |= value,
                "-" => result &= !value,
                _ => {
                    let others = if affected == 0 { 0 } else { !affected };
                    result = (result & (others | omitted)) | value;
                }
            }
        }
    }
    Some(result & 0o7777)
}

/// `rwxr-xr-x`, with `s`, `S`, `t` and `T` for the special bits.
pub(super) fn permission_text(mode: u32) -> String {
    let mut text = String::with_capacity(9);
    for (shift, special, set, unset) in [
        (6, 0o4000, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        let bits = mode >> shift;
        text.push(if bits & 4 != 0 { 'r' } else { '-' });
        text.push(if bits & 2 != 0 { 'w' } else { '-' });
        text.push(match (mode & special != 0, bits & 1 != 0) {
            (true, true) => set,
            (true, false) => unset,
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    text
}

/// The chmod builtin - change file mode bits.
///
/// Usage: chmod [-Rcfv] MODE FILE...
///
/// MODE can be octal (e.g., 755) or symbolic (e.g., u+x, a+r, go-w)
pub struct Chmod;

#[derive(Default)]
struct Options {
    recursive: bool,
    verbose: bool,
    changes: bool,
    quiet: bool,
    preserve_root: bool,
    reference: Option<String>,
    /// MODE was written like an option (`chmod -w f`).
    dash_mode: Option<String>,
}

/// Split off modes that look like options (`-x`, `-rwx`, `-w,o+r`), which
/// GNU's getopt string lists letter by letter.
fn take_dash_modes(args: &[String], opts: &mut Options) -> Vec<String> {
    let mut rest = Vec::with_capacity(args.len());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            rest.push(arg.clone());
            rest.extend(args.by_ref().cloned());
        } else if let Some(body) = arg.strip_prefix('-')
            && body.starts_with(|c: char| "rwxXstugoa,+=01234567".contains(c))
        {
            match &mut opts.dash_mode {
                Some(mode) => {
                    mode.push(',');
                    mode.push_str(arg);
                }
                None => opts.dash_mode = Some(arg.clone()),
            }
        } else {
            rest.push(arg.clone());
        }
    }
    rest
}

#[allow(clippy::result_large_err)]
fn parse(args: &[String]) -> std::result::Result<(Options, Vec<String>), ExecResult> {
    let mut opts = Options::default();
    let args = take_dash_modes(args, &mut opts);
    let (parsed, operands) = gnu_getopt(
        "chmod",
        &args,
        "Rcfv",
        &[
            ("recursive", OptArg::No, 'R'),
            ("changes", OptArg::No, 'c'),
            ("quiet", OptArg::No, 'f'),
            ("silent", OptArg::No, 'f'),
            ("verbose", OptArg::No, 'v'),
            ("reference", OptArg::Required, 'r'),
            ("preserve-root", OptArg::No, 'p'),
            ("no-preserve-root", OptArg::No, 'n'),
        ],
        true,
        1,
    )?;
    for opt in parsed {
        match opt.key {
            'R' => opts.recursive = true,
            // The last of -c and -v wins.
            'c' => (opts.changes, opts.verbose) = (true, false),
            'v' => (opts.changes, opts.verbose) = (false, true),
            'f' => opts.quiet = true,
            'r' => opts.reference = opt.value,
            'p' => opts.preserve_root = true,
            _ => opts.preserve_root = false,
        }
    }
    Ok((opts, operands))
}

#[async_trait]
impl Builtin for Chmod {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(ctx.args, HELP, Some("chmod (bashkit) 0.1")) {
            return Ok(r);
        }
        let (opts, mut files) = match parse(ctx.args) {
            Ok(parsed) => parsed,
            Err(failed) => return Ok(failed),
        };
        let usage = |msg: String| Ok(ExecResult::err(format!("chmod: {msg}\n"), 1));
        let mode = if opts.reference.is_some() {
            if opts.dash_mode.is_some() {
                return usage("cannot combine mode and --reference options".to_string());
            }
            None
        } else if let Some(mode) = &opts.dash_mode {
            Some(mode.clone())
        } else if files.is_empty() {
            return usage("missing operand".to_string());
        } else {
            Some(files.remove(0))
        };
        if files.is_empty() {
            return usage(match (&mode, &opts.dash_mode) {
                (Some(mode), None) => format!("missing operand after '{mode}'"),
                _ => "missing operand".to_string(),
            });
        }
        let umask = super::shellenv::current_umask(ctx.variables);
        let mode = match (&mode, &opts.reference) {
            (Some(mode), _) => {
                if apply_mode(mode, 0, false, umask).is_none() {
                    return usage(format!("invalid mode: '{mode}'"));
                }
                mode.clone()
            }
            (None, reference) => {
                let name = reference.as_deref().unwrap_or_default();
                let meta = match resolve_file_operand(ctx.cwd, name) {
                    Some(path) => ctx.fs.stat(&path).await.ok(),
                    None => None,
                };
                let Some(meta) = meta else {
                    return usage(format!(
                        "failed to get attributes of '{name}': No such file or directory"
                    ));
                };
                // Five digits: every bit is set or cleared.
                format!("{:05o}", meta.mode & 0o7777)
            }
        };

        let budget = ctx.shell.as_ref().map(|shell| shell.execution_budget);
        let mut out = String::new();
        let mut errors = OperandErrors::default();
        for file in &files {
            let path = resolve_file_operand(ctx.cwd, file);
            let meta = match &path {
                Some(path) => ctx.fs.stat(path).await.ok(),
                None => None,
            };
            let (Some(path), Some(meta)) = (path.clone(), meta) else {
                let dangling = match &path {
                    Some(path) => ctx.fs.lstat(path).await.is_ok(),
                    None => false,
                };
                errors.note(if dangling {
                    format!("chmod: cannot operate on dangling symlink '{file}'")
                } else {
                    format!("chmod: cannot access '{file}': No such file or directory")
                });
                if opts.verbose {
                    out.push_str(&format!(
                        "failed to change mode of '{file}' from 0000 (---------) to 0000 (---------)\n"
                    ));
                }
                continue;
            };
            if opts.recursive && opts.preserve_root && path == std::path::Path::new("/") {
                errors.note(format!(
                    "chmod: it is dangerous to operate recursively on '{file}'\n\
                     chmod: use --no-preserve-root to override this failsafe"
                ));
                continue;
            }
            let mut pending: Vec<(PathBuf, String, Metadata)> = vec![(path, file.clone(), meta)];
            while let Some((path, name, meta)) = pending.pop() {
                // THREAT[TM-DOS-140]: a wide or deep tree is charged by entry.
                if let Some(budget) = budget {
                    budget.consume_work(1)?;
                }
                if meta.file_type.is_symlink() {
                    if opts.verbose {
                        out.push_str(&format!(
                            "neither symbolic link '{name}' nor referent has been changed\n"
                        ));
                    }
                    continue;
                }
                let is_dir = meta.file_type.is_dir();
                let old = meta.mode & 0o7777;
                let new = apply_mode(&mode, old, is_dir, umask).unwrap_or(old);
                match ctx.fs.chmod(&path, new).await {
                    Ok(()) => {
                        if opts.verbose && new == old {
                            out.push_str(&format!(
                                "mode of '{name}' retained as {old:04o} ({})\n",
                                permission_text(old)
                            ));
                        } else if (opts.verbose || opts.changes) && new != old {
                            out.push_str(&format!(
                                "mode of '{name}' changed from {old:04o} ({}) to {new:04o} ({})\n",
                                permission_text(old),
                                permission_text(new)
                            ));
                        }
                        // `chmod -w f` reads like "nobody may write", but the
                        // umask spares some bits: GNU says so and fails.
                        if opts.dash_mode.is_some() {
                            let naive = apply_mode(&mode, old, is_dir, 0).unwrap_or(new);
                            if new & !naive != 0 {
                                errors.note(format!(
                                    "chmod: {name}: new permissions are {}, not {}",
                                    permission_text(new),
                                    permission_text(naive)
                                ));
                            }
                        }
                    }
                    Err(e @ Error::Io(_)) => errors.note(format!(
                        "chmod: changing permissions of '{name}': {}",
                        io_error_reason(&e)
                    )),
                    Err(e) => return Err(e),
                }
                if !(opts.recursive && is_dir) {
                    continue;
                }
                match ctx.fs.read_dir(&path).await {
                    Ok(mut entries) => {
                        // Popped from the end: keep the listing's order.
                        entries.shared_sort_by(|a, b| b.name.cmp(&a.name));
                        for entry in entries {
                            let shown = if name.ends_with('/') {
                                format!("{name}{}", entry.name)
                            } else {
                                format!("{name}/{}", entry.name)
                            };
                            pending.push((
                                crate::fs::vfs_join(&path, &entry.name),
                                shown,
                                entry.metadata,
                            ));
                        }
                    }
                    Err(e @ Error::Io(_)) => errors.note(format!(
                        "chmod: cannot read directory '{name}': {}",
                        io_error_reason(&e)
                    )),
                    Err(e) => return Err(e),
                }
            }
        }
        let mut result = errors.finish(ExecResult::ok(out));
        if opts.quiet {
            result.stderr = crate::StreamData::new();
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_follow_gnu() {
        for (mode, current, is_dir, umask, expected) in [
            ("755", 0o644, false, 0o022, Some(0o755)),
            ("755", 0o2700, true, 0o022, Some(0o2755)),
            ("00755", 0o2700, true, 0o022, Some(0o755)),
            ("755", 0o2700, false, 0o022, Some(0o755)),
            ("1777", 0o755, true, 0o022, Some(0o1777)),
            ("+x", 0o644, false, 0o022, Some(0o755)),
            ("+w", 0o444, false, 0o022, Some(0o644)),
            ("a+w", 0o444, false, 0o022, Some(0o666)),
            ("-w", 0o666, false, 0o022, Some(0o466)),
            ("u=rwx,g=u,o=", 0o644, false, 0o022, Some(0o770)),
            ("u+r-w", 0o200, false, 0, Some(0o400)),
            ("X", 0o644, false, 0, None),
            ("a+X", 0o644, false, 0, Some(0o644)),
            ("a+X", 0o644, true, 0, Some(0o755)),
            ("a+X", 0o744, false, 0, Some(0o755)),
            ("u+s,+t", 0o755, false, 0, Some(0o5755)),
            ("=644", 0o777, false, 0, Some(0o644)),
            ("u=644", 0o777, false, 0, None),
            ("8", 0, false, 0, None),
            ("10000", 0, false, 0, None),
            ("", 0, false, 0, None),
            ("u+q", 0, false, 0, None),
            ("u+x,", 0, false, 0, None),
            ("u+\u{e9}", 0, false, 0, None),
        ] {
            assert_eq!(
                apply_mode(mode, current, is_dir, umask),
                expected,
                "{mode} on {current:o}"
            );
        }
        assert_eq!(permission_text(0o7644), "rwSr-Sr-T");
        assert_eq!(permission_text(0o7755), "rwsr-sr-t");
    }
}
