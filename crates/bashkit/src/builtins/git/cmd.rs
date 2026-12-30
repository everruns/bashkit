//! Git builtin command.
//!
//! Provides virtual git operations on the virtual filesystem.
//!
//! # Supported Subcommands (Phase 1)
//!
//! - `git init [path]` - Create empty repository
//! - `git config [--global] <key> [value]` - Get/set config
//! - `git add <pathspec>...` - Stage files
//! - `git commit -m <message>` - Record changes
//! - `git status` - Show working tree status
//! - `git log [-n N]` - Show commit history
//!
//! # Security
//!
//! All operations are confined to the virtual filesystem and use
//! the configured author identity. See `knowledge/security/threat-model.md`
//! Section 9: Git Security (TM-GIT-*).
//!
//! # Example
//!
//! ```bash
//! git init /myrepo
//! cd /myrepo
//! echo "Hello" > README.md
//! git add README.md
//! git commit -m "Initial commit"
//! git log
//! ```

use async_trait::async_trait;

use crate::builtins::{Context, resolve_path};
use crate::error::Result;
use crate::interpreter::ExecResult;

/// Git builtin command.
pub struct Git;

/// The first argument that a subcommand does not know, as git reports it.
///
/// Decision: an option that is not implemented is an error, never ignored. A
/// caller that asked for `commit --amend` must not get a plain commit.
#[cfg(feature = "git")]
fn unknown_option(command: &str, args: &[String], known: &[&str]) -> Option<ExecResult> {
    let arg = args
        .iter()
        .take_while(|arg| *arg != "--")
        .find(|arg| arg.len() > 1 && arg.starts_with('-') && !known.contains(&arg.as_str()))?;
    Some(ExecResult::err(
        format!(
            "error: option '{}' is not supported by bashkit's git {command}\n",
            super::sanitize_git_output(arg)
        ),
        129,
    ))
}

/// Like [`unknown_option`], for arguments beyond the first `max`.
#[cfg(feature = "git")]
fn too_many(command: &str, args: &[String], max: usize) -> Option<ExecResult> {
    let arg = args.get(max)?;
    Some(ExecResult::err(
        format!(
            "error: argument '{}' is not supported by bashkit's git {command}\n",
            super::sanitize_git_output(arg)
        ),
        129,
    ))
}

/// Convert a git client error into a standard git error result (exit code 128).
#[cfg(feature = "git")]
fn git_err(e: crate::error::Error) -> Result<ExecResult> {
    Ok(ExecResult::err(error_text(e), 128))
}

/// Like [`git_err`], for commands where only a `fatal:` error exits 128.
#[cfg(feature = "git")]
fn git_fail(e: crate::error::Error) -> Result<ExecResult> {
    let text = error_text(e);
    let code = if text.starts_with("fatal:") { 128 } else { 1 };
    Ok(ExecResult::err(text, code))
}

/// The text of an error, without the `internal error:` that its `Display` adds.
#[cfg(feature = "git")]
fn error_text(e: crate::error::Error) -> String {
    use crate::error::Error;
    match e {
        Error::Internal(text) | Error::Execution(text) => format!("{text}\n"),
        e => format!("{e}\n"),
    }
}

#[async_trait]
impl crate::builtins::Builtin for Git {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        // Check if git client is available
        #[cfg(feature = "git")]
        {
            if let Some(git_client) = ctx.git_client {
                return execute_git(ctx, git_client).await;
            }
        }

        // Git not configured
        Ok(ExecResult::err(
            "git: not configured\n\
             Note: Git operations require the 'git' feature and configuration via Bash::builder().git()\n"
                .to_string(),
            1,
        ))
    }
}

