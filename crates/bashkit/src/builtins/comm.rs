//! comm builtin command - compare two sorted files line by line
//!
//! Decision: options follow GNU comm (`-123z`, `--output-delimiter`,
//! `--total`, `--zero-terminated`, `--check-order`, `--nocheck-order`). As in
//! GNU, unsorted input is reported once a line has no partner. Lines are compared as bytes, so
//! non-UTF-8 lines only match when they are identical (see `byte_text`).

use std::borrow::Cow;

use async_trait::async_trait;

use super::arg_parser::{OptArg, gnu_getopt};
use super::byte_text::{LineSource, LiveLines};
use super::{Builtin, BuiltinHelper, Context, read_operand};
use crate::error::Result;
use crate::interpreter::ExecResult;

/// The comm builtin - compare two sorted files line by line.
///
/// Usage: comm [-123z] [--output-delimiter=STR] [--total] FILE1 FILE2
///
/// Options:
///   -1   Suppress lines unique to FILE1
///   -2   Suppress lines unique to FILE2
///   -3   Suppress lines that appear in both files
///   -z   Line delimiter is NUL, not newline
pub struct Comm;

impl BuiltinHelper for Comm {
    const NAME: &'static str = "comm";
}

struct CommOptions {
    suppress: [bool; 3],
    delimiter: String,
    total: bool,
    zero_terminated: bool,
    /// `--check-order`, `--nocheck-order`; the last one wins.
    check_order: Option<bool>,
}

/// Which of the two inputs were found out of order.
struct OrderCheck {
    option: Option<bool>,
    /// A line had no partner: only then does it matter by default.
    unpaired: bool,
    reported: [bool; 2],
    stderr: String,
}

impl OrderCheck {
    /// Compare the line now read from input `file` with the one before it, at
    /// the end of the input the last two. False when `--check-order` ends the
    /// run.
    fn advance(&mut self, file: usize, side: &Side<'_>) -> bool {
        let on = self.option.unwrap_or(self.unpaired);
        if !on || self.reported[file] {
            return true;
        }
        let pair = match &side.line {
            Some(line) => (side.before[0].as_ref(), Some(line)),
            None => (side.before[1].as_ref(), side.before[0].as_ref()),
        };
        let (Some(before), Some(line)) = pair else {
            return true;
        };
        if before <= line {
            return true;
        }
        self.reported[file] = true;
        self.stderr
            .push_str(&format!("comm: file {} is not in sorted order\n", file + 1));
        self.option != Some(true)
    }
}

/// One of the two inputs, a line at a time.
struct Side<'a> {
    source: LineSource<'a>,
    line: Option<Cow<'a, [u8]>>,
    /// The line before `line`, and the one before that.
    before: [Option<Cow<'a, [u8]>>; 2],
}

impl<'a> Side<'a> {
    async fn new(mut source: LineSource<'a>) -> Result<Self> {
        Ok(Self {
            line: source.next().await?,
            source,
            before: [None, None],
        })
    }

    async fn next(&mut self) -> Result<()> {
        self.before[1] = self.before[0].take();
        self.before[0] = std::mem::replace(&mut self.line, self.source.next().await?);
        Ok(())
    }
}

#[allow(clippy::result_large_err)]
fn parse_comm_args(args: &[String]) -> std::result::Result<(CommOptions, Vec<String>), ExecResult> {
    let (parsed, files) = gnu_getopt(
        "comm",
        args,
        "123z",
        &[
            ("check-order", OptArg::No, 'c'),
            ("nocheck-order", OptArg::No, 'C'),
            ("output-delimiter", OptArg::Required, 'o'),
            ("total", OptArg::No, 't'),
            ("zero-terminated", OptArg::No, 'z'),
        ],
        true,
        1,
    )?;
    let mut opts = CommOptions {
        suppress: [false; 3],
        delimiter: "\t".to_string(),
        total: false,
        zero_terminated: false,
        check_order: None,
    };
    for o in parsed {
        match o.key {
            '1' => opts.suppress[0] = true,
            '2' => opts.suppress[1] = true,
            '3' => opts.suppress[2] = true,
            'z' => opts.zero_terminated = true,
            't' => opts.total = true,
            'c' => opts.check_order = Some(true),
            'C' => opts.check_order = Some(false),
            'o' => {
                let d = o.value.unwrap_or_default();
                // GNU: an empty delimiter means a NUL byte.
                opts.delimiter = if d.is_empty() { "\0".to_string() } else { d };
            }
            _ => {}
        }
    }
    Ok((opts, files))
}

