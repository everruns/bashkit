//! What a command reads from its stdin, told from its name and arguments.
//!
//! Important decisions:
//! - Builtins get their stdin collected before they run, so the shell must
//!   know beforehand whether a command reads it. Waiting for input a command
//!   never reads hangs a coproc (`coproc { sed p file; echo done; }`, #3243)
//!   and drains a pipe that belongs to the next reader.
//! - One table answers all three questions: how much to wait for, how much of
//!   a shared stdin the command used up, and whether a closed fd 0 is an
//!   error. Separate lists per question drifted apart.
//! - `None` means "not known": wait for everything, use up nothing. A wrong
//!   `Nothing` loses input in silence and a wrong `All` only waits, so every
//!   doubt (an unknown option, a program in a file) ends in `None` or `All`.
//! - The sweep `file_operands_do_not_wait_for_stdin` fails for a bundled
//!   command that is not covered here.

use crate::builtins;

/// How much of a streaming stdin a command needs before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StdinDemand {
    /// Never reads stdin.
    Nothing,
    /// One line.
    Line,
    /// One record of `read`: up to its delimiter or character count.
    Record(builtins::RecordSpec),
    /// First N lines, then stops reading (`head -n N`).
    Lines(usize),
    /// First N bytes, then stops reading (`head -c N`).
    Bytes(usize),
    /// Everything up to end of input.
    All,
}

/// How a filter with file operands takes its options: which short letters
/// and long names have a value, so that the value is not taken for a file.
struct FileOptions {
    /// Short options with a value, attached or in the next word.
    short: &'static str,
    /// Short options with an optional value, attached only (`sed -i.bak`).
    optional: &'static str,
    /// Long options with a value, after `=` or in the next word.
    long: &'static [&'static str],
}

const fn options(
    short: &'static str,
    optional: &'static str,
    long: &'static [&'static str],
) -> FileOptions {
    FileOptions {
        short,
        optional,
        long,
    }
}

/// Filters that read stdin when no file operand is given, or for `-`.
fn file_options(name: &str) -> Option<FileOptions> {
    Some(match name {
        "cat" | "rev" | "wc" | "tsort" | "sum" | "less" | "more" | "file" | "gunzip" | "bzcat"
        | "bunzip2" => options("", "", &["files0-from"]),
        "md5sum" | "sha1sum" | "sha224sum" | "sha256sum" | "sha384sum" | "sha512sum" => {
            options("", "", &[])
        }
        "cksum" | "shasum" => options("al", "", &["algorithm", "length"]),
        "b2sum" => options("l", "", &["length"]),
        "tac" => options("s", "", &["separator"]),
        "head" | "tail" => options("ncs", "", &["lines", "bytes", "pid", "sleep-interval"]),
        "sort" => options(
            "kotST",
            "",
            &[
                "key",
                "output",
                "field-separator",
                "buffer-size",
                "temporary-directory",
                "batch-size",
                "compress-program",
                "parallel",
                "random-source",
                "files0-from",
            ],
        ),
        "cut" => options(
            "bcdf",
            "",
            &[
                "bytes",
                "characters",
                "delimiter",
                "fields",
                "output-delimiter",
            ],
        ),
        "nl" => options(
            "bdfhilnsvw",
            "",
            &[
                "body-numbering",
                "section-delimiter",
                "footer-numbering",
                "header-numbering",
                "line-increment",
                "join-blank-lines",
                "number-format",
                "number-separator",
                "starting-line-number",
                "number-width",
            ],
        ),
        "fold" => options("w", "", &["width"]),
        "expand" | "unexpand" => options("t", "", &["tabs"]),
        "fmt" => options("wpg", "", &["width", "prefix", "goal"]),
        "column" => options("so", "", &["separator", "output-separator"]),
        "base32" | "base64" | "basenc" => options("w", "", &["wrap"]),
        "uniq" => options("fsw", "", &["skip-fields", "skip-chars", "check-chars"]),
        "paste" => options("d", "", &["delimiters"]),
        "comm" => options("", "", &["output-delimiter"]),
        "join" => options("aejotv12", "", &[]),
        "cmp" => options("in", "", &["ignore-initial", "bytes"]),
        "diff" => options(
            "CDFILSUWXx",
            "",
            &[
                "label",
                "width",
                "tabsize",
                "ifdef",
                "exclude",
                "exclude-from",
                "ignore-matching-lines",
                "show-function-line",
                "starting-file",
                "horizon-lines",
                "from-file",
                "to-file",
            ],
        ),
        "shuf" => options(
            "nio",
            "",
            &["head-count", "input-range", "output", "random-source"],
        ),
        "split" => options(
            "abClnt",
            "",
            &[
                "suffix-length",
                "additional-suffix",
                "bytes",
                "line-bytes",
                "filter",
                "lines",
                "number",
                "separator",
            ],
        ),
        "pr" => options(
            "DhlNoWw",
            "einsS",
            &[
                "date-format",
                "header",
                "length",
                "first-line-number",
                "indent",
                "width",
                "page-width",
            ],
        ),
        "strings" => options("net", "", &["bytes", "encoding", "radix"]),
        "od" => options(
            "AjNtS",
            "w",
            &[
                "address-radix",
                "skip-bytes",
                "read-bytes",
                "format",
                "strings",
                "endian",
            ],
        ),
        // The operands are the data; without them it comes from stdin.
        "factor" => options("", "", &[]),
        "numfmt" => options(
            "d",
            "",
            &[
                "delimiter",
                "field",
                "format",
                "from",
                "from-unit",
                "invalid",
                "padding",
                "round",
                "suffix",
                "to",
                "to-unit",
            ],
        ),
        "iconv" => options("fto", "", &["from-code", "to-code", "output"]),
        "gzip" => options("S", "", &["suffix"]),
        "bzip2" => options("", "", &[]),
        "sed" => options("efl", "iE", &["expression", "file", "line-length"]),
        _ => return None,
    })
}

