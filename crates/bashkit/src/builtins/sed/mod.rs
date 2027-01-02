//! sed - stream editor builtin.
//!
//! Important decisions (issue #2427):
//!
//! - Option parsing is a real getopt: short options cluster (`-ne`), take
//!   attached or separate arguments (`-e`, `-f`, `-l`), `-i` takes an *attached*
//!   suffix only, `--` ends option parsing, and the long spellings are
//!   accepted. Whether the first operand is the script or a file is decided
//!   after the scan, exactly as GNU does.
//! - All script fragments (`-e`, `-f`, the bare operand) are concatenated with
//!   newlines and compiled once, so multi-line `a\` text and `#` comments work.
//! - Without `-s`/`-i` every operand is one continuous stream: line numbers keep
//!   counting, `$` is the last line of the last file, and `q` stops everything.
//! - `-i` rewrites through [`crate::builtins::atomic_write::atomic_replace`],
//!   which preserves the file mode and leaves the original intact on failure
//!   (THREAT[TM-FS-016]), and refuses non-UTF-8 input rather than corrupting it.

mod exec;
mod pattern;

// Shared with `grep`: one POSIX BRE/ERE -> `regex` crate translator.
pub(crate) use pattern::translate as translate_posix_regex;
mod script;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;

use async_trait::async_trait;

use exec::{Feed, InputLine, Machine, ReadFile};

use super::atomic_write::{AtomicFailpoints, atomic_replace};
use super::input_pieces::TextPieces;
use super::streamed_files::StreamedFiles;
use super::{Builtin, Context, InputChunks, ReadSize};
use crate::error::Result;
use crate::fs::vfs_join;
use crate::interpreter::ExecResult;
use crate::limits::{ExecutionBudget, count_lines};

const HELP: &str = "Usage: sed [OPTION]... {script} [FILE]...\n\
Stream editor for filtering and transforming text.\n\n  \
-n, --quiet, --silent\tsuppress automatic printing of pattern space\n  \
-e script, --expression=script\n\t\tadd the script to the commands to be executed\n  \
-f file, --file=file\tadd the contents of script-file to the commands\n  \
-i[SUFFIX], --in-place[=SUFFIX]\n\t\tedit files in place (makes backup if SUFFIX supplied)\n  \
-E, -r, --regexp-extended\n\t\tuse extended regular expressions\n  \
-s, --separate\tconsider files as separate rather than as a single stream\n  \
-z, --null-data\tseparate lines by NUL characters\n  \
-l N, --line-length=N\tspecify the desired line-wrap length for the `l' command\n  \
-u, --unbuffered\tprint each line at once instead of in blocks\n  \
--help\t\tdisplay this help and exit\n  \
--version\toutput version information and exit\n";

/// The `l` command wraps here unless `-l` or an explicit argument says otherwise.
const DEFAULT_LINE_LENGTH: usize = 70;

/// sed command - stream editor
pub struct Sed;

enum ScriptSource {
    Text(String),
    File(String),
}

struct Options {
    sources: Vec<ScriptSource>,
    files: Vec<String>,
    /// `Some(suffix)`; an empty suffix means no backup copy.
    in_place: Option<String>,
    quiet: bool,
    extended: bool,
    separate: bool,
    null_data: bool,
    /// `-u`: each line goes out at once.
    unbuffered: bool,
    line_length: usize,
}

fn usage_error(message: impl std::fmt::Display) -> Box<ExecResult> {
    Box::new(ExecResult::err(format!("sed: {message}\n"), 1))
}

/// Whether `sed args` reads its input byte by byte (`-u`).
pub(crate) fn is_unbuffered(args: &[String]) -> bool {
    Options::parse(args).is_ok_and(|options| options.unbuffered)
}

