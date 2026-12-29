//! ls builtin - list directory contents.
//!
//! Decisions:
//! - `-R` lists directories through bounded `walk` batches (`WalkCache`),
//!   one query per batch on bulk backends; without `-a` dot directories are
//!   not descended, so the default walk reads exactly what `ls -R` prints.

// Uses unwrap() for validated single-char strings.
#![allow(clippy::unwrap_used)]

use crate::builtins::clap_cache::cached_command;
use async_trait::async_trait;
use std::ffi::OsString;
use std::path::Path;

use crate::builtins::clap_env::apply_env_defaults;
use crate::builtins::generated::ls_args::LS_ENV_DEFAULTS;
use crate::builtins::limits::cap_exceeded;
use crate::builtins::walk_cache::WalkCache;
use crate::builtins::{Builtin, Context, resolve_path};
use crate::error::Result;
use crate::fs::FileType;
use crate::fs::vfs_join;
use crate::interpreter::ExecResult;

use super::quoting::{QuotingStyle, quote_name};

/// Argument IDs from the generated `ls_command()` that bashkit currently
/// implements. Anything else clap accepts is reported as "not yet
/// implemented" so scripts get a deterministic error instead of silently
/// missing behavior. See spec `coreutils-args-port.md`.
const LS_SUPPORTED_IDS: &[&str] = &[
    // The 8 short flags the original bashkit ls accepted.
    "long",           // -l
    "all",            // -a
    "almost-all",     // -A (same listing as -a: . and .. are never shown)
    "human-readable", // -h
    "1",              // -1
    "recursive",      // -R
    "t",              // -t
    "S",              // -S
    "X",              // -X
    "reverse",        // -r
    "classify",       // -F / --classify
    "C",              // -C
    "directory",      // -d / --directory
    "quoting-style",  // --quoting-style (not locale/clocale)
    "literal",        // -N
    "escape",         // -b
    "quote-name",     // -Q
    // Non-flag positional + always-supported infrastructure.
    "paths",
    "help",
];

/// Options that set the unit of sizes. The last one on the command line wins,
/// and clap reports all of them, so one that `-h` overrides is no error.
const SIZE_MODES: &[&str] = &["human-readable", "si", "block-size"];

/// Whether the last size option is `-h` or `--block-size=human-readable`.
fn human_readable_wins(matches: &clap::ArgMatches) -> bool {
    let last = SIZE_MODES
        .iter()
        .filter(|id| matches.value_source(id) == Some(clap::parser::ValueSource::CommandLine))
        .max_by_key(|id| matches.indices_of(id).and_then(Iterator::max));
    match last {
        Some(&"human-readable") => true,
        Some(&"block-size") => matches
            .get_many::<String>("block-size")
            .and_then(Iterator::last)
            .is_some_and(|size| size == "human-readable"),
        _ => false,
    }
}

/// Sort key; clap keeps the last of `-t`, `-S` and `-X`.
#[derive(Clone, Copy)]
pub(super) enum SortKey {
    Name,
    Time,
    Size,
    Extension,
}

/// Options for ls command
pub(super) struct LsOptions {
    pub(super) long: bool,
    pub(super) all: bool,
    pub(super) human: bool,
    pub(super) one_per_line: bool,
    pub(super) recursive: bool,
    pub(super) sort: SortKey,
    pub(super) reverse: bool,
    pub(super) classify: bool,
    pub(super) columns: bool,
    pub(super) directory: bool,
    pub(super) quoting: QuotingStyle,
    /// Stop generating once output passes this, so `ls -R` over millions of
    /// files holds at most this much (TM-DOS-140), and report the cut.
    pub(super) output_limit: usize,
}

impl LsOptions {
    /// Listing order of two entries: newest, largest or by extension first,
    /// then by name. `-r` reverses all of it.
    fn compare(
        &self,
        a: (&str, &crate::fs::Metadata),
        b: (&str, &crate::fs::Metadata),
    ) -> std::cmp::Ordering {
        // From the last dot on, so names without one come first.
        let extension = |name: &str| name.rfind('.').map(|dot| name[dot..].to_string());
        let by_key = match self.sort {
            SortKey::Name => std::cmp::Ordering::Equal,
            SortKey::Time => b.1.modified.cmp(&a.1.modified),
            SortKey::Size => b.1.size.cmp(&a.1.size),
            SortKey::Extension => extension(a.0).cmp(&extension(b.0)),
        };
        let order = by_key.then_with(|| a.0.cmp(b.0));
        if self.reverse { order.reverse() } else { order }
    }
}

