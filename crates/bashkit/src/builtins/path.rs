//! Path manipulation builtins - basename, dirname

use super::clap_cache::cached_command;
use async_trait::async_trait;
use std::path::{Path, PathBuf};

use super::{Builtin, Context};
use crate::error::Result;
use crate::fs::vfs_join;
use crate::interpreter::ExecResult;

/// The basename builtin - strip directory and suffix from filenames.
///
/// Usage: basename NAME [SUFFIX]
///        basename OPTION... NAME...
///
/// Print NAME with any leading directory components removed.
/// If SUFFIX is specified, also remove a trailing SUFFIX.
pub struct Basename;

#[async_trait]
impl Builtin for Basename {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: basename NAME [SUFFIX]\nPrint NAME with leading directory components removed.\nIf SUFFIX is specified, also remove a trailing SUFFIX.\n\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("basename (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let (parsed, operands) = match super::arg_parser::gnu_getopt(
            "basename",
            ctx.args,
            "as:z",
            &[
                ("multiple", super::arg_parser::OptArg::No, 'a'),
                ("suffix", super::arg_parser::OptArg::Required, 's'),
                ("zero", super::arg_parser::OptArg::No, 'z'),
            ],
            true,
            1,
        ) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        let mut multiple = false;
        let mut suffix: Option<String> = None;
        let mut term = '\n';
        for o in parsed {
            match o.key {
                'a' => multiple = true,
                's' => {
                    multiple = true;
                    suffix = o.value;
                }
                _ => term = '\0',
            }
        }
        if operands.is_empty() {
            return Ok(ExecResult::err(
                "basename: missing operand\n".to_string(),
                1,
            ));
        }
        let names: &[String] = if multiple {
            &operands
        } else {
            match operands.len() {
                1 => &operands,
                2 => {
                    suffix = Some(operands[1].clone());
                    &operands[..1]
                }
                _ => {
                    return Ok(ExecResult::err(
                        format!("basename: extra operand '{}'\n", operands[2]),
                        1,
                    ));
                }
            }
        };

        let mut output = String::new();
        for name in names {
            output.push_str(&gnu_basename(name, suffix.as_deref()));
            output.push(term);
        }
        Ok(ExecResult::ok(output))
    }
}

/// GNU `basename`: drop trailing slashes, keep the last component, then
/// strip SUFFIX unless it is the whole remaining name.
fn gnu_basename(name: &str, suffix: Option<&str>) -> String {
    let trimmed = name.trim_end_matches('/');
    if trimmed.is_empty() {
        return if name.is_empty() {
            String::new()
        } else {
            "/".to_string()
        };
    }
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    match suffix {
        Some(suf) if !suf.is_empty() && base != suf => {
            base.strip_suffix(suf).unwrap_or(base).to_string()
        }
        _ => base.to_string(),
    }
}

/// The dirname builtin - strip last component from file name.
///
/// Usage: dirname NAME...
///
/// Output each NAME with its last non-slash component and trailing slashes removed.
/// If NAME contains no slashes, output "." (current directory).
pub struct Dirname;

#[async_trait]
impl Builtin for Dirname {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: dirname NAME...\nOutput each NAME with its last non-slash component and trailing slashes removed.\nIf NAME contains no slashes, output '.' (current directory).\n\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("dirname (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let (opts, operands) = match super::arg_parser::gnu_getopt(
            "dirname",
            ctx.args,
            "z",
            &[("zero", super::arg_parser::OptArg::No, 'z')],
            true,
            1,
        ) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        let terminator = if opts.is_empty() { '\n' } else { '\0' };
        if operands.is_empty() {
            return Ok(ExecResult::err(
                "dirname: missing operand\nTry 'dirname --help' for more information.\n"
                    .to_string(),
                1,
            ));
        }

        let mut output = String::new();

        for arg in &operands {
            let path = Path::new(arg);
            let dirname = path
                .parent()
                .map(|p| {
                    let s = p.to_string_lossy();
                    if s.is_empty() {
                        ".".to_string()
                    } else {
                        s.to_string()
                    }
                })
                .unwrap_or_else(|| {
                    // Handle special cases
                    if arg == "/" {
                        "/".to_string()
                    } else {
                        ".".to_string()
                    }
                });

            output.push_str(&dirname);
            output.push(terminator);
        }

        Ok(ExecResult::ok(output))
    }
}

