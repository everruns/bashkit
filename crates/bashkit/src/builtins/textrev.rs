//! Text reversal builtins: tac (reverse line order) and rev (reverse characters per line).
//!
//! `tac`'s argument surface is generated from uutils via
//! `bashkit-coreutils-port` — see `generated/tac_args.rs`. `rev` keeps a
//! handwritten parser because uutils does not ship a `rev` (BSD-only). Both
//! work on bytes, so non-UTF-8 input is kept (see `byte_text`).

use super::clap_cache::cached_command;
use async_trait::async_trait;
use std::ffi::OsString;

use super::byte_text::{find, units};
use super::{Builtin, Context, OperandErrors, read_operand};
use crate::error::Result;
use crate::interpreter::ExecResult;

/// Read input from files or stdin, returning the raw bytes. Used by `rev`.
/// A file that cannot be read is reported in `errors` and skipped.
async fn read_input(
    ctx: &Context<'_>,
    errors: &mut OperandErrors,
) -> std::result::Result<Vec<u8>, Box<ExecResult>> {
    let mut files: Vec<&str> = Vec::new();
    for arg in ctx.args {
        if !arg.starts_with('-') {
            files.push(arg);
        } else if arg.len() > 1 && arg != "--" {
            // rev takes no options → reject unknown option-shaped tokens (exits 1).
            return Err(Box::new(super::invalid_option("rev", arg, 1)));
        }
    }

    let mut raw = Vec::new();
    if files.is_empty() {
        if let Some(stdin) = ctx.stdin_bytes() {
            raw.extend_from_slice(stdin);
        }
    } else {
        for file in &files {
            if *file == "-" {
                if let Some(stdin) = ctx.stdin_bytes() {
                    raw.extend_from_slice(stdin);
                }
            } else {
                match read_operand(&*ctx.fs, ctx.cwd, file, "rev").await {
                    Ok(text) => raw.extend_from_slice(text.as_bytes()),
                    // util-linux rev's wording.
                    Err(mut failed) => {
                        let text = failed.stderr.to_string();
                        failed.stderr = text
                            .replacen(
                                &format!("rev: {file}: "),
                                &format!("rev: cannot open {file}: "),
                                1,
                            )
                            .into();
                        errors.add(*failed)
                    }
                }
            }
        }
    }
    Ok(raw)
}

/// The tac builtin — concatenate and print files in reverse (line order).
pub struct Tac;

// Cached `tac` arg surface: pre-built once, cloned per invocation.
// See `builtins::clap_cache` for why it is built, not just constructed.
cached_command!(tac_cmd, super::generated::tac_args::tac_command());

#[async_trait]
impl Builtin for Tac {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let argv: Vec<OsString> = std::iter::once(OsString::from("tac"))
            .chain(ctx.args.iter().map(OsString::from))
            .collect();

        let matches = match tac_cmd().try_get_matches_from(argv) {
            Ok(m) => m,
            Err(e) => return Ok(super::coreutils_usage_error("tac", e, 1)),
        };

        let before = matches.get_flag("before");
        let regex = matches.get_flag("regex");
        // GNU: an empty separator means a NUL byte.
        let separator = match matches.get_one::<OsString>("separator") {
            Some(s) if s.is_empty() => "\0".to_string(),
            Some(s) => s.to_string_lossy().into_owned(),
            None => "\n".to_string(),
        };
        let sep = if regex {
            let translated = super::sed::translate_posix_regex(&separator, false);
            match super::search_common::build_bytes_regex(&translated) {
                Ok(re) => TacSep::Regex(re),
                Err(_) => {
                    return Ok(ExecResult::err(
                        format!("tac: invalid regular expression: '{separator}'\n"),
                        1,
                    ));
                }
            }
        } else {
            TacSep::Literal(separator)
        };