impl Options {
    fn parse(args: &[String]) -> std::result::Result<Options, Box<ExecResult>> {
        let mut opts = Options {
            sources: Vec::new(),
            files: Vec::new(),
            in_place: None,
            quiet: false,
            extended: false,
            separate: false,
            null_data: false,
            unbuffered: false,
            line_length: DEFAULT_LINE_LENGTH,
        };
        let mut operands: Vec<String> = Vec::new();
        let mut end_of_options = false;
        let mut i = 0;

        while i < args.len() {
            let arg = &args[i];
            if end_of_options || arg == "-" || !arg.starts_with('-') {
                operands.push(arg.clone());
                i += 1;
                continue;
            }
            if arg == "--" {
                end_of_options = true;
                i += 1;
                continue;
            }
            if let Some(long) = arg.strip_prefix("--") {
                let (name, value) = match long.split_once('=') {
                    Some((n, v)) => (n, Some(v.to_string())),
                    None => (long, None),
                };
                match name {
                    "quiet" | "silent" => opts.quiet = true,
                    "regexp-extended" => opts.extended = true,
                    "separate" => opts.separate = true,
                    "null-data" | "zero-terminated" => opts.null_data = true,
                    "unbuffered" => opts.unbuffered = true,
                    "debug" | "posix" | "sandbox" | "follow-symlinks" => {}
                    "in-place" => opts.in_place = Some(value.unwrap_or_default()),
                    "expression" => {
                        let value = take_value(args, &mut i, value, arg)?;
                        opts.sources.push(ScriptSource::Text(value));
                    }
                    "file" => {
                        let value = take_value(args, &mut i, value, arg)?;
                        opts.sources.push(ScriptSource::File(value));
                    }
                    "line-length" => {
                        let value = take_value(args, &mut i, value, arg)?;
                        opts.line_length = parse_length(&value)?;
                    }
                    _ => return Err(Box::new(super::invalid_option("sed", arg, 1))),
                }
                i += 1;
                continue;
            }

            let chars: Vec<char> = arg.chars().skip(1).collect();
            let mut j = 0;
            while j < chars.len() {
                match chars[j] {
                    'n' => opts.quiet = true,
                    'r' | 'E' => opts.extended = true,
                    's' => opts.separate = true,
                    'z' => opts.null_data = true,
                    'u' => opts.unbuffered = true,
                    'e' | 'f' | 'l' => {
                        let flag = chars[j];
                        let attached: String = chars[j + 1..].iter().collect();
                        let value = if attached.is_empty() {
                            i += 1;
                            match args.get(i) {
                                Some(v) => v.clone(),
                                None => {
                                    return Err(usage_error(format!(
                                        "option requires an argument -- '{flag}'"
                                    )));
                                }
                            }
                        } else {
                            attached
                        };
                        match flag {
                            'e' => opts.sources.push(ScriptSource::Text(value)),
                            'f' => opts.sources.push(ScriptSource::File(value)),
                            _ => opts.line_length = parse_length(&value)?,
                        }
                        j = chars.len();
                        continue;
                    }
                    'i' => {
                        // GNU only accepts an *attached* suffix, so that
                        // `sed -i 's/a/b/' f` edits f rather than creating `s/a/b/`.
                        opts.in_place = Some(chars[j + 1..].iter().collect());
                        j = chars.len();
                        continue;
                    }
                    _ => {
                        let token = format!("-{}", chars[j]);
                        return Err(Box::new(super::invalid_option("sed", &token, 1)));
                    }
                }
                j += 1;
            }
            i += 1;
        }

        // GNU decides script-vs-file only after the whole scan: any -e/-f makes
        // every operand a file name.
        let mut operands = operands.into_iter();
        if opts.sources.is_empty() {
            match operands.next() {
                Some(script) => opts.sources.push(ScriptSource::Text(script)),
                None => {
                    return Err(Box::new(ExecResult::err(
                        format!("Usage: sed [OPTION]... {{script}} [FILE]...\n{HELP}"),
                        1,
                    )));
                }
            }
        }
        opts.files.extend(operands);

        if opts.in_place.is_some() {
            if opts.files.is_empty() {
                return Err(Box::new(ExecResult::err(
                    "sed: no input files\n".to_string(),
                    4,
                )));
            }
            // -i implies -s: each file is its own stream.
            opts.separate = true;
        }
        Ok(opts)
    }
}