/// The ls builtin - list directory contents.
///
/// Usage: ls [-l] [-a] [-h] [-1] [-R] [-t] [-S] [-X] [-r] [-F] [-C] [-d] [PATH...]
///
/// Options:
///   -l   Use long listing format
///   -a   Show hidden files (starting with .)
///   -A   Same as -a (bashkit never lists . and ..)
///   -h   Human-readable sizes (with -l)
///   -1   One entry per line
///   -R   List subdirectories recursively
///   -t   Sort by modification time, newest first
///   -S   Sort by size, largest first
///   -X   Sort by extension
///   -r   Reverse the order
///   -F   Append indicator (/ for dirs, * for executables, @ for symlinks, | for FIFOs)
///   -C   List entries in columns (multi-column output)
///   -d   List directories themselves, not their contents
pub struct Ls;

// Cached `ls` arg surface: pre-built once, cloned per invocation.
// See `builtins::clap_cache` for why it is built, not just constructed.
cached_command!(ls_cmd, super::super::generated::ls_args::ls_command());

#[async_trait]
impl Builtin for Ls {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        // clap expects argv[0] = program name; bashkit's ctx.args excludes it.
        let argv: Vec<OsString> = std::iter::once(OsString::from("ls"))
            .chain(ctx.args.iter().map(OsString::from))
            .collect();
        // Layer bashkit's virtual env over argv before clap parses it.
        // Mirrors uutils' `Arg::env(...)` precedence (argv > env > default)
        // but sources values from `ctx.env` instead of the host process —
        // see TM-INF-024 and `builtins/clap_env.rs`.
        let argv = apply_env_defaults(argv, LS_ENV_DEFAULTS, ctx.env);

        let matches = match ls_cmd().try_get_matches_from(argv) {
            Ok(m) => m,
            Err(e) => return Ok(crate::builtins::coreutils_usage_error("ls", e, 2)),
        };

        let human = human_readable_wins(&matches);

        // Reject any uu_ls flag bashkit hasn't implemented yet. Reporting
        // them up front beats silently parsing them and producing GNU-
        // incompatible output. Same pattern as `tac -b/-r/-s`.
        let unsupported: Vec<String> = matches
            .ids()
            .filter(|id| {
                let name = id.as_str();
                !LS_SUPPORTED_IDS.contains(&name)
                    && !(human && SIZE_MODES.contains(&name))
                    && matches.value_source(name) != Some(clap::parser::ValueSource::DefaultValue)
            })
            .map(|id| id.as_str().to_string())
            .collect();
        if !unsupported.is_empty() {
            return Ok(ExecResult::err(
                format!(
                    "ls: option(s) not yet implemented in bashkit: {}\n",
                    unsupported.join(", ")
                ),
                2,
            ));
        }

        // -F/--classify takes an optional value (`always`/`auto`/`never`).
        // The bashkit implementation only knows "classify or not"; treat
        // an explicit `never` as off and anything else (including the
        // default "always") as on.
        let classify = matches.contains_id("classify")
            && matches
                .get_one::<String>("classify")
                .map(|v| v != "never")
                .unwrap_or(true);

        // The four quoting flags override each other in clap, so at most
        // one is present.
        let quoting = if matches.get_flag("escape") {
            QuotingStyle::Escape
        } else if matches.get_flag("quote-name") {
            QuotingStyle::C
        } else if let Some(style) = matches.get_one::<String>("quoting-style") {
            match QuotingStyle::from_name(style) {
                Some(q) => q,
                None => {
                    return Ok(ExecResult::err(
                        format!("ls: quoting style '{style}' not yet implemented in bashkit\n"),
                        2,
                    ));
                }
            }
        } else {
            QuotingStyle::Literal
        };

        let opts = LsOptions {
            long: matches.get_flag("long"),
            all: matches.get_flag("all") || matches.get_flag("almost-all"),
            human,
            one_per_line: matches.get_flag("1"),
            recursive: matches.get_flag("recursive"),
            sort: if matches.get_flag("t") {
                SortKey::Time
            } else if matches.get_flag("S") {
                SortKey::Size
            } else if matches.get_flag("X") {
                SortKey::Extension
            } else {
                SortKey::Name
            },
            reverse: matches.get_flag("reverse"),
            classify,
            columns: matches.get_flag("C"),
            directory: matches.get_flag("directory"),
            quoting,
            output_limit: ctx.render_limit(),
        };

