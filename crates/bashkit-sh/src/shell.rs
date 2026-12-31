//! The shell itself; `main.rs` says what it is for.

use std::io::{IsTerminal, Read, Write};
use std::sync::Arc;

use bashkit::{
    Bash, BashBuilder, ExecOptions, ExecutionLimits, ExecutionProfile, ExecutionProfileName,
    FileReader, FileSystem, MemoryLimits, async_trait,
};

#[cfg(all(unix, feature = "interactive"))]
#[path = "../../bashkit-cli/src/interactive.rs"]
mod interactive;
#[path = "../../bashkit-cli/src/prompt.rs"]
mod prompt;
#[cfg(target_os = "wasi")]
#[path = "../../bashkit-wasi/src/wasi_fs.rs"]
#[allow(dead_code)]
mod wasi_fs;

/// Largest file that a command reads as a whole (`cat` and others read larger
/// ones in parts). The container's memory limit is the real bound.
#[cfg(unix)]
const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;

/// The interpreter takes a new stack for a command that finds less than 512 KiB
/// left. The first stack may be that small, as Unikraft's is, and then every
/// command and every part of its output would map and unmap one.
#[cfg(unix)]
const STACK: usize = 8 * 1024 * 1024;

pub fn main() {
    std::panic::set_hook(Box::new(|_| eprintln!("sh: internal error")));
    #[cfg(unix)]
    {
        end_on_signals();
        let thread = std::thread::Builder::new().stack_size(STACK);
        // It ends the process itself, unless it panics.
        if let Ok(thread) = thread.spawn(start) {
            let _ = thread.join();
        }
        std::process::exit(126);
    }
    #[cfg(not(unix))]
    start()
}

fn start() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let runtime = {
        let mut b = tokio::runtime::Builder::new_current_thread();
        b.enable_time();
        #[cfg(feature = "http")]
        b.enable_io();
        b.build().expect("runtime")
    };
    let code = match root() {
        Ok(root) => runtime.block_on(run(args, root)),
        Err(e) => fail(&format!("cannot open /: {e}"), 126),
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

fn fail(message: &str, code: i32) -> i32 {
    eprintln!("sh: {message}");
    code
}

/// The kernel drops signals that process 1 has no handler for: without these,
/// `docker stop` waits ten seconds and Ctrl-C does nothing.
#[cfg(unix)]
fn end_on_signals() {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
    let always = Arc::new(std::sync::atomic::AtomicBool::new(true));
    for signal in [SIGTERM, SIGHUP, SIGQUIT, SIGINT] {
        // At a prompt, Ctrl-C belongs to the line editor.
        if signal == SIGINT && at_prompt() {
            continue;
        }
        let _ = signal_hook::flag::register_conditional_shutdown(
            signal,
            128 + signal,
            Arc::clone(&always),
        );
    }
}

/// `sh` alone, or with nothing but `-i`/`-l`, on a terminal.
fn at_prompt() -> bool {
    std::env::args()
        .skip(1)
        .all(|a| matches!(a.as_str(), "-i" | "-l" | "-il" | "-li" | "--login"))
        && std::io::stdin().is_terminal()
}

#[cfg(unix)]
fn root() -> std::io::Result<Arc<dyn FileSystem>> {
    let real = bashkit::RealFs::new("/", bashkit::RealFsMode::ReadWrite)?
        .with_max_read_size(MAX_READ_BYTES);
    let shell = std::env::current_exe().unwrap_or_else(|_| "/bin/sh".into());
    Ok(Arc::new(bashkit::PosixFs::new(crate::root::Root::new(
        real, shell,
    ))))
}

/// The directory that the runtime opened for the container as `/`.
#[cfg(target_os = "wasi")]
fn root() -> std::io::Result<Arc<dyn FileSystem>> {
    std::fs::read_dir("/")?;
    // A module cannot ask where it is.
    let shell = "/bin/sh".into();
    Ok(Arc::new(bashkit::PosixFs::new(crate::root::Root::new(
        wasi_fs::WasiFs::default(),
        shell,
    ))))
}

#[cfg(unix)]
fn working_directory() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_else(|_| "/".into())
}

/// WASI has none; `images/shell/runtimes` says it in `PWD`.
#[cfg(target_os = "wasi")]
fn working_directory() -> std::path::PathBuf {
    std::env::var_os("PWD").map_or_else(|| "/".into(), Into::into)
}

/// No limit on how much data passes through or how long it takes: what a
/// container may use is set on the container. The limits on nesting stay, since
/// they protect the stack.
fn limits() -> ExecutionLimits {
    ExecutionLimits::cli()
        .max_work_units(u64::MAX)
        .max_aggregate_input_bytes(u64::MAX)
        .max_live_intermediate_bytes(u64::MAX)
        .max_stdout_bytes(usize::MAX)
        .max_stderr_bytes(usize::MAX)
        .max_seq_output_bytes(usize::MAX)
        .max_awk_output_bytes(usize::MAX)
        .max_word_split_fields(usize::MAX)
        .max_word_split_bytes(usize::MAX)
}

