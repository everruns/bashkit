//! What GNU tools print after a usage error, and for a closed standard input.
//!
//! Decision: one table at the dispatch point, not text in ~80 commands. Every
//! command writes its own first line; the hint that follows and the wording
//! for `<&-` depend only on the package the tool comes from. The interpreter
//! calls this for bundled commands only, never for a host's.

/// Tools whose usage errors end with `Try 'NAME --help' for more information.`
/// (coreutils and util-linux).
const PLAIN_HINT: &[&str] = &[
    "b2sum",
    "base32",
    "base64",
    "basename",
    "basenc",
    "chmod",
    "chown",
    "cksum",
    "comm",
    "cp",
    "cut",
    "date",
    "dd",
    "dirname",
    "du",
    "env",
    "expand",
    "expr",
    "factor",
    "fmt",
    "fold",
    "head",
    "id",
    "install",
    "join",
    "link",
    "ln",
    "ls",
    "md5sum",
    "mkdir",
    "mkfifo",
    "mktemp",
    "mv",
    "nl",
    "nproc",
    "numfmt",
    "od",
    "paste",
    "pr",
    "printenv",
    "readlink",
    "realpath",
    "rev",
    "rm",
    "rmdir",
    "seq",
    "sha1sum",
    "sha224sum",
    "sha256sum",
    "sha384sum",
    "sha512sum",
    "shuf",
    "sleep",
    "sort",
    "split",
    "stat",
    "sum",
    "tac",
    "tail",
    "tee",
    "timeout",
    "touch",
    "tr",
    "truncate",
    "tsort",
    "uname",
    "unexpand",
    "uniq",
    "unlink",
    "wc",
    "whoami",
];

/// The hint after a usage error of `name`, if its package prints one.
fn hint(name: &str) -> Option<String> {
    Some(match name {
        "cmp" | "diff" | "patch" => {
            format!("{name}: Try '{name} --help' for more information.\n")
        }
        "gzip" | "gunzip" | "zcat" => "Try `gzip --help' for more information.\n".to_string(),
        "tar" => "Try 'tar --help' or 'tar --usage' for more information.\n".to_string(),
        _ if PLAIN_HINT.contains(&name) => {
            format!("Try '{name} --help' for more information.\n")
        }
        _ => return None,
    })
}

/// Whether `message` (after `NAME: `) is a complaint about the command line
/// that GNU follows with the hint.
fn is_usage_error(name: &str, message: &str) -> bool {
    [
        "invalid option -- '",
        "unrecognized option '",
        "option requires an argument -- '",
        "missing operand",
        "missing file operand",
        "missing destination file operand",
        "extra operand '",
        "Cowardly refusing to create an empty archive",
    ]
    .iter()
    .any(|start| message.starts_with(start))
        || (name == "chmod" && message.starts_with("invalid mode: '"))
        || (message.starts_with("option '--") && message.ends_with("' requires an argument"))
}

/// Text to append to `stderr` of a failed `name`: the `--help` hint, when the
/// output is exactly one usage error that lacks it.
pub(crate) fn missing_hint(name: &str, stderr: &[u8]) -> Option<String> {
    // A usage error is one short line; longer output is never scanned.
    if stderr.len() > 4096 {
        return None;
    }
    let line = std::str::from_utf8(stderr).ok()?.strip_suffix('\n')?;
    if line.contains('\n') {
        return None;
    }
    // `gunzip` reports as `gzip`.
    let (who, message) = line.split_once(": ")?;
    if who != name && !(who == "gzip" && matches!(name, "gunzip" | "zcat")) {
        return None;
    }
    is_usage_error(name, message).then(|| hint(name)).flatten()
}

/// What `name` prints when its standard input is closed (`cat <&-`).
/// Recorded from coreutils 9.4, grep 3.11 and gzip 1.12.
pub(crate) fn closed_stdin_message(name: &str) -> String {
    const EBADF: &str = "Bad file descriptor";
    match name {
        "cat" => format!("cat: -: {EBADF}\ncat: closing standard input: {EBADF}\n"),
        "b2sum" | "cksum" | "md5sum" | "sha1sum" | "sha224sum" | "sha256sum" | "sha384sum"
        | "sha512sum" | "sum" => {
            format!("{name}: -: {EBADF}\n{name}: standard input: {EBADF}\n")
        }
        "cut" | "expand" | "fold" | "nl" | "paste" | "unexpand" => {
            format!("{name}: -: {EBADF}\n{name}: -: {EBADF}\n")
        }
        "base32" | "base64" | "basenc" | "shuf" | "tr" => format!("{name}: read error: {EBADF}\n"),
        "dd" => format!(
            "dd: error reading 'standard input': {EBADF}\n\
             dd: closing input file 'standard input': {EBADF}\n"
        ),
        "factor" | "numfmt" => format!("{name}: error reading input: {EBADF}\n"),
        "fmt" => format!("fmt: read error\nfmt: closing standard input: {EBADF}\n"),
        "grep" | "egrep" | "fgrep" => format!("grep: (standard input): {EBADF}\n"),
        "gzip" | "gunzip" => format!("gzip: standard input: {EBADF}\n"),
        "head" => {
            format!("head: error reading 'standard input': {EBADF}\nhead: -: {EBADF}\n")
        }
        "od" => format!("od: 'standard input': {EBADF}\nod: standard input: {EBADF}\n"),
        "pr" => format!("pr: 'standard input': {EBADF}\n"),
        "sort" => format!("sort: stat failed: -: {EBADF}\n"),
        "tac" => format!("tac: 'standard input': read error: {EBADF}\ntac: -: {EBADF}\n"),
        "tail" => {
            format!("tail: cannot fstat 'standard input': {EBADF}\ntail: -: {EBADF}\n")
        }
        "tsort" => format!("tsort: -: read error: {EBADF}\n"),
        "uniq" => format!("uniq: error reading '-': {EBADF}\n"),
        "wc" => format!("wc: 'standard input': {EBADF}\nwc: -: {EBADF}\n"),
        _ => format!("{name}: -: {EBADF}\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_follows_one_usage_error_only() {
        for (name, stderr, expected) in [
            (
                "wc",
                "wc: invalid option -- 'Q'\n",
                Some("Try 'wc --help' for more information.\n"),
            ),
            (
                "cmp",
                "cmp: missing operand after 'cmp'\n",
                Some("cmp: Try 'cmp --help' for more information.\n"),
            ),
            (
                "gunzip",
                "gzip: unrecognized option '--x'\n",
                Some("Try `gzip --help' for more information.\n"),
            ),
            // Already there, not a usage error, another command's, no hint.
            (
                "wc",
                "wc: invalid option -- 'Q'\nTry 'wc --help' for more information.\n",
                None,
            ),
            ("wc", "wc: nope: No such file or directory\n", None),
            ("wc", "xargs: invalid option -- 'Q'\n", None),
            ("jq", "jq: missing operand\n", None),
            ("wc", "wc: invalid option -- 'Q'", None),
            ("wc", "", None),
        ] {
            assert_eq!(missing_hint(name, stderr.as_bytes()).as_deref(), expected);
        }
        let long = format!("wc: extra operand '{}'\n", "x".repeat(5000));
        assert_eq!(missing_hint("wc", long.as_bytes()), None);
        assert_eq!(missing_hint("wc", b"wc: extra operand '\xff'\n"), None);
    }
}