        // PATHS holds OsString values; convert to owned strings for the
        // existing rendering loop.
        let paths_owned: Vec<String> = matches
            .get_many::<OsString>("paths")
            .map(|vs| vs.map(|v| v.to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        let mut paths: Vec<&str> = paths_owned.iter().map(String::as_str).collect();

        // Default to current directory
        if paths.is_empty() {
            paths.push(".");
        }

        let mut output = String::new();
        let mut errors = super::super::OperandErrors::default();
        let multiple_paths = paths.len() > 1 || opts.recursive;

        // Separate file and directory arguments (like real ls)
        let mut file_args: Vec<(&str, std::path::PathBuf, crate::fs::Metadata)> = Vec::new();
        let mut dir_args: Vec<(&str, std::path::PathBuf, crate::fs::Metadata)> = Vec::new();

        for path_str in &paths {
            let path = resolve_path(ctx.cwd, path_str);

            // lstat: a dangling link still lists as itself.
            let lmeta = match ctx.fs.lstat(&path).await {
                Ok(m) => m,
                Err(e) => {
                    let reason = match &e {
                        crate::Error::Io(io) if io.kind() == std::io::ErrorKind::NotADirectory => {
                            "Not a directory".to_string()
                        }
                        // Backends such as MCP mounts report why a path is
                        // unavailable (discovery failed); keep that reason.
                        crate::Error::Io(io)
                            if io.kind() == std::io::ErrorKind::Other && io.get_ref().is_some() =>
                        {
                            io.to_string()
                        }
                        _ => "No such file or directory".to_string(),
                    };
                    // Reported (status 2, like GNU); the other operands are
                    // still listed (#3158).
                    errors.add(ExecResult::err(
                        format!("ls: cannot access '{}': {reason}\n", path_str),
                        2,
                    ));
                    continue;
                }
            };
            // GNU: a link operand is followed unless -l, -d or -F describe
            // the link itself.
            let metadata = if lmeta.file_type.is_symlink()
                && !(opts.long || opts.directory || opts.classify)
            {
                ctx.fs.stat(&path).await.unwrap_or(lmeta)
            } else {
                lmeta
            };

            // With -d/--directory, list the directory entry itself rather than
            // descending into it: treat directory arguments like ordinary
            // non-directory entries. classify_suffix() still appends "/" under
            // -F because it keys off the metadata. (POSIX; common `ls -d */`.)
            if !metadata.file_type.is_dir() || opts.directory {
                file_args.push((path_str, path, metadata));
            } else {
                dir_args.push((path_str, path, metadata));
            }
        }

        // Operands are listed in sort order too, not as given
        file_args.sort_by(|a, b| opts.compare((a.0, &a.2), (b.0, &b.2)));
        dir_args.sort_by(|a, b| opts.compare((a.0, &a.2), (b.0, &b.2)));

        // Output file arguments first (preserving path as given by user)
        if opts.long {
            for (path_str, path, metadata) in &file_args {
                if output.len() > opts.output_limit {
                    break;
                }
                let mut entry = format_long_entry(
                    &quote_name(path_str, opts.quoting),
                    metadata,
                    opts.human,
                    ctx.env.get("TZ"),
                );
                push_link_target(&ctx, path, metadata, &mut entry).await;
                if opts.classify {
                    // Insert suffix before the trailing newline
                    let suffix = classify_suffix(metadata);
                    if !suffix.is_empty() {
                        entry.insert_str(entry.len() - 1, suffix);
                    }
                }
                output.push_str(&entry);
            }
        } else if !file_args.is_empty() {
            let names: Vec<String> = file_args
                .iter()
                .map(|(path_str, _, metadata)| {
                    let mut name = quote_name(path_str, opts.quoting).into_owned();
                    if opts.classify {
                        name.push_str(classify_suffix(metadata));
                    }
                    name
                })
                .collect();
            if opts.columns && !opts.one_per_line {
                output.push_str(&format_columns(&names, 80));
            } else {
                for name in &names {
                    if output.len() > opts.output_limit {
                        break;
                    }
                    output.push_str(name);
                    output.push('\n');
                }
            }
        }

        // Then output directory listings
        let mut listings = WalkCache::new(opts.recursive).skip_hidden(!opts.all);
        for (i, (path_str, path, _)) in dir_args.iter().enumerate() {
            if let Err(e) = list_directory(
                &ctx,
                &mut listings,
                path,
                path_str,
                &mut output,
                &opts,
                multiple_paths,
                i > 0 || !file_args.is_empty(),
            )
            .await
            {
                return Ok(ExecResult::err(format!("ls: {}\n", e), 2));
            }
        }

        if output.len() > opts.output_limit {
            let mut end = opts.output_limit;
            while !output.is_char_boundary(end) {
                end -= 1;
            }
            output.truncate(end);
            return Ok(errors.finish(cap_exceeded("ls", output, "output byte", opts.output_limit)));
        }
        Ok(errors.finish(ExecResult::ok(output)))
    }
}

#[allow(clippy::too_many_arguments)]
async fn list_directory(
    ctx: &Context<'_>,
    listings: &mut WalkCache,
    path: &Path,
    display_path: &str,
    output: &mut String,
    opts: &LsOptions,
    show_header: bool,
    add_newline: bool,
) -> std::result::Result<(), String> {
    if output.len() > opts.output_limit {
        return Ok(());
    }
    if add_newline {
        output.push('\n');
    }

    if show_header {
        // GNU quotes headers in every style except `escape`.
        let header = if opts.quoting == QuotingStyle::Escape {
            std::borrow::Cow::Borrowed(display_path)
        } else {
            quote_name(display_path, opts.quoting)
        };
        output.push_str(&format!("{}:\n", header));
    }

    let entries = listings
        .list(&*ctx.fs, path, None)
        .await
        .map_err(|e| format!("cannot open directory '{}': {}", display_path, e))?;

    // Sort entries
    let mut sorted_entries = entries;
    sorted_entries.sort_by(|a, b| opts.compare((&a.name, &a.metadata), (&b.name, &b.metadata)));

    // Filter hidden files unless -a
    let filtered: Vec<_> = sorted_entries
        .iter()
        .filter(|e| opts.all || !e.name.starts_with('.'))
        .collect();

    // Collect subdirectories for recursive listing
    let mut subdirs: Vec<(std::path::PathBuf, String)> = Vec::new();

    if opts.long {
        for entry in &filtered {
            // Past the stdout limit nothing more is shown; stop before
            // formatting (and link lookups) for the rest of a wide dir.
            if output.len() > opts.output_limit {
                break;
            }
            let mut line = format_long_entry(
                &quote_name(&entry.name, opts.quoting),
                &entry.metadata,
                opts.human,
                ctx.env.get("TZ"),
            );
            push_link_target(
                ctx,
                &vfs_join(path, &entry.name),
                &entry.metadata,
                &mut line,
            )
            .await;
            if opts.classify {
                let suffix = classify_suffix(&entry.metadata);
                if !suffix.is_empty() {
                    line.insert_str(line.len() - 1, suffix);
                }
            }
            output.push_str(&line);
            if opts.recursive && entry.metadata.file_type.is_dir() {
                subdirs.push((
                    vfs_join(path, &entry.name),
                    format!("{}/{}", display_path, entry.name),
                ));
            }
        }
    } else {
        // Collect entry names for potential column formatting
        let mut names: Vec<String> = Vec::new();
        for entry in &filtered {
            let mut name = quote_name(&entry.name, opts.quoting).into_owned();
            if opts.classify {
                name.push_str(classify_suffix(&entry.metadata));
            }
            names.push(name);
            if opts.recursive && entry.metadata.file_type.is_dir() {
                subdirs.push((
                    vfs_join(path, &entry.name),
                    format!("{}/{}", display_path, entry.name),
                ));
            }
        }

        // Precedence: -l > -1 > -C > default (one-per-line)
        if opts.columns && !opts.one_per_line {
            output.push_str(&format_columns(&names, 80));
        } else {
            for name in &names {
                if output.len() > opts.output_limit {
                    break;
                }
                output.push_str(name);
                output.push('\n');
            }
        }
    }

    // Recursive listing
    if opts.recursive {
        for (subpath, display) in subdirs {
            if output.len() > opts.output_limit {
                break;
            }
            // Box the future to avoid infinite recursion type size
            Box::pin(list_directory(
                ctx, listings, &subpath, &display, output, opts, true, true,
            ))
            .await?;
        }
    }

    Ok(())
}

/// `ls -l`: append ` -> target` to a symlink's line (before the newline).
async fn push_link_target(
    ctx: &Context<'_>,
    path: &Path,
    metadata: &crate::fs::Metadata,
    line: &mut String,
) {
    if metadata.file_type.is_symlink()
        && let Ok(target) = ctx.fs.read_link(path).await
    {
        let at = line.len().saturating_sub(1);
        line.insert_str(at, &format!(" -> {}", target.display()));
    }
}

/// Return the classify indicator character for a file type.
/// `/` for directories, `*` for executables, `@` for symlinks, `|` for FIFOs.
pub(super) fn classify_suffix(metadata: &crate::fs::Metadata) -> &'static str {
    match metadata.file_type {
        FileType::Directory => "/",
        FileType::Symlink => "@",
        FileType::Fifo => "|",
        FileType::File => {
            // Executable if any execute bit is set
            if metadata.mode & 0o111 != 0 { "*" } else { "" }
        }
    }
}