/// The realpath builtin - resolve absolute pathname.
///
/// Argument surface is generated from uutils/coreutils' `uu_app()` via
/// the `bashkit-coreutils-port` codegen tool — see
/// `generated/realpath_args.rs`. Behaviour is implemented locally
/// against the bashkit VFS.
///
/// Symlinks are followed through the same bounded walk as `readlink -f`;
/// `-s` keeps lexical `.`/`..` cleanup only. `..` resolves lexically
/// (L-FS-001 in `knowledge/operations/limitations.md`), so `-L`/`-P` are
/// the same. They are not inert next to `-s` though: both override it, so a
/// trailing `-L`/`-P` clears `-s` and restores symlink resolution, matching
/// GNU (see `test_realpath_strip_logical_physical_override_order`).
/// `-E` and `-m` both skip the existence check; `-e` requires it.
pub struct Realpath;

// Cached `realpath` arg surface: pre-built once, cloned per invocation.
// See `builtins::clap_cache` for why it is built, not just constructed.
cached_command!(
    realpath_cmd,
    super::generated::realpath_args::realpath_command()
);

#[async_trait]
impl Builtin for Realpath {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        use std::ffi::OsString;

        let argv: Vec<OsString> = std::iter::once(OsString::from("realpath"))
            .chain(ctx.args.iter().map(OsString::from))
            .collect();

        let matches = match realpath_cmd().try_get_matches_from(argv) {
            Ok(m) => m,
            Err(e) => return Ok(super::coreutils_usage_error("realpath", e, 1)),
        };

        let quiet = matches.get_flag("quiet");
        let zero = matches.get_flag("zero");
        let canonicalize_existing = matches.get_flag("canonicalize-existing");
        // -s: lexical `.`/`..` cleanup only, symlinks kept.
        let strip = matches.get_flag("strip");
        let relative_to = matches
            .get_one::<OsString>("relative-to")
            .map(|s| s.to_string_lossy().into_owned());
        let relative_base = matches
            .get_one::<OsString>("relative-base")
            .map(|s| s.to_string_lossy().into_owned());

        let files: Vec<String> = matches
            .get_many::<OsString>("files")
            .map(|vs| vs.map(|v| v.to_string_lossy().into_owned()).collect())
            .unwrap_or_default();

        // Decision: realpath shares readlink -f's symlink walk, so a symlink
        // anywhere in the path resolves (`/l/c` with /l -> /a/b gives
        // /a/b/c), and its existence rules per mode.
        let fs = ctx.fs.as_ref();
        let mode = if canonicalize_existing {
            ReadlinkMode::CanonicalizeExisting
        } else if strip || matches.get_flag("canonicalize-missing") {
            ReadlinkMode::CanonicalizeMissing
        } else {
            ReadlinkMode::Canonicalize
        };
        let canonical = async |arg: &str| -> std::result::Result<PathBuf, String> {
            let resolved = super::resolve_path(ctx.cwd, arg);
            let found = if strip {
                match missing_part(fs, ctx.cwd, arg, &resolved, mode).await {
                    Some(problem) => Err(problem),
                    None => Ok(resolved),
                }
            } else {
                canonicalize_readlink_path(fs, ctx.cwd, arg, mode).await
            };
            found.map_err(|problem| {
                let name = if arg.is_empty() { "''" } else { arg };
                format!("realpath: {name}: {problem}\n")
            })
        };

        let separator = if zero { '\0' } else { '\n' };
        let mut output = String::new();
        let mut errors = String::new();
        let mut failed = false;

        // GNU: --relative-base prints paths under DIR relative, others
        // absolute; --relative-to prints `..`-style relative paths, unless a
        // --relative-base is given and DIR is outside it.
        let resolve_base =
            async |base: &Option<String>| -> std::result::Result<Option<PathBuf>, String> {
                match base {
                    Some(b) => canonical(b).await.map(Some),
                    None => Ok(None),
                }
            };
        let (rel_to, rel_base) = match (
            resolve_base(&relative_to).await,
            resolve_base(&relative_base).await,
        ) {
            (Ok(to), Ok(base)) => (to, base),
            (Err(e), _) | (_, Err(e)) => {
                return Ok(ExecResult::err(if quiet { String::new() } else { e }, 1));
            }
        };
        // --relative-to outside --relative-base: every path stays absolute.
        let all_absolute =
            matches!((&rel_to, &rel_base), (Some(to), Some(base)) if !to.starts_with(base));

        for arg in &files {
            let resolved = match canonical(arg).await {
                Ok(resolved) => resolved,
                Err(message) => {
                    failed = true;
                    if !quiet {
                        errors.push_str(&message);
                    }
                    continue;
                }
            };

            let printed = match (&rel_to, &rel_base) {
                _ if all_absolute => resolved,
                (_, Some(base)) if !resolved.starts_with(base) => resolved,
                (Some(dir), _) | (None, Some(dir)) => relative_from(&resolved, dir),
                (None, None) => resolved,
            };
            let printed = printed.to_string_lossy();
            output.push_str(&printed);
            output.push(separator);
        }

        Ok(ExecResult {
            stdout: output.into(),
            stderr: errors.into(),
            exit_code: i32::from(failed),
            ..Default::default()
        })
    }
}