fn take_value(
    args: &[String],
    i: &mut usize,
    inline: Option<String>,
    arg: &str,
) -> std::result::Result<String, Box<ExecResult>> {
    if let Some(v) = inline {
        return Ok(v);
    }
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| usage_error(format!("option '{arg}' requires an argument")))
}

fn parse_length(value: &str) -> std::result::Result<usize, Box<ExecResult>> {
    value
        .parse::<usize>()
        .map_err(|_| usage_error(format!("invalid line length: {value}")))
}

/// Split input into lines, remembering whether the final line was terminated.
/// Cut `content` into lines, freeing it on the way.
fn split_lines(mut content: String, sep: char, file: usize, mut out: impl FnMut(InputLine)) {
    let sep_len = sep.len_utf8();
    let mut push = |text: String, had_newline| {
        out(InputLine {
            text,
            had_newline,
            file,
        });
    };
    // One line, maybe a long one: its text is the buffer.
    if !content.is_empty()
        && content
            .find(sep)
            .is_none_or(|at| at + sep_len == content.len())
    {
        let had_newline = content.ends_with(sep);
        if had_newline {
            content.truncate(content.len() - sep_len);
        }
        // Room to grow would be charged with the pattern space.
        content.shrink_to_fit();
        return push(content, had_newline);
    }
    let mut line = String::new();
    for text in TextPieces::new(vec![content.into()]) {
        let mut rest = text.as_str();
        while let Some(at) = rest.find(sep) {
            line.push_str(&rest[..at]);
            line.shrink_to_fit();
            push(std::mem::take(&mut line), true);
            rest = &rest[at + sep_len..];
        }
        line.push_str(rest);
    }
    if !line.is_empty() {
        push(line, false);
    }
}

fn resolve(cwd: &std::path::Path, name: &str) -> PathBuf {
    if name.starts_with('/') {
        PathBuf::from(name)
    } else {
        vfs_join(cwd, name)
    }
}

#[async_trait]
impl Builtin for Sed {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version_permuted(
            ctx.args,
            HELP,
            Some("sed (bashkit) 0.1"),
            &["-e", "-f", "-l", "--expression", "--file", "--line-length"],
        ) {
            return Ok(r);
        }

        let opts = match Options::parse(ctx.args) {
            Ok(o) => o,
            Err(e) => return Ok(*e),
        };

        let only_stdin = opts.files.iter().all(|f| f == "-") && opts.in_place.is_none();
        let mut stdin = ctx.take_stdin();
        // Read to the end where stdin is one of several inputs.
        let mut live = ctx.stdin_stream().is_some();
        let mut _collected = None;
        macro_rules! whole_stdin {
            () => {
                if live {
                    live = false;
                    let all = ctx.stdin_to_end().await?;
                    stdin = Some((*all).clone());
                    _collected = Some(all);
                }
            };
        }

        // Assemble the whole script before compiling it: GNU joins every -e and
        // -f fragment with newlines and parses the result as one program.
        let mut script = String::new();
        for source in &opts.sources {
            if !script.is_empty() {
                script.push('\n');
            }
            match source {
                ScriptSource::Text(text) => script.push_str(text),
                ScriptSource::File(name) => {
                    if name == "-" {
                        whole_stdin!();
                        if let Some(stdin) = &stdin {
                            script.push_str(&stdin.text_lossy());
                        }
                        continue;
                    }
                    let path = resolve(ctx.cwd, name);
                    match ctx.fs.read_file(&path).await {
                        Ok(bytes) => {
                            let text = String::from_utf8_lossy(&bytes);
                            let trimmed = text.trim_end_matches('\n');
                            script.push_str(trimmed);
                            // An escaped final newline (`i\` + newline) is
                            // text, an empty line in GNU sed; keep it.
                            let escapes = trimmed.chars().rev().take_while(|&c| c == '\\').count();
                            if escapes % 2 == 1 && trimmed.len() < text.len() {
                                script.push('\n');
                            }
                        }
                        // GNU exits 4 when a script file cannot be opened.
                        Err(e) => {
                            return Ok(ExecResult::err(
                                format!("sed: couldn't open file {name}: {e}\n"),
                                4,
                            ));
                        }
                    }
                }
            }
        }

