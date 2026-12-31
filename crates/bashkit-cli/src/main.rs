// Decision: keep network default-deny in CLI mode. --http-allow-all is explicit
// opt-in for trusted scripts only; --no-http remains for symmetry with other
// feature toggles.
// Decision: keep one-shot CLI on a current-thread runtime for lower cold-start.
// Decision: interactive mode uses the typed Interactive execution profile
// because users have terminal control (Ctrl-C) and expect long-running sessions.
// One-shot command/script mode uses sandboxed defaults unless explicitly overridden
// by flags to avoid unbounded hangs for wrapper/automation usage.
// Decision: interactive mode uses rustyline for line editing — lightweight, MIT,
// no heavy deps (no SQLite, no crossterm). Multiline via parse error detection.
// See knowledge/integrations/interactive-shell.md
// Decision: CLI enables embedded Python by default when compiled in. This is an
// explicit CLI builder opt-in, not ambient process environment inheritance.

//! Bashkit CLI - Command line interface for virtual bash execution
//!
//! Usage:
//!   bashkit -c 'echo hello'        # Execute a command string
//!   bashkit script.sh              # Execute a script file
//!   bashkit                        # Interactive REPL

#[cfg(feature = "interactive")]
mod interactive;
#[cfg(feature = "interactive")]
mod prompt;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use std::{
    ffi::OsStr,
    io::IsTerminal,
    path::{Path, PathBuf},
};
use tokio::runtime::Builder;

/// Cap on stdin slurped from the host before execution. Large inputs belong in
/// a mounted file; holding an unbounded stream in memory is a DoS surface.
const MAX_STDIN_BYTES: usize = 10 * 1024 * 1024;

#[cfg(feature = "python")]
const PYTHON_INPROCESS_OPT_IN_ENV: &str = "BASHKIT_ALLOW_INPROCESS_PYTHON";

#[cfg(feature = "sqlite")]
const SQLITE_INPROCESS_OPT_IN_ENV: &str = "BASHKIT_ALLOW_INPROCESS_SQLITE";

const REMOVED_MCP_COMMAND: &str = "mcp";

/// Bashkit - Virtual bash interpreter
#[derive(Parser, Debug)]
#[command(name = "bashkit")]
#[command(author, version, about, long_about = None)]
struct Args {
    /// Resource-policy profile (defaults to standard, or interactive in REPL mode)
    #[arg(long, value_enum)]
    profile: Option<CliProfile>,

    /// Execute the given command string
    #[arg(short = 'c')]
    command: Option<String>,

    /// Script file to execute
    #[arg()]
    script: Option<PathBuf>,

    /// Arguments to pass to the script
    #[arg(trailing_var_arg = true)]
    args: Vec<String>,

    /// Disable HTTP builtins (curl/wget)
    #[arg(long)]
    no_http: bool,

    /// Enable HTTP builtins with unrestricted outbound access (trusted scripts only)
    #[arg(long, conflicts_with = "no_http")]
    http_allow_all: bool,

    /// Disable git builtin
    #[arg(long)]
    no_git: bool,

