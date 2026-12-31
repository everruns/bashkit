//! `git` for [bashkit](https://docs.rs/bashkit): real repositories on the
//! virtual filesystem.
//!
//! The command reads and writes the `.git` format of git itself, so a
//! repository can move between a script and real git in both directions: on a
//! host mount, or over HTTP(S) with `clone`, `fetch` and `push`.
//!
//! ```
//! use bashkit::Bash;
//! use bashkit_git::Git;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> bashkit::Result<()> {
//! let mut bash = Bash::builder()
//!     .command("git", Git::new().author("Agent", "agent@example.com"))
//!     .build();
//! let result = bash
//!     .exec("git init -q -b main repo && cd repo && echo hi > a && git add a && git commit -qm first && git log --format=%s")
//!     .await?;
//! assert_eq!(result.stdout, "first\n");
//! # Ok(())
//! # }
//! ```
//!
//! # Limits
//!
//! Every byte read, kept or printed and every step of work counts against the
//! limits of the shell that runs the script ([`bashkit::ExecutionLimits`]).
//! Network access exists only where the shell has it: requests go through its
//! [`bashkit::HttpClient`], with its allowlist, credentials and hooks. Editors,
//! hooks and aliases that start something run as commands of that shell.

#![warn(missing_docs)]
#![forbid(unsafe_code)]
#![allow(
    clippy::large_enum_variant,
    clippy::map_entry,
    clippy::needless_late_init,
    clippy::too_many_arguments,
    clippy::type_complexity
)]

mod args;
mod cmd;
mod column;
mod combine;
mod config;
mod date;
mod diff;
mod error;
mod graph;
mod hash;
mod host;
mod ignore;
mod index;
mod lines;
mod mail;
mod merge;
mod object;
mod odb;
mod pack;
mod patch;
mod pathspec;
mod plan;
mod pretty;
mod receive;
mod refs;
mod remote;
mod repo;
mod revs;
mod roomy;
mod trace;
mod trailer;
mod transport;
mod work;
mod ws;

#[cfg(all(doctest, feature = "http_client"))]
#[doc = include_str!("../README.md")]
mod readme {}
#[cfg(all(doctest, feature = "http_client"))]
#[doc = include_str!("../../../docs/git.md")]
mod guide {}

use std::sync::Arc;

use bashkit::{Command, CommandContext, CommandStatus, ExecutionBudget, async_trait};

use error::GitError;
use host::{Host, Parts, Settings};

/// The upstream release that this command follows, as `git version` prints it.
pub const UPSTREAM_VERSION: &str = "2.98.0";

/// The `git` command. Register it with `BashBuilder::command("git", ..)`.
#[derive(Clone, Debug, Default)]
pub struct Git {
    settings: Settings,
}

impl Git {
    /// Git without an identity: scripts set `user.name` and `user.email`
    /// themselves before they commit.
    pub fn new() -> Self {
        Self::default()
    }

    /// Author and committer when neither the configuration nor the
    /// environment of the script names one.
    #[must_use]
    pub fn author(mut self, name: impl Into<String>, email: impl Into<String>) -> Self {
        self.settings.author = Some((name.into(), email.into()));
        self
    }

    /// Largest object that is read into memory or written. The default is
    /// 16 MiB; a larger one fails with an error that names the limit.
    #[must_use]
    pub fn max_object_bytes(mut self, bytes: u64) -> Self {
        self.settings.max_object_bytes = bytes;
        self
    }

    /// Memory for objects that a command may need again. The default is
    /// 6 MiB. It counts against `max_live_bytes` of the shell like all else.
    #[must_use]
    pub fn cache_bytes(mut self, bytes: usize) -> Self {
        self.settings.cache_bytes = bytes;
        self
    }
}

/// The environment of a command, where `$HOME` counts also when it is not
/// exported: the shell sets it so.
fn with_home(
    env: &std::collections::HashMap<String, String>,
    home: Option<&str>,
) -> std::collections::HashMap<String, String> {
    let mut env = env.clone();
    if let Some(home) = home {
        env.entry("HOME".into()).or_insert_with(|| home.into());
    }
    env
}

#[async_trait]
impl Command for Git {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        let budget = ctx
            .execution_extension::<ExecutionBudget>()
            .and_then(|b| b.try_with(Clone::clone).ok());
        let host = Arc::new(Host::new(Parts {
            fs: ctx.fs.clone(),
            cwd: ctx.cwd.to_path_buf(),
            env: with_home(ctx.env, ctx.home()),
            settings: self.settings.clone(),
            #[cfg(feature = "http_client")]
            http: ctx.http_client.clone(),
            stdin: Some(ctx.stdin.clone()),
            now: ctx.now(),
            budget,
            out: ctx.stdout.clone(),
            err: ctx.stderr.clone(),
            shell: ctx.shell().cloned(),
        }));
        let result = cmd::run(&host, ctx.args).await;
        match finish(&host, result).await {
            Ok(code) => Ok(CommandStatus::with_code(code)),
            Err(GitError::Shell(error)) => Err(error),
            // As a program that a closed pipe ends.
            Err(_) => Ok(CommandStatus::with_code(141)),
        }
    }

    fn llm_hint(&self) -> Option<&'static str> {
        Some(
            "git: Real repositories. Remotes are https:// URLs or paths. \
             No SSH, submodules, LFS or signatures.",
        )
    }

    fn runs_commands(&self, args: &[String]) -> bool {
        plan::may_run(args)
    }
}

/// Print the message of a failure and give the exit code.
async fn finish(host: &Host, result: error::Res<i32>) -> error::Res<i32> {
    let code = match result {
        Ok(code) => code,
        Err(GitError::Exit { code, message }) => {
            host.err(message).await?;
            code
        }
        Err(other) => return Err(other),
    };
    host.flush().await?;
    Ok(code)
}
