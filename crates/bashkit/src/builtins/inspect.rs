//! File inspection builtins - less, file, stat

use super::clap_cache::cached_command;
use async_trait::async_trait;

use super::arg_parser::{OptArg, gnu_getopt};
use super::ls::quoting::{QuotingStyle, quote_name};
use super::overwrite::unsupported;
use super::{Builtin, Context, resolve_path};
use crate::error::Result;
use crate::fs::FileType;
use crate::interpreter::ExecResult;
use crate::time_compat::SystemTime;

/// The less builtin - view file contents with paging.
///
/// Usage: less [FILE...]
///
/// In Bashkit's virtual environment, this behaves like cat (no interactive paging).
/// The command still succeeds to allow scripts that use less to work.
pub struct Less;

#[async_trait]
impl Builtin for Less {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: less [FILE]...\nView file contents (pager).\n\nInside a bashkit::terminal::Terminal session, less pages interactively\n(q quit, space/b page, j/k line, g/G ends, /pattern n N search, -F).\nEverywhere else it behaves like cat.\n\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("less (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        // Interactive only with a terminal device; plain exec() stays cat-like.
        #[cfg(feature = "terminal")]
        if let Some(tty) = super::pager::terminal(&ctx)? {
            return super::pager::page(&ctx, &tty, super::pager::Pager::Less).await;
        }
        // less without args reads from stdin
        if ctx.args.is_empty() {
            if let Some(stdin) = ctx.stdin {
                return Ok(ExecResult::ok(stdin.to_string()));
            }
            return Ok(ExecResult::ok(String::new()));
        }

        let PagerArgs {
            files, warnings, ..
        } = less_args(ctx.args);
        let result = self.show(&ctx, &files).await?;
        Ok(ExecResult {
            stderr: format!("{warnings}{}", result.stderr).into(),
            ..result
        })
    }
}

/// The command line of `less` or `more`.
pub(crate) struct PagerArgs {
    pub(crate) files: Vec<String>,
    /// About options that do not exist: `less` says so and goes on.
    pub(crate) warnings: String,
    #[cfg_attr(not(feature = "terminal"), allow(dead_code))]
    pub(crate) quit_if_one_screen: bool,
}

/// Read `less` options. They change only what a terminal shows, so all but
/// `-F` are dropped, with their values. The first file ends the options.
pub(crate) fn less_args(args: &[String]) -> PagerArgs {
    const FLAGS: &str = "aABcdeEfFgGiIJKLmMnNqQrRsSuUwWX~";
    const WITH_VALUE: &str = "bDhjkoOpPtTxyz\"#";
    const LONG_FLAGS: &str = "search-skip-screen auto-buffers clear-screen dumb quit-at-eof \
        force quit-if-one-screen hilite-search ignore-case status-column quit-on-intr \
        no-lessopen long-prompt line-numbers quiet silent raw-control-chars \
        squeeze-blank-lines chop-long-lines underline-special hilite-unread no-init tilde \
        autosave color-default exit-follow-on-close file-size follow-name form-feed \
        incsearch intr line-num-width modelines mouse no-edit-warn no-histdups no-keypad \
        no-number-headers no-paste no-poll no-search-headers no-vbell old-bot proc-backspace \
        proc-return proc-tab redraw-on-quit rscroll save-marks search-options \
        show-preproc-errors status-col-width status-line use-backslash use-color wordwrap";
    const LONG_WITH_VALUE: &str = "buffers color cmd header jump-target lesskey-content \
        lesskey-file lesskey-src log-file match-shift max-back-scroll max-forw-scroll pattern \
        prompt quotes shift tabs tag tag-file wheel-lines window";
    let mut parsed = PagerArgs {
        files: Vec::new(),
        warnings: String::new(),
        quit_if_one_screen: false,
    };
    let mut warn = |option: String| {
        parsed.warnings.push_str(&format!(
            "There is no {option} option (\"less --help\" for help)\n"
        ));
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let lower = name.to_ascii_lowercase();
            let is = |list: &str| list.split_whitespace().any(|w| w.starts_with(&lower));
            if is(LONG_WITH_VALUE) {
                if value.is_none() {
                    args.next();
                }
            } else if !is(LONG_FLAGS) {
                warn(name.to_string());
            }
            parsed.quit_if_one_screen |= lower == "quit-if-one-screen";
        } else if arg.starts_with('-') && arg.len() > 1 {
            for (i, letter) in arg.char_indices().skip(1) {
                if WITH_VALUE.contains(letter) {
                    if i + letter.len_utf8() == arg.len() {
                        args.next();
                    }
                    break;
                }
                // `-5` is the size of a screen.
                if !FLAGS.contains(letter) && !letter.is_ascii_digit() {
                    warn(format!("-{letter}"));
                    break;
                }
                parsed.quit_if_one_screen |= letter == 'F';
            }
        } else if !(arg.starts_with('+') && arg.len() > 1) {
            parsed.files.push(arg.clone());
            break;
        }
    }
    parsed.files.extend(args.cloned());
    parsed
}