    /// Disable python/python3 builtins (Monty, or CPython with `cpython`)
    #[cfg_attr(
        not(any(feature = "python", feature = "cpython")),
        arg(long, hide = true)
    )]
    #[cfg_attr(any(feature = "python", feature = "cpython"), arg(long))]
    no_python: bool,

    /// Disable sqlite/sqlite3 builtin (turso backend, BETA)
    #[cfg_attr(not(feature = "sqlite"), arg(long, hide = true))]
    #[cfg_attr(feature = "sqlite", arg(long))]
    no_sqlite: bool,

    /// Mount a host directory as readonly in the VFS (format: HOST_PATH or HOST_PATH:VFS_PATH)
    ///
    /// Examples:
    ///   --mount-ro /path/to/project           # overlay at VFS root
    ///   --mount-ro /path/to/data:/mnt/data    # mount at /mnt/data
    #[cfg_attr(not(feature = "realfs"), arg(long, hide = true))]
    #[cfg_attr(feature = "realfs", arg(long, value_name = "PATH"))]
    mount_ro: Vec<String>,

    /// Mount a host directory as read-write in the VFS (format: HOST_PATH or HOST_PATH:VFS_PATH)
    ///
    /// WARNING: This breaks the sandbox boundary. Scripts can modify host files.
    ///
    /// Examples:
    ///   --mount-rw /path/to/workspace           # overlay at VFS root
    ///   --mount-rw /path/to/output:/mnt/output  # mount at /mnt/output
    #[cfg_attr(not(feature = "realfs"), arg(long, hide = true))]
    #[cfg_attr(feature = "realfs", arg(long, value_name = "PATH"))]
    mount_rw: Vec<String>,

    /// Mount an MCP server over Streamable HTTP (feature `mcpfs`). Format:
    /// URL for a single-server mount, or NAME=URL (repeatable) for a
    /// multi-server mount like `mcpfs mount DIR --server NAME URL`. The URL's
    /// origin is added to the network allowlist. Requires --mcp-mount.
    ///
    /// Examples:
    ///   --mcp-mount /mcp --mcp https://mcp.example.com/mcp
    ///   --mcp-mount /mcp --mcp docs=https://a/mcp --mcp crm=https://b/mcp
    #[cfg_attr(not(feature = "mcpfs"), arg(long, hide = true))]
    #[cfg_attr(feature = "mcpfs", arg(long, value_name = "[NAME=]URL"))]
    mcp: Vec<String>,

    /// VFS path for --mcp servers (no default, like the mcpfs mountpoint)
    #[cfg_attr(not(feature = "mcpfs"), arg(long, hide = true))]
    #[cfg_attr(feature = "mcpfs", arg(long, value_name = "PATH"))]
    mcp_mount: Option<PathBuf>,

    /// Bearer token for an --mcp server, read from a host environment
    /// variable (format: VAR, or NAME=VAR per named server). Injected below
    /// the sandbox; scripts cannot read it. Like mcpfs `--bearer-token-env`.
    #[cfg_attr(not(feature = "mcpfs"), arg(long, hide = true))]
    #[cfg_attr(feature = "mcpfs", arg(long, value_name = "[NAME=]VAR"))]
    mcp_bearer_env: Vec<String>,

    /// Longest one MCP tool call may take, in seconds (default 5). --timeout
    /// still ends the whole script.
    #[cfg_attr(not(feature = "mcpfs"), arg(long, hide = true))]
    #[cfg_attr(feature = "mcpfs", arg(long, value_name = "SECONDS"))]
    #[arg(value_parser = clap::value_parser!(u64).range(1..))]
    mcp_tool_timeout: Option<u64>,

    /// Longest one MCP resource read may take, in seconds (default 5)
    #[cfg_attr(not(feature = "mcpfs"), arg(long, hide = true))]
    #[cfg_attr(feature = "mcpfs", arg(long, value_name = "SECONDS"))]
    #[arg(value_parser = clap::value_parser!(u64).range(1..))]
    mcp_resource_timeout: Option<u64>,

    /// Longest one HTTP request may take, in seconds (default 30, or 10 with
    /// the hardened profile). `curl --max-time` overrides it for one request.
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=600))]
    http_timeout: Option<u64>,

    /// Most bytes one HTTP answer may bring (default 10 MiB, or 2 MiB with the
    /// hardened profile). A clone of a large repository needs more.
    #[arg(long, value_name = "BYTES", value_parser = clap::value_parser!(u64).range(1..))]
    http_max_response_bytes: Option<u64>,

    /// Maximum number of commands to execute (unlimited for interactive mode)
    #[arg(long)]
    max_commands: Option<usize>,

    /// Maximum iterations for a single loop (unlimited for interactive mode)
    #[arg(long)]
    max_loop_iterations: Option<usize>,

    /// Maximum total loop iterations across all loops (unlimited for interactive mode)
    #[arg(long)]
    max_total_loop_iterations: Option<usize>,

    /// Working memory that the commands of one run may hold at a time
    /// (default 32,000,000). A clone of a large repository needs more.
    #[arg(long, value_name = "BYTES")]
    max_live_intermediate_bytes: Option<u64>,

    /// Largest file in bytes (default 10000000, or 2000000 with the hardened
    /// profile). It also bounds what a script reads from one file of a
    /// mounted host directory.
    #[arg(long, value_name = "BYTES")]
    max_file_size: Option<u64>,

    /// Maximum bytes over all files of the in-memory filesystem
    #[arg(long, value_name = "BYTES")]
    max_total_file_bytes: Option<u64>,

    /// Maximum number of files in the in-memory filesystem
    #[arg(long)]
    max_file_count: Option<u64>,

    /// Execution timeout in seconds (unlimited for interactive mode).
    /// Embedded Python and SQLite runs get the same limit instead of their
    /// default 30 seconds.
    #[arg(long)]
    timeout: Option<u64>,

    /// Do not forward the host's stdin to the script
    ///
    /// One-shot mode reads stdin to EOF before execution when it is not a
    /// terminal. The selected execution timeout also bounds this read.
    #[arg(long)]
    no_stdin: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliProfile {
    Hardened,
    Standard,
    Interactive,
}