/// Options and operands of a GNU command line, options anywhere.
struct Parsed<'a> {
    /// Short options as `x`, long ones by their full name, with their value.
    options: Vec<(&'a str, Option<&'a str>)>,
    operands: Vec<&'a str>,
}

impl<'a> Parsed<'a> {
    fn new(args: &'a [String], takes: &FileOptions) -> Self {
        let mut parsed = Self {
            options: Vec::new(),
            operands: Vec::new(),
        };
        let mut it = args.iter().map(String::as_str);
        while let Some(arg) = it.next() {
            if arg == "--" {
                parsed.operands.extend(it);
                break;
            }
            if let Some(long) = arg.strip_prefix("--") {
                let (name, attached) = match long.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (long, None),
                };
                // GNU takes any prefix of a long name (`--expr p`).
                let full = takes
                    .long
                    .iter()
                    .find(|l| **l == name)
                    .or_else(|| takes.long.iter().find(|l| l.starts_with(name)));
                match full {
                    Some(full) => parsed.options.push((full, attached.or_else(|| it.next()))),
                    None => parsed.options.push((name, attached)),
                }
            } else if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
                for (at, letter) in cluster.char_indices() {
                    let end = at + letter.len_utf8();
                    let value = Some(&cluster[end..]).filter(|v| !v.is_empty());
                    if takes.short.contains(letter) {
                        let value = value.or_else(|| it.next());
                        parsed.options.push((&cluster[at..end], value));
                        break;
                    }
                    // `-E` alone is a flag; only `-i.bak` has a value.
                    if letter != 'E' && takes.optional.contains(letter) {
                        parsed.options.push((&cluster[at..end], value));
                        break;
                    }
                    parsed.options.push((&cluster[at..end], None));
                }
            } else {
                parsed.operands.push(arg);
            }
        }
        parsed
    }

    fn has(&self, names: &[&str]) -> bool {
        self.options.iter().any(|(name, _)| names.contains(name))
    }

    /// An option that names an input file has the value `-`.
    fn reads_from_dash(&self, names: &[&str]) -> bool {
        self.options
            .iter()
            .any(|(name, value)| names.contains(name) && *value == Some("-"))
    }
}