/// Read `more` options, which outside a terminal change nothing either.
#[cfg(feature = "terminal")]
#[allow(clippy::result_large_err)]
pub(crate) fn more_args(args: &[String]) -> std::result::Result<PagerArgs, ExecResult> {
    // `-5` is the size of a screen, `+5` and `+/word` the place to start.
    let is_number = |digits: &str| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    let args: Vec<String> = args
        .iter()
        .filter(|arg| match arg.split_at_checked(1) {
            Some(("-", rest)) => !is_number(rest),
            Some(("+", rest)) => !is_number(rest) && !rest.starts_with('/'),
            _ => true,
        })
        .cloned()
        .collect();
    let (_, files) = gnu_getopt(
        "more",
        &args,
        "dflcpesun:",
        &[
            ("clean-print", OptArg::No, 'p'),
            ("exit-on-eof", OptArg::No, 'e'),
            ("lines", OptArg::Required, 'n'),
            ("logical", OptArg::No, 'f'),
            ("no-pause", OptArg::No, 'l'),
            ("plain", OptArg::No, 'u'),
            ("print-over", OptArg::No, 'c'),
            ("silent", OptArg::No, 'd'),
            ("squeeze", OptArg::No, 's'),
        ],
        true,
        1,
    )?;
    Ok(PagerArgs {
        files,
        warnings: String::new(),
        quit_if_one_screen: true,
    })
}

impl Less {
    /// Print `files`, or stdin.
    pub(crate) async fn show(&self, ctx: &Context<'_>, files: &[String]) -> Result<ExecResult> {
        let mut output = String::new();

        if files.is_empty() {
            if let Some(stdin) = ctx.stdin {
                return Ok(ExecResult::ok(stdin.to_string()));
            }
            return Ok(ExecResult::ok(String::new()));
        }

        for (i, file) in files.iter().enumerate() {
            let path = resolve_path(ctx.cwd, file);

            if !ctx.fs.exists(&path).await.unwrap_or(false) {
                return Ok(ExecResult::err(
                    format!("{}: No such file or directory\n", file),
                    1,
                ));
            }

            // Check if it's a directory
            let metadata = ctx.fs.stat(&path).await?;
            if metadata.file_type.is_dir() {
                return Ok(ExecResult::err(format!("{}: Is a directory\n", file), 1));
            }

            // Show file header if multiple files
            if files.len() > 1 {
                if i > 0 {
                    output.push('\n');
                }
                output.push_str(&format!("==> {} <==\n", file));
            }

            let content = ctx.fs.read_file(&path).await?;
            output.push_str(&String::from_utf8_lossy(&content));
        }

        Ok(ExecResult::ok(output))
    }
}

/// The file builtin - determine file type.
///
/// Usage: file FILE...
///
/// Reports the type of each file (regular file, directory, symlink, empty, text, binary).
pub struct File;

#[async_trait]
impl Builtin for File {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: file [OPTION...] FILE...\nDetermine file type.\n\n  -b, --brief\tdo not print file names\n  -E\t\tfail if a file cannot be read\n  -F, --separator=STRING\tuse STRING after the file name instead of ':'\n  -h, --no-dereference\tdo not follow symbolic links (default)\n  -i, --mime\tprint the MIME type and encoding\n      --mime-type\tprint the MIME type\n      --mime-encoding\tprint the MIME encoding\n  -L, --dereference\tfollow symbolic links\n  -0, --print0\tend each file name with NUL\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("file (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        if ctx.args.is_empty() {
            return Ok(ExecResult::err(
                "file: missing file operand\n".to_string(),
                1,
            ));
        }