impl From<CliProfile> for bashkit::ExecutionProfileName {
    fn from(value: CliProfile) -> Self {
        match value {
            CliProfile::Hardened => Self::Hardened,
            CliProfile::Standard => Self::Standard,
            CliProfile::Interactive => Self::Interactive,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliMode {
    Command,
    Script,
    Interactive,
}

fn build_bash(args: &Args, mode: CliMode) -> bashkit::Bash {
    configure_bash(args, mode).build()
}

fn execution_profile(args: &Args, mode: CliMode) -> bashkit::ExecutionProfile {
    let name = args.profile.map(Into::into).unwrap_or_else(|| {
        if mode == CliMode::Interactive {
            bashkit::ExecutionProfileName::Interactive
        } else {
            bashkit::ExecutionProfileName::Standard
        }
    });
    bashkit::ExecutionProfile::named(name)
}

fn configure_bash(args: &Args, mode: CliMode) -> bashkit::BashBuilder {
    let profile = execution_profile(args, mode);
    let mut limits = profile.execution_limits().clone();
    let mut fs_limits = profile.filesystem_limits().clone();
    let timeout = args.timeout.map(std::time::Duration::from_secs);
    #[cfg(feature = "python")]
    let python_limits = timeout.map(|t| profile.python_limits().clone().max_duration(t));
    #[cfg(feature = "sqlite")]
    let sqlite_limits = timeout.map(|t| profile.sqlite_limits().clone().max_duration(t));
    let mut http_limits = profile.http_limits().clone();
    if let Some(secs) = args.http_timeout {
        http_limits = http_limits.timeout(std::time::Duration::from_secs(secs));
    }
    if let Some(bytes) = args.http_max_response_bytes {
        http_limits = http_limits.max_response_bytes(usize::try_from(bytes).unwrap_or(usize::MAX));
    }
    let mut builder = bashkit::Bash::builder()
        .profile(profile)
        .http_limits(http_limits);

    if args.http_allow_all && !args.no_http {
        builder = builder.network(bashkit::NetworkAllowlist::allow_all());
    }

    if !args.no_git {
        builder = builder.command("git", bashkit_git::Git::new());
    }

    #[cfg(feature = "python")]
    if !args.no_python {
        builder = match python_limits {
            Some(limits) => builder.python_with_limits(limits),
            None => builder.python(),
        };
        builder = builder.env(PYTHON_INPROCESS_OPT_IN_ENV, "1");
    }

    // CPython (wasm) replaces Monty for python/python3 when compiled in.
    #[cfg(feature = "cpython")]
    if !args.no_python {
        builder = match timeout {
            Some(t) => {
                builder.cpython_with_limits(bashkit::CPythonLimits::default().max_duration(t))
            }
            None => builder.cpython(),
        };
    }

    #[cfg(feature = "sqlite")]
    if !args.no_sqlite {
        builder = match sqlite_limits {
            Some(limits) => builder.sqlite_with_limits(limits),
            None => builder.sqlite(),
        };
        builder = builder.env(SQLITE_INPROCESS_OPT_IN_ENV, "1");
    }

    // Add-ons need no flag of their own: they are in the binary only if asked for.
    #[cfg(feature = "markkit")]
    {
        builder = builder.command("markkit", bashkit_markkit::Markkit);
    }
    #[cfg(feature = "fetchkit")]
    {
        builder = builder.command("fetchkit", bashkit_fetchkit::Fetchkit);
    }

    #[cfg(feature = "realfs")]
    {
        builder = apply_real_mounts(builder, &args.mount_ro, &args.mount_rw);
    }

    // Validated in `validate_cli_args`.
    #[cfg(feature = "mcpfs")]
    if let Ok(Some(mcp)) = mcp_config(args) {
        builder = mcp.apply(builder, args.http_allow_all);
    }

    // Flags are explicit per-field overrides on the selected profile.
    if let Some(v) = args.max_commands {
        limits = limits.max_commands(v);
    }
    if let Some(v) = args.max_loop_iterations {
        limits = limits.max_loop_iterations(v);
    }
    if let Some(v) = args.max_total_loop_iterations {
        limits = limits.max_total_loop_iterations(v);
    }
    if let Some(v) = args.max_live_intermediate_bytes {
        limits = limits.max_live_intermediate_bytes(v);
    }
    if let Some(timeout) = timeout {
        limits = limits.timeout(timeout);
    }
    builder = builder.limits(limits);

    if let Some(v) = args.max_file_size {
        fs_limits = fs_limits.max_file_size(v);
    }
    if let Some(v) = args.max_total_file_bytes {
        fs_limits = fs_limits.max_total_bytes(v);
    }
    if let Some(v) = args.max_file_count {
        fs_limits = fs_limits.max_file_count(v);
    }
    builder = builder.filesystem_limits(fs_limits);

    // As for any program: `[ -t 1 ]`, and tools print line by line to a terminal
    // and in blocks to a pipe or a file.
    let interactive = mode == CliMode::Interactive;
    builder = builder
        .tty(0, interactive || std::io::stdin().is_terminal())
        .tty(1, interactive || std::io::stdout().is_terminal())
        .tty(2, interactive || std::io::stderr().is_terminal());

    builder
}

fn cli_mode(args: &Args) -> CliMode {
    if args.command.is_some() {
        CliMode::Command
    } else if args.script.is_some() {
        CliMode::Script
    } else {
        CliMode::Interactive
    }
}

/// `--mcp`, `--mcp-mount` and `--mcp-bearer-env`, parsed.
#[cfg(feature = "mcpfs")]
#[cfg_attr(test, derive(Debug))]
struct McpConfig {
    path: PathBuf,
    /// (name, url, bearer token); name is None for a single-server mount.
    servers: Vec<(Option<String>, String, Option<String>)>,
    limits: bashkit::McpLimits,
}

#[cfg(feature = "mcpfs")]
impl McpConfig {
    fn apply(self, mut builder: bashkit::BashBuilder, allow_all: bool) -> bashkit::BashBuilder {
        if !allow_all {
            let mut allowlist = bashkit::NetworkAllowlist::new();
            for (_, url, _) in &self.servers {
                allowlist = allowlist.allow(url.clone());
            }
            // THREAT[TM-MCP-008]: a server on this machine is reachable when
            // nothing else is, so no public name can be pointed at it.
            if self.servers.iter().all(|(_, url, _)| is_loopback(url)) {
                allowlist = allowlist.block_private_ips(false);
            }
            builder = builder.network(allowlist);
        }
        let single = self.servers.len() == 1 && self.servers[0].0.is_none();
        let mut mount = bashkit::McpMount::new();
        for (name, url, token) in self.servers {
            if let Some(token) = token {
                builder = builder.credential(&url, bashkit::Credential::bearer(token));
            }
            let server = bashkit::McpServer::http(name.unwrap_or_default(), url);
            mount = if single {
                bashkit::McpMount::single(server)
            } else {
                mount.server(server)
            };
        }
        builder.mcp_mount(self.path, mount.limits(self.limits))
    }
}

/// Whether `url` names this machine: `localhost` or a loopback address.
/// Anything unusual in the authority (user info, a backslash) does not count.
#[cfg(feature = "mcpfs")]
fn is_loopback(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    };
    host.eq_ignore_ascii_case("localhost")
        || host == "[::1]"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Any `--mcp-*` option that only makes sense with an `--mcp` server.
fn has_mcp_options(args: &Args) -> bool {
    args.mcp_mount.is_some()
        || !args.mcp_bearer_env.is_empty()
        || args.mcp_tool_timeout.is_some()
        || args.mcp_resource_timeout.is_some()
}

#[cfg(feature = "mcpfs")]
fn mcp_config(args: &Args) -> Result<Option<McpConfig>> {
    if args.mcp.is_empty() {
        if has_mcp_options(args) {
            bail!("--mcp-* options need at least one --mcp server");
        }
        return Ok(None);
    }
    let Some(path) = args.mcp_mount.clone() else {
        bail!("--mcp needs --mcp-mount PATH (there is no default mount path)");
    };
    if args.no_http {
        bail!("--mcp needs HTTP; remove --no-http");
    }
    let mut servers = Vec::new();
    for spec in &args.mcp {
        // NAME=URL when `=` comes before the scheme; a bare URL may contain `=`.
        let (name, url) = match spec.split_once('=') {
            Some((name, url)) if !name.contains("://") => (Some(name.to_string()), url),
            _ => (None, spec.as_str()),
        };
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            bail!("--mcp {spec}: expected an http(s) URL");
        }
        if name
            .as_deref()
            .is_some_and(|n| n.is_empty() || n.contains('/'))
        {
            bail!("--mcp {spec}: invalid server name");
        }
        servers.push((name, url.to_string(), None));
    }
    let unnamed = servers.iter().filter(|(name, ..)| name.is_none()).count();
    if unnamed > 0 && servers.len() > 1 {
        bail!("name every server (--mcp NAME=URL) when mounting more than one");
    }
    let count = servers.len();
    for spec in &args.mcp_bearer_env {
        let (name, var) = match spec.split_once('=') {
            Some((name, var)) => (Some(name), var),
            None => (None, spec.as_str()),
        };
        let token = std::env::var(var)
            .map_err(|_| anyhow::anyhow!("--mcp-bearer-env {spec}: ${var} is not set"))?;
        let server = servers
            .iter_mut()
            .find(|(n, ..)| name.is_none_or(|name| n.as_deref() == Some(name)))
            .filter(|_| name.is_some() || count == 1)
            .ok_or_else(|| anyhow::anyhow!("--mcp-bearer-env {spec}: no matching --mcp server"))?;
        server.2 = Some(token);
    }
    let mut limits = bashkit::McpLimits::default();
    if let Some(secs) = args.mcp_tool_timeout {
        limits.tool_timeout = std::time::Duration::from_secs(secs);
    }
    if let Some(secs) = args.mcp_resource_timeout {
        limits.resource_timeout = std::time::Duration::from_secs(secs);
    }
    Ok(Some(McpConfig {
        path,
        servers,
        limits,
    }))
}

fn validate_cli_args(args: &Args) -> Result<()> {
    #[cfg(feature = "mcpfs")]
    mcp_config(args)?;
    #[cfg(not(feature = "mcpfs"))]
    if !args.mcp.is_empty() || has_mcp_options(args) {
        bail!("--mcp needs a bashkit build with the `mcpfs` feature");
    }

    if args.command.is_none()
        && args
            .script
            .as_deref()
            .is_some_and(is_bare_removed_mcp_command)
    {
        bail!(
            "the `bashkit mcp` MCP server command was removed; use `bashkit ./mcp` to execute a script named `mcp`"
        );
    }

    Ok(())
}

fn is_bare_removed_mcp_command(script: &Path) -> bool {
    script.as_os_str() == OsStr::new(REMOVED_MCP_COMMAND)
}

/// Parse mount specs (HOST_PATH or HOST_PATH:VFS_PATH) and apply to builder.
#[cfg(feature = "realfs")]
fn apply_real_mounts(
    mut builder: bashkit::BashBuilder,
    ro_mounts: &[String],
    rw_mounts: &[String],
) -> bashkit::BashBuilder {
    // Important decision: explicit CLI mount flags are the user's allowlist.
    // The library keeps sensitive host paths closed by default for embedders;
    // the CLI turns each requested host path into an audit-visible allow entry.
    let allowed_mount_paths = ro_mounts
        .iter()
        .chain(rw_mounts)
        .map(|spec| spec.split_once(':').map_or(spec.as_str(), |(host, _)| host))
        .collect::<Vec<_>>();
    if !allowed_mount_paths.is_empty() {
        builder = builder.allowed_mount_paths(allowed_mount_paths);
    }

    for spec in ro_mounts {
        if let Some((host, vfs)) = spec.split_once(':') {
            builder = builder.mount_real_readonly_at(host, vfs);
        } else {
            builder = builder.mount_real_readonly(spec);
        }
    }
    for spec in rw_mounts {
        if let Some((host, vfs)) = spec.split_once(':') {
            builder = builder.mount_real_readwrite_at(host, vfs);
        } else {
            builder = builder.mount_real_readwrite(spec);
        }
    }
    builder
}

/// Format a panic payload into a sanitized error message.
// THREAT[TM-INF-021]: No file paths, line numbers, or dependency versions in output.
fn format_panic_message(payload: &dyn std::any::Any) -> String {
    let msg = if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected error".to_string()
    };
    format!("bashkit: internal error: {msg}")
}

// Per-VM Monty memory metering (see bashkit::MeteredAllocator).
#[cfg(feature = "python")]
#[global_allocator]
static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;

fn main() -> Result<()> {
    // THREAT[TM-INF-021]: Suppress stack backtraces to prevent information disclosure.
    // Custom panic hook emits a sanitized message without file paths, line numbers,
    // or dependency versions that could be exploited by attackers.
    std::panic::set_hook(Box::new(|info| {
        eprintln!("{}", format_panic_message(info.payload()));
    }));

    let args = Args::parse();
    validate_cli_args(&args)?;

    let mode = cli_mode(&args);
    match mode {
        CliMode::Command | CliMode::Script => {
            let exit_code = run_oneshot(args, mode)?;
            std::process::exit(exit_code);
        }
        CliMode::Interactive => {
            #[cfg(feature = "interactive")]
            {
                let exit_code = run_interactive(args, mode)?;
                std::process::exit(exit_code);
            }
            #[cfg(not(feature = "interactive"))]
            {
                eprintln!("bashkit: interactive mode requires the 'interactive' feature");
                eprintln!("Rebuild with: cargo build -p bashkit-cli --features interactive");
                std::process::exit(1);
            }
        }
    }
}

#[cfg(feature = "interactive")]
fn run_interactive(args: Args, mode: CliMode) -> Result<i32> {
    use std::sync::Arc;

    let exit_state = Arc::new(interactive::ExitState::new());
    let es = Arc::clone(&exit_state);
    let bash = configure_bash(&args, mode)
        .on_exit(Box::new(move |event| {
            es.code
                .store(event.code, std::sync::atomic::Ordering::Relaxed);
            es.requested
                .store(true, std::sync::atomic::Ordering::Release);
            bashkit::hooks::HookAction::Continue(event)
        }))
        .build();

    Builder::new_current_thread()
        .enable_all()
        .build()
        .context("Failed to build interactive runtime")?
        .block_on(interactive::run(bash, exit_state))
}

/// Read the host's stdin for the script to consume.
///
/// Only called when stdin is not a terminal, so an interactive
/// `bashkit -c 'echo hi'` never blocks waiting for input. Bash reads stdin
/// lazily, when a command asks for it; the interpreter takes its stdin up
/// front, so this reads to EOF before execution starts (L-CLI-002).
/// The selected execution timeout bounds the read so an idle or trickling
/// producer cannot stall a worker indefinitely (TM-DOS-108).
///
// THREAT[TM-DOS-108]: bound both bytes and wall-clock time. The reader thread
// may remain blocked after timeout, but returning from the CLI terminates it.
fn read_host_stdin(timeout: std::time::Duration) -> Result<Vec<u8>> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("bashkit-stdin".into())
        .spawn(move || {
            let _ = sender.send(read_host_stdin_blocking());
        })
        .context("Failed to start stdin reader")?;

