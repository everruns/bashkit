//! split builtin command - split a file into pieces

use async_trait::async_trait;

use super::{Builtin, Context, resolve_path};
use crate::error::Result;
use crate::interpreter::ExecResult;

/// The split builtin command.
///
/// Usage: split [-l lines] [-b bytes] [-n chunks] [-d] [FILE [PREFIX]]
///
/// Options:
///   -l N     Split into pieces of N lines each (default 1000)
///   -b N     Split by byte size
///   -n N     Split into N equal pieces
///   -d       Use numeric suffixes (00, 01, ...) instead of alphabetic (aa, ab, ...)
pub struct Split;

#[async_trait]
impl Builtin for Split {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: split [OPTION]... [FILE [PREFIX]]\nSplit a file into pieces.\n\n  -l N\t\tput N lines per output file (default 1000)\n  -b N\t\tput N bytes per output file\n  -n N\t\tsplit into N files\n  -d, --numeric-suffixes\tuse numeric suffixes instead of alphabetic\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("split (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let mut lines_per_file: Option<usize> = None;
        let mut bytes_per_file: Option<usize> = None;
        let mut num_chunks: Option<usize> = None;
        let mut numeric_suffix = false;
        let mut positional: Vec<&str> = Vec::new();

        use super::arg_parser::{OptArg, gnu_getopt};
        let (opts, operands) = match gnu_getopt(
            "split",
            ctx.args,
            "l:b:n:d",
            &[
                ("lines", OptArg::Required, 'l'),
                ("bytes", OptArg::Required, 'b'),
                ("number", OptArg::Required, 'n'),
                ("numeric-suffixes", OptArg::No, 'd'),
            ],
            true,
            1,
        ) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        for opt in opts {
            let value = opt.value.as_deref().unwrap_or_default();
            match opt.key {
                'l' => match value.parse::<usize>() {
                    Ok(n) if n > 0 => lines_per_file = Some(n),
                    _ => {
                        return Ok(ExecResult::err(
                            format!("split: invalid number of lines: '{value}'\n"),
                            1,
                        ));
                    }
                },
                'b' => match parse_size(value) {
                    Some(n) if n > 0 => bytes_per_file = Some(n),
                    _ => {
                        return Ok(ExecResult::err(
                            format!("split: invalid number of bytes: '{value}'\n"),
                            1,
                        ));
                    }
                },
                'n' => match value.parse::<usize>() {
                    Ok(n) if n > 0 => num_chunks = Some(n),
                    _ => {
                        return Ok(ExecResult::err(
                            format!("split: invalid number of chunks: '{value}'\n"),
                            1,
                        ));
                    }
                },
                _ => numeric_suffix = true,
            }
        }
        if let Some(extra) = operands.get(2) {
            return Ok(ExecResult::err(
                format!(
                    "split: extra operand '{extra}'\nTry 'split --help' for more information.\n"
                ),
                1,
            ));
        }
        positional.extend(operands.iter().map(String::as_str));

        // Default to splitting by lines
        if lines_per_file.is_none() && bytes_per_file.is_none() && num_chunks.is_none() {
            lines_per_file = Some(1000);
        }

        let file = positional.first().copied().unwrap_or("-");
        let prefix = positional.get(1).copied().unwrap_or("x");

        // Bytes end to end: pieces must concatenate back to the exact input,
        // whatever its encoding or line endings.
        let input: Vec<u8> = if file == "-" {
            ctx.stdin_bytes().unwrap_or_default().to_vec()
        } else {
            let path = resolve_path(ctx.cwd, file);
            match ctx.fs.read_file(&path).await {
                Ok(data) => data,
                Err(e) => {
                    // A directory opens; GNU fails at the read.
                    let reason = crate::error::io_error_reason(&e);
                    let msg = if reason == "Is a directory" {
                        format!("split: {file}: {reason}\n")
                    } else {
                        format!("split: cannot open '{file}' for reading: {reason}\n")
                    };
                    return Ok(ExecResult::err(msg, 1));
                }
            }
        };

        let mut file_index = 0;

        if let Some(n) = num_chunks {
            // Split into N equal pieces
            if n == 0 {
                return Ok(ExecResult::err(
                    "split: invalid number of chunks: 0\n".to_string(),
                    1,
                ));
            }
            let chunk_size = input.len().div_ceil(n);
            let bytes = input.as_slice();
            let mut pos = 0;
            while pos < bytes.len() {
                let end = (pos + chunk_size).min(bytes.len());
                let suffix = make_suffix(file_index, numeric_suffix);
                let out_path = resolve_path(ctx.cwd, &format!("{}{}", prefix, suffix));
                ctx.fs.write_file(&out_path, &bytes[pos..end]).await?;
                file_index += 1;
                pos = end;
            }
        } else if let Some(size) = bytes_per_file {
            // Split by byte size
            let bytes = input.as_slice();
            let mut pos = 0;
            while pos < bytes.len() {
                let end = (pos + size).min(bytes.len());
                let suffix = make_suffix(file_index, numeric_suffix);
                let out_path = resolve_path(ctx.cwd, &format!("{}{}", prefix, suffix));
                ctx.fs.write_file(&out_path, &bytes[pos..end]).await?;
                file_index += 1;
                pos = end;
            }
        } else {
            // Split by lines
            let n = lines_per_file.unwrap_or(1000);
            // Each line keeps its own terminator (`\r\n` stays intact).
            let lines: Vec<&[u8]> = input.split_inclusive(|&b| b == b'\n').collect();
            let mut pos = 0;
            while pos < lines.len() {
                let end = (pos + n).min(lines.len());
                let suffix = make_suffix(file_index, numeric_suffix);
                let out_path = resolve_path(ctx.cwd, &format!("{}{}", prefix, suffix));
                let chunk = lines[pos..end].concat();
                ctx.fs.write_file(&out_path, &chunk).await?;
                file_index += 1;
                pos = end;
            }
        }

        Ok(ExecResult::ok(String::new()))
    }
}