        let (opts, files) = match gnu_getopt("file", ctx.args, FILE_SHORT, FILE_LONG, true, 1) {
            Ok(parsed) => parsed,
            Err(usage) => return Ok(usage),
        };
        let mut style = FileStyle::default();
        for opt in opts {
            match opt.key {
                'b' => style.brief = true,
                'i' => (style.mime, style.encoding) = (true, true),
                't' => (style.mime, style.encoding) = (true, false),
                'g' => (style.mime, style.encoding) = (false, true),
                'F' => style.separator = opt.value.unwrap_or_default(),
                '0' => style.nul = true,
                'L' => style.follow = true,
                'h' => style.follow = false,
                'E' => style.fail = true,
                // No effect here: names are not padded, there are no special
                // files to skip, and output is not held back.
                'k' | 'N' | 'n' | 'p' | 'r' | 's' | 'S' => {}
                key => return Ok(unsupported("file", FILE_LONG, key)),
            }
        }

        let mut output = String::new();

        if files.is_empty() {
            return Ok(ExecResult::err(
                "file: missing file operand\n".to_string(),
                1,
            ));
        }

        for file in &files {
            if file.as_str() == "-" {
                let content = ctx.stdin_bytes().unwrap_or_default();
                let kind = determine_file_content_type(content);
                output.push_str(&style.line("/dev/stdin", &kind, content));
                continue;
            }
            let path = resolve_path(ctx.cwd, file);

            // `file` describes a link itself, unless -L is given.
            let found = match style.follow {
                true => ctx.fs.stat(&path).await,
                false => ctx.fs.lstat(&path).await,
            };
            let Ok(metadata) = found else {
                if style.fail {
                    return Ok(ExecResult::with_code(
                        format!(
                            "{output}{file}: ERROR: cannot stat '{file}' (No such file or directory)\n"
                        ),
                        1,
                    ));
                }
                let missing = format!("cannot open '{file}' (No such file or directory)");
                output.push_str(&style.prefix(file));
                output.push_str(&missing);
                output.push('\n');
                continue;
            };
            let mut content = Vec::new();
            let file_type_str = match metadata.file_type {
                FileType::Directory => "directory".to_string(),
                FileType::Symlink => {
                    // Try to read the symlink target
                    match ctx.fs.read_link(&path).await {
                        Ok(target) => format!("symbolic link to {}", target.display()),
                        Err(_) => "symbolic link".to_string(),
                    }
                }
                FileType::File => {
                    if metadata.size == 0 {
                        "empty".to_string()
                    } else {
                        // Read some bytes to determine content type
                        content = ctx.fs.read_file(&path).await?;
                        determine_file_content_type(&content)
                    }
                }
                FileType::Fifo => "fifo (named pipe)".to_string(),
            };

            output.push_str(&style.line(file, &file_type_str, &content));
        }

        Ok(ExecResult::ok(output))
    }
}

const FILE_SHORT: &str = "0bcCde:Ef:F:hiklLm:nNpP:rsSvzZ";
/// `A`, `t`, `g`, `x` and `X` are keys only, for long options without a short one.
const FILE_LONG: &[(&str, OptArg, char)] = &[
    ("apple", OptArg::No, 'A'),
    ("brief", OptArg::No, 'b'),
    ("checking-printout", OptArg::No, 'c'),
    ("compile", OptArg::No, 'C'),
    ("debug", OptArg::No, 'd'),
    ("dereference", OptArg::No, 'L'),
    ("exclude", OptArg::Required, 'e'),
    ("exclude-quiet", OptArg::Required, 'X'),
    ("extension", OptArg::No, 'x'),
    ("files-from", OptArg::Required, 'f'),
    ("keep-going", OptArg::No, 'k'),
    ("list", OptArg::No, 'l'),
    ("magic-file", OptArg::Required, 'm'),
    ("mime", OptArg::No, 'i'),
    ("mime-encoding", OptArg::No, 'g'),
    ("mime-type", OptArg::No, 't'),
    ("no-buffer", OptArg::No, 'n'),
    ("no-dereference", OptArg::No, 'h'),
    ("no-pad", OptArg::No, 'N'),
    ("no-sandbox", OptArg::No, 'S'),
    ("parameter", OptArg::Required, 'P'),
    ("preserve-date", OptArg::No, 'p'),
    ("print0", OptArg::No, '0'),
    ("raw", OptArg::No, 'r'),
    ("separator", OptArg::Required, 'F'),
    ("special-files", OptArg::No, 's'),
    ("uncompress", OptArg::No, 'z'),
    ("uncompress-noreport", OptArg::No, 'Z'),
];