#[async_trait]
impl Builtin for Comm {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = Self::check_help(
            ctx.args,
            "Usage: comm [OPTION]... FILE1 FILE2\nCompare two sorted files line by line.\n\n  -1\t\tsuppress column 1 (lines unique to FILE1)\n  -2\t\tsuppress column 2 (lines unique to FILE2)\n  -3\t\tsuppress column 3 (lines that appear in both files)\n  --output-delimiter=STR\tseparate columns with STR\n  --check-order\tcheck that the input is sorted, even if all lines pair\n  --nocheck-order\tdo not check that the input is sorted\n  --total\toutput a summary\n  -z, --zero-terminated\tline delimiter is NUL, not newline\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("comm (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let (opts, files) = match parse_comm_args(ctx.args) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };

        match files.len() {
            0 => return Ok(Self::err("missing operand", 1)),
            1 => {
                return Ok(Self::err(
                    format!("missing operand after '{}'", files[0]),
                    1,
                ));
            }
            2 => {}
            _ => return Ok(Self::err(format!("extra operand '{}'", files[2]), 1)),
        }
        let sep = if opts.zero_terminated { b'\0' } else { b'\n' };

        let mut live = LiveLines::new(&ctx, sep)?;
        let out = live.as_ref().and_then(|_| ctx.stdout_stream());
        let mut texts = Vec::with_capacity(2);
        for file in &files {
            let text = if file == "-" && live.is_some() {
                None
            } else if file == "-" {
                Some(ctx.stdin.cloned().unwrap_or_default())
            } else {
                match read_operand(&*ctx.fs, ctx.cwd, file, "comm").await {
                    Ok(text) => Some(text),
                    Err(e) => return Ok(*e),
                }
            };
            texts.push(text);
        }
        let mut sources = texts.iter().map(|text| match text {
            Some(text) => LineSource::whole(text.as_bytes(), sep),
            // The other one is a file (`follows_stdin`).
            None => live.take().map_or(LineSource::whole(b"", sep), |lines| {
                LineSource::Live(Box::new(lines))
            }),
        });
        let (first, second) = (sources.next(), sources.next());
        let (Some(first), Some(second)) = (first, second) else {
            return Ok(Self::err("missing operand", 1));
        };
        let mut sides = [Side::new(first).await?, Side::new(second).await?];

        let d = &opts.delimiter;
        let prefixes = [
            String::new(),
            if opts.suppress[0] {
                String::new()
            } else {
                d.clone()
            },
            d.repeat(usize::from(!opts.suppress[0]) + usize::from(!opts.suppress[1])),
        ];
        let mut counts = [0u64; 3];
        let mut output: Vec<u8> = Vec::new();
        let mut emit = |col: usize, line: &[u8], output: &mut Vec<u8>| {
            counts[col] += 1;
            if !opts.suppress[col] {
                output.extend_from_slice(prefixes[col].as_bytes());
                output.extend_from_slice(line);
                output.push(sep);
            }
        };

        let mut order = OrderCheck {
            option: opts.check_order,
            unpaired: false,
            reported: [false; 2],
            stderr: String::new(),
        };
        loop {
            let ord = match (&sides[0].line, &sides[1].line) {
                (Some(a), Some(b)) => a.cmp(b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => break,
            };
            let (col, from) = match ord {
                std::cmp::Ordering::Less => (0, 0),
                std::cmp::Ordering::Greater => (1, 1),
                std::cmp::Ordering::Equal => (2, 0),
            };
            emit(
                col,
                sides[from].line.as_deref().unwrap_or_default(),
                &mut output,
            );
            if !super::print_live(&out, &mut output).await? {
                return Ok(super::broken_pipe());
            }
            order.unpaired |= ord.is_ne();
            let mut go_on = true;
            if ord.is_le() {
                sides[0].next().await?;
                go_on = order.advance(0, &sides[0]);
            }
            if go_on && ord.is_ge() {
                sides[1].next().await?;
                go_on = order.advance(1, &sides[1]);
            }
            if !go_on {
                let mut result = ExecResult::ok_bytes(output);
                result.stderr = order.stderr.into();
                result.exit_code = 1;
                return Ok(result);
            }
        }

        if opts.total {
            let total = format!("{}{d}{}{d}{}{d}total", counts[0], counts[1], counts[2]);
            output.extend_from_slice(total.as_bytes());
            output.push(sep);
        }

        let mut result = ExecResult::ok_bytes(output);
        if order.reported.contains(&true) {
            order
                .stderr
                .push_str("comm: input is not in sorted order\n");
            result.stderr = order.stderr.into();
            result.exit_code = 1;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::{FileSystem, InMemoryFs};

    async fn run_comm(args: &[&str], stdin: Option<&str>, files: &[(&str, &[u8])]) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        for (path, content) in files {
            fs.write_file(std::path::Path::new(path), content)
                .await
                .unwrap();
        }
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

        Comm.execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_comm_basic() {
        let result = run_comm(
            &["/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\nc\n"), ("/b.txt", b"b\nc\nd\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a\n\t\tb\n\t\tc\n\td\n");
    }

    #[tokio::test]
    async fn test_comm_suppress_1() {
        let result = run_comm(
            &["-1", "/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\nc\n"), ("/b.txt", b"b\nc\nd\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "\tb\n\tc\nd\n");
    }

    #[tokio::test]
    async fn test_comm_suppress_2() {
        let result = run_comm(
            &["-2", "/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\nc\n"), ("/b.txt", b"b\nc\nd\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a\n\tb\n\tc\n");
    }

    #[tokio::test]
    async fn test_comm_suppress_3() {
        let result = run_comm(
            &["-3", "/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\nc\n"), ("/b.txt", b"b\nc\nd\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a\n\td\n");
    }

    #[tokio::test]
    async fn test_comm_suppress_12() {
        // Show only common lines
        let result = run_comm(
            &["-12", "/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\nc\n"), ("/b.txt", b"b\nc\nd\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "b\nc\n");
    }

    #[tokio::test]
    async fn test_comm_suppress_13() {
        // Show only lines unique to file2
        let result = run_comm(
            &["-13", "/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\nc\n"), ("/b.txt", b"b\nc\nd\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "d\n");
    }

    #[tokio::test]
    async fn test_comm_suppress_23() {
        // Show only lines unique to file1
        let result = run_comm(
            &["-23", "/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\nc\n"), ("/b.txt", b"b\nc\nd\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a\n");
    }

    #[tokio::test]
    async fn test_comm_identical_files() {
        let result = run_comm(
            &["/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\nc\n"), ("/b.txt", b"a\nb\nc\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "\t\ta\n\t\tb\n\t\tc\n");
    }

    #[tokio::test]
    async fn test_comm_no_common() {
        let result = run_comm(
            &["/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nc\n"), ("/b.txt", b"b\nd\n")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a\n\tb\nc\n\td\n");
    }

    #[tokio::test]
    async fn test_comm_empty_file() {
        let result = run_comm(
            &["/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\nb\n"), ("/b.txt", b"")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "a\nb\n");
    }

    #[tokio::test]
    async fn test_comm_missing_operand() {
        let result = run_comm(&["/a.txt"], None, &[("/a.txt", b"a\n")]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("missing operand"));
    }

    #[tokio::test]
    async fn test_comm_invalid_option() {
        let result = run_comm(
            &["-Q", "/a.txt", "/b.txt"],
            None,
            &[("/a.txt", b"a\n"), ("/b.txt", b"b\n")],
        )
        .await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[tokio::test]
    async fn test_comm_file_not_found() {
        let result = run_comm(&["/a.txt", "/b.txt"], None, &[("/a.txt", b"a\n")]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("comm:"));
    }

    #[tokio::test]
    async fn test_comm_zero_terminated() {
        let result = run_comm(
            &["-z", "/a", "/b"],
            None,
            &[("/a", b"a\0b\0"), ("/b", b"b\0c\0")],
        )
        .await;
        assert_eq!(result.stdout, "a\0\t\tb\0\tc\0");
    }

    #[tokio::test]
    async fn test_comm_output_delimiter_and_total() {
        let result = run_comm(
            &["--output-delimiter=|", "--total", "/a", "/b"],
            None,
            &[("/a", b"a\nb\n"), ("/b", b"b\nc\n")],
        )
        .await;
        assert_eq!(result.stdout, "a\n||b\n|c\n1|1|1|total\n");
    }

    #[tokio::test]
    async fn test_comm_extra_operand() {
        let result = run_comm(&["/a", "/b", "/c"], None, &[]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("extra operand '/c'"));
    }
}