fn make_suffix(index: usize, numeric: bool) -> String {
    if numeric {
        format!("{:02}", index)
    } else {
        // aa, ab, ac, ..., az, ba, bb, ...
        let first = (b'a' + (index / 26) as u8) as char;
        let second = (b'a' + (index % 26) as u8) as char;
        format!("{}{}", first, second)
    }
}

fn parse_size(s: &str) -> Option<usize> {
    let s = s.trim();
    if let Some(stripped) = s.strip_suffix('k').or_else(|| s.strip_suffix('K')) {
        stripped.parse::<usize>().ok().map(|n| n * 1024)
    } else if let Some(stripped) = s.strip_suffix('m').or_else(|| s.strip_suffix('M')) {
        stripped.parse::<usize>().ok().map(|n| n * 1024 * 1024)
    } else {
        s.parse::<usize>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{FileSystem, InMemoryFs};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    async fn run_split(args: &[&str], stdin: Option<&str>, fs: Arc<dyn FileSystem>) -> ExecResult {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/");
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
        Split.execute(ctx).await.expect("split failed")
    }

    #[tokio::test]
    async fn test_split_by_lines() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let input = "line1\nline2\nline3\nline4\nline5\n";
        fs.write_file(Path::new("/input"), input.as_bytes())
            .await
            .unwrap();
        let result = run_split(&["-l", "2", "/input"], None, fs.clone()).await;
        assert_eq!(result.exit_code, 0);
        // Should create xaa (2 lines), xab (2 lines), xac (1 line)
        assert!(fs.exists(Path::new("/xaa")).await.unwrap());
        assert!(fs.exists(Path::new("/xab")).await.unwrap());
        assert!(fs.exists(Path::new("/xac")).await.unwrap());
    }

    #[tokio::test]
    async fn test_split_numeric_suffix() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let input = "a\nb\nc\n";
        let result = run_split(&["-l", "1", "-d"], Some(input), fs.clone()).await;
        assert_eq!(result.exit_code, 0);
        assert!(fs.exists(Path::new("/x00")).await.unwrap());
        assert!(fs.exists(Path::new("/x01")).await.unwrap());
        assert!(fs.exists(Path::new("/x02")).await.unwrap());
    }

    #[tokio::test]
    async fn test_split_by_chunks() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let input = "abcdef";
        let result = run_split(&["-n", "3"], Some(input), fs.clone()).await;
        assert_eq!(result.exit_code, 0);
        assert!(fs.exists(Path::new("/xaa")).await.unwrap());
        assert!(fs.exists(Path::new("/xab")).await.unwrap());
        assert!(fs.exists(Path::new("/xac")).await.unwrap());
    }

    #[tokio::test]
    async fn test_split_custom_prefix() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let input = "data\n";
        let result = run_split(&["-l", "1", "-", "out_"], Some(input), fs.clone()).await;
        assert_eq!(result.exit_code, 0);
        assert!(fs.exists(Path::new("/out_aa")).await.unwrap());
    }

    #[tokio::test]
    async fn test_split_missing_file() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_split(&["/nonexistent"], None, fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("cannot open"));
    }

    #[tokio::test]
    async fn test_split_unknown_option() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_split(&["-Q"], Some("data"), fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[tokio::test]
    async fn test_split_zero_chunks() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_split(&["-n", "0"], Some("data"), fs).await;
        assert_eq!(result.exit_code, 1);
    }

    #[tokio::test]
    async fn test_split_zero_lines() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_split(&["-l", "0"], Some("data"), fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid number of lines"));
    }

    #[tokio::test]
    async fn test_split_zero_bytes() {
        let fs = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let result = run_split(&["-b", "0"], Some("data"), fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid number of bytes"));
    }

    #[tokio::test]
    async fn test_make_suffix_alpha() {
        assert_eq!(make_suffix(0, false), "aa");
        assert_eq!(make_suffix(1, false), "ab");
        assert_eq!(make_suffix(26, false), "ba");
    }

    #[tokio::test]
    async fn test_make_suffix_numeric() {
        assert_eq!(make_suffix(0, true), "00");
        assert_eq!(make_suffix(5, true), "05");
        assert_eq!(make_suffix(42, true), "42");
    }
}