/// How `file` prints a line.
struct FileStyle {
    brief: bool,
    /// `--mime-type`, and with `encoding` also `-i`.
    mime: bool,
    encoding: bool,
    separator: String,
    nul: bool,
    follow: bool,
    /// `-E`: a missing file ends the run with status 1.
    fail: bool,
}

impl Default for FileStyle {
    fn default() -> Self {
        Self {
            brief: false,
            mime: false,
            encoding: false,
            separator: ":".to_string(),
            nul: false,
            follow: false,
            fail: false,
        }
    }
}

impl FileStyle {
    fn prefix(&self, name: &str) -> String {
        if self.brief {
            return String::new();
        }
        let nul = if self.nul { "\0" } else { "" };
        format!("{name}{nul}{} ", self.separator)
    }

    fn line(&self, name: &str, kind: &str, content: &[u8]) -> String {
        let encoding = match kind {
            _ if content.is_empty() => "binary",
            _ if content.contains(&0) => "binary",
            _ if content.is_ascii() => "us-ascii",
            _ if std::str::from_utf8(content).is_ok() => "utf-8",
            _ => "binary",
        };
        let what = match (self.mime, self.encoding) {
            (false, false) => kind.to_string(),
            (true, false) => mime_type(kind, content).to_string(),
            (false, true) => encoding.to_string(),
            (true, true) => format!("{}; charset={encoding}", mime_type(kind, content)),
        };
        format!("{}{what}\n", self.prefix(name))
    }
}

/// The MIME type for what [`determine_file_content_type`] or `file` said.
fn mime_type(kind: &str, content: &[u8]) -> &'static str {
    match kind {
        "directory" => "inode/directory",
        "empty" => "inode/x-empty",
        "fifo (named pipe)" => "inode/fifo",
        "ELF executable" => "application/x-executable",
        "Zip archive" => "application/zip",
        "gzip compressed data" => "application/gzip",
        "bzip2 compressed data" => "application/x-bzip2",
        "XZ compressed data" => "application/x-xz",
        "PNG image data" => "image/png",
        "JPEG image data" => "image/jpeg",
        "GIF image data" => "image/gif",
        "PDF document" => "application/pdf",
        "RIFF (little-endian) data" => match content.get(8..12) {
            Some(b"WAVE") => "audio/x-wav",
            Some(b"WEBP") => "image/webp",
            Some(b"AVI ") => "video/x-msvideo",
            _ => "application/octet-stream",
        },
        "Bourne-Again shell script" => "text/x-shellscript",
        "Python script" => "text/x-script.python",
        "Perl script" => "text/x-perl",
        "Ruby script" => "text/x-ruby",
        "Node.js script" => "application/javascript",
        "JSON text" => "application/json",
        "XML text" => "text/xml",
        "HTML document" => "text/html",
        "data" => "application/octet-stream",
        _ if kind.starts_with("symbolic link") => "inode/symlink",
        _ => "text/plain",
    }
}

