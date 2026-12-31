//! This `git` as a program of the host: `git_host <args>` works on real files.
//!
//! Made for measuring: upstream's own test suite and the verifier run it in
//! place of git. `GIT_HOST_ROOTS` names the directories it can see and change,
//! apart by `:`, `GIT_HOST_READ` those that it can only read. Everything else
//! is an empty file system in memory.
//!
//! `GIT_HOST_NETWORK` names URLs that it may reach, apart by spaces. Requests
//! go through the `curl` program: bashkit's own client ignores the proxies of
//! the host on purpose, and a machine that measures may be behind one.

use std::io::{IsTerminal, Read, Write};
use std::sync::Arc;

use bashkit::{
    Bash, ExecOptions, ExecutionLimits, FsLimits, MemoryLimits, PosixFs, RealFs, RealFsMode,
    SessionLimits,
};

fn main() {
    // Deep futures of an unoptimized build need more than the usual stack.
    let run = std::thread::Builder::new().stack_size(64 << 20).spawn(run);
    let code = run.ok().and_then(|t| t.join().ok()).unwrap_or(134);
    std::process::exit(code);
}

fn run() -> i32 {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let Ok(runtime) = runtime else { return 134 };
    runtime.block_on(async {
        let limits = ExecutionLimits::cli()
            .max_work_units(u64::MAX / 4)
            .max_aggregate_input_bytes(1 << 40)
            .max_live_intermediate_bytes(4 << 30)
            .max_stdout_bytes(1 << 30)
            .max_stderr_bytes(1 << 28);
        let cwd = std::env::current_dir().unwrap_or("/".into());
        let mut builder = Bash::builder()
            .limits(limits)
            .session_limits(SessionLimits::unlimited())
            .memory_limits(MemoryLimits::unlimited())
            .filesystem_limits(FsLimits::unlimited())
            .command(
                "git",
                bashkit_git::Git::new()
                    .max_object_bytes(1 << 30)
                    .cache_bytes(256 << 20),
            )
            .follow_symlinks(true)
            .cwd(cwd);
        let Ok(roots) = std::env::var("GIT_HOST_ROOTS") else {
            eprintln!("fatal: GIT_HOST_ROOTS has to name the directories to work in");
            return 128;
        };
        if std::env::var_os("HOME").is_none() {
            builder = builder.env("HOME", "");
        }
        for (name, value) in std::env::vars() {
            builder = builder.env(name, value);
        }
        #[cfg(feature = "http_client")]
        if let Ok(urls) = std::env::var("GIT_HOST_NETWORK") {
            let allowed = urls
                .split_whitespace()
                .fold(bashkit::NetworkAllowlist::new(), |list, url| {
                    list.allow(url)
                });
            // The proxy, not this program, looks names up.
            builder = builder
                .network(allowed.block_private_ips(false))
                .http_limits(
                    bashkit::HttpLimits::default()
                        .max_response_bytes(1 << 30)
                        .timeout(std::time::Duration::from_secs(600)),
                )
                .http_transport(Arc::new(curl::Curl));
        }
        let mut bash = builder.build();
        // Mounted afterwards: the caller chose these directories, and the
        // warnings of the builder would mix with git's own output.
        let read = std::env::var("GIT_HOST_READ").unwrap_or_default();
        for (roots, mode) in [
            (&roots, RealFsMode::ReadWrite),
            (&read, RealFsMode::ReadOnly),
        ] {
            for root in roots.split(':').filter(|r| !r.is_empty()) {
                let mounted = match RealFs::open(root, mode).await {
                    Ok(real) => bash
                        .mount(root, Arc::new(PosixFs::new(real)))
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                if let Err(e) = mounted {
                    eprintln!("fatal: cannot use {root}: {e}");
                    return 128;
                }
            }
        }
        let mut options = ExecOptions::new()
            .arg0("git")
            .positional(std::env::args().skip(1));
        if !std::io::stdin().is_terminal() {
            // Only commands that read their input wait for it.
            let args: Vec<String> = std::env::args().skip(1).collect();
            let reads = args.iter().any(|a| {
                a == "-"
                    || a.starts_with("--stdin")
                    || a.ends_with("=-")
                    || a.starts_with("--batch")
                    || a == "-F-"
                    || a == "-p"
                    || a == "--patch"
                    || a == "--index-info"
                    || a == "-i"
            }) || args.iter().any(|a| {
                [
                    "column",
                    "apply",
                    "am",
                    "patch-id",
                    "mktree",
                    "mktag",
                    "stripspace",
                    "interpret-trailers",
                    "commit-tree",
                    "fast-import",
                    "shortlog",
                    "unpack-objects",
                    "index-pack",
                    "check-ignore",
                    "name-rev",
                ]
                .contains(&a.as_str())
            });
            if reads {
                let mut data = Vec::new();
                let _ = std::io::stdin().read_to_end(&mut data);
                options = options.stdin(data);
            }
        }
        match bash.exec_with_options("git \"$@\"", options).await {
            Ok(result) => {
                let _ = std::io::stderr().write_all(result.stderr.as_bytes());
                let _ = std::io::stdout().write_all(result.stdout.as_bytes());
                result.exit_code
            }
            Err(error) => {
                eprintln!("fatal: {error}");
                128
            }
        }
    })
}

#[cfg(feature = "http_client")]
#[path = "common/curl.rs"]
mod curl;