/// `path` relative to directory `dir`, both absolute and normalized:
/// shared prefix dropped, one `..` per remaining `dir` component.
fn relative_from(path: &Path, dir: &Path) -> PathBuf {
    let p: Vec<_> = path.components().collect();
    let d: Vec<_> = dir.components().collect();
    let common = p.iter().zip(&d).take_while(|(a, b)| a == b).count();
    // OsString, not `Path::join`: keeps `/` on Windows and non-UTF-8 bytes.
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    parts.extend(std::iter::repeat_n(
        std::ffi::OsStr::new(".."),
        d.len() - common,
    ));
    parts.extend(p[common..].iter().map(|c| c.as_os_str()));
    if parts.is_empty() {
        return PathBuf::from(".");
    }
    let mut out = std::ffi::OsString::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push("/");
        }
        out.push(part);
    }
    PathBuf::from(out)
}

/// The readlink builtin - print resolved symbolic links or canonical file names.
///
/// Argument surface is generated from uutils/coreutils' `uu_app()` via the
/// `bashkit-coreutils-port` codegen tool — see `generated/readlink_args.rs`.
/// Behaviour stays local against the bashkit VFS.
///
/// Canonical modes follow VFS symlinks with a depth cap to avoid loops while
/// preserving sandbox boundaries enforced by the filesystem backend.
///
/// Usage: readlink [-f|-m|-e] FILE...
///
/// Options:
///   -f    canonicalize: follow symlinks, resolve `.`/`..`; all but last component must exist
///   -m    canonicalize-missing: like -f but no component needs to exist
///   -e    canonicalize-existing: like -f but all components must exist
///   -v    say why a FILE failed (GNU is silent without it)
///   (no flag) print symlink target without canonicalization
pub struct Readlink;

// Cached `readlink` arg surface: pre-built once, cloned per invocation.
// See `builtins::clap_cache` for why it is built, not just constructed.
cached_command!(
    readlink_cmd,
    super::generated::readlink_args::readlink_command()
);

#[async_trait]
impl Builtin for Readlink {
    #[allow(clippy::collapsible_if)]
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let argv: Vec<std::ffi::OsString> = std::iter::once(std::ffi::OsString::from("readlink"))
            .chain(ctx.args.iter().map(std::ffi::OsString::from))
            .collect();

        let matches = match readlink_cmd().try_get_matches_from(argv) {
            Ok(m) => m,
            Err(e) => return Ok(super::coreutils_usage_error("readlink", e, 1)),
        };

        // -e/-m/-f are mutually exclusive in spirit; check most-restrictive
        // first, matching uutils' precedence.
        let mode = if matches.get_flag("canonicalize-existing") {
            ReadlinkMode::CanonicalizeExisting
        } else if matches.get_flag("canonicalize-missing") {
            ReadlinkMode::CanonicalizeMissing
        } else if matches.get_flag("canonicalize") {
            ReadlinkMode::Canonicalize
        } else {
            ReadlinkMode::Raw
        };

        // -n suppresses the trailing terminator entirely; -z swaps it
        // to NUL. Both can come from the codegen-generated args now
        // that the parser handles them; the previous handwritten path
        // silently accepted -n as a no-op, so honoring it is a strict
        // improvement.
        let suppress_terminator = matches.get_flag("no-newline");
        let zero_terminated = matches.get_flag("zero");
        let terminator: char = if zero_terminated { '\0' } else { '\n' };

        let files: Vec<String> = matches
            .get_many::<std::ffi::OsString>("files")
            .map(|vs| vs.map(|v| v.to_string_lossy().into_owned()).collect())
            .unwrap_or_default();

        if files.is_empty() {
            return Ok(ExecResult::err(
                "readlink: missing operand\n".to_string(),
                1,
            ));
        }

        // -q, -s and -v override each other, so this is false after `-v -q`.
        let verbose = matches.get_flag("verbose");
        let mut output = String::new();
        let mut errors = String::new();
        let total_files = files.len();
        let mut exit_code = 0;

        for (idx, file) in files.iter().enumerate() {
            let resolved = super::resolve_path(ctx.cwd, file);
            let is_last = idx + 1 == total_files;
            let needs_terminator = !(suppress_terminator && is_last);

            let fs = ctx.fs.as_ref();
            let found = if mode == ReadlinkMode::Raw {
                match fs.read_link(&resolved).await {
                    Ok(target) => Ok(target),
                    Err(_) => Err(why_not_a_link(fs, file, &resolved).await),
                }
            } else {
                canonicalize_readlink_path(fs, ctx.cwd, file, mode).await
            };
            match found {
                Ok(path) => {
                    output.push_str(&path.to_string_lossy());
                    if needs_terminator {
                        output.push(terminator);
                    }
                }
                Err(problem) => {
                    exit_code = 1;
                    if verbose {
                        let name = if file.is_empty() { "''" } else { file };
                        errors.push_str(&format!("readlink: {name}: {problem}\n"));
                    }
                }
            }
        }