/// Determine content type from file bytes
fn determine_file_content_type(content: &[u8]) -> String {
    if content.is_empty() {
        return "empty".to_string();
    }

    // Check for common file signatures (magic bytes)
    if content.starts_with(b"\x7FELF") {
        return "ELF executable".to_string();
    }
    if content.starts_with(b"PK\x03\x04") {
        return "Zip archive".to_string();
    }
    if content.starts_with(b"\x1f\x8b") {
        return "gzip compressed data".to_string();
    }
    if content.starts_with(b"BZh") {
        return "bzip2 compressed data".to_string();
    }
    if content.starts_with(b"\xfd7zXZ\x00") {
        return "XZ compressed data".to_string();
    }
    if content.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "PNG image data".to_string();
    }
    if content.starts_with(b"\xff\xd8\xff") {
        return "JPEG image data".to_string();
    }
    if content.starts_with(b"GIF87a") || content.starts_with(b"GIF89a") {
        return "GIF image data".to_string();
    }
    if content.starts_with(b"%PDF") {
        return "PDF document".to_string();
    }
    if content.len() >= 4 && &content[0..4] == b"RIFF" {
        return "RIFF (little-endian) data".to_string();
    }

    // Check for shebang
    if content.starts_with(b"#!")
        && let Ok(s) = std::str::from_utf8(content.get(0..64.min(content.len())).unwrap_or(b""))
        && let Some(line) = s.lines().next()
    {
        if line.contains("bash") || line.contains("/sh") {
            return "Bourne-Again shell script".to_string();
        }
        if line.contains("python") {
            return "Python script".to_string();
        }
        if line.contains("perl") {
            return "Perl script".to_string();
        }
        if line.contains("ruby") {
            return "Ruby script".to_string();
        }
        if line.contains("node") {
            return "Node.js script".to_string();
        }
        return "script text executable".to_string();
    }

    // Check if content is valid UTF-8 text
    if std::str::from_utf8(content).is_ok() {
        // Check for common text formats
        let sample = std::str::from_utf8(&content[0..512.min(content.len())]).unwrap_or("");

        if sample.trim_start().starts_with('{') || sample.trim_start().starts_with('[') {
            return "JSON text".to_string();
        }
        if sample.contains("<?xml") || sample.starts_with('<') {
            return "XML text".to_string();
        }
        if sample.starts_with("<!DOCTYPE html") || sample.starts_with("<html") {
            return "HTML document".to_string();
        }

        return "ASCII text".to_string();
    }

    // Binary data
    "data".to_string()
}

/// The stat builtin - display file status.
///
/// Usage: stat [-c FORMAT] FILE...
///
/// Options:
/// Format sequences (default `-c FORMAT` token expansion):
///   %n   File name
///   %s   Size in bytes
///   %a   Octal permissions
///   %A   Human-readable permissions
///   %F   File type
///   %x %y %z   Time of the last access, modification and change, in `TZ`
///   %w   Time of creation, in `TZ`
///   %X %Y %Z %W   The same times in seconds since the epoch
///
/// The VFS keeps no access and change times: those show the modification time,
/// as in `find -printf` and `stat -t`.
///
/// Argument surface is generated from uutils/coreutils' `uu_app()` via
/// the `bashkit-coreutils-port` codegen tool — see
/// `generated/stat_args.rs`. Behaviour is implemented locally against
/// the bashkit VFS. Host-only fields (`%u`/`%U`/`%g`/`%G`) read from
/// bashkit's username/hostname env per the existing convention;
/// unsupported tokens are echoed verbatim.
pub struct Stat;

// Cached `stat` arg surface: pre-built once, cloned per invocation.
// See `builtins::clap_cache` for why it is built, not just constructed.
cached_command!(stat_cmd, super::generated::stat_args::stat_command());

#[async_trait]
impl Builtin for Stat {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        use std::ffi::OsString;

        let argv: Vec<OsString> = std::iter::once(OsString::from("stat"))
            .chain(ctx.args.iter().map(OsString::from))
            .collect();

        let matches = match stat_cmd().try_get_matches_from(argv) {
            Ok(m) => m,
            Err(e) => {
                // uutils marks FILES `required(true)`; GNU says `missing
                // operand` with status 1, which the shared helper gives.
                return Ok(super::coreutils_usage_error("stat", e, 1));
            }
        };

        // -f/--file-system is not supported in bashkit's VFS (no
        // per-mount block stats). Surface the divergence rather than
        // pretending to honour it.
        if matches.get_flag("file-system") {
            return Ok(ExecResult::err(
                "stat: --file-system not supported in bashkit's VFS\n".to_string(),
                1,
            ));
        }
        let dereference = matches.get_flag("dereference");
        let terse = matches.get_flag("terse");

        let format = matches
            .get_one::<String>("format")
            .or_else(|| matches.get_one::<String>("printf"))
            .cloned();

        let files: Vec<String> = matches
            .get_many::<OsString>("files")
            .map(|vs| vs.map(|v| v.to_string_lossy().into_owned()).collect())
            .unwrap_or_default();