/// `All` if `reads`, else `Nothing`.
fn all_if(reads: bool) -> StdinDemand {
    if reads {
        StdinDemand::All
    } else {
        StdinDemand::Nothing
    }
}

fn names_stdin(operand: &str) -> bool {
    operand == "-" || is_stdin_path(operand)
}

/// Whether an argument has stdin's own path in it (`cat /dev/stdin`).
pub(super) fn is_stdin_path(arg: &str) -> bool {
    ["/dev/stdin", "/dev/fd/0", "/proc/self/fd/0"]
        .iter()
        .any(|path| arg.contains(path))
}

/// The filters of `file_options`.
fn filter_demand(name: &str, args: &[String]) -> Option<StdinDemand> {
    let parsed = Parsed::new(args, &file_options(name)?);
    if parsed.has(&["help", "version"]) {
        return Some(StdinDemand::Nothing);
    }
    if parsed.reads_from_dash(&["files0-from"]) {
        return Some(StdinDemand::All);
    }
    if parsed.has(&["files0-from"]) {
        return Some(StdinDemand::Nothing);
    }
    let operands = &parsed.operands[..];
    let files = match name {
        // The first operand is the script unless an option gave one.
        "sed" => {
            if parsed.reads_from_dash(&["f", "file"]) {
                return Some(StdinDemand::All);
            }
            let has_script = parsed.has(&["e", "f", "expression", "file"]);
            if !has_script && operands.is_empty() {
                return Some(StdinDemand::Nothing);
            }
            &operands[usize::from(!has_script)..]
        }
        // Two inputs, and fewer is a usage error; `cmp f` compares with stdin.
        "comm" | "join" | "diff" => return Some(all_if(operands.contains(&"-"))),
        "cmp" => return Some(all_if(operands.len() < 2 || operands.contains(&"-"))),
        "shuf" if parsed.has(&["e", "echo", "i", "input-range"]) => {
            return Some(StdinDemand::Nothing);
        }
        "iconv" if parsed.has(&["l", "list"]) => return Some(StdinDemand::Nothing),
        // `pr +2:3` is a page range.
        "pr" => {
            let files = operands.iter().filter(|o| !o.starts_with('+'));
            return Some(all_if(
                files.clone().count() == 0 || operands.contains(&"-"),
            ));
        }
        _ => operands,
    };
    Some(all_if(files.is_empty() || files.contains(&"-")))
}

/// Whether stdin is the only input of `name args`, so that a filter which
/// can follow it does. With file operands it takes its input whole.
pub(super) fn follows_stdin(name: &str, args: &[String]) -> bool {
    // Files first, then stdin.
    if name == "bc" {
        return true;
    }
    if name == "dd" {
        return builtins::dd_follows_stdin(args);
    }
    let Some(options) = file_options(name) else {
        return false;
    };
    let parsed = Parsed::new(args, &options);
    match name {
        // `wc -` names its input, so only without an operand.
        "wc" => parsed.operands.is_empty() && !parsed.has(&["files0-from"]),
        // The list of `-c` is read whole.
        "md5sum" | "sha1sum" | "sha224sum" | "sha256sum" | "sha384sum" | "sha512sum" | "b2sum" => {
            !parsed.has(&["c", "check"]) && matches!(parsed.operands[..], [] | ["-"])
        }
        // `-N` leaves the rest to the next reader, `-S` looks back.
        "od" if parsed.has(&["N", "read-bytes", "S", "strings"]) => false,
        // Two sorted inputs, read in turns.
        "comm" | "join" => {
            parsed.operands.len() == 2 && parsed.operands.iter().filter(|o| **o == "-").count() == 1
        }
        "pr" => {
            let files = || parsed.operands.iter().filter(|o| !o.starts_with('+'));
            let merges = parsed.has(&["m", "merge"]);
            files().filter(|o| **o == "-").count() == usize::from(files().count() > 0)
                && (merges || files().count() < 2)
        }
        // Merges files with stdin line by line; `-s` needs all of each.
        "paste" => {
            !parsed.has(&["s", "serial"])
                && (parsed.operands.is_empty() || parsed.operands.contains(&"-"))
        }
        _ => matches!(parsed.operands[..], [] | ["-"]),
    }
}