        let mut files: Vec<String> = matches
            .get_many::<OsString>("file")
            .map(|vs| vs.map(|v| v.to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        if files.is_empty() {
            files.push("-".to_string());
        }

        // GNU tac reverses each file on its own, then outputs them in order.
        let mut out: Vec<u8> = Vec::new();
        let mut errors = OperandErrors::default();
        for file in &files {
            match read_tac_file(&ctx, file).await {
                Ok(raw) => reverse_records(&raw, &sep, before, &mut out),
                Err(failed) => errors.add(*failed),
            }
        }
        Ok(errors.finish(ExecResult::ok_bytes(out)))
    }
}

enum TacSep {
    Literal(String),
    Regex(regex::bytes::Regex),
}

impl TacSep {
    /// Byte ranges of every non-empty separator match, left to right.
    fn matches(&self, raw: &[u8]) -> Vec<(usize, usize)> {
        match self {
            TacSep::Literal(s) => {
                let mut found = Vec::new();
                let mut pos = 0;
                while let Some(i) = find(&raw[pos..], s.as_bytes()) {
                    found.push((pos + i, pos + i + s.len()));
                    pos += i + s.len();
                }
                found
            }
            TacSep::Regex(re) => re
                .find_iter(raw)
                .filter(|m| !m.is_empty())
                .map(|m| (m.start(), m.end()))
                .collect(),
        }
    }
}

async fn read_tac_file(
    ctx: &Context<'_>,
    file: &str,
) -> std::result::Result<Vec<u8>, Box<ExecResult>> {
    if file == "-" {
        return Ok(ctx.stdin_bytes().unwrap_or_default().to_vec());
    }
    read_operand(&*ctx.fs, ctx.cwd, file, "tac")
        .await
        .map(|text| text.as_bytes().to_vec())
        .map_err(|mut e| {
            // GNU tac's wording.
            let text = e.stderr.to_string();
            e.stderr = text
                .replacen(
                    &format!("tac: {file}: "),
                    &format!("tac: failed to open '{file}' for reading: "),
                    1,
                )
                .into();
            e
        })
}

/// Split `raw` into records that end with (or, with `before`, start with) a
/// separator, and append them in reverse order. An unterminated last record
/// is kept as-is, so it joins the previous record without a separator.
fn reverse_records(raw: &[u8], sep: &TacSep, before: bool, out: &mut Vec<u8>) {
    let mut cuts = vec![0];
    for (start, end) in sep.matches(raw) {
        cuts.push(if before { start } else { end });
    }
    cuts.push(raw.len());
    cuts.dedup();
    for w in cuts.windows(2).rev() {
        out.extend_from_slice(&raw[w[0]..w[1]]);
    }
}

/// Reverse each line of `text`. A last line without a newline stays without
/// one (util-linux).
fn reverse_lines(text: &[u8], out: &mut Vec<u8>) {
    let body = text.strip_suffix(b"\n").unwrap_or(text);
    for (i, line) in body.split(|&b| b == b'\n').enumerate() {
        if i > 0 {
            out.push(b'\n');
        }
        for unit in units(line).collect::<Vec<_>>().into_iter().rev() {
            out.extend_from_slice(unit);
        }
    }
    out.extend_from_slice(&text[body.len()..]);
}

/// The rev builtin - reverse characters of each line.
pub struct Rev;

#[async_trait]
impl Builtin for Rev {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: rev [FILE]...\nReverse characters of each line.\n\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("rev (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        if ctx.stdin_stream().is_some() {
            let cut = super::cut_records(b'\n');
            let printed = super::filter_live(&ctx, cut, |piece, out| {
                reverse_lines(piece, out);
                true
            });
            return Ok(match printed.await? {
                Some(rest) => ExecResult::ok_bytes(rest),
                None => super::broken_pipe(),
            });
        }
        let mut errors = OperandErrors::default();
        let raw = match read_input(&ctx, &mut errors).await {
            Ok(r) => r,
            Err(e) => return Ok(*e),
        };

        if raw.is_empty() {
            return Ok(errors.finish(ExecResult::ok(String::new())));
        }

        let mut output = Vec::with_capacity(raw.len());
        reverse_lines(&raw, &mut output);

        Ok(errors.finish(ExecResult::ok_bytes(output)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::InMemoryFs;

    async fn run_rev(args: &[&str], stdin: Option<&str>) -> ExecResult {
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
            stdin: crate::builtins::test_stream_opt(stdin),
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Rev.execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_rev_basic() {
        let result = run_rev(&[], Some("hello\n")).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "olleh\n");
    }

    #[tokio::test]
    async fn test_rev_invalid_option() {
        let result = run_rev(&["-Q"], Some("hello\n")).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    fn tac(raw: &str, sep: TacSep, before: bool) -> String {
        let mut out = Vec::new();
        reverse_records(raw.as_bytes(), &sep, before, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn test_tac_records_default_and_unterminated() {
        let nl = || TacSep::Literal("\n".to_string());
        assert_eq!(tac("a\nb\n", nl(), false), "b\na\n");
        assert_eq!(tac("a\nb", nl(), false), "ba\n");
        assert_eq!(tac("", nl(), false), "");
    }

    #[test]
    fn test_tac_records_separator_and_before() {
        let x = || TacSep::Literal("X".to_string());
        assert_eq!(tac("aXbXcX", x(), false), "cXbXaX");
        assert_eq!(tac("XaXb", x(), true), "XbXa");
    }

    #[test]
    fn test_tac_records_regex() {
        let re = regex::bytes::Regex::new("[0-9]").unwrap();
        assert_eq!(tac("a1b22c", TacSep::Regex(re), false), "c2b2a1");
    }
}