        if files.is_empty() {
            return Ok(ExecResult::err("stat: missing operand\n".to_string(), 1));
        }

        let tz = ctx.env.get("TZ");
        let mut output = String::new();
        let mut errors = super::OperandErrors::default();

        for file in &files {
            let path = resolve_path(ctx.cwd, file);

            // GNU stat describes a link itself unless -L.
            let metadata = if dereference {
                ctx.fs.stat(&path).await
            } else {
                ctx.fs.lstat(&path).await
            };
            let Ok(metadata) = metadata else {
                // Reported; the other operands are still described (#3158).
                errors.note(format!(
                    "stat: cannot stat '{file}': No such file or directory"
                ));
                continue;
            };

            if let Some(fmt) = &format {
                // %N shows a symlink's target; fetch it only when asked.
                let target = if fmt.contains("%N") && metadata.file_type == FileType::Symlink {
                    ctx.fs
                        .read_link(&path)
                        .await
                        .ok()
                        .map(|p| p.to_string_lossy().into_owned())
                } else {
                    None
                };
                output.push_str(&format_stat(file, &metadata, fmt, target.as_deref(), tz));
                // --printf adds no newline of its own.
                if matches.contains_id("format") {
                    output.push('\n');
                }
            } else if terse {
                output.push_str(&terse_stat_format(file, &metadata));
            } else {
                output.push_str(&default_stat_format(file, &metadata, tz));
            }
        }

        Ok(errors.finish(ExecResult::ok(output)))
    }
}

/// Format stat output using format string
fn format_stat(
    name: &str,
    metadata: &crate::fs::Metadata,
    format: &str,
    link_target: Option<&str>,
    tz: Option<&String>,
) -> String {
    let mut result = String::new();
    let mut chars = format.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '%' {
            if let Some(&next) = chars.peek() {
                chars.next();
                match next {
                    'n' => result.push_str(name),
                    // GNU default quoting for %N is shell-escape-always.
                    'N' => {
                        result.push_str(&quote_name(name, QuotingStyle::ShellEscapeAlways));
                        if let Some(target) = link_target {
                            result.push_str(" -> ");
                            result.push_str(&quote_name(target, QuotingStyle::ShellEscapeAlways));
                        }
                    }
                    's' => result.push_str(&metadata.size.to_string()),
                    'a' => result.push_str(&format!("{:o}", metadata.mode & 0o7777)),
                    'A' => result.push_str(&format_permissions(metadata)),
                    'F' => result.push_str(&format_file_type(metadata.file_type)),
                    'x' | 'y' | 'z' => result.push_str(&stat_time(metadata.modified, tz)),
                    'X' | 'Y' | 'Z' => {
                        result.push_str(&epoch_seconds(metadata.modified).to_string());
                    }
                    'w' => result.push_str(&stat_time(metadata.created, tz)),
                    'W' => result.push_str(&epoch_seconds(metadata.created).to_string()),
                    '%' => result.push('%'),
                    _ => {
                        result.push('%');
                        result.push(next);
                    }
                }
            } else {
                result.push('%');
            }
        } else if ch == '\\' {
            if let Some(&next) = chars.peek() {
                chars.next();
                match next {
                    'n' => result.push('\n'),
                    't' => result.push('\t'),
                    '\\' => result.push('\\'),
                    _ => {
                        result.push('\\');
                        result.push(next);
                    }
                }
            } else {
                result.push('\\');
            }
        } else {
            result.push(ch);
        }
    }

    result
}

/// `2024-01-15 10:40:00.000000000 +0000`
fn stat_time(time: SystemTime, tz: Option<&String>) -> String {
    let at = crate::time_compat::to_chrono_utc(time);
    let nanos = at.timestamp_subsec_nanos();
    super::Date::file_time(tz, at, &format!("%Y-%m-%d %H:%M:%S.{nanos:09} %z"))
}

/// Negative before 1970.
fn epoch_seconds(time: SystemTime) -> i64 {
    crate::time_compat::to_chrono_utc(time).timestamp()
}

/// Format file type for stat
fn format_file_type(file_type: FileType) -> String {
    match file_type {
        FileType::File => "regular file".to_string(),
        FileType::Directory => "directory".to_string(),
        FileType::Symlink => "symbolic link".to_string(),
        FileType::Fifo => "fifo (named pipe)".to_string(),
    }
}