/// What `name args` reads from stdin; `None` when that cannot be told.
///
/// `bundled` is false for a command the host registered, which may take
/// other arguments than the one it is named after.
pub(super) fn known_demand(name: &str, args: &[String], bundled: bool) -> Option<StdinDemand> {
    let demand = match name {
        // Never read stdin: they must not drain a live pipe (`yes | { trap
        // ... EXIT; head -1; }`) or wait for a coproc's input to close.
        // Not here: anything with an interactive or `-` mode (`rm -i`,
        // `date -f -`), wrappers and shell-code runners (`env`, `eval`).
        "echo" | "printf" | "true" | "false" | ":" | "exit" | "return" | "break" | "continue"
        | "sleep" | "test" | "[" | "cd" | "export" | "local" | "declare" | "set" | "unset"
        | "shift" | "" | "alias" | "unalias" | "trap" | "type" | "hash" | "pwd" | "umask"
        | "shopt" | "readonly" | "typeset" | "let" | "jobs" | "wait" | "kill" | "getopts"
        | "dirs" | "pushd" | "popd" | "enable" | "caller" | "disown" | "times" | "ulimit"
        | "compgen" | "complete" | "compopt" | "help" | "mkdir" | "rmdir" | "touch" | "chmod"
        | "ls" | "basename" | "dirname" | "realpath" | "readlink" | "seq" | "yes" | "whoami"
        | "hostname" | "uname" | "id" | "nproc" | "mktemp" | "printenv" => StdinDemand::Nothing,
        "read" => match builtins::record_spec(args) {
            // Only looks whether there is input.
            (_, Some(0.0)) => StdinDemand::Nothing,
            (spec, _) => StdinDemand::Record(spec),
        },
        // `cat /dev/stdin`, `sed 'r /dev/stdin' f`: a file name anywhere in
        // the arguments may be stdin itself.
        _ if args.iter().any(|a| is_stdin_path(a)) => StdinDemand::All,
        "tr" | "tee" | "envsubst" => StdinDemand::All,
        "head" => head_demand(args),
        "mapfile" | "readarray" => {
            builtins::mapfile_record_count(args).map_or(StdinDemand::All, StdinDemand::Lines)
        }
        "od" => dump_demand(
            args,
            &["-N", "--read-bytes"],
            &["-j", "--skip-bytes"],
            &["-A", "-t", "-S", "--address-radix", "--format"],
        ),
        "xxd" => dump_demand(
            args,
            &["-l", "-len"],
            &["-s", "-seek"],
            &["-c", "-g", "-o", "-n", "-cols", "-groupsize"],
        ),
        "hexdump" => dump_demand(args, &["-n"], &["-s"], &["-e", "-f"]),
        "grep" | "egrep" | "fgrep" => all_if(grep_reads_stdin(args)),
        "cat" | "tac" | "rev" | "wc" | "md5sum" | "sha1sum" | "sha256sum" | "sha512sum"
        | "cksum" | "tail" | "sort" => return filter_demand(name, args),
        // Registered by the host's builder calls, but bashkit's own.
        #[cfg(feature = "sqlite")]
        "sqlite" | "sqlite3" => all_if(builtins::sqlite_reads_stdin(args)),
        _ if !bundled => return None,

        // Commands that never read stdin in bashkit.
        "arch" | "assert" | "bg" | "bind" | "chgrp" | "chown" | "clear" | "df" | "dotenv"
        | "du" | "expr" | "fc" | "fg" | "free" | "getconf" | "git" | "groups" | "history"
        | "hostid" | "install" | "link" | "locale" | "log" | "logname" | "man" | "mkfifo"
        | "pgrep" | "pkill" | "ps" | "stat" | "suspend" | "sync" | "tree" | "truncate" | "tty"
        | "unlink" | "unzip" | "uptime" | "users" | "uuidgen" | "verify" | "wget" | "which"
        | "who" | "zip" => StdinDemand::Nothing,
        // They ask for confirmation on stdin.
        "cp" | "ln" | "mv" | "rm" => {
            if asks_questions(args) {
                return None;
            }
            StdinDemand::Nothing
        }
        "date" => {
            let parsed = Parsed::new(args, &options("dfrsI", "", &["date", "file", "reference"]));
            all_if(parsed.reads_from_dash(&["f", "file"]))
        }
        // Its files come first, then stdin.
        "bc" => StdinDemand::All,
        // `mcpfs invoke TOOL -`: the arguments of the call come from stdin. A
        // `-` before that is a value (`--fields --body -`).
        "mcpfs" => all_if(
            matches!(
                args.last().map(String::as_str),
                Some("-" | "--stdin-or-empty")
            ) && !args.iter().any(|a| a == "--fields"),
        ),
        "dd" => match builtins::dd_stdin_bytes(args) {
            Some(builtins::StdinBytes::First(n)) => StdinDemand::Bytes(n),
            Some(builtins::StdinBytes::All) => StdinDemand::All,
            None => StdinDemand::Nothing,
        },
        "awk" | "gawk" | "mawk" | "nawk" => all_if(builtins::awk_reads_stdin(args)),
        #[cfg(feature = "jq")]
        "jq" => all_if(builtins::jq_reads_stdin(args)),
        #[cfg(feature = "jq")]
        "yq" => all_if(builtins::yq_reads_stdin(args)),
        "rg" => all_if(builtins::rg_reads_stdin(args)),
        "xargs" => all_if(builtins::xargs_reads_stdin(args)),
        "patch" => all_if(builtins::patch_reads_stdin(args)),
        // `-` stands for stdin (`tar cf -` writes it, which only waits).
        "tar" => {
            let dash = args.iter().any(|a| {
                a == "-" || a.ends_with("=-") || (a.starts_with('-') && a.ends_with("f-"))
            });
            all_if(dash)
        }
        "make" => all_if(
            args.iter()
                .any(|a| a == "-" || a == "-f-" || a.ends_with("=-")),
        ),
        // `-d @-`, `-F x=@-`, `-T -`, `-K -`.
        "curl" => all_if(args.iter().any(|a| {
            a.ends_with('-')
                && (a.len() <= 3 || a.ends_with("@-") || a.ends_with("=-") || a.ends_with("<-"))
        })),
        "glob" => {
            let operands = args.iter().filter(|a| !a.starts_with('-')).count();
            all_if(operands < 2 && !args.iter().any(|a| a == "--files"))
        }
        "json" => all_if(args.len() < operands_before_file("json", args.first()) + 1),
        "csv" => {
            let parsed = Parsed::new(args, &options("d", "", &[]));
            let sub = parsed.operands.first().map(|s| (*s).to_string());
            all_if(parsed.operands.len() < operands_before_file("csv", sub.as_ref()) + 1)
        }
        "tomlq" => all_if(args.iter().filter(|a| !a.starts_with('-')).count() < 2),
        "semver" => all_if(args.first().is_some_and(|a| a == "sort")),
        "template" => all_if(
            Parsed::new(args, &options("d", "", &[]))
                .operands
                .is_empty(),
        ),
        _ => return filter_demand(name, args),
    };
    Some(demand)
}