/// Format entries in column-major order, like `ls -C`.
/// Uses a fixed terminal width (80) since VFS has no real terminal.
/// Per-column widths match GNU coreutils behavior.
pub(super) fn format_columns(entries: &[String], terminal_width: usize) -> String {
    if entries.is_empty() {
        return String::new();
    }

    // Try fitting as many columns as possible, starting from the maximum
    let max_width = entries.iter().map(|e| e.len()).max().unwrap_or(0);
    let max_possible_cols = (terminal_width / (max_width.min(1) + 2)).max(1);

    let mut num_cols = 1;
    let mut col_widths: Vec<usize> = vec![0];
    let mut num_rows = entries.len();

    // Try increasing column counts to find the best fit
    for try_cols in 2..=max_possible_cols.min(entries.len()) {
        let try_rows = entries.len().div_ceil(try_cols);
        // Calculate per-column widths (max entry width in each column)
        let mut widths = vec![0usize; try_cols];
        for (i, entry) in entries.iter().enumerate() {
            let col = i / try_rows;
            if col < try_cols {
                widths[col] = widths[col].max(entry.len());
            }
        }
        // Total width: each column except last gets 2-space padding
        let total: usize = widths.iter().sum::<usize>() + (try_cols - 1) * 2;
        if total <= terminal_width {
            num_cols = try_cols;
            col_widths = widths;
            num_rows = try_rows;
        }
    }

    let mut output = String::new();
    for row in 0..num_rows {
        for (col, col_w) in col_widths.iter().enumerate() {
            // Column-major order: fill columns top-to-bottom, left-to-right
            let idx = col * num_rows + row;
            if idx < entries.len() {
                let is_last = col == num_cols - 1 || idx + num_rows >= entries.len();
                if is_last {
                    output.push_str(&entries[idx]);
                } else {
                    let width = col_w + 2; // entry width + 2 spaces
                    output.push_str(&format!("{:<width$}", entries[idx], width = width));
                }
            }
        }
        output.push('\n');
    }
    output
}