        Ok(ExecResult {
            stdout: output.into(),
            stderr: errors.into(),
            exit_code,
            ..Default::default()
        })
    }
}

/// Why `readlink FILE` found no link to read, in GNU's words.
async fn why_not_a_link(
    fs: &dyn crate::fs::FileSystem,
    file: &str,
    resolved: &Path,
) -> &'static str {
    if file.is_empty() {
        return NOT_FOUND;
    }
    if fs.stat(resolved).await.is_ok() {
        return "Invalid argument";
    }
    match resolved.parent() {
        Some(parent) => not_a_directory(fs, parent).await.unwrap_or(NOT_FOUND),
        None => NOT_FOUND,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ReadlinkMode {
    Raw,
    Canonicalize,
    CanonicalizeMissing,
    CanonicalizeExisting,
}

const READLINK_MAX_SYMLINK_DEPTH: usize = 40;

fn readlink_path_within_limits(fs: &dyn crate::fs::FileSystem, path: &Path) -> bool {
    // THREAT[TM-DOS-013]: Canonicalization may compose symlink targets plus
    // remaining components repeatedly; keep every intermediate path inside the
    // VFS path budget before collecting components or normalizing again.
    //
    // Validate against both the active filesystem's configured limits (which
    // may be stricter than the default) and the default bounded limits — the
    // latter still caps unlimited backends (e.g. RealFs reports
    // `FsLimits::unlimited()`), so the effective bound is the intersection.
    fs.limits().validate_path(path).is_ok()
        && crate::fs::FsLimits::default().validate_path(path).is_ok()
}

/// The canonical form of `file`, or why it has none, in GNU's words.
async fn canonicalize_readlink_path(
    fs: &dyn crate::fs::FileSystem,
    cwd: &Path,
    file: &str,
    mode: ReadlinkMode,
) -> std::result::Result<PathBuf, &'static str> {
    let canonical = follow_readlink_symlinks(fs, super::resolve_path(cwd, file))
        .await
        .ok_or("Too many levels of symbolic links")?;
    match missing_part(fs, cwd, file, &canonical, mode).await {
        Some(problem) => Err(problem),
        None => Ok(canonical),
    }
}

/// What `mode` needs to exist on the way to `canonical` and does not. `-m`
/// needs nothing, `-e` the path itself, and the default everything but the
/// last component.
///
/// `file` is read as typed, because `canonical` no longer shows a `..` that
/// leaves something which is not a directory, or a trailing slash after a file.
async fn missing_part(
    fs: &dyn crate::fs::FileSystem,
    cwd: &Path,
    file: &str,
    canonical: &Path,
    mode: ReadlinkMode,
) -> Option<&'static str> {
    if file.is_empty() {
        return Some(NOT_FOUND);
    }
    if mode == ReadlinkMode::CanonicalizeMissing {
        return None;
    }
    for (at, _) in file.match_indices("/..") {
        let rest = &file[at + 3..];
        if at > 0 && (rest.is_empty() || rest.starts_with('/')) {
            let left = super::resolve_path(cwd, &file[..at]);
            let left = follow_readlink_symlinks(fs, left).await?;
            if let Some(problem) = not_a_directory(fs, &left).await {
                return Some(problem);
            }
        }
    }
    let problem = match canonical.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => not_a_directory(fs, parent).await,
        _ => None,
    };
    if problem.is_some() {
        return problem;
    }
    if mode != ReadlinkMode::CanonicalizeExisting && !file.ends_with('/') {
        return None;
    }
    match fs.stat(canonical).await {
        Ok(meta) if file.ends_with('/') && !meta.file_type.is_dir() => Some(NOT_A_DIRECTORY),
        Err(_) if mode == ReadlinkMode::CanonicalizeExisting => Some(NOT_FOUND),
        _ => None,
    }
}

const NOT_FOUND: &str = "No such file or directory";
const NOT_A_DIRECTORY: &str = "Not a directory";

/// Why `path` cannot be entered, if so. The nearest part that exists decides
/// between the two messages, as the kernel's walk from the left does.
async fn not_a_directory(fs: &dyn crate::fs::FileSystem, path: &Path) -> Option<&'static str> {
    for (up, part) in path.ancestors().enumerate() {
        if let Ok(meta) = fs.stat(part).await {
            return match (meta.file_type.is_dir(), up) {
                (true, 0) => None,
                (true, _) => Some(NOT_FOUND),
                (false, _) => Some(NOT_A_DIRECTORY),
            };
        }
    }
    Some(NOT_FOUND)
}