        // Given back at the end; holds the program and the lines of files.
        let mut memory = ctx.work_memory("sed", 0)?;
        let program = match script::parse_with(&script, opts.extended, opts.null_data, &mut memory)
        {
            Ok(p) => p,
            Err(e) => return Ok(ExecResult::err(format!("sed: {}\n", e.message), e.code)),
        };

        let sep = if opts.null_data { '\0' } else { '\n' };

        // `r`/`R` operands are read up front; a missing file is silently ignored
        // exactly as in GNU sed, but one that exists and cannot be read is not.
        let mut read_files: HashMap<String, ReadFile> = HashMap::new();
        for name in &program.read_files {
            if read_files.contains_key(name) {
                continue;
            }
            let text = if name == "/dev/stdin" || name == "-" {
                whole_stdin!();
                stdin.as_ref().map(ToString::to_string).unwrap_or_default()
            } else {
                let path = resolve(ctx.cwd, name);
                match ctx.fs.read_file(&path).await {
                    Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Err(e) => {
                        let reason = crate::error::io_error_reason(&e);
                        if reason == "Is a directory" {
                            read_files.insert(name.clone(), ReadFile::Failed(reason.to_string()));
                        }
                        continue;
                    }
                }
            };
            read_files.insert(name.clone(), ReadFile::Text(text));
        }