/// `rm -i`, `mv --interactive`: the command may read answers from stdin.
fn asks_questions(args: &[String]) -> bool {
    let takes = options("St", "", &["target-directory", "suffix"]);
    let parsed = Parsed::new(args, &takes);
    let long = "interactive";
    let mut names = parsed.options.iter().map(|(name, _)| *name);
    names.any(|n| n == "I" || long.starts_with(n))
}

/// `json get PATH [FILE]`: words of a subcommand, itself included, before
/// its file.
fn operands_before_file(name: &str, subcommand: Option<&String>) -> usize {
    match (name, subcommand.map(String::as_str)) {
        ("json", Some("set")) => 3,
        ("json", Some("get")) | ("csv", Some("select" | "sort")) => 2,
        ("csv", Some("filter")) => 4,
        _ => 1,
    }
}

/// Exit status of a reader whose stdin is closed (`cat <&-`); `None` if it
/// does not read stdin, or reports that itself when it opens it (`sed`).
pub(super) fn closed_input_status(name: &str, args: &[String], bundled: bool) -> Option<i32> {
    let status = match name {
        "grep" | "egrep" | "fgrep" | "sort" => 2,
        "cat" | "tac" | "wc" | "rev" | "head" | "tail" | "od" | "cksum" | "md5sum" | "sha1sum"
        | "sha256sum" | "sha512sum" | "read" | "tr" | "b2sum" | "base32" | "base64" | "bzip2"
        | "cut" | "expand" | "factor" | "fmt" | "fold" | "gunzip" | "gzip" | "nl" | "numfmt"
        | "paste" | "pr" | "sha224sum" | "sha384sum" | "shuf" | "split" | "sum" | "tsort"
        | "unexpand" | "uniq" | "dd" | "basenc" => 1,
        _ => return None,
    };
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "--help" | "--version"))
    {
        return None;
    }
    match known_demand(name, args, bundled) {
        Some(StdinDemand::Nothing | StdinDemand::Bytes(0) | StdinDemand::Lines(0)) => None,
        _ => Some(status),
    }
}