    match receiver.recv_timeout(timeout) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => bail!(
            "stdin read timed out after {timeout:?}; close stdin, increase --timeout, or use --no-stdin"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            bail!("stdin reader stopped unexpectedly")
        }
    }
}

fn read_host_stdin_blocking() -> Result<Vec<u8>> {
    use std::io::Read;

    let mut buf = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_STDIN_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .context("Failed to read stdin")?;
    if buf.len() > MAX_STDIN_BYTES {
        bail!(
            "stdin exceeds the {} MiB limit; redirect from a file inside a mount instead",
            MAX_STDIN_BYTES / (1024 * 1024)
        );
    }
    Ok(buf)
}

/// Split the parsed arguments into `$0` and the positional parameters.
///
/// Matches bash: after `-c 'script'` the first trailing argument becomes `$0`
/// and the rest are `$1`…; for a script file, `$0` is the script path and every
/// trailing argument is positional. Both cases read the same two clap slots,
/// because the first non-flag token always lands in `script` — the script path
/// in script mode, the `$0` override in command mode — and everything after it
/// lands in `args`.
fn split_invocation_args(args: &Args) -> (Option<String>, Vec<String>) {
    (
        args.script.as_ref().map(|p| p.display().to_string()),
        args.args.clone(),
    )
}