pub(super) fn format_long_entry(
    name: &str,
    metadata: &crate::fs::Metadata,
    human: bool,
    tz: Option<&String>,
) -> String {
    let file_type = match metadata.file_type {
        FileType::Directory => 'd',
        FileType::Symlink => 'l',
        FileType::Fifo => 'p',
        FileType::File => '-',
    };

    let perms = crate::builtins::chmod::permission_text(metadata.mode);

    let size = if human {
        human_readable_size(metadata.size)
    } else {
        format!("{:>8}", metadata.size)
    };

    // Modified time in the sandbox `TZ`, long-iso style (YYYY-MM-DD HH:MM).
    let at = crate::time_compat::to_chrono_utc(metadata.modified);
    let style = "%Y-%m-%d %H:%M";
    let modified = crate::builtins::Date::default()
        .strftime(tz, Some(at.timestamp()), style)
        .unwrap_or_else(|_| at.format(style).to_string());

    format!("{}{} {} {} {}\n", file_type, perms, size, modified, name)
}

fn human_readable_size(size: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;

    if size >= GB {
        format!("{:>5.1}G", size as f64 / GB as f64)
    } else if size >= MB {
        format!("{:>5.1}M", size as f64 / MB as f64)
    } else if size >= KB {
        format!("{:>5.1}K", size as f64 / KB as f64)
    } else {
        format!("{:>6}", size)
    }
}