#[cfg(feature = "git")]
async fn execute_git(ctx: Context<'_>, git_client: &super::GitClient) -> Result<ExecResult> {
    if ctx.args.is_empty() {
        return Ok(ExecResult::err(
            "usage: git <command> [<args>]\n\n\
             Available commands:\n\
             \tinit      Create an empty Git repository\n\
             \tconfig    Get and set repository options\n\
             \tadd       Add file contents to the index\n\
             \tcommit    Record changes to the repository\n\
             \tstatus    Show the working tree status\n\
             \tlog       Show commit logs\n\
             \tbranch    List, create, or delete branches\n\
             \tcheckout  Switch branches of the same commit\n\
             \treset     Unstage files\n\
             \tremote    Manage remotes\n\
             \tclone     Clone a repository (URL validation only)\n\
             \tfetch     Fetch from remote (URL validation only)\n\
             \tpush      Push to remote (URL validation only)\n\
             \tpull      Pull from remote (URL validation only)\n\
             \tshow      Show a commit\n\
             \tls-files  List tracked files\n\
             \trev-parse Resolve refs and repo metadata\n\
             \trestore   Unstage files (--staged)\n\
             \tmerge-base Find merge base between commits\n\
             \tgrep      Search tracked file contents\n"
                .to_string(),
            1,
        ));
    }

    let subcommand = &ctx.args[0];
    let subargs = &ctx.args[1..];

    match subcommand.as_str() {
        "init" => git_init(ctx, git_client, subargs).await,
        "config" => git_config(ctx, git_client, subargs).await,
        "add" => git_add(ctx, git_client, subargs).await,
        "commit" => git_commit(ctx, git_client, subargs).await,
        "status" => git_status(ctx, git_client, subargs).await,
        "log" => git_log(ctx, git_client, subargs).await,
        "remote" => git_remote(ctx, git_client, subargs).await,
        "clone" => git_clone(ctx, git_client, subargs).await,
        "fetch" => git_fetch(ctx, git_client, subargs).await,
        "push" => git_push(ctx, git_client, subargs).await,
        "pull" => git_pull(ctx, git_client, subargs).await,
        "branch" => git_branch(ctx, git_client, subargs).await,
        "checkout" => git_checkout(ctx, git_client, subargs).await,
        "diff" => git_diff(ctx, git_client, subargs).await,
        "reset" => git_reset(ctx, git_client, subargs).await,
        "show" => git_show(ctx, git_client, subargs).await,
        "ls-files" => git_ls_files(ctx, git_client, subargs).await,
        "rev-parse" => git_rev_parse(ctx, git_client, subargs).await,
        "restore" => git_restore(ctx, git_client, subargs).await,
        "merge-base" => git_merge_base(ctx, git_client, subargs).await,
        "grep" => git_grep(ctx, git_client, subargs).await,
        _ => Ok(ExecResult::err(
            format!(
                "git: '{}' is not a git command. See 'git --help'.\n",
                subcommand
            ),
            1,
        )),
    }
}

/// `git check-ref-format --branch` rules, enough to keep HEAD well formed.
#[cfg(feature = "git")]
fn valid_branch_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains("//")
        && name != "@"
        && !name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
}