/// `grep PATTERN` without a file, or with `-`. Recursion without a file
/// searches the current directory.
fn grep_reads_stdin(args: &[String]) -> bool {
    let parsed = Parsed::new(
        args,
        &options(
            "efmABCdD",
            "",
            &[
                "regexp",
                "file",
                "max-count",
                "after-context",
                "before-context",
                "context",
                "label",
                "include",
                "exclude",
                "exclude-from",
                "exclude-dir",
                "directories",
                "devices",
                "binary-files",
            ],
        ),
    );
    if parsed.reads_from_dash(&["f", "file"]) {
        return true;
    }
    // The first operand is the pattern unless `-e`/`-f` gave one.
    let has_pattern = parsed.has(&["e", "f", "regexp", "file"]);
    let files = parsed.operands.get(usize::from(!has_pattern)..);
    let files = files.unwrap_or_default();
    if files.is_empty() {
        !parsed.has(&["r", "R", "recursive", "dereference-recursive"])
    } else {
        files.iter().any(|f| names_stdin(f))
    }
}

/// `od -N N -j S`, `xxd -l N -s S`, `hexdump -n N -s S` on stdin read
/// `S + N` bytes. Anything not understood (an operand, a suffix like `1K`,
/// an unknown option with a value) means all of it.
fn dump_demand(args: &[String], count: &[&str], skip: &[&str], valued: &[&str]) -> StdinDemand {
    let (mut n, mut s) = (None, 0usize);
    let mut files = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let a = arg.as_str();
        // `Some(None)`: the value is the next word; `Some(Some(v))`: attached
        // (`-N20`, `--read-bytes=20`).
        let flag_value = |flags: &[&str]| -> Option<Option<&str>> {
            flags.iter().find_map(|f| {
                if a == *f {
                    Some(None)
                } else if f.starts_with("--") {
                    a.strip_prefix(f)
                        .and_then(|v| v.strip_prefix('='))
                        .map(Some)
                } else if f.len() == 2 {
                    a.strip_prefix(f).filter(|v| !v.is_empty()).map(Some)
                } else {
                    None
                }
            })
        };
        let parse = |v: Option<&str>, it: &mut std::slice::Iter<'_, String>| {
            v.or_else(|| it.next().map(String::as_str))
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|v| v.parse::<usize>().ok())
        };
        if let Some(v) = flag_value(count) {
            let Some(v) = parse(v, &mut it) else {
                return StdinDemand::All;
            };
            n = Some(v);
        } else if let Some(v) = flag_value(skip) {
            let Some(v) = parse(v, &mut it) else {
                return StdinDemand::All;
            };
            s = v;
        } else if valued.contains(&a) {
            it.next();
        } else if a == "-" {
            return StdinDemand::All;
        } else if !a.starts_with('-') {
            files = true;
        }
    }
    if files {
        return StdinDemand::Nothing;
    }
    n.and_then(|n| n.checked_add(s))
        .map_or(StdinDemand::All, StdinDemand::Bytes)
}