/// Build the per-execution options: positional parameters, `$0`, and stdin.
fn exec_options(args: &Args, timeout: std::time::Duration) -> Result<bashkit::ExecOptions> {
    let mut options = bashkit::ExecOptions::new();

    // Left unset when there is nothing to install, so `$0` keeps its default
    // instead of being overwritten with an empty name.
    let (arg0, positional) = split_invocation_args(args);
    if let Some(arg0) = arg0 {
        options = options.arg0(arg0);
    }
    if !positional.is_empty() {
        options = options.positional(positional);
    }

    if !args.no_stdin && !std::io::stdin().is_terminal() {
        options = options.stdin(read_host_stdin(timeout)?);
    }

    Ok(options)
}

// Flush each accepted chunk: standard output can buffer a partial line even
// when its async write has completed. CLI output must be observable immediately.
async fn write_output_chunk<W: tokio::io::AsyncWrite + Unpin>(
    mut writer: W,
    bytes: Vec<u8>,
) -> bashkit::Result<()> {
    use tokio::io::AsyncWriteExt;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

fn run_oneshot(args: Args, mode: CliMode) -> Result<i32> {
    Builder::new_current_thread()
        .enable_all()
        .build()
        .context("Failed to build CLI runtime")?
        .block_on(async move {
            let stdin_timeout = args
                .timeout
                .map(std::time::Duration::from_secs)
                .unwrap_or_else(|| execution_profile(&args, mode).execution_limits().timeout);
            let mut bash = build_bash(&args, mode);
            let options = exec_options(&args, stdin_timeout)?;

            let (script, context) = match (&args.command, &args.script) {
                (Some(cmd), _) => (cmd.clone(), "Failed to execute command"),
                (None, Some(path)) => {
                    let script = std::fs::read_to_string(path)
                        .with_context(|| format!("Failed to read script: {}", path.display()))?;
                    (script, "Failed to execute script")
                }
                (None, None) => unreachable!("run_oneshot called for non-executable mode"),
            };

            // Boxed: the exec future is large, and `block_on` keeps this block on
            // the main thread's stack, which the recursion limit is sized
            // against (TM-DOS-020, two-MiB stack check in cli_oneshot).
            let result = match bash
                .execute(&script)
                .options(options)
                .stdout_fn(|bytes| write_output_chunk(tokio::io::stdout(), bytes))
                .stderr_fn(|bytes| write_output_chunk(tokio::io::stderr(), bytes))
                .await
            {
                Ok(result) => result,
                // Like bash: a syntax error with nothing runnable before it is
                // reported on stderr and exits 2 (the partial-run case already
                // returns exit 2 from the library).
                Err(e @ bashkit::Error::Parse { .. }) => {
                    // Named like bash: `bash: -c: line 1: ...` or `script.sh: line 1: ...`.
                    let arg0 = args.script.as_ref().map(|p| p.display().to_string());
                    let who = match (&args.command, arg0) {
                        (None, Some(path)) => path,
                        (_, arg0) => format!("{}: -c", arg0.as_deref().unwrap_or("bash")),
                    };
                    let report = e
                        .syntax_report(&who, &script)
                        .unwrap_or_else(|| format!("bash: syntax error: {e}\n"));
                    eprint!("{report}");
                    return Ok(2);
                }
                Err(e) => return Err(anyhow::Error::new(e).context(context)),
            };

            // Output already reached the terminal through the streaming
            // writers — printing `result.stdout` here would duplicate it.
            Ok(result.exit_code)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[cfg(feature = "mcpfs")]
    use std::time::Duration;

    #[cfg(feature = "mcpfs")]
    fn mcp(args: &[&str]) -> Result<Option<McpConfig>> {
        let mut argv = vec!["bashkit"];
        argv.extend_from_slice(args);
        argv.extend(["-c", "true"]);
        mcp_config(&Args::parse_from(argv))
    }

    #[cfg(feature = "mcpfs")]
    #[test]
    fn mcp_flags_parse_single_and_named_servers() {
        let single = mcp(&["--mcp-mount", "/mcp", "--mcp", "https://a.example/mcp?x=1"])
            .unwrap()
            .unwrap();
        assert_eq!(single.path, PathBuf::from("/mcp"));
        assert_eq!(
            single.servers,
            [(None, "https://a.example/mcp?x=1".to_string(), None)]
        );

        let multi = mcp(&[
            "--mcp-mount",
            "/mcp",
            "--mcp",
            "docs=https://a.example/mcp",
            "--mcp",
            "crm=http://b.example/mcp",
            "--mcp-bearer-env",
            "crm=HOME",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(multi.servers[0].0.as_deref(), Some("docs"));
        assert_eq!(multi.servers[0].2, None);
        assert_eq!(multi.servers[1].2, std::env::var("HOME").ok());
    }

    #[cfg(feature = "mcpfs")]
    #[test]
    fn mcp_timeout_flags_set_the_mount_limits() {
        let server = ["--mcp-mount", "/mcp", "--mcp", "https://a.example/mcp"];
        let defaults = mcp(&server).unwrap().unwrap().limits;
        assert_eq!(defaults.tool_timeout, Duration::from_secs(5));
        assert_eq!(defaults.resource_timeout, Duration::from_secs(5));

        let mut args = server.to_vec();
        args.extend(["--mcp-tool-timeout", "90", "--mcp-resource-timeout", "20"]);
        let set = mcp(&args).unwrap().unwrap().limits;
        assert_eq!(set.tool_timeout, Duration::from_secs(90));
        assert_eq!(set.resource_timeout, Duration::from_secs(20));

        let alone = mcp(&["--mcp-tool-timeout", "90"]).err().unwrap();
        assert!(alone.to_string().contains("at least one --mcp"));
    }

    #[test]
    fn request_timeouts_are_bounded() {
        for (value, ok) in [("1", true), ("600", true), ("0", false), ("601", false)] {
            let args = Args::try_parse_from(["bashkit", "--http-timeout", value, "-c", "true"]);
            assert_eq!(args.is_ok(), ok, "{value}");
        }
    }

    #[tokio::test]
    async fn http_timeout_cuts_a_silent_server() {
        // Connections queue in the backlog and are never answered.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let args = Args::parse_from(["bashkit", "--http-timeout", "1", "-c", "true"]);
        let allowlist = bashkit::NetworkAllowlist::new()
            .allow(&url)
            .block_private_ips(false);
        let mut bash = configure_bash(&args, CliMode::Command)
            .network(allowlist)
            .build();
        let start = std::time::Instant::now();
        let result = bash.exec(&format!("curl -s {url}/slow")).await.unwrap();
        assert_eq!(result.exit_code, 28, "{}", result.stderr);
        assert!(start.elapsed().as_secs() < 10);
    }

    #[tokio::test]
    async fn http_answers_are_bounded() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for client in server.incoming().take(2) {
                let mut client = client.unwrap();
                let _ = client.read(&mut [0; 4096]);
                let head = "HTTP/1.1 200 OK\r\nContent-Length: 5000\r\nConnection: close\r\n\r\n";
                let _ = client.write_all(format!("{head}{}", "x".repeat(5000)).as_bytes());
            }
        });
        for (limit, ok) in [("4999", false), ("5000", true)] {
            let args = ["bashkit", "--http-max-response-bytes", limit, "-c", "true"];
            let allowlist = bashkit::NetworkAllowlist::new()
                .allow(&url)
                .block_private_ips(false);
            let mut bash = configure_bash(&Args::parse_from(args), CliMode::Command)
                .network(allowlist)
                .build();
            let result = bash.exec(&format!("curl -s {url}/")).await.unwrap();
            assert_eq!(result.exit_code == 0, ok, "{limit}: {}", result.stderr);
        }
    }

    #[cfg(feature = "mcpfs")]
    #[test]
    fn mcp_loopback_urls_are_recognized() {
        for (url, expected) in [
            ("http://127.0.0.1:8808/mcp", true),
            ("http://127.9.9.9", true),
            ("http://localhost:3000/mcp", true),
            ("http://LOCALHOST?x=1", true),
            ("http://[::1]:3000/mcp", true),
            ("http://[::1]", true),
            ("https://mcp.example.com/mcp", false),
            ("http://localhost.example.com/", false),
            ("http://127.0.0.1.example.com/", false),
            ("http://127.0.0.1@example.com/", false),
            ("http://localhost:80@example.com/", false),
            ("http://example.com\\@127.0.0.1/", false),
            ("http://example.com/?u=http://127.0.0.1/", false),
            ("http://10.0.0.1/mcp", false),
            ("http://169.254.169.254/", false),
            ("http://0.0.0.0/", false),
            ("127.0.0.1", false),
        ] {
            assert_eq!(is_loopback(url), expected, "{url}");
        }
    }

    /// `--mcp` with a server on this machine opens its URL and nothing else.
    #[cfg(feature = "mcpfs")]
    #[tokio::test]
    async fn a_local_mcp_server_is_reachable_alone() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", server.local_addr().unwrap());
        let other_url = format!("http://{}/mcp", other.local_addr().unwrap());
        std::thread::spawn(move || {
            for socket in server.incoming() {
                let mut socket = socket.unwrap();
                let _ = socket.read(&mut [0; 4096]);
                let _ = socket.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nhi",
                );
            }
        });
        let bash = |more: &[&str]| {
            let mut args = vec!["bashkit", "--mcp-mount", "/mcp", "-c", "true"];
            args.extend(more);
            configure_bash(&Args::parse_from(args), CliMode::Command).build()
        };
        let get = format!("curl -s {url}");
        let local = format!("a={url}");

        let mut alone = bash(&["--mcp", &url]);
        assert_eq!(alone.exec(&get).await.unwrap().stdout, "hi");
        let denied = alone.exec(&format!("curl -s {other_url}")).await.unwrap();
        assert_ne!(denied.exit_code, 0);

        for more in [
            &["--mcp", &local, "--mcp", "b=https://b.example/mcp"][..],
            &["--mcp", &url, "--http-allow-all"][..],
        ] {
            let result = bash(more).exec(&get).await.unwrap();
            assert_ne!(result.exit_code, 0, "{more:?}");
            assert_eq!(result.stdout, "", "{more:?}");
        }
    }

    #[cfg(feature = "mcpfs")]
    #[test]
    fn mcp_flags_reject_bad_combinations() {
        for (args, error) in [
            (&["--mcp", "https://a/mcp"][..], "--mcp-mount"),
            (&["--mcp-mount", "/mcp"][..], "at least one --mcp"),
            (
                &["--mcp-mount", "/mcp", "--mcp", "ftp://a"][..],
                "http(s) URL",
            ),
            (
                &[
                    "--mcp-mount",
                    "/mcp",
                    "--mcp",
                    "https://a",
                    "--mcp",
                    "b=https://b",
                ][..],
                "name every server",
            ),
            (
                &["--mcp-mount", "/mcp", "--mcp", "https://a", "--no-http"][..],
                "--no-http",
            ),
            (
                &[
                    "--mcp-mount",
                    "/mcp",
                    "--mcp",
                    "a=https://a",
                    "--mcp",
                    "b=https://b",
                    "--mcp-bearer-env",
                    "HOME",
                ][..],
                "no matching",
            ),
            (
                &[
                    "--mcp-mount",
                    "/mcp",
                    "--mcp",
                    "https://a",
                    "--mcp-bearer-env",
                    "BASHKIT_TEST_UNSET_VAR_X",
                ][..],
                "is not set",
            ),
        ] {
            let err = mcp(args).err().map(|e| e.to_string()).unwrap_or_default();
            assert!(err.contains(error), "{args:?}: {err}");
        }
        assert!(mcp(&[]).unwrap().is_none());
    }

    #[test]
    fn parse_disable_flags() {
        let args = Args::parse_from([
            "bashkit",
            "--no-http",
            "--no-git",
            "--no-python",
            "-c",
            "echo hi",
        ]);
        assert!(args.no_http);
        assert!(!args.http_allow_all);
        assert!(args.no_git);
        assert!(args.no_python);
    }

    #[test]
    fn defaults_keep_http_disabled() {
        let args = Args::parse_from(["bashkit", "-c", "echo hi"]);
        assert!(!args.no_http);
        assert!(!args.http_allow_all);
        assert!(!args.no_git);
        assert!(!args.no_python);
    }

    #[test]
    fn parse_http_allow_all_flag() {
        let args = Args::parse_from(["bashkit", "--http-allow-all", "-c", "curl --help"]);
        assert!(args.http_allow_all);
        assert!(!args.no_http);
    }

    #[test]
    fn cli_mode_detects_command() {
        let args = Args::parse_from(["bashkit", "-c", "echo hi"]);
        assert_eq!(cli_mode(&args), CliMode::Command);
    }

    #[test]
    fn cli_mode_detects_script() {
        let args = Args::parse_from(["bashkit", "script.sh"]);
        assert_eq!(cli_mode(&args), CliMode::Script);
    }

    #[test]
    fn validate_cli_args_rejects_removed_mcp_command() {
        let args = Args::parse_from(["bashkit", "mcp"]);
        let err = validate_cli_args(&args).expect_err("bare mcp should be rejected");
        assert!(
            err.to_string().contains("MCP server command was removed"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn validate_cli_args_allows_explicit_mcp_script_path() {
        let args = Args::parse_from(["bashkit", "./mcp"]);
        validate_cli_args(&args).expect("explicit mcp path is a script");
        assert_eq!(cli_mode(&args), CliMode::Script);
        assert_eq!(args.script, Some(PathBuf::from("./mcp")));
    }

    #[test]
    fn cli_mode_falls_back_to_interactive() {
        let args = Args::parse_from(["bashkit"]);
        assert_eq!(cli_mode(&args), CliMode::Interactive);
    }

    #[cfg(feature = "python")]
    #[tokio::test]
    async fn python_enabled_by_default() {
        let args = Args::parse_from(["bashkit", "-c", "python --version"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("python --version").await.expect("exec");
        assert_ne!(result.stderr, "python: command not found\n");
    }

    #[cfg(feature = "python")]
    #[tokio::test]
    async fn python_code_runs_by_default() {
        let args = Args::parse_from(["bashkit", "-c", "python -c 'print(2 + 2)'"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("python -c 'print(2 + 2)'").await.expect("exec");
        assert_eq!(result.stdout, "4\n");
        assert_eq!(result.stderr, "");
        assert_eq!(result.exit_code, 0);
    }

    #[cfg(feature = "python")]
    #[tokio::test]
    async fn python_can_be_disabled() {
        let args = Args::parse_from(["bashkit", "--no-python", "-c", "python --version"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("python --version").await.expect("exec");
        assert!(result.stderr.contains("command not found"));
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_enabled_by_default() {
        // The CLI default-builds with `sqlite` and auto-injects the runtime
        // opt-in env var, so a fresh `sqlite :memory: 'SELECT 1'` works
        // without further configuration.
        let args = Args::parse_from(["bashkit", "-c", "sqlite :memory: 'SELECT 1'"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("sqlite :memory: 'SELECT 1'").await.expect("exec");
        assert_eq!(result.exit_code, 0, "stderr: {}", result.stderr);
        assert_eq!(result.stdout.trim(), "1");
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_can_be_disabled() {
        let args = Args::parse_from(["bashkit", "--no-sqlite", "-c", "sqlite :memory: 'SELECT 1'"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("sqlite :memory: 'SELECT 1'").await.expect("exec");
        assert!(result.stderr.contains("command not found"));
    }

    #[tokio::test]
    async fn git_enabled_by_default() {
        let args = Args::parse_from(["bashkit", "-c", "git init /repo"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("git init /repo").await.expect("exec");
        assert_eq!(result.exit_code, 0);
    }

    #[tokio::test]
    async fn git_can_be_disabled() {
        let args = Args::parse_from(["bashkit", "--no-git", "-c", "git init /repo"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("git init /repo").await.expect("exec");
        assert!(result.stderr.contains("command not found"));
    }

    #[tokio::test]
    async fn http_disabled_by_default() {
        let args = Args::parse_from(["bashkit", "-c", "curl https://example.com"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("curl https://example.com").await.expect("exec");
        assert!(result.stderr.contains("network access not configured"));
    }

    #[tokio::test]
    async fn http_can_be_enabled_explicitly() {
        let args = Args::parse_from([
            "bashkit",
            "--http-allow-all",
            "-c",
            "curl https://example.com",
        ]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("curl https://example.com").await.expect("exec");
        assert!(!result.stderr.contains("not configured"));
    }

    #[tokio::test]
    async fn all_disabled_still_runs_basic_commands() {
        let args = Args::parse_from([
            "bashkit",
            "--no-http",
            "--no-git",
            "--no-python",
            "-c",
            "echo works",
        ]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("echo works").await.expect("exec");
        assert_eq!(result.stdout, "works\n");
        assert_eq!(result.exit_code, 0);
    }

    #[test]
    fn run_oneshot_executes_command_on_current_thread_runtime() {
        // Output goes straight to the process streams now, so the assertion
        // here is the exit code; `tests/cli_oneshot.rs` covers what is printed.
        let args = Args::parse_from([
            "bashkit",
            "--no-http",
            "--no-git",
            "--no-stdin",
            "-c",
            "echo works",
        ]);
        assert_eq!(run_oneshot(args, CliMode::Command).expect("run"), 0);
    }

    #[test]
    fn command_mode_takes_arg0_from_the_first_trailing_arg() {
        let args = Args::parse_from(["bashkit", "-c", "echo hi", "myname", "a", "b"]);
        let (arg0, positional) = split_invocation_args(&args);
        assert_eq!(arg0.as_deref(), Some("myname"));
        assert_eq!(positional, vec!["a", "b"]);
    }

    #[test]
    fn command_mode_without_trailing_args_leaves_arg0_unset() {
        let args = Args::parse_from(["bashkit", "-c", "echo hi"]);
        let (arg0, positional) = split_invocation_args(&args);
        assert_eq!(arg0, None);
        assert!(positional.is_empty());
    }

    #[test]
    fn script_mode_uses_the_script_path_as_arg0() {
        let args = Args::parse_from(["bashkit", "run.sh", "a", "b"]);
        let (arg0, positional) = split_invocation_args(&args);
        assert_eq!(arg0.as_deref(), Some("run.sh"));
        assert_eq!(positional, vec!["a", "b"]);
    }

    #[test]
    fn parse_no_stdin_flag() {
        let args = Args::parse_from(["bashkit", "--no-stdin", "-c", "cat"]);
        assert!(args.no_stdin);
        assert!(!Args::parse_from(["bashkit", "-c", "cat"]).no_stdin);
    }

    #[cfg(feature = "realfs")]
    #[test]
    fn parse_mount_flags() {
        let args = Args::parse_from([
            "bashkit",
            "--mount-ro",
            "/tmp/data:/mnt/data",
            "--mount-rw",
            "/tmp/out",
            "-c",
            "echo hi",
        ]);
        assert_eq!(args.mount_ro, vec!["/tmp/data:/mnt/data"]);
        assert_eq!(args.mount_rw, vec!["/tmp/out"]);
    }

    #[cfg(feature = "realfs")]
    #[tokio::test]
    async fn mount_ro_reads_host_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("test.txt"), "from host\n").unwrap();
        let spec = format!("{}:/mnt/data", dir.path().display());

        let args = Args::parse_from([
            "bashkit",
            "--mount-ro",
            &spec,
            "-c",
            "cat /mnt/data/test.txt",
        ]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = bash.exec("cat /mnt/data/test.txt").await.expect("exec");
        assert_eq!(result.stdout, "from host\n");
    }

    #[cfg(feature = "realfs")]
    #[tokio::test]
    async fn mount_rw_writes_host_files() {
        let dir = tempfile::tempdir().unwrap();
        let spec = format!("{}:/mnt/out", dir.path().display());

        let args = Args::parse_from([
            "bashkit",
            "--mount-rw",
            &spec,
            "-c",
            "echo result > /mnt/out/r.txt",
        ]);
        let mut bash = build_bash(&args, CliMode::Command);
        bash.exec("echo result > /mnt/out/r.txt")
            .await
            .expect("exec");

        let content = std::fs::read_to_string(dir.path().join("r.txt")).unwrap();
        assert_eq!(content, "result\n");
    }

    #[cfg(feature = "realfs")]
    #[test]
    fn panic_message_str_payload() {
        let msg = format_panic_message(&"something went wrong" as &dyn std::any::Any);
        assert_eq!(msg, "bashkit: internal error: something went wrong");
        assert!(!msg.contains(".rs:"));
        assert!(!msg.contains("cargo"));
    }

    #[test]
    fn panic_message_string_payload() {
        let payload = String::from("Formatting argument out of range");
        let msg = format_panic_message(&payload as &dyn std::any::Any);
        assert_eq!(
            msg,
            "bashkit: internal error: Formatting argument out of range"
        );
    }

    #[test]
    fn panic_message_unknown_payload() {
        let payload = 42i32;
        let msg = format_panic_message(&payload as &dyn std::any::Any);
        assert_eq!(msg, "bashkit: internal error: unexpected error");
    }

    #[tokio::test]
    async fn command_mode_enforces_default_loop_limit() {
        let args = Args::parse_from(["bashkit", "-c", "while true; do :; done"]);
        let mut bash = build_bash(&args, CliMode::Command);
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            bash.exec("while true; do :; done"),
        )
        .await
        .expect("command mode should enforce bounded limits");
        let err = result.expect_err("exec should fail with a resource limit");
        let msg = err.to_string();
        assert!(
            msg.contains("maximum command count")
                || msg.contains("maximum loop iterations")
                || msg.contains("maximum total loop iterations")
        );
    }
}