#[cfg(feature = "git")]
async fn git_init(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    let mut quiet = false;
    let mut branch = "master".to_string();
    let mut dir: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-q" | "--quiet" => quiet = true,
            "-b" | "--initial-branch" => {
                i += 1;
                match args.get(i) {
                    Some(name) => branch = name.clone(),
                    None => {
                        return Ok(ExecResult::err(
                            format!("error: option `{arg}' requires a value\n"),
                            129,
                        ));
                    }
                }
            }
            _ if arg.starts_with("--initial-branch=") => {
                branch = arg["--initial-branch=".len()..].to_string();
            }
            "--" => {
                dir = args.get(i + 1).map(String::as_str);
                break;
            }
            _ if arg.starts_with('-') => {
                return Ok(ExecResult::err(
                    format!("error: unknown option `{}'\n", arg.trim_start_matches('-')),
                    129,
                ));
            }
            _ => {
                if dir.is_some() {
                    return Ok(ExecResult::err(
                        "usage: git init [-q | --quiet] [-b <branch-name>] [<directory>]\n"
                            .to_string(),
                        129,
                    ));
                }
                dir = Some(arg);
            }
        }
        i += 1;
    }
    if !valid_branch_name(&branch) {
        return Ok(ExecResult::err(
            format!("fatal: invalid initial branch name: '{branch}'\n"),
            128,
        ));
    }

    // Path argument defaults to cwd
    let path = match dir {
        Some(d) => resolve_path(ctx.cwd, d),
        None => ctx.cwd.clone(),
    };

    // Create directory if it doesn't exist
    if !ctx.fs.exists(&path).await? {
        ctx.fs.mkdir(&path, true).await?;
    }

    match git_client.init_with_branch(&ctx.fs, &path, &branch).await {
        Ok(_) if quiet => Ok(ExecResult::ok(String::new())),
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_config(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    // `--global`/`--system` mean the repository's own config: there is no other.
    let known = ["--global", "--system", "--local", "--get"];
    let words = args.iter().take_while(|a| a.starts_with('-')).count();
    let (options, operands) = args.split_at(words);
    if let Some(e) = unknown_option("config", options, &known) {
        return Ok(e);
    }
    let get = options.iter().any(|a| a == "--get");
    if let Some(e) = too_many("config", operands, if get { 1 } else { 2 }) {
        return Ok(e);
    }
    let value = operands.get(1);
    let Some(key) = operands.first() else {
        return Ok(ExecResult::err(
            "usage: git config [<options>] <name> [<value>]\n".to_string(),
            129,
        ));
    };

    // Get or set based on whether value is provided
    match value {
        Some(value) => {
            // Set config
            match git_client.config_set(&ctx.fs, ctx.cwd, key, value).await {
                Ok(()) => Ok(ExecResult::ok(String::new())),
                Err(e) => git_err(e),
            }
        }
        None => {
            // Get config — value already sanitized by config_get (TM-GIT-015)
            match git_client.config_get(&ctx.fs, ctx.cwd, key).await {
                Ok(Some(value)) => Ok(ExecResult::ok(format!("{}\n", value))),
                Ok(None) => Ok(ExecResult::with_code(String::new(), 1)),
                Err(e) => git_err(e),
            }
        }
    }
}

#[cfg(feature = "git")]
async fn git_add(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if args.is_empty() {
        return Ok(ExecResult::err(
            "Nothing specified, nothing added.\n\
             hint: Maybe you wanted to say 'git add .'?\n"
                .to_string(),
            0,
        ));
    }

    let known = [
        "-A",
        "--all",
        "-u",
        "--update",
        "-v",
        "--verbose",
        "-f",
        "--force",
    ];
    if let Some(e) = unknown_option("add", args, &known) {
        return Ok(e);
    }
    // `-A`/`--all` stage the whole tree, `-u`/`--update` the tracked files.
    let mut paths: Vec<&str> = Vec::new();
    let mut opts_done = false;
    let (mut all, mut update) = (false, false);
    for arg in args {
        if opts_done || !arg.starts_with('-') || arg == "-" {
            paths.push(arg);
        } else if arg == "--" {
            opts_done = true;
        } else if matches!(arg.as_str(), "-A" | "--all") {
            all = true;
        } else if matches!(arg.as_str(), "-u" | "--update") {
            update = true;
        }
    }
    let tracked;
    if update {
        if !paths.is_empty() {
            return Ok(ExecResult::err(
                "error: 'git add -u' with paths is not supported\n".to_string(),
                129,
            ));
        }
        tracked = match tracked_files(&ctx, git_client).await? {
            Ok(files) => files,
            Err(e) => return git_err(e),
        };
        if tracked.is_empty() {
            return Ok(ExecResult::ok(String::new()));
        }
        paths = tracked.iter().map(String::as_str).collect();
    } else if all && paths.is_empty() {
        paths.push(".");
    }
    if paths.is_empty() {
        return Ok(ExecResult::err(
            "Nothing specified, nothing added.\n".to_string(),
            0,
        ));
    }

    match git_client.add(&ctx.fs, ctx.cwd, &paths).await {
        Ok(()) => Ok(ExecResult::ok(String::new())),
        Err(e) => git_err(e),
    }
}

/// Tracked files that are still there. The state has no way to record that a
/// file was deleted.
#[cfg(feature = "git")]
async fn tracked_files(
    ctx: &Context<'_>,
    git_client: &super::GitClient,
) -> Result<std::result::Result<Vec<String>, crate::error::Error>> {
    let files = match git_client.ls_files(&ctx.fs, ctx.cwd).await {
        Ok(files) => files,
        Err(e) => return Ok(Err(e)),
    };
    let mut present = Vec::new();
    for file in files {
        if ctx.fs.exists(&crate::fs::vfs_join(ctx.cwd, &file)).await? {
            present.push(file);
        }
    }
    Ok(Ok(present))
}

#[cfg(feature = "git")]
async fn git_commit(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    // Parse -m <message> and -a, including bundles like `-am <message>`.
    let mut messages: Vec<String> = Vec::new();
    let (mut all, mut quiet) = (false, false);

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let takes_next = match arg {
            "--all" => {
                all = true;
                false
            }
            "--quiet" => {
                quiet = true;
                false
            }
            // There are no hooks to skip.
            "--no-verify" => false,
            "--message" => true,
            _ if arg.starts_with("--message=") => {
                messages.push(arg["--message=".len()..].to_string());
                false
            }
            _ if arg.len() > 1 && arg.starts_with('-') && !arg.starts_with("--") => {
                // Short-flag bundle: letters until `m`, whose value is the
                // rest of the bundle or the next argument.
                let mut takes_next = false;
                for (pos, c) in arg[1..].char_indices() {
                    match c {
                        'a' => all = true,
                        'q' => quiet = true,
                        'n' => {}
                        'm' => {
                            let rest = &arg[pos + 2..];
                            takes_next = rest.is_empty();
                            if !takes_next {
                                messages.push(rest.to_string());
                            }
                            break;
                        }
                        c => {
                            let unknown = [format!("-{c}")];
                            if let Some(e) = unknown_option("commit", &unknown, &[]) {
                                return Ok(e);
                            }
                        }
                    }
                }
                takes_next
            }
            _ => {
                let rest = &args[i..];
                return Ok(unknown_option("commit", rest, &[])
                    .or_else(|| too_many("commit", rest, 0))
                    .unwrap_or_else(|| ExecResult::with_code(String::new(), 129)));
            }
        };
        if takes_next {
            i += 1;
            match args.get(i) {
                Some(message) => messages.push(message.clone()),
                None => {
                    return Ok(ExecResult::err(
                        "error: switch 'm' requires a value\n".to_string(),
                        129,
                    ));
                }
            }
        }
        i += 1;
    }
    let message = (!messages.is_empty()).then(|| messages.join("\n\n"));

    // `-a`: stage every tracked file still present before committing.
    if all {
        let tracked = match tracked_files(&ctx, git_client).await? {
            Ok(files) => files,
            Err(e) => return git_err(e),
        };
        let paths: Vec<&str> = tracked.iter().map(String::as_str).collect();
        if !paths.is_empty()
            && let Err(e) = git_client.add(&ctx.fs, ctx.cwd, &paths).await
        {
            return git_err(e);
        }
    }

    let message = match message {
        Some(m) => m,
        None => match editor_message(&ctx).await? {
            Some(Ok(m)) => m,
            Some(Err(result)) => return Ok(result),
            None => {
                return Ok(ExecResult::err(
                    "error: switch 'm' requires a value\n".to_string(),
                    128,
                ));
            }
        },
    };

    match git_client
        .commit(&ctx.fs, ctx.cwd, &message, ctx.clock().wall().now())
        .await
    {
        Ok(_) if quiet => Ok(ExecResult::ok(String::new())),
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_fail(e),
    }
}