fn shell(root: Arc<dyn FileSystem>) -> BashBuilder {
    let prompt = at_prompt();
    let mut builder = Bash::builder()
        .profile(ExecutionProfile::named(ExecutionProfileName::Interactive))
        .limits(limits())
        .memory_limits(MemoryLimits::unlimited())
        .fs(root)
        .cwd(working_directory())
        .tty(0, prompt || std::io::stdin().is_terminal())
        .tty(1, prompt || std::io::stdout().is_terminal())
        .tty(2, prompt || std::io::stderr().is_terminal());
    for (name, value) in std::env::vars_os() {
        if let (Ok(name), Ok(value)) = (name.into_string(), value.into_string()) {
            match name.as_str() {
                "HOSTNAME" => builder = builder.hostname(&value),
                "USER" => builder = builder.username(&value),
                _ => {}
            }
            builder = builder.env(name, value);
        }
    }
    #[cfg(feature = "http")]
    {
        builder = builder.network(bashkit::NetworkAllowlist::allow_all());
    }
    #[cfg(feature = "git")]
    {
        builder = builder.command("git", bashkit_git::Git::new());
    }
    builder
}

async fn run(args: Vec<String>, root: Arc<dyn FileSystem>) -> i32 {
    if at_prompt() {
        return at_terminal(root).await;
    }
    let mut options = ExecOptions::new().arg0("sh").positional(args);
    if !std::io::stdin().is_terminal() {
        options = options.stdin_reader(Box::new(Input));
    }
    let mut bash = shell(root).build();
    let result = bash
        .execute(r#"sh "$@""#)
        .options(options)
        .stdout_fn(|bytes| async move { emit(std::io::stdout(), &bytes) })
        .stderr_fn(|bytes| async move { emit(std::io::stderr(), &bytes) })
        .await;
    match result {
        Ok(result) => result.exit_code,
        Err(e) => fail(&e.to_string(), 1),
    }
}

/// The container's stdin, read when a command asks for it: `docker run -i` and
/// containerd can leave it open for good.
struct Input;

#[async_trait]
impl FileReader for Input {
    async fn read_at(&mut self, _offset: u64, max_len: usize) -> bashkit::Result<Vec<u8>> {
        let read = move || {
            let mut part = vec![0; max_len.min(64 * 1024)];
            // A container without `-i` can have a stdin that is closed.
            let n = std::io::stdin().lock().read(&mut part).unwrap_or(0);
            part.truncate(n);
            part
        };
        // Background jobs go on while a command waits. WASI has one thread.
        #[cfg(unix)]
        return Ok(tokio::task::spawn_blocking(read).await.unwrap_or_default());
        #[cfg(target_os = "wasi")]
        return Ok(read());
    }

    fn size(&self) -> u64 {
        0
    }
}

fn emit(mut to: impl Write, bytes: &[u8]) -> bashkit::Result<()> {
    to.write_all(bytes)?;
    Ok(to.flush()?)
}

#[cfg(all(unix, feature = "interactive"))]
async fn at_terminal(root: Arc<dyn FileSystem>) -> i32 {
    use std::sync::atomic::Ordering;
    let state = Arc::new(interactive::ExitState::new());
    let exit = Arc::clone(&state);
    let bash = shell(root)
        .on_exit(Box::new(move |event| {
            exit.code.store(event.code, Ordering::Relaxed);
            exit.requested.store(true, Ordering::Release);
            bashkit::hooks::HookAction::Continue(event)
        }))
        .build();
    match interactive::run(bash, state).await {
        Ok(code) => code,
        Err(e) => fail(&e.to_string(), 1),
    }
}

/// A prompt without an editor of its own: the terminal lets a line be corrected
/// and hands it over whole.
#[cfg(not(all(unix, feature = "interactive")))]
async fn at_terminal(root: Arc<dyn FileSystem>) -> i32 {
    let exit = Arc::new(std::sync::Mutex::new(None));
    let seen = Arc::clone(&exit);
    let mut bash = shell(root)
        .on_exit(Box::new(move |event| {
            *seen.lock().unwrap() = Some(event.code);
            bashkit::hooks::HookAction::Continue(event)
        }))
        .build();
    bash.set_interactive(true);
    let mut input = String::new();
    let mut status = 0;
    loop {
        let state = bash.shell_state_view();
        let (name, default) = if input.is_empty() {
            ("PS1", prompt::DEFAULT_PS1)
        } else {
            ("PS2", prompt::DEFAULT_PS2)
        };
        let text = state.variables.get(name).or_else(|| state.env.get(name));
        let text = prompt::expand_ps1(text.map_or(default, |t| t), &state);
        let _ = emit(
            std::io::stdout(),
            text.replace(['\x01', '\x02'], "").as_bytes(),
        );
        if !matches!(std::io::stdin().read_line(&mut input), Ok(1..)) {
            println!();
            return status;
        }
        if input.trim().is_empty() {
            input.clear();
            continue;
        }
        let result = bash
            .execute(&input)
            .stdout_fn(|bytes| async move { emit(std::io::stdout(), &bytes) })
            .stderr_fn(|bytes| async move { emit(std::io::stderr(), &bytes) })
            .await;
        status = match result {
            Ok(result) => result.exit_code,
            Err(e) if prompt::is_incomplete_input(&e.to_string()) => continue,
            Err(e) => fail(&e.to_string(), 2),
        };
        input.clear();
        if let Some(code) = *exit.lock().unwrap() {
            return code;
        }
    }
}

/// Used by the line editor that this program shares with the CLI.
#[cfg(all(unix, feature = "interactive"))]
async fn write_output_chunk<W: tokio::io::AsyncWrite + Unpin>(
    mut writer: W,
    bytes: Vec<u8>,
) -> bashkit::Result<()> {
    use tokio::io::AsyncWriteExt;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}