async fn follow_readlink_symlinks(
    fs: &dyn crate::fs::FileSystem,
    path: std::path::PathBuf,
) -> Option<std::path::PathBuf> {
    let mut path = path;
    let mut depth = 0;

    loop {
        if depth > READLINK_MAX_SYMLINK_DEPTH || !readlink_path_within_limits(fs, &path) {
            return None;
        }

        let normalized = crate::fs::normalize_path(&path);
        if !readlink_path_within_limits(fs, &normalized) {
            return None;
        }
        let components: Vec<_> = normalized.components().collect();
        let mut current = std::path::PathBuf::from("/");
        let mut followed = false;

        for (idx, component) in components.iter().enumerate() {
            use std::path::Component;

            match component {
                Component::RootDir => continue,
                // vfs_join, not `push`: keep `/` separators on Windows (#2933).
                Component::Normal(part) => current = vfs_join(&current, part),
                _ => continue,
            }

            if let Ok(target) = fs.read_link(&current).await {
                depth += 1;
                if !readlink_path_within_limits(fs, &target) {
                    return None;
                }
                let link_parent = current.parent().unwrap_or_else(|| Path::new("/"));
                let mut next = if target.has_root() {
                    target
                } else {
                    vfs_join(link_parent, target)
                };

                for remaining in components.iter().skip(idx + 1) {
                    if let Component::Normal(part) = remaining {
                        next = vfs_join(&next, part);
                    }
                }

                if !readlink_path_within_limits(fs, &next) {
                    return None;
                }
                path = crate::fs::normalize_path(&next);
                followed = true;
                break;
            }
        }

        if !followed {
            return Some(normalized);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::InMemoryFs;

    async fn run_basename(args: &[&str]) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Basename.execute(ctx).await.unwrap()
    }

    async fn run_dirname(args: &[&str]) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Dirname.execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_basename_simple() {
        let result = run_basename(&["/usr/bin/sort"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "sort\n");
    }

    #[tokio::test]
    async fn test_basename_gnu_edge_cases() {
        assert_eq!(gnu_basename(".txt", Some(".txt")), ".txt");
        assert_eq!(gnu_basename("a/.", None), ".");
        assert_eq!(gnu_basename("//", None), "/");
        assert_eq!(gnu_basename("", None), "");
        let result = run_basename(&["-a", "a/b", "c/d/"]).await;
        assert_eq!(result.stdout, "b\nd\n");
        let result = run_basename(&["-s", ".c", "x.c", "y.h"]).await;
        assert_eq!(result.stdout, "x\ny.h\n");
        let result = run_basename(&["a", "b", "c"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("extra operand 'c'"));
    }

    #[tokio::test]
    async fn test_basename_with_suffix() {
        let result = run_basename(&["file.txt", ".txt"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "file\n");
    }

    #[tokio::test]
    async fn test_basename_no_suffix_match() {
        let result = run_basename(&["file.txt", ".doc"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "file.txt\n");
    }

    #[tokio::test]
    async fn test_basename_no_dir() {
        let result = run_basename(&["filename"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "filename\n");
    }

    #[tokio::test]
    async fn test_basename_trailing_slash() {
        let result = run_basename(&["/usr/bin/"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "bin\n");
    }

    #[tokio::test]
    async fn test_basename_missing_operand() {
        let result = run_basename(&[]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("missing operand"));
    }

    #[tokio::test]
    async fn test_dirname_simple() {
        let result = run_dirname(&["/usr/bin/sort"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/usr/bin\n");
    }

    #[tokio::test]
    async fn test_dirname_no_dir() {
        let result = run_dirname(&["filename"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, ".\n");
    }

    #[tokio::test]
    async fn test_dirname_root() {
        let result = run_dirname(&["/"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/\n");
    }

    #[tokio::test]
    async fn test_dirname_trailing_slash() {
        let result = run_dirname(&["/usr/bin/"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/usr\n");
    }

    #[tokio::test]
    async fn test_dirname_missing_operand() {
        let result = run_dirname(&[]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("missing operand"));
    }

    // readlink tests

    use crate::fs::FileSystem;

    async fn run_readlink_with_fs(args: &[&str], fs: Arc<dyn FileSystem>) -> ExecResult {
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Readlink.execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_readlink_missing_operand() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_readlink_with_fs(&[], fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("missing operand"));
    }

    #[tokio::test]
    async fn test_readlink_raw_symlink() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.symlink(Path::new("/target"), Path::new("/link"))
            .await
            .unwrap();
        let result = run_readlink_with_fs(&["/link"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/target\n");
    }

    #[tokio::test]
    async fn test_readlink_raw_not_symlink() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.write_file(Path::new("/file"), b"data").await.unwrap(); // write a regular file
        let result = run_readlink_with_fs(&["/file"], fs).await;
        // Not a symlink → failure, no output
        assert_eq!(result.exit_code, 1);
        assert!(result.stdout.is_empty());
    }

    #[tokio::test]
    async fn test_readlink_raw_nonexistent() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_readlink_with_fs(&["/nonexistent"], fs).await;
        assert_eq!(result.exit_code, 1);
    }

    #[tokio::test]
    async fn test_readlink_f_canonicalize() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.mkdir(Path::new("/home"), true).await.unwrap();
        fs.mkdir(Path::new("/home/user"), true).await.unwrap();
        let result = run_readlink_with_fs(&["-f", "/home/user/../user/./file"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/home/user/file\n");
    }

    #[tokio::test]
    async fn test_readlink_m_canonicalize_missing() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        // -m doesn't require existence
        let result = run_readlink_with_fs(&["-m", "/a/b/../c"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/a/c\n");
    }

    #[tokio::test]
    async fn test_readlink_f_canonicalize_root() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_readlink_with_fs(&["-f", "/"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/\n");
    }

    #[tokio::test]
    async fn test_readlink_f_canonicalize_follows_symlink() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.mkdir(Path::new("/target"), false).await.unwrap();
        fs.symlink(Path::new("/target/file"), Path::new("/link"))
            .await
            .unwrap();

        let result = run_readlink_with_fs(&["-f", "/link"], fs).await;

        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/target/file\n");
    }

    #[tokio::test]
    async fn test_readlink_m_canonicalize_follows_dangling_symlink() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.symlink(Path::new("/missing/../target"), Path::new("/link"))
            .await
            .unwrap();

        let result = run_readlink_with_fs(&["-m", "/link"], fs).await;

        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/target\n");
    }

    #[tokio::test]
    async fn test_readlink_e_canonicalize_follows_intermediate_symlink() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.mkdir(Path::new("/real"), false).await.unwrap();
        fs.write_file(Path::new("/real/file"), b"data")
            .await
            .unwrap();
        fs.symlink(Path::new("/real"), Path::new("/dirlink"))
            .await
            .unwrap();

        let result = run_readlink_with_fs(&["-e", "/dirlink/file"], fs).await;

        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/real/file\n");
    }

    async fn run_realpath_with_fs(args: &[&str], fs: Arc<dyn FileSystem>) -> ExecResult {
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Realpath.execute(ctx).await.unwrap()
    }

    async fn symlinked_dir_fs() -> Arc<dyn FileSystem> {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.mkdir(Path::new("/a/b"), true).await.unwrap();
        fs.write_file(Path::new("/a/b/c"), b"x").await.unwrap();
        fs.symlink(Path::new("/a/b"), Path::new("/l"))
            .await
            .unwrap();
        fs
    }

    #[tokio::test]
    async fn test_realpath_follows_intermediate_symlink() {
        let fs = symlinked_dir_fs().await;
        let result = run_realpath_with_fs(&["/l/c", "/l", "/l/missing"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/a/b/c\n/a/b\n/a/b/missing\n");
    }

    #[tokio::test]
    async fn test_realpath_e_follows_symlink_and_requires_target() {
        let fs = symlinked_dir_fs().await;
        let ok = run_realpath_with_fs(&["-e", "/l/c"], fs.clone()).await;
        assert_eq!(ok.stdout, "/a/b/c\n");
        let missing = run_realpath_with_fs(&["-e", "/l/nope"], fs).await;
        assert_eq!(missing.exit_code, 1);
    }

    #[tokio::test]
    async fn test_realpath_strip_keeps_symlinks() {
        let fs = symlinked_dir_fs().await;
        let result = run_realpath_with_fs(&["-s", "/l/./c"], fs).await;
        assert_eq!(result.stdout, "/l/c\n");
    }

    #[tokio::test]
    async fn test_realpath_strip_logical_physical_override_order() {
        // `-L` declares `overrides_with(strip)` and `-P`
        // `overrides_with_all([strip, logical])`, but `-s` declares no
        // override of its own, so the pair is order-dependent: a later
        // `-L`/`-P` clears `-s`, while a later `-s` survives them. Only
        // `strip` reaches the resolver (`-L`/`-P` are equivalent here per
        // L-FS-001), so this pins the one user-visible consequence and keeps
        // a future `just sync-coreutils` regen from silently flipping it.
        //
        // Expected values from GNU coreutils 9.4 `realpath` on the same
        // layout (`/l` -> `/a/b`).
        let cases: &[(&[&str], &str)] = &[
            (&["-s", "/l/./c"], "/l/c\n"),
            (&["-s", "-L", "/l/./c"], "/a/b/c\n"),
            (&["-L", "-s", "/l/./c"], "/l/c\n"),
            (&["-s", "-P", "/l/./c"], "/a/b/c\n"),
            (&["-P", "-s", "/l/./c"], "/l/c\n"),
            (&["-L", "/l/./c"], "/a/b/c\n"),
            (&["-P", "/l/./c"], "/a/b/c\n"),
        ];

        for (args, expected) in cases {
            // Join into a Display label rather than Debug-formatting the
            // slice: Debug formatting is barred from builtin source by
            // `no_debug_fmt_in_builtin_source` (TM-INF-022).
            let label = args.join(" ");
            let fs = symlinked_dir_fs().await;
            let result = run_realpath_with_fs(args, fs).await;
            assert_eq!(result.exit_code, 0, "realpath {label} failed");
            assert_eq!(result.stdout, *expected, "realpath {label}");
        }
    }

    #[tokio::test]
    async fn test_realpath_relative_to_resolves_both_sides() {
        let fs = symlinked_dir_fs().await;
        let result = run_realpath_with_fs(&["--relative-to=/l", "/a/b/c"], fs).await;
        assert_eq!(result.stdout, "c\n");
    }

    #[tokio::test]
    async fn test_realpath_relative_to_and_base_match_gnu() {
        // Expected values from GNU coreutils `realpath -m`.
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let cases: &[(&[&str], &str)] = &[
            (&["--relative-to=/a", "/b/c"], "../b/c\n"),
            (&["--relative-to=/a/x", "/a/y/z"], "../y/z\n"),
            (&["--relative-to=/", "/a"], "a\n"),
            (
                &["--relative-base=/a", "/a/b", "/c/d", "/a"],
                "b\n/c/d\n.\n",
            ),
            (&["--relative-base=/", "/a", "/"], "a\n.\n"),
            (
                &["--relative-to=/a/b", "--relative-base=/a", "/a/c", "/x/y"],
                "../c\n/x/y\n",
            ),
            (
                &["--relative-to=/x", "--relative-base=/a", "/a/c"],
                "/a/c\n",
            ),
        ];
        for (args, expected) in cases {
            let args = &[&["-m"], *args].concat();
            let result = run_realpath_with_fs(args, fs.clone()).await;
            assert_eq!(result.stdout, *expected, "{args:?}"); // debug-ok: test assertion
        }
    }

    #[tokio::test]
    async fn test_realpath_and_readlink_need_the_parent_to_exist() {
        // Both printed a path that cannot exist, with status 0. Recorded from
        // coreutils 9.4; readlink fails on the same operands without a message.
        const MISSING: Option<&str> = Some("No such file or directory");
        const NOT_DIR: Option<&str> = Some("Not a directory");
        let cases: &[(&str, &str, Option<&str>, Option<&str>)] = &[
            // operand, canonical form, problem by default, problem with -e
            ("/nope", "/nope", None, MISSING),
            ("/nope/", "/nope", None, MISSING),
            ("/nope/x", "/nope/x", MISSING, MISSING),
            ("/f", "/f", None, None),
            ("/f/", "/f", NOT_DIR, NOT_DIR),
            ("/f/x", "/f/x", NOT_DIR, NOT_DIR),
            ("/f/x/y", "/f/x/y", NOT_DIR, NOT_DIR),
            ("/f/..", "/", NOT_DIR, NOT_DIR),
            ("/d/", "/d", None, None),
            ("/d/..", "/", None, None),
            ("/d/nope/..", "/d", MISSING, MISSING),
            ("/dangling", "/nope/x", MISSING, MISSING),
            ("/", "/", None, None),
        ];
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.write_file(Path::new("/f"), b"").await.unwrap();
        fs.mkdir(Path::new("/d"), false).await.unwrap();
        fs.symlink(Path::new("nope/x"), Path::new("/dangling"))
            .await
            .unwrap();
        for (operand, canonical, by_default, existing) in cases {
            for (flag, problem) in [("-f", by_default), ("-e", existing), ("-m", &None)] {
                let realpath_args = if flag == "-f" {
                    vec![*operand]
                } else {
                    vec![flag, operand]
                };
                let path = run_realpath_with_fs(&realpath_args, fs.clone()).await;
                let link = run_readlink_with_fs(&[flag, operand], fs.clone()).await;
                assert_eq!(link.stdout, path.stdout, "{flag} {operand}");
                assert_eq!(link.exit_code, path.exit_code, "{flag} {operand}");
                assert_eq!(link.stderr, "", "{flag} {operand}");
                match problem {
                    None => assert_eq!(path.stdout, format!("{canonical}\n"), "{flag} {operand}"),
                    Some(problem) => assert_eq!(
                        (path.exit_code, path.stderr.to_string()),
                        (1, format!("realpath: {operand}: {problem}\n")),
                        "{flag} {operand}"
                    ),
                }
            }
        }
        assert_eq!(run_realpath_with_fs(&[""], fs.clone()).await.exit_code, 1);
        assert_eq!(
            run_readlink_with_fs(&["-f", ""], fs.clone())
                .await
                .exit_code,
            1
        );
        let base = run_realpath_with_fs(&["--relative-to=/nope/z", "/f"], fs).await;
        assert_eq!(
            base.stderr,
            "realpath: /nope/z: No such file or directory\n"
        );
    }

    #[tokio::test]
    async fn test_realpath_quiet_silences_base_loop() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.symlink(Path::new("/y"), Path::new("/x")).await.unwrap();
        fs.symlink(Path::new("/x"), Path::new("/y")).await.unwrap();
        let loud = run_realpath_with_fs(&["--relative-to=/x", "/a"], fs.clone()).await;
        assert_eq!(loud.exit_code, 1);
        assert!(loud.stderr.contains("Too many levels"));
        let quiet = run_realpath_with_fs(&["-q", "--relative-to=/x", "/a"], fs).await;
        assert_eq!(quiet.exit_code, 1);
        assert!(quiet.stderr.is_empty());
    }

    #[tokio::test]
    async fn test_realpath_rejects_symlink_loop() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.symlink(Path::new("/y"), Path::new("/x")).await.unwrap();
        fs.symlink(Path::new("/x"), Path::new("/y")).await.unwrap();
        let result = run_realpath_with_fs(&["/x"], fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("Too many levels of symbolic links"));
    }

    #[tokio::test]
    async fn test_readlink_canonicalize_rejects_symlink_loop() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.symlink(Path::new("/b"), Path::new("/a")).await.unwrap();
        fs.symlink(Path::new("/a"), Path::new("/b")).await.unwrap();

        let result = run_readlink_with_fs(&["-m", "/a"], fs).await;

        assert_eq!(result.exit_code, 1);
        assert!(result.stdout.is_empty());
    }

    #[tokio::test]
    async fn test_readlink_canonicalize_rejects_growing_symlink_path() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let target = format!("/a/{}", "x".repeat(128));
        fs.symlink(Path::new(&target), Path::new("/a"))
            .await
            .unwrap();

        let result = run_readlink_with_fs(&["-m", "/a"], fs).await;

        assert_eq!(result.exit_code, 1);
        assert!(result.stdout.is_empty());
    }

    #[tokio::test]
    async fn test_readlink_respects_stricter_filesystem_path_limit() {
        // `/a` -> `/bbb...(40)`; canonicalizing `/a/ccc...(15)` composes a
        // ~57-byte path. That fits under the default 4096 budget but exceeds a
        // stricter per-filesystem limit, which must be honored.
        let link_target = format!("/{}", "b".repeat(40));
        let query = format!("/a/{}", "c".repeat(15));

        // Stricter fs: composed path exceeds max_path_length(50) -> rejected.
        let strict_fs = Arc::new(InMemoryFs::with_limits(
            crate::fs::FsLimits::default().max_path_length(50),
        )) as Arc<dyn FileSystem>;
        strict_fs
            .symlink(Path::new(&link_target), Path::new("/a"))
            .await
            .unwrap();
        let strict = run_readlink_with_fs(&["-m", &query], strict_fs).await;
        assert_eq!(strict.exit_code, 1, "stricter fs limit should reject");
        assert!(strict.stdout.is_empty());

        // Default fs: same composition is within budget -> resolves.
        let lax_fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        lax_fs
            .symlink(Path::new(&link_target), Path::new("/a"))
            .await
            .unwrap();
        let lax = run_readlink_with_fs(&["-m", &query], lax_fs).await;
        assert_eq!(lax.exit_code, 0, "default budget should resolve");
    }

    #[tokio::test]
    async fn test_readlink_e_existing() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        fs.mkdir(Path::new("/existing"), false).await.unwrap();
        let result = run_readlink_with_fs(&["-e", "/existing"], fs).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "/existing\n");
    }

    #[tokio::test]
    async fn test_readlink_e_nonexistent() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_readlink_with_fs(&["-e", "/nonexistent"], fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stdout.is_empty());
    }

    #[tokio::test]
    async fn test_readlink_invalid_option() {
        // Unknown flag: GNU usage error, status 1 (clap's own 2 is
        // mapped by `coreutils_usage_error`).
        // -z is a valid flag now (zero-terminate output), so the test
        // uses a string that is plainly not a flag bashkit ports.
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_readlink_with_fs(&["--definitely-not-a-flag", "/file"], fs).await;
        assert_eq!(result.exit_code, 1);
        let stderr_lower = result.stderr.to_lowercase();
        assert!(
            stderr_lower.contains("unrecognized option '--definitely-not-a-flag'"),
            "expected clap unknown-flag stderr, got {}",
            result.stderr
        );
    }
}