/// Commit message template shown in the editor, like git's.
#[cfg(all(feature = "git", feature = "terminal"))]
const COMMIT_TEMPLATE: &str = "\n# Please enter the commit message for your changes. Lines starting\n\
# with '#' will be ignored, and an empty message aborts the commit.\n";

/// `git commit` without `-m` inside a terminal session: open `$EDITOR` on
/// `.git/COMMIT_EDITMSG`. `None` outside a terminal; `Some(Err)` is the
/// result to return (abort or editor failure).
#[cfg(all(feature = "git", feature = "terminal"))]
async fn editor_message(
    ctx: &Context<'_>,
) -> Result<Option<std::result::Result<String, ExecResult>>> {
    if ctx.execution_extension::<crate::terminal::Tty>().is_none() {
        return Ok(None);
    }
    let git_dir = match super::GitClient::own_git_dir(&ctx.fs, ctx.cwd).await {
        Ok(git_dir) => git_dir,
        Err(e) => return Ok(Some(Err(ExecResult::err(error_text(e), 128)))),
    };
    let path = crate::fs::vfs_join(&git_dir, "COMMIT_EDITMSG");
    ctx.fs.write_file(&path, COMMIT_TEMPLATE.as_bytes()).await?;
    match crate::builtins::edit_file(ctx, &path).await? {
        None => Ok(None),
        Some(Err(msg)) => Ok(Some(Err(ExecResult::err(
            format!("error: {msg}\nPlease supply the message using the -m option.\n"),
            1,
        )))),
        Some(Ok(code)) if code != 0 => Ok(Some(Err(ExecResult::err(
            "error: There was a problem with the editor 'vi'.\nPlease supply the message using the -m option.\n".to_string(),
            1,
        )))),
        Some(Ok(_)) => {
            let raw = ctx.fs.read_file(&path).await?;
            let text = String::from_utf8_lossy(&raw);
            let message = text
                .lines()
                .filter(|l| !l.starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n");
            let message = message.trim();
            if message.is_empty() {
                return Ok(Some(Err(ExecResult::err(
                    "Aborting commit due to empty commit message.\n".to_string(),
                    1,
                ))));
            }
            Ok(Some(Ok(message.to_string())))
        }
    }
}

#[cfg(all(feature = "git", not(feature = "terminal")))]
async fn editor_message(
    _ctx: &Context<'_>,
) -> Result<Option<std::result::Result<String, ExecResult>>> {
    Ok(None)
}

#[cfg(feature = "git")]
async fn git_status(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    let known = ["-s", "--short", "--porcelain", "--long"];
    if let Some(e) = unknown_option("status", args, &known).or_else(|| {
        let paths: Vec<String> = args
            .iter()
            .filter(|a| !known.contains(&a.as_str()))
            .cloned()
            .collect();
        too_many("status", &paths, 0)
    }) {
        return Ok(e);
    }
    let status = match git_client.status(&ctx.fs, ctx.cwd).await {
        Ok(status) => status,
        Err(e) => return git_err(e),
    };
    let mut result = ExecResult::ok(match args.last().map(String::as_str) {
        None | Some("--long") => git_client.format_status(&status),
        _ => git_client.format_status_short(&status),
    });
    // The output alone would say that nothing changed.
    let tracked = git_client.ls_files(&ctx.fs, ctx.cwd).await?;
    if tracked.iter().any(|file| !status.staged.contains(file)) {
        result.stderr =
            "warning: bashkit's git does not detect edits to or deletion of committed files\n"
                .into();
    }
    Ok(result)
}

#[cfg(feature = "git")]
async fn git_log(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    // Parse -n <number>, -n<number>, -<number> and --oneline
    let mut limit: Option<usize> = None;
    let mut oneline = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let count = match arg {
            "--oneline" => {
                oneline = true;
                i += 1;
                continue;
            }
            "-n" | "--max-count" => {
                i += 1;
                args.get(i).map_or("", String::as_str)
            }
            _ => arg
                .strip_prefix("--max-count=")
                .or(arg.strip_prefix("-n"))
                .or(arg.strip_prefix('-'))
                .unwrap_or(""),
        };
        match count.parse() {
            Ok(n) => limit = Some(n),
            Err(_) => {
                return Ok(unknown_option(
                    "log",
                    &args[i.min(args.len() - 1)..],
                    &["-n", "--max-count"],
                )
                .or_else(|| too_many("log", args, i))
                .unwrap_or_else(|| {
                    ExecResult::err(
                        format!(
                            "fatal: '{}': not an integer\n",
                            super::sanitize_git_output(count)
                        ),
                        128,
                    )
                }));
            }
        }
        i += 1;
    }

    match git_client.log(&ctx.fs, ctx.cwd, limit).await {
        Ok(entries) => {
            if entries.is_empty() {
                // No commits yet
                return Ok(ExecResult::err(
                    "fatal: your current branch 'master' does not have any commits yet\n"
                        .to_string(),
                    128,
                ));
            }
            let output = if oneline {
                git_client.format_log_oneline(&entries)
            } else {
                git_client.format_log(&entries)
            };
            Ok(ExecResult::ok(output))
        }
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_remote(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if args.is_empty() {
        // List remotes (names only)
        match git_client.remote_list(&ctx.fs, ctx.cwd).await {
            Ok(remotes) => {
                let output: String = remotes.iter().map(|r| format!("{}\n", r.name)).collect();
                Ok(ExecResult::ok(output))
            }
            Err(e) => git_err(e),
        }
    } else {
        let subcmd = &args[0];
        let subargs = &args[1..];

        match subcmd.as_str() {
            "-v" | "--verbose" => {
                // List remotes with URLs
                match git_client.remote_list(&ctx.fs, ctx.cwd).await {
                    Ok(remotes) => {
                        let output: String = remotes
                            .iter()
                            .flat_map(|r| {
                                vec![
                                    format!("{}\t{} (fetch)\n", r.name, r.url),
                                    format!("{}\t{} (push)\n", r.name, r.url),
                                ]
                            })
                            .collect();
                        Ok(ExecResult::ok(output))
                    }
                    Err(e) => git_err(e),
                }
            }
            "add" => {
                if subargs.len() < 2 {
                    return Ok(ExecResult::err(
                        "usage: git remote add <name> <url>\n".to_string(),
                        129,
                    ));
                }
                let name = &subargs[0];
                let url = &subargs[1];
                match git_client.remote_add(&ctx.fs, ctx.cwd, name, url).await {
                    Ok(()) => Ok(ExecResult::ok(String::new())),
                    Err(e) => git_err(e),
                }
            }
            "remove" | "rm" => {
                if subargs.is_empty() {
                    return Ok(ExecResult::err(
                        "usage: git remote remove <name>\n".to_string(),
                        129,
                    ));
                }
                let name = &subargs[0];
                match git_client.remote_remove(&ctx.fs, ctx.cwd, name).await {
                    Ok(()) => Ok(ExecResult::ok(String::new())),
                    Err(e) => git_err(e),
                }
            }
            _ => Ok(ExecResult::err(
                format!(
                    "error: Unknown subcommand: {}\n\
                     usage: git remote [-v | --verbose]\n\
                            git remote add <name> <url>\n\
                            git remote remove <name>\n",
                    subcmd
                ),
                1,
            )),
        }
    }
}

#[cfg(feature = "git")]
async fn git_clone(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    // `--depth N` and the like change nothing for a repository in the VFS.
    let mut operands: Vec<&String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--depth" => i += 1,
            a if a.starts_with("--depth=") => {}
            "-q" | "--quiet" | "-v" | "--verbose" | "-l" | "--local" | "--no-hardlinks"
            | "--single-branch" | "--no-tags" | "--progress" | "--no-progress" | "--" => {}
            a if a.starts_with('-') && a.len() > 1 => {
                if let Some(e) = unknown_option("clone", &args[i..], &[]) {
                    return Ok(e);
                }
            }
            _ => operands.push(arg),
        }
        i += 1;
    }
    if operands.is_empty() {
        return Ok(ExecResult::err(
            "usage: git clone <repository> [<directory>]\n".to_string(),
            129,
        ));
    }

    let url = operands[0];
    if let Some(src) = local_clone_source(url) {
        let quiet = args.iter().any(|a| a == "-q" || a == "--quiet");
        return git_clone_local(&ctx, src, operands.get(1).map(|s| s.as_str()), quiet).await;
    }
    let dest = if operands.len() > 1 {
        resolve_path(ctx.cwd, operands[1])
    } else {
        // Extract repo name from URL
        let name = url
            .rsplit('/')
            .next()
            .unwrap_or("repo")
            .trim_end_matches(".git");
        resolve_path(ctx.cwd, name)
    };

    match git_client.clone(&ctx.fs, url, &dest).await {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

/// A clone source that names a repository in the VFS: `file://PATH` or a
/// plain path (anything without a URL scheme or an scp-style `host:`).
#[cfg(feature = "git")]
fn local_clone_source(url: &str) -> Option<&str> {
    if let Some(path) = url.strip_prefix("file://") {
        return Some(path);
    }
    if url.contains("://") {
        return None;
    }
    let before_slash = url.split('/').next().unwrap_or(url);
    (!before_slash.contains(':')).then_some(url)
}

/// `git clone <vfs path> [dir]`: copy a working tree plus its `.git` state.
///
/// Decision: the repository already lives in the VFS, so a local clone is a
/// tree copy (symlinks recreated, budget-accounted via `copy_tree`) with
/// `origin` pointed at the source path. No network, no host path: the source
/// resolves in the VFS like any other path (TM-GIT-005), and FS limits bound
/// the copy (TM-GIT-007/009). Only non-bare repos exist in this VFS format.
#[cfg(feature = "git")]
async fn git_clone_local(
    ctx: &Context<'_>,
    src_arg: &str,
    dest_arg: Option<&str>,
    quiet: bool,
) -> Result<ExecResult> {
    let src = resolve_path(ctx.cwd, src_arg);
    let src_git = crate::fs::vfs_join(&src, ".git");
    if !matches!(ctx.fs.stat(&src_git).await, Ok(m) if m.file_type.is_dir()) {
        return Ok(ExecResult::err(
            format!("fatal: repository '{src_arg}' does not exist\n"),
            128,
        ));
    }
    if let Err(e) = super::GitClient::own_git_dir(&ctx.fs, &src).await {
        return git_err(e);
    }

    let default_name;
    let dest_arg = match dest_arg {
        Some(d) => d,
        None => {
            default_name = src_arg
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("repo")
                .trim_end_matches(".git")
                .to_string();
            default_name.as_str()
        }
    };
    let dest = resolve_path(ctx.cwd, dest_arg);
    if dest.starts_with(&src) {
        return Ok(ExecResult::err(
            format!("fatal: cannot clone '{src_arg}' into itself ('{dest_arg}')\n"),
            128,
        ));
    }
    if let Ok(meta) = ctx.fs.stat(&dest).await {
        let empty_dir = meta.file_type.is_dir()
            && ctx
                .fs
                .read_dir(&dest)
                .await
                .map(|e| e.is_empty())
                .unwrap_or(false);
        if !empty_dir {
            return Ok(ExecResult::err(
                format!(
                    "fatal: destination path '{dest_arg}' already exists and is not an empty directory.\n"
                ),
                128,
            ));
        }
    }
    if let Some(parent) = dest.parent()
        && !ctx.fs.exists(parent).await?
    {
        ctx.fs.mkdir(parent, true).await?;
    }

    if let Err(msg) = crate::builtins::fileops::copy_tree(ctx, &src, &dest, false).await? {
        return Ok(ExecResult::err(format!("fatal: {msg}\n"), 128));
    }
    let remotes = crate::fs::vfs_join(&dest, ".git/remotes");
    ctx.fs
        .write_file(&remotes, format!("origin|{}\n", src.display()).as_bytes())
        .await?;

    let mut result = ExecResult::ok(String::new());
    if !quiet {
        result.stderr = format!("Cloning into '{dest_arg}'...\ndone.\n").into();
    }
    Ok(result)
}

#[cfg(feature = "git")]
async fn git_fetch(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    let remote = if args.is_empty() { "origin" } else { &args[0] };

    match git_client.fetch(&ctx.fs, ctx.cwd, remote).await {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_push(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    let remote = if args.is_empty() { "origin" } else { &args[0] };

    match git_client.push(&ctx.fs, ctx.cwd, remote).await {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_pull(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    let remote = if args.is_empty() { "origin" } else { &args[0] };

    match git_client.pull(&ctx.fs, ctx.cwd, remote).await {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_branch(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if args.is_empty() {
        // List branches
        match git_client.branch_list(&ctx.fs, ctx.cwd).await {
            Ok(branches) => {
                let output = git_client.format_branch_list(&branches);
                Ok(ExecResult::ok(output))
            }
            Err(e) => git_err(e),
        }
    } else if args[0] == "-d" || args[0] == "-D" {
        // Delete branch
        if args.len() < 2 {
            return Ok(ExecResult::err(
                "error: branch name required\n".to_string(),
                129,
            ));
        }
        if let Some(e) = too_many("branch -d", args, 2) {
            return Ok(e);
        }
        match git_client.branch_delete(&ctx.fs, ctx.cwd, &args[1]).await {
            Ok(()) => Ok(ExecResult::ok(format!("Deleted branch {}.\n", args[1]))),
            Err(e) => git_fail(e),
        }
    } else if let Some(e) =
        unknown_option("branch", args, &[]).or_else(|| too_many("branch", args, 1))
    {
        Ok(e)
    } else {
        // Create branch
        match git_client.branch_create(&ctx.fs, ctx.cwd, &args[0]).await {
            Ok(()) => Ok(ExecResult::ok(String::new())),
            Err(e) => git_err(e),
        }
    }
}

#[cfg(feature = "git")]
async fn git_checkout(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if args.is_empty() {
        return Ok(ExecResult::err(
            "error: you must specify a branch or commit to checkout\n".to_string(),
            129,
        ));
    }

    // Handle -b flag for creating and checking out a new branch
    if args[0] == "-b" {
        if args.len() < 2 {
            return Ok(ExecResult::err(
                "error: switch 'b' requires a value\n".to_string(),
                129,
            ));
        }
        if let Some(e) = too_many("checkout -b", args, 2) {
            return Ok(e);
        }
        // Create branch first
        if let Err(e) = git_client.branch_create(&ctx.fs, ctx.cwd, &args[1]).await {
            return git_err(e);
        }
        // Then checkout
        match git_client.checkout(&ctx.fs, ctx.cwd, &args[1]).await {
            Ok(output) => Ok(ExecResult::ok(output)),
            Err(e) => git_fail(e),
        }
    } else if let Some(e) =
        unknown_option("checkout", args, &[]).or_else(|| too_many("checkout", args, 1))
    {
        Ok(e)
    } else {
        match git_client.checkout(&ctx.fs, ctx.cwd, &args[0]).await {
            Ok(output) => Ok(ExecResult::ok(output)),
            Err(e) => git_fail(e),
        }
    }
}

#[cfg(feature = "git")]
async fn git_diff(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    let from = args.first().map(|s| s.as_str());
    let to = args.get(1).map(|s| s.as_str());

    match git_client.diff(&ctx.fs, ctx.cwd, from, to).await {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_reset(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    // Parse mode, target and paths
    let mut mode = "--mixed"; // default
    let mut operands: Vec<&str> = Vec::new();
    let mut only_paths = false;

    for arg in args {
        match arg.as_str() {
            "--" if !only_paths => only_paths = true,
            arg if arg.starts_with('-') && !only_paths => mode = arg,
            arg => operands.push(arg),
        }
    }
    // `git reset [HEAD] [--] FILE...` unstages those files.
    let paths = operands.strip_prefix(&["HEAD"]).unwrap_or(&operands);
    let known = match git_client.ls_files(&ctx.fs, ctx.cwd).await {
        Ok(files) => files,
        Err(e) => return git_err(e),
    };
    let is_path = |path: &&str| {
        known
            .iter()
            .any(|f| std::path::Path::new(f).starts_with(path) || *path == ".")
    };
    if only_paths || paths.first().is_some_and(is_path) {
        if mode != "--mixed" {
            return Ok(ExecResult::err(
                format!(
                    "fatal: Cannot do {} reset with paths.\n",
                    mode.trim_start_matches('-')
                ),
                128,
            ));
        }
        return match git_client.restore(&ctx.fs, ctx.cwd, paths, true).await {
            Ok(output) => Ok(ExecResult::ok(output)),
            Err(e) => git_err(e),
        };
    }
    if let Some(extra) = operands.get(1) {
        return Ok(ExecResult::err(
            format!(
                "fatal: ambiguous argument '{}': unknown revision or path not in the working tree.\n",
                super::sanitize_git_output(extra)
            ),
            128,
        ));
    }

    match git_client
        .reset(&ctx.fs, ctx.cwd, mode, operands.first().copied())
        .await
    {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_show(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if let Some(e) = unknown_option("show", args, &[]).or_else(|| too_many("show", args, 1)) {
        return Ok(e);
    }
    let target = args.first().map(|s| s.as_str());
    match git_client.show(&ctx.fs, ctx.cwd, target).await {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_ls_files(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    let known = ["-c", "--cached"];
    if let Some(e) = unknown_option("ls-files", args, &known).or_else(|| {
        let paths: Vec<String> = args
            .iter()
            .filter(|a| !known.contains(&a.as_str()))
            .cloned()
            .collect();
        too_many("ls-files", &paths, 0)
    }) {
        return Ok(e);
    }
    match git_client.ls_files(&ctx.fs, ctx.cwd).await {
        Ok(files) => {
            let output: String = files.iter().map(|f| format!("{}\n", f)).collect();
            Ok(ExecResult::ok(output))
        }
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_rev_parse(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if args.is_empty() {
        return Ok(ExecResult::err(
            "usage: git rev-parse [<options>] [<args>...]\n".to_string(),
            129,
        ));
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    match git_client.rev_parse(&ctx.fs, ctx.cwd, &refs).await {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_restore(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if args.is_empty() {
        return Ok(ExecResult::err(
            "usage: git restore [--staged] <pathspec>...\n".to_string(),
            129,
        ));
    }

    if let Some(e) = unknown_option("restore", args, &["--staged", "-S"]) {
        return Ok(e);
    }
    let staged = args.iter().any(|a| a == "--staged" || a == "-S");
    let paths: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(|s| s.as_str())
        .collect();

    if paths.is_empty() {
        return Ok(ExecResult::err(
            "error: you must specify path(s) to restore\n".to_string(),
            128,
        ));
    }

    match git_client.restore(&ctx.fs, ctx.cwd, &paths, staged).await {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_err(e),
    }
}

#[cfg(feature = "git")]
async fn git_merge_base(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if args.len() < 2 {
        return Ok(ExecResult::err(
            "usage: git merge-base <commit> <commit>\n".to_string(),
            129,
        ));
    }
    if let Some(e) =
        unknown_option("merge-base", args, &[]).or_else(|| too_many("merge-base", args, 2))
    {
        return Ok(e);
    }
    match git_client
        .merge_base(&ctx.fs, ctx.cwd, &args[0], &args[1])
        .await
    {
        Ok(output) => Ok(ExecResult::ok(output)),
        Err(e) => git_fail(e),
    }
}

#[cfg(feature = "git")]
async fn git_grep(
    ctx: Context<'_>,
    git_client: &super::GitClient,
    args: &[String],
) -> Result<ExecResult> {
    if args.is_empty() {
        return Ok(ExecResult::err(
            "usage: git grep <pattern> [<pathspec>...]\n".to_string(),
            129,
        ));
    }

    if let Some(e) = unknown_option("grep", &args[..1], &[]) {
        return Ok(e);
    }
    let pattern = &args[0];
    let paths: Vec<&str> = args[1..].iter().map(|s| s.as_str()).collect();

    match git_client.grep(&ctx.fs, ctx.cwd, pattern, &paths).await {
        Ok(output) => {
            if output.is_empty() {
                Ok(ExecResult::with_code(String::new(), 1))
            } else {
                Ok(ExecResult::ok(output))
            }
        }
        Err(e) => git_err(e),
    }
}