/// `head [-n N | -c N | -N]`: a counted prefix of stdin, nothing with file
/// operands, and everything for a count not understood (`-n -1`, `1K`).
/// What a tool that can stop early reads from a pipe at once. A reader after
/// it on the same pipe misses the rest of its last block. Sizes measured with
/// the GNU tools. Others read all, a counted number of bytes, or byte by byte.
pub(super) fn pipe_block(name: &str, args: &[String]) -> Option<usize> {
    match name {
        "head" if matches!(head_demand(args), StdinDemand::Lines(_)) => Some(8 * 1024),
        "sed" if !builtins::sed_is_unbuffered(args) => Some(4 * 1024),
        "grep" | "egrep" | "fgrep" => Some(64 * 1024),
        "cp" | "mv" | "rm" if asks_questions(args) => Some(4 * 1024),
        _ => None,
    }
}

/// The same for a file. Most tools put its position back where they stopped;
/// `grep` does so for `-m` only.
pub(super) fn file_block(name: &str, args: &[String]) -> Option<usize> {
    let grep = matches!(name, "grep" | "egrep" | "fgrep");
    let counts = |a: &String| {
        a.starts_with("--m") || a.starts_with('-') && !a.starts_with("--") && a.contains('m')
    };
    (grep && !args.iter().any(counts)).then_some(96 * 1024)
}

/// Whether `name args`, which streams its stdin, may end before the input
/// does and then leaves the rest of a file to the next reader. In doubt, yes.
pub(super) fn may_stop_early(name: &str, args: &[String]) -> bool {
    match name {
        "head" => matches!(head_demand(args), StdinDemand::Lines(_)),
        // `q` and `Q`, or a script that is not here to look at.
        "sed" => args
            .iter()
            .any(|a| a.contains(['q', 'Q']) || a.starts_with("-f") || a.starts_with("--file")),
        "grep" | "egrep" | "fgrep" => args
            .iter()
            .any(|a| a.starts_with("--") || a.starts_with('-') && a.contains(['m', 'q', 'l', 'L'])),
        _ => false,
    }
}

