//! Directory stack builtins - pushd, popd, dirs
//!
//! The stack is typed interpreter state (`ShellRef::dir_stack`), reached via
//! `ctx.shell`. It is bottom-to-top: index 0 is the oldest entry, the last
//! element is the most recently pushed. The current directory (`cwd`) is not
//! part of the vec. (It used to live in the user variable namespace as
//! `_DIRSTACK_SIZE` / `_DIRSTACK_N`, which let scripts forge it.)

use async_trait::async_trait;
use std::path::PathBuf;

use super::limits::DIRSTACK_MAX_SIZE as MAX_DIRSTACK_SIZE;
use super::navigation::enter_directory;
use super::{Builtin, BuiltinSideEffect, Context};
use crate::error::Result;
use crate::fs::vfs_join;
use crate::interpreter::ExecResult;

/// The command fails because `$PWD` or `$OLDPWD` is readonly. The stack stays
/// as it is, but the shell is in the new directory (bash).
fn refused(side_effects: Vec<BuiltinSideEffect>) -> ExecResult {
    ExecResult {
        side_effects,
        ..ExecResult::err("", 1)
    }
}

fn normalize_path(base: &std::path::Path, target: &str) -> PathBuf {
    let path = if target.starts_with('/') {
        PathBuf::from(target)
    } else {
        vfs_join(base, target)
    };
    super::resolve_path(&PathBuf::from("/"), &path.to_string_lossy())
}

/// bash `polite_directory_format`: a directory under `$HOME` is shown as
/// `~` plus the rest (`$HOME` of `/` or unset disables it).
fn polite(dir: &str, home: Option<&str>) -> String {
    if let Some(home) = home.filter(|h| h.len() > 1)
        && let Some(rest) = dir.strip_prefix(home)
        && (rest.is_empty() || rest.starts_with('/'))
    {
        return format!("~{rest}");
    }
    dir.to_string()
}

/// Current dir followed by the stack from top (most recent) to bottom,
/// `~`-abbreviated unless `long`.
fn stack_entries(ctx: &Context<'_>, long: bool) -> Vec<String> {
    let home = if long {
        None
    } else {
        ctx.variables.get("HOME").map(String::as_str)
    };
    let cwd = ctx.cwd.to_string_lossy();
    let mut parts = vec![polite(&cwd, home)];
    if let Some(shell) = ctx.shell.as_ref() {
        parts.extend(shell.dir_stack.iter().rev().map(|d| polite(d, home)));
    }
    parts
}

/// Format the stack as bash's `dirs` default: one line, `~`-abbreviated.
fn format_stack(ctx: &Context<'_>) -> String {
    stack_entries(ctx, false).join(" ")
}

/// What `pushd` and `popd` were given.
enum StackArg {
    None,
    /// `+N` or `-N`, as an index into the list that `dirs` prints.
    Entry(usize),
    Dir(String),
}