        // Gather input. Text is Unicode here (L-STREAM-001); say so when bytes
        // are lost, once per run.
        let mut replaced = false;
        let names: Vec<String> = if opts.files.is_empty() {
            vec!["-".to_string()]
        } else {
            opts.files.clone()
        };
        let mut lines: Vec<InputLine> = Vec::new();
        // The files as they were, for the backups of `-i.bak`.
        let backups = opts.in_place.as_deref().is_some_and(|s| !s.is_empty());
        let mut raw: Vec<String> = Vec::new();
        // `q` leaves what it did not read for the next command.
        let quits = program.quits();
        let mut unread = None;
        let mut input_lease = None;
        // GNU reports an unreadable input file, goes on with the rest, and
        // exits 2 at the end.
        let mut read_errors = String::new();
        let mut unreadable: Vec<usize> = Vec::new();
        let mut fatal_read: Option<usize> = None;
        let mut feed = None;
        for (index, name) in names.iter().enumerate() {
            let content = if name == "-" || opts.files.is_empty() {
                if stdin
                    .as_ref()
                    .is_some_and(crate::StreamData::is_closed_stdin)
                {
                    return Ok(ExecResult::err(
                        "sed: read error on stdin: Bad file descriptor\n",
                        4,
                    ));
                }
                if live && only_stdin {
                    if let Some(slot) = ctx.shell.as_ref().and_then(|s| s.stdin_consumed.as_ref()) {
                        let used = ctx.stdin.map_or(0, crate::StreamData::len);
                        slot.store(used, std::sync::atomic::Ordering::Release);
                    }
                    feed = Some(Feed {
                        input: InputChunks::stdin(&ctx)?.with_read_size(if opts.unbuffered {
                            ReadSize::Until(sep as u8)
                        } else {
                            ReadSize::Any
                        }),
                        out: ctx
                            .stdout_stream()
                            .map(|out| out.unbuffered(opts.unbuffered)),
                        cwd: ctx.cwd.as_path(),
                        replaced: false,
                        broken: false,
                        failed: None,
                    });
                    break;
                }
                whole_stdin!();
                let more = names[index + 1..].iter().any(|name| name == "-");
                let data = if more { stdin.clone() } else { stdin.take() };
                let data = data.unwrap_or_default();
                if let Some(slot) = ctx.shell.as_ref().and_then(|s| s.stdin_consumed.as_ref()) {
                    slot.store(data.len(), std::sync::atomic::Ordering::Release);
                }
                replaced |= data.text().is_err();
                if quits {
                    unread = Some(data.clone());
                }
                match data.into_sole_bytes() {
                    Ok((bytes, lease)) => {
                        input_lease = lease;
                        String::from_utf8(bytes)
                            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
                    }
                    Err(shared) => shared.to_string(),
                }
            } else {
                let path = resolve(ctx.cwd, name);
                match ctx.fs.read_file(&path).await {
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(text) => text,
                        Err(e) => {
                            if opts.in_place.is_some() {
                                return Ok(ExecResult::err(
                                    format!(
                                        "sed: couldn't edit {name}: not a valid UTF-8 text file\n"
                                    ),
                                    1,
                                ));
                            }
                            replaced = true;
                            String::from_utf8_lossy(e.as_bytes()).into_owned()
                        }
                    },
                    Err(e) => {
                        let reason = crate::error::io_error_reason(&e);
                        // GNU sed opens a directory but fails reading it:
                        // a fatal "read error" (status 4) that ends the run
                        // after the files before it.
                        if reason == "Is a directory" {
                            read_errors.push_str(&format!("sed: read error on {name}: {reason}\n"));
                            fatal_read = Some(index);
                            break;
                        }
                        read_errors.push_str(&format!("sed: can't read {name}: {reason}\n"));
                        unreadable.push(index);
                        raw.push(String::new());
                        continue;
                    }
                }
            };
            raw.push(if backups {
                content.clone()
            } else {
                String::new()
            });
            // A line of one character takes an allocation and its `InputLine`.
            if let Err(e) = memory.grow(count_lines(&content) * 72) {
                return Ok(ExecResult::err(format!("sed: {e}\n"), 4));
            }
            split_lines(content, sep, index, |line| lines.push(line));
        }

        // Segment the stream: one segment overall, or one per operand under
        // `-s`/`-i`.
        let segments: Vec<Vec<InputLine>> = if opts.separate {
            let mut segments: Vec<Vec<InputLine>> = names.iter().map(|_| Vec::new()).collect();
            for line in lines {
                segments[line.file].push(line);
            }
            segments
        } else {
            vec![lines]
        };

        // THREAT[TM-DOS-112]: sed's sinks grow inside the builtin, so they are
        // charged to the shared live-intermediate budget before allocating. The
        // stdout *capture* cap is deliberately not used here: sed's output may
        // be piped to another command or redirected to a file, neither of which
        // is captured stdout, so bounding it by that cap would truncate
        // ordinary transformations (see #2455).
        let execution_budget = ctx
            .execution_budget()
            .and_then(|budget| budget.try_with(ExecutionBudget::clone).ok());
        // A dead budget fails the machine itself (fail closed) rather
        // than running pattern/hold uncharged.
        let mut machine = match Machine::new(
            &program,
            &names,
            &read_files,
            opts.quiet,
            opts.line_length,
            sep,
            execution_budget,
            StreamedFiles::new(&ctx),
        ) {
            Ok(machine) => machine,
            Err(error) => {
                return Ok(ExecResult::err(format!("sed: {error}\n"), 1));
            }
        };

        machine.feed = feed;
        machine.input_lease = input_lease;

        let mut stdout = String::new();
        let mut edits: Vec<(usize, String, String)> = Vec::new();

        for (index, segment) in segments.into_iter().enumerate() {
            if machine.finished() {
                break;
            }
            // Nothing at or past a fatal read error runs (or is rewritten).
            if opts.separate && fatal_read.is_some_and(|at| index >= at) {
                break;
            }
            let name = names.get(index).map(String::as_str).unwrap_or("-");
            // Under -s/-i segments are per operand; skip the unreadable ones.
            if opts.separate && unreadable.contains(&index) {
                continue;
            }
            let in_place = opts.separate && opts.in_place.is_some() && name != "-";
            let produced = match machine.run_segment(segment).await {
                Ok(produced) => produced,
                Err(error) => return Ok(ExecResult::err(format!("sed: {error}\n"), 1)),
            };
            if in_place && machine.stopped {
                // A cap or a read error cut the result short: keep the file.
            } else if in_place {
                edits.push((index, name.to_string(), produced));
            } else if stdout.is_empty() {
                stdout = produced;
            } else {
                stdout.push_str(&produced);
            }
        }

        // `q` leaves a shared stdin after the line it stopped at, as GNU sed
        // does for a file: `{ sed 1q; sort; } < f` keeps the header on top.
        if machine.finished()
            && machine.feed.is_none()
            && !replaced
            && names.iter().all(|name| name == "-")
            && names.len() == 1
            && let Some(mut rest) = unread
        {
            let used = rest.len().saturating_sub(machine.unread_bytes());
            if let Some(slot) = ctx.shell.as_ref().and_then(|s| s.stdin_consumed.as_ref()) {
                slot.store(used, std::sync::atomic::Ordering::Release);
            }
            rest.consume_front(used);
            ctx.return_stdin(rest);
        }

        if let Some(feed) = machine.feed.take() {
            if let Some(error) = feed.failed {
                return Err(error);
            }
            replaced |= feed.replaced;
            if feed.broken {
                stdout.clear();
            }
        }
        let failed_files = match machine.close_files(ctx.cwd).await {
            Ok(failed) => failed,
            Err(error) => return Ok(ExecResult::err(format!("sed: {error}\n"), 1)),
        };

        let mut stderr = read_errors;
        if replaced {
            stderr.push_str(&super::replaced_input_warning("sed"));
            stderr.push('\n');
        }
        stderr.push_str(&std::mem::take(&mut machine.stderr));
        let exit_code = if fatal_read.is_some() {
            4
        } else {
            machine
                .exit_code
                .unwrap_or(if unreadable.is_empty() { 0 } else { 2 })
        };
        drop(machine);

        // Files named by `w`/`W`/`s///w`.
        if let Some((name, e)) = failed_files.into_iter().next() {
            return Ok(ExecResult::err(
                format!("sed: couldn't open {name}: {e}\n"),
                4,
            ));
        }

        // In-place rewrites.
        for (index, name, content) in edits {
            let path = resolve(ctx.cwd, &name);
            if let Some(suffix) = opts.in_place.as_deref().filter(|s| !s.is_empty()) {
                let backup = if suffix.contains('*') {
                    suffix.replace('*', &name)
                } else {
                    format!("{name}{suffix}")
                };
                let backup_path = resolve(ctx.cwd, &backup);
                let original = raw.get(index).cloned().unwrap_or_default();
                if let Err(e) = ctx.fs.write_file(&backup_path, original.as_bytes()).await {
                    return Ok(ExecResult::err(
                        format!("sed: cannot rename {name}: {e}\n"),
                        4,
                    ));
                }
            }
            if let Err(e) = atomic_replace(
                &*ctx.fs,
                &path,
                content.as_bytes(),
                "sed",
                AtomicFailpoints {
                    allocate: "sed::temp_allocate",
                    chmod: "sed::temp_chmod",
                    rename: "sed::temp_rename",
                },
            )
            .await
            {
                return Ok(ExecResult::err(format!("sed: {name}: {e}\n"), 4));
            }
        }

        let stderr = super::cap_diagnostic(stderr, 1024);
        Ok(ExecResult {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code,
            ..Default::default()
        })
    }
}