/// Format permissions like ls -l
fn format_permissions(metadata: &crate::fs::Metadata) -> String {
    let file_type = match metadata.file_type {
        FileType::Directory => 'd',
        FileType::Symlink => 'l',
        FileType::Fifo => 'p',
        FileType::File => '-',
    };

    format!(
        "{file_type}{}",
        super::chmod::permission_text(metadata.mode)
    )
}

// GNU stat -t field order. The VFS has no device or inode numbers,
// atime or ctime. Use the same modification time fallback as find.
fn terse_stat_format(name: &str, m: &crate::fs::Metadata) -> String {
    let kind = match m.file_type {
        FileType::File => 0o100000,
        FileType::Directory => 0o040000,
        FileType::Symlink => 0o120000,
        FileType::Fifo => 0o010000,
    };
    let modified = epoch_seconds(m.modified);
    format!(
        "{name} {} {} {:x} {} {} 0 0 1 0 0 {modified} {modified} {modified} {} 4096\n",
        m.size,
        m.size.div_ceil(512),
        kind | (m.mode & 0o7777),
        m.uid,
        m.gid,
        epoch_seconds(m.created)
    )
}

/// Default stat format
fn default_stat_format(name: &str, metadata: &crate::fs::Metadata, tz: Option<&String>) -> String {
    let access_str = format!(
        "{:04o}/{}",
        metadata.mode & 0o7777,
        format_permissions(metadata)
    );

    format!(
        "  File: {}\n  Size: {}\t\tBlocks: {}\t{}\nAccess: ({})\nModify: {}\n",
        name,
        metadata.size,
        metadata.size.div_ceil(512),
        format_file_type(metadata.file_type),
        access_str,
        stat_time(metadata.modified, tz),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::{FileSystem, InMemoryFs};

    async fn create_test_ctx() -> (Arc<InMemoryFs>, PathBuf, HashMap<String, String>) {
        let fs = Arc::new(InMemoryFs::new());
        let cwd = PathBuf::from("/home/user");
        let variables = HashMap::new();

        fs.mkdir(&cwd, true).await.unwrap();

        (fs, cwd, variables)
    }

    // ==================== less tests ====================

    #[tokio::test]
    async fn test_less_file() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("test.txt"), b"Hello, world!")
            .await
            .unwrap();

        let args = vec!["test.txt".to_string()];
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

        let result = Less.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "Hello, world!");
    }

    #[tokio::test]
    async fn test_less_stdin() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args: Vec<String> = vec![];
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs.clone(),
            stdin: Some(crate::builtins::test_stream("stdin content")),
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        let result = Less.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "stdin content");
    }

    #[tokio::test]
    async fn test_less_multiple_files() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("file1.txt"), b"content1")
            .await
            .unwrap();
        fs.write_file(&cwd.join("file2.txt"), b"content2")
            .await
            .unwrap();

        let args = vec!["file1.txt".to_string(), "file2.txt".to_string()];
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

        let result = Less.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("==> file1.txt <=="));
        assert!(result.stdout.contains("content1"));
        assert!(result.stdout.contains("==> file2.txt <=="));
        assert!(result.stdout.contains("content2"));
    }

    #[tokio::test]
    async fn test_less_nonexistent() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec!["nonexistent".to_string()];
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

        let result = Less.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("No such file or directory"));
    }

    #[tokio::test]
    async fn test_less_directory() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.mkdir(&cwd.join("testdir"), false).await.unwrap();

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

        let result = Less.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("Is a directory"));
    }

    // ==================== file tests ====================

    #[tokio::test]
    async fn test_file_regular() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("test.txt"), b"Hello, world!")
            .await
            .unwrap();

        let args = vec!["test.txt".to_string()];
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

        let result = File.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("test.txt:"));
        assert!(result.stdout.contains("ASCII text"));
    }

    #[tokio::test]
    async fn test_file_directory() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.mkdir(&cwd.join("testdir"), false).await.unwrap();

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

        let result = File.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("directory"));
    }

    #[tokio::test]
    async fn test_file_empty() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("empty.txt"), b"").await.unwrap();

        let args = vec!["empty.txt".to_string()];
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

        let result = File.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("empty"));
    }

    #[tokio::test]
    async fn test_file_json() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("data.json"), b"{\"key\": \"value\"}")
            .await
            .unwrap();

        let args = vec!["data.json".to_string()];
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

        let result = File.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("JSON"));
    }

    #[tokio::test]
    async fn test_file_script() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("script.sh"), b"#!/bin/bash\necho hello")
            .await
            .unwrap();

        let args = vec!["script.sh".to_string()];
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

        let result = File.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("shell script") || result.stdout.contains("Bourne"));
    }

    #[tokio::test]
    async fn test_file_nonexistent() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec!["nonexistent".to_string()];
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

        let result = File.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0); // file command continues with other files
        assert!(result.stdout.contains("No such file or directory"));
    }

    #[tokio::test]
    async fn test_file_missing_operand() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args: Vec<String> = vec![];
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

        let result = File.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("missing file operand"));
    }

    // ==================== stat tests ====================

    #[tokio::test]
    async fn test_stat_basic() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("test.txt"), b"content")
            .await
            .unwrap();

        let args = vec!["test.txt".to_string()];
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

        let result = Stat.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("test.txt"));
        assert!(result.stdout.contains("Size:"));
    }

    #[tokio::test]
    async fn test_stat_format_name() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("test.txt"), b"content")
            .await
            .unwrap();

        let args = vec!["-c".to_string(), "%n".to_string(), "test.txt".to_string()];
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

        let result = Stat.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "test.txt");
    }

    #[tokio::test]
    async fn test_stat_format_size() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("test.txt"), b"content")
            .await
            .unwrap();

        let args = vec!["-c".to_string(), "%s".to_string(), "test.txt".to_string()];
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

        let result = Stat.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "7"); // "content" is 7 bytes
    }

    #[tokio::test]
    async fn test_stat_format_permissions() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.write_file(&cwd.join("test.txt"), b"content")
            .await
            .unwrap();
        fs.chmod(&cwd.join("test.txt"), 0o755).await.unwrap();

        let args = vec!["-c".to_string(), "%a".to_string(), "test.txt".to_string()];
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

        let result = Stat.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "755");
    }

    #[tokio::test]
    async fn test_stat_format_type() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        fs.mkdir(&cwd.join("testdir"), false).await.unwrap();

        let args = vec!["-c".to_string(), "%F".to_string(), "testdir".to_string()];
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

        let result = Stat.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("directory"));
    }

    #[tokio::test]
    async fn test_stat_nonexistent() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec!["nonexistent".to_string()];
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

        let result = Stat.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("No such file or directory"));
    }

    #[tokio::test]
    async fn test_stat_missing_operand() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args: Vec<String> = vec![];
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

        let result = Stat.execute(ctx).await.unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("missing operand"));
    }

    #[tokio::test]
    async fn test_stat_missing_format_arg() {
        let (fs, mut cwd, mut variables) = create_test_ctx().await;
        let env = HashMap::new();

        let args = vec!["-c".to_string()];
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

        let result = Stat.execute(ctx).await.unwrap();
        // `-c` without a value is a usage error: GNU status 1.
        assert_eq!(result.exit_code, 1);
        assert!(
            result.stderr.contains("a value is required")
                || result.stderr.contains("missing argument"),
            "expected clap or GNU diagnostic in stderr, got: {}", // debug-ok: assert-failure context
            result.stderr
        );
    }

    // ==================== content type tests ====================

    #[test]
    fn test_determine_file_content_type_empty() {
        assert_eq!(determine_file_content_type(b""), "empty");
    }

    #[test]
    fn test_determine_file_content_type_json() {
        assert!(determine_file_content_type(b"{\"key\": \"value\"}").contains("JSON"));
        assert!(determine_file_content_type(b"[1, 2, 3]").contains("JSON"));
    }

    #[test]
    fn test_determine_file_content_type_text() {
        assert!(determine_file_content_type(b"Hello, world!").contains("ASCII"));
    }

    #[test]
    fn test_determine_file_content_type_gzip() {
        assert!(determine_file_content_type(b"\x1f\x8b\x08\x00").contains("gzip"));
    }

    #[test]
    fn test_determine_file_content_type_png() {
        assert!(determine_file_content_type(b"\x89PNG\r\n\x1a\n").contains("PNG"));
    }
}