/// Which entry of `dirs` a `+N` or `-N` names. `None` if it is no number.
fn stack_index(arg: &str, entries: usize) -> Option<std::result::Result<usize, ()>> {
    let (from_left, digits) = match arg.strip_prefix('+') {
        Some(digits) => (true, digits),
        None => (false, arg.strip_prefix('-')?),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let index = digits.parse::<usize>().ok().filter(|n| *n < entries);
    Some(match index {
        Some(n) if from_left => Ok(n),
        Some(n) => Ok(entries - 1 - n),
        None => Err(()),
    })
}

fn out_of_range(name: &str, arg: &str, entries: usize) -> ExecResult {
    if entries < 2 {
        return ExecResult::err(format!("{name}: directory stack empty\n"), 1);
    }
    let shown = arg.trim_start_matches(['+', '-']);
    let shown = if name == "dirs" { shown } else { arg };
    ExecResult::err(
        format!("{name}: {shown}: directory stack index out of range\n"),
        1,
    )
}

/// The arguments of `pushd`/`popd`: `-n` (leave the current directory) and
/// one operand. A `-x`/`+x` that is no number is a usage error (status 2).
fn stack_arg(
    ctx: &Context<'_>,
    name: &str,
    usage: &str,
) -> std::result::Result<(bool, StackArg), Box<ExecResult>> {
    let entries = stack_entries(ctx, true).len();
    let mut stay = false;
    let mut args = ctx.args.iter();
    while let Some(arg) = args.next() {
        let operand = if arg == "--" {
            match args.next() {
                Some(operand) => operand,
                None => break,
            }
        } else if arg == "-n" {
            stay = true;
            continue;
        } else if arg.len() > 1 && arg.starts_with(['-', '+']) {
            match stack_index(arg, entries) {
                Some(Ok(index)) => return Ok((stay, StackArg::Entry(index))),
                Some(Err(())) => return Err(Box::new(out_of_range(name, arg, entries))),
                None => {
                    return Err(Box::new(ExecResult::err(
                        format!("{name}: {arg}: invalid number\n{name}: usage: {usage}\n"),
                        2,
                    )));
                }
            }
        } else {
            arg
        };
        if args.next().is_some() {
            return Err(Box::new(ExecResult::err(
                format!("{name}: too many arguments\n"),
                1,
            )));
        }
        return Ok((stay, StackArg::Dir(operand.clone())));
    }
    Ok((stay, StackArg::None))
}

/// The pushd builtin - push directory onto stack and cd.
///
/// Usage: pushd [-n] [+N | -N | dir]
///
/// Without args, swaps current dir with the top of the stack.
/// With dir, pushes current dir onto the stack and cd to dir.
pub struct Pushd;

#[async_trait]
impl Builtin for Pushd {
    async fn execute(&self, mut ctx: Context<'_>) -> Result<ExecResult> {
        let (stay, operand) = match stack_arg(&ctx, "pushd", "pushd [-n] [+N | -N | dir]") {
            Ok(parsed) => parsed,
            Err(e) => return Ok(*e),
        };
        if let StackArg::Entry(index) = operand {
            // Rotate the list so that this entry comes first.
            let mut list = stack_entries(&ctx, true);
            list.rotate_left(index);
            let new_path = normalize_path(ctx.cwd, &list[0]);
            if !stay {
                if !ctx.fs.exists(&new_path).await.unwrap_or(false) {
                    return Ok(ExecResult::err(
                        format!("pushd: {}: No such file or directory\n", list[0]),
                        1,
                    ));
                }
                let effects = enter_directory(&mut ctx, new_path);
                if !effects.is_empty() {
                    return Ok(refused(effects));
                }
            }
            if let Some(shell) = ctx.shell.as_mut() {
                *shell.dir_stack = list.into_iter().skip(1).rev().collect();
            }
            return Ok(ExecResult::ok(format!("{}\n", format_stack(&ctx))));
        }
        let StackArg::Dir(target) = operand else {
            if stay {
                return Ok(ExecResult::ok(String::new()));
            }
            // Swap current dir with the top of the stack.
            let Some(top) = ctx.shell.as_ref().and_then(|s| s.dir_stack.last()).cloned() else {
                return Ok(ExecResult::err(
                    "pushd: no other directory\n".to_string(),
                    1,
                ));
            };
            let new_path = normalize_path(ctx.cwd, &top);
            if !ctx.fs.exists(&new_path).await.unwrap_or(false) {
                return Ok(ExecResult::err(
                    format!("pushd: {}: No such file or directory\n", top),
                    1,
                ));
            }
            let old_cwd = ctx.cwd.to_string_lossy().to_string();
            let effects = enter_directory(&mut ctx, new_path);
            if !effects.is_empty() {
                return Ok(refused(effects));
            }
            if let Some(shell) = ctx.shell.as_mut() {
                shell.dir_stack.pop();
                shell.dir_stack.push(old_cwd);
            }
            return Ok(ExecResult::ok(format!("{}\n", format_stack(&ctx))));
        };
        {
            let new_path = normalize_path(ctx.cwd, &target);

            if stay {
                if let Some(shell) = ctx.shell.as_mut() {
                    if shell.dir_stack.len() >= MAX_DIRSTACK_SIZE {
                        return Ok(ExecResult::err(
                            "pushd: directory stack full\n".to_string(),
                            1,
                        ));
                    }
                    shell.dir_stack.push(target);
                }
                return Ok(ExecResult::ok(format!("{}\n", format_stack(&ctx))));
            }

            // Single stat: distinguish "not found" from "not a directory" without
            // a redundant exists() + stat() pair (which would misreport IO/TOCTOU
            // errors as "Not a directory").
            match ctx.fs.stat(&new_path).await {
                Ok(meta) if meta.file_type.is_dir() => {}
                Ok(_) => {
                    return Ok(ExecResult::err(
                        format!("pushd: {}: Not a directory\n", target),
                        1,
                    ));
                }
                Err(_) => {
                    return Ok(ExecResult::err(
                        format!("pushd: {}: No such file or directory\n", target),
                        1,
                    ));
                }
            }

            let old_cwd = ctx.cwd.to_string_lossy().to_string();
            // DoS guard: cap stack growth (the user can no longer forge size).
            let depth = ctx.shell.as_ref().map_or(0, |s| s.dir_stack.len());
            if depth >= MAX_DIRSTACK_SIZE {
                return Ok(ExecResult::err(
                    "pushd: directory stack full\n".to_string(),
                    1,
                ));
            }
            let effects = enter_directory(&mut ctx, new_path);
            if !effects.is_empty() {
                return Ok(refused(effects));
            }
            if let Some(shell) = ctx.shell.as_mut() {
                shell.dir_stack.push(old_cwd);
            }
            Ok(ExecResult::ok(format!("{}\n", format_stack(&ctx))))
        }
    }
}

/// The popd builtin - pop directory from stack and cd.
///
/// Usage: popd [-n] [+N | -N]
///
/// Removes the top directory from the stack and cd to it.
pub struct Popd;

#[async_trait]
impl Builtin for Popd {
    async fn execute(&self, mut ctx: Context<'_>) -> Result<ExecResult> {
        let (stay, operand) = match stack_arg(&ctx, "popd", "popd [-n] [+N | -N]") {
            Ok(parsed) => parsed,
            Err(e) => return Ok(*e),
        };
        let index = match operand {
            StackArg::Dir(arg) => {
                return Ok(ExecResult::err(
                    format!("popd: {arg}: invalid argument\npopd: usage: popd [-n] [+N | -N]\n"),
                    2,
                ));
            }
            StackArg::Entry(index) => index,
            StackArg::None => 0,
        };
        let empty = || Ok(ExecResult::err("popd: directory stack empty\n", 1));
        let Some(shell) = ctx.shell.as_mut() else {
            return empty();
        };
        let len = shell.dir_stack.len();
        if len == 0 {
            return empty();
        }
        // Entry 0 is the current directory: leaving it goes to the next one,
        // unless `-n` takes that one instead.
        let position = len - index.max(1);
        if index == 0 && !stay {
            let directory = normalize_path(ctx.cwd, &shell.dir_stack[position]);
            let effects = enter_directory(&mut ctx, directory);
            if !effects.is_empty() {
                return Ok(refused(effects));
            }
        }
        if let Some(shell) = ctx.shell.as_mut() {
            shell.dir_stack.remove(position);
        }
        Ok(ExecResult::ok(format!("{}\n", format_stack(&ctx))))
    }
}

/// The dirs builtin - display directory stack.
///
/// Usage: dirs [-c] [-l] [-p] [-v] [+N] [-N]
///
/// -c: clear the stack
/// -l: long listing (no ~ substitution)
/// -p: one entry per line
/// -v: numbered one entry per line
pub struct Dirs;

#[async_trait]
impl Builtin for Dirs {
    async fn execute(&self, mut ctx: Context<'_>) -> Result<ExecResult> {
        let mut clear = false;
        let mut per_line = false;
        let mut verbose = false;
        let mut long = false;

        let mut index = None;
        let entries = stack_entries(&ctx, true).len();
        for arg in ctx.args.iter() {
            match arg.as_str() {
                "--" => break,
                "-c" => clear = true,
                "-p" => per_line = true,
                "-v" => {
                    verbose = true;
                    per_line = true;
                }
                "-l" => long = true,
                a if !a.starts_with(['-', '+']) => {
                    return Ok(ExecResult::err(
                        format!("dirs: {a}: invalid option\ndirs: usage: dirs [-clpv] [+N] [-N]\n"),
                        2,
                    ));
                }
                a => match stack_index(a, entries) {
                    Some(Ok(n)) => index = Some(n),
                    Some(Err(())) => return Ok(out_of_range("dirs", a, entries)),
                    None => {
                        return Ok(ExecResult::err(
                            format!(
                                "dirs: {a}: invalid number\ndirs: usage: dirs [-clpv] [+N] [-N]\n"
                            ),
                            2,
                        ));
                    }
                },
            }
        }

        if clear {
            if let Some(shell) = ctx.shell.as_mut() {
                shell.dir_stack.clear();
            }
            return Ok(ExecResult::ok(String::new()));
        }

        let entries = stack_entries(&ctx, long);
        if let Some(entry) = index.and_then(|n| entries.get(n).map(|entry| (n, entry))) {
            let (n, dir) = entry;
            return Ok(ExecResult::ok(if verbose {
                format!(" {n}  {dir}\n")
            } else {
                format!("{dir}\n")
            }));
        }
        let output = if verbose {
            entries
                .iter()
                .enumerate()
                .map(|(n, dir)| format!(" {n}  {dir}\n"))
                .collect()
        } else if per_line {
            entries.iter().map(|dir| format!("{dir}\n")).collect()
        } else {
            format!("{}\n", entries.join(" "))
        };
        Ok(ExecResult::ok(output))
    }
}