fn head_demand(args: &[String]) -> StdinDemand {
    let mut demand = StdinDemand::Lines(10);
    let (mut files, mut dash, mut options) = (false, false, true);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let (lines, value) = match arg.as_str() {
            "-" => {
                dash = true;
                continue;
            }
            a if !options || !a.starts_with('-') => {
                files = true;
                continue;
            }
            "--" => {
                options = false;
                continue;
            }
            "-n" | "--lines" => (true, it.next().map(String::as_str)),
            "-c" | "--bytes" => (false, it.next().map(String::as_str)),
            "-q" | "-v" | "--quiet" | "--silent" | "--verbose" => continue,
            a if a.starts_with("--lines=") => (true, Some(&a[8..])),
            a if a.starts_with("--bytes=") => (false, Some(&a[8..])),
            a if a.starts_with("-n") => (true, Some(&a[2..])),
            a if a.starts_with("-c") => (false, Some(&a[2..])),
            a => (true, Some(&a[1..])),
        };
        demand = match value.and_then(|v| v.parse::<usize>().ok()) {
            Some(n) if lines => StdinDemand::Lines(n),
            Some(n) => StdinDemand::Bytes(n),
            None => StdinDemand::All,
        };
    }
    if files && !dash {
        StdinDemand::Nothing
    } else {
        demand
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demand(command: &str) -> Option<StdinDemand> {
        let mut words = command.split(' ').map(str::to_string);
        let name = words.next().unwrap();
        known_demand(&name, &words.collect::<Vec<_>>(), true)
    }

    /// Important decision: a new command must be put in the table, or here
    /// with the reason why its demand cannot be told. Left out, it makes a
    /// coproc wait for input that it may never read (#3243).
    #[test]
    fn every_bundled_command_is_classified() {
        const UNKNOWN: &[&str] = &[
            // Run code or a command that may read it.
            "busybox", "parallel", "retry", // A dialogue on stdin.
            "ssh", "sftp", "scp", "vi", "nano", "openssl", "select",
            // Reads a request body from stdin.
            "http", "fetchkit", "markkit",
        ];
        let shell = crate::Bash::new();
        let missing: Vec<String> = shell
            .builtin_names()
            .into_iter()
            .filter(|name| {
                !UNKNOWN.contains(&name.as_str())
                    && !super::super::COMMAND_RUNNERS.contains(&name.as_str())
                    && !matches!(name.as_str(), "bash" | "sh" | "builtin" | "command")
                    && known_demand(name, &["f".into(), "g".into()], true).is_none()
            })
            .collect();
        assert!(missing.is_empty(), "not classified: {}", missing.join(" "));
    }

    #[test]
    fn operands_and_options_decide() {
        // `jq` is not a bundled command in a build without the feature.
        let in_this_build = |line: &str| cfg!(feature = "jq") || !line.starts_with("jq ");
        for reads in [
            "sed p",
            "sed -n -e p",
            "sed p -",
            "mcpfs invoke t -",
            "sed -f - f",
            "sed -i.bak p",
            "awk {print}",
            "awk {print} x=1",
            "awk -f prog",
            "awk BEGIN{getline;print}",
            "awk BEGIN{getline<\"-\"} f",
            "cut -c1",
            "cut -f 1 -",
            "cut -d - -f1",
            "cat /dev/stdin",
            "cat f -",
            "wc --files0-from=-",
            "cmp f",
            "join - f",
            "jq .",
            "jq -n input",
            "jq --arg a b .",
            "rg pat",
            "rg pat -",
            "rg -f - f",
            "xargs rm f",
            "xargs -a - rm",
            "patch f",
            "patch f -",
            "grep x",
            "grep -e x",
            "grep -A 1 x",
            "tar xf -",
            "tar -xzf-",
            "tar -T - -cf x.tar",
            "curl -d @- url",
            "date -f -",
            "head -n -1",
            "numfmt --to si",
            "dd bs=2",
            "make -f -",
        ] {
            if !in_this_build(reads) {
                continue;
            }
            assert_eq!(demand(reads), Some(StdinDemand::All), "{reads}"); // debug-ok: assert-failure message
        }
        for not in [
            "sed p f",
            "sed -f prog f",
            "sed --expr p f",
            "sed -i.bak p f",
            "sed -E p f",
            "awk {print} f",
            "awk BEGIN{print}",
            "awk -F - {print} f",
            "cut -d - -f1 f",
            "cut --delim - -f1 f",
            "join f g",
            "jq . f",
            "jq -n 1",
            "jq --slurpfile a - -n $a",
            "rg pat f",
            "rg --files",
            "xargs -a f rm",
            "xargs --arg-file=f rm",
            "patch f p",
            "patch -i p",
            "grep x f",
            "grep -r x",
            "grep -A 1 x f",
            "tar xf f",
            "curl url",
            "head -n -1 f",
            "head -5 f",
            "numfmt 1",
            "dd if=f",
            "rm f",
            "read -t 0",
        ] {
            if !in_this_build(not) {
                continue;
            }
            assert_eq!(demand(not), Some(StdinDemand::Nothing), "{not}"); // debug-ok: assert-failure message
        }
        assert_eq!(demand("rm -i f"), None);
        assert_eq!(demand("mv --inter f g"), None);
        assert_eq!(demand("mv -tdist f"), Some(StdinDemand::Nothing));
        assert_eq!(
            demand("dd bs=2 count=3 skip=1"),
            Some(StdinDemand::Bytes(8))
        );
        assert_eq!(
            demand("dd bs=9 count=99999999999999999999"),
            Some(StdinDemand::Nothing)
        );
    }

    #[test]
    fn a_host_command_is_not_judged_by_its_name() {
        let args = ["f".to_string()];
        assert_eq!(known_demand("git", &args, false), None);
        assert_eq!(
            known_demand("cat", &args, false),
            Some(StdinDemand::Nothing)
        );
    }
}
