//! Bashkit as a WASI reactor for hosts without a JavaScript engine: one shell per
//! instance, with `(ptr, len)` pairs packed as `ptr << 32 | len`.
//!
//! The README documents the interface for authors of hosts. Change both together.
#![cfg(target_os = "wasi")]

mod commands;
mod hooks;
mod host;
mod policy;
mod wasi_fs;
mod wire;

use std::cell::{Cell, RefCell};
use std::slice;
use std::sync::Arc;

use bashkit::{Bash, ExecutionProfile};

/// Version of the exports, the imports and every encoding that crosses them.
///
/// Important decision: one number for all of it. Any change that an existing host
/// could notice raises it, even an added field, since the encodings are positional.
/// Say so in the changelog and in the README. The host sends the version that it
/// speaks as the first byte of the configuration, and another one is refused.
pub(crate) const INTERFACE_VERSION: u8 = 1;

// Monty and ZapCode enforce their memory limits through this allocator.
#[global_allocator]
static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;

thread_local! {
    /// Set while a call runs. A trap leaves it set, and nothing clears it then.
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    static SHELL: RefCell<Option<Bash>> = const { RefCell::new(None) };
    static ROOT: RefCell<Option<Arc<wasi_fs::ZeroRoot>>> = const { RefCell::new(None) };
    static LAST_ERROR: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static RUNTIME: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("tokio runtime");
}

fn pack(ptr: *const u8, len: usize) -> u64 {
    ((ptr as usize as u64) << 32) | len as u64
}

fn leak(bytes: Vec<u8>) -> u64 {
    let len = bytes.len();
    pack(Box::into_raw(bytes.into_boxed_slice()) as *const u8, len)
}

fn fail(msg: impl ToString) {
    LAST_ERROR.with(|e| *e.borrow_mut() = msg.to_string().into_bytes());
}

unsafe fn input<'a>(ptr: *const u8, len: u32) -> &'a [u8] {
    unsafe { slice::from_raw_parts(ptr, len as usize) }
}

/// Runs `f` unless another call is still running: a callback of the host called
/// back, or an earlier call trapped.
///
/// THREAT[TM-INT-014]: after a trap the shell's state is half changed, so the
/// instance refuses every later call, also from a host that goes on using it.
fn exclusive<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if RUNNING.replace(true) {
        return Err("this shell is running, or a call into it was aborted".to_string());
    }
    let result = f();
    RUNNING.set(false);
    result
}

fn with_shell<T>(f: impl FnOnce(&mut Bash) -> Result<T, String>) -> Result<T, String> {
    exclusive(|| {
        SHELL.with(|s| match s.borrow_mut().as_mut() {
            Some(bash) => f(bash),
            None => Err("shell not initialized".to_string()),
        })
    })
}

fn build(config: &[u8]) -> Result<Bash, String> {
    let p = policy::Config::decode(config)?;
    let profile = ExecutionProfile::named(p.profile);
    let limits = policy::Limits::new(&profile, &p.limits, p.caller_root)?;
    let mut builder = Bash::builder()
        .profile(profile)
        .limits(limits.execution)
        .session_limits(limits.session)
        .memory_limits(limits.memory)
        .username(&p.username);
    if let Some(cwd) = &p.cwd {
        builder = builder.cwd(cwd);
    }
    if let Some(hostname) = &p.hostname {
        builder = builder.hostname(hostname);
    }
    for (name, value) in &p.env {
        builder = builder.env(name, value);
    }

    let builtins = p.commands;
    if builtins.runtime("python") {
        builder = builder
            .python_with_limits(limits.python)
            .env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1");
    }
    if builtins.runtime("typescript") {
        builder = builder.typescript_with_limits(limits.typescript);
    }
    if builtins.runtime("git") {
        builder = builder.command("git", bashkit_git::Git::new());
    }
    builder = builder.builtin_filter(move |name| builtins.keeps(name));
    for name in p.host_commands {
        builder = builder.command(name, commands::HostCommand);
    }
    builder = hooks::register(builder, p.hooks)?;

    if !p.http.is_empty() {
        let http = Arc::new(policy::Http::new(p.http));
        for grant in http.grants() {
            builder = match &grant.credential {
                Some((credential, None)) => builder.credential(&grant.url, credential.clone()),
                Some((credential, Some(env))) => {
                    builder.credential_placeholder(env, &grant.url, credential.clone())
                }
                None => builder,
            };
        }
        // Bashkit's allowlist runs around the hooks; the transport checks each hop's grant.
        builder = builder
            .network(http.allowlist())
            .http_limits(limits.http)
            .http_transport(Arc::new(host::HostHttp(http)));
    }
    let root = wasi_fs::ZeroRoot::new(limits.fs);
    ROOT.with(|r| *r.borrow_mut() = Some(root.clone()));
    Ok(builder.fs(root).build())
}

/// See [`INTERFACE_VERSION`]. This export and its signature stay in every version.
#[unsafe(no_mangle)]
pub extern "C" fn bashkit_interface_version() -> u32 {
    INTERFACE_VERSION.into()
}

#[unsafe(no_mangle)]
pub extern "C" fn bashkit_alloc(len: u32) -> *mut u8 {
    Box::into_raw(vec![0u8; len as usize].into_boxed_slice()) as *mut u8
}

/// # Safety
/// `ptr`/`len` must describe one unreleased buffer from this module.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bashkit_free(ptr: *mut u8, len: u32) {
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len as usize)) });
}

/// Returns 0, or 1 with the reason in `bashkit_last_error`.
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bashkit_init(ptr: *const u8, len: u32) -> u32 {
    let config = unsafe { input(ptr, len) };
    match exclusive(|| {
        let bash = build(config)?;
        SHELL.with(|s| *s.borrow_mut() = Some(bash));
        Ok(())
    }) {
        Ok(()) => 0,
        Err(e) => {
            fail(e);
            1
        }
    }
}

/// Returns a buffer of `i32 exit_code, u32 stdout_len, u32 stderr_len, stdout, stderr`
/// (little-endian; the output is bytes, not always UTF-8), or 0 with the reason in `bashkit_last_error`.
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bashkit_exec(ptr: *const u8, len: u32) -> u64 {
    let result = std::str::from_utf8(unsafe { input(ptr, len) })
        .map_err(|e| e.to_string())
        .and_then(|script| {
            with_shell(|bash| {
                // The host may have changed the files since the last exec.
                ROOT.with(|r| r.borrow().as_ref().map(|r| r.resync()));
                let r = RUNTIME.with(|rt| rt.block_on(bash.exec(script)));
                Ok(match r {
                    Ok(r) => (r.exit_code, r.stdout.into_bytes(), r.stderr.into_bytes()),
                    Err(e) => (1, Vec::new(), format!("{e}\n").into_bytes()),
                })
            })
        });
    match result {
        Ok((exit_code, stdout, stderr)) => {
            let mut buf = Vec::with_capacity(12 + stdout.len() + stderr.len());
            buf.extend_from_slice(&exit_code.to_le_bytes());
            buf.extend_from_slice(&(stdout.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(stderr.len() as u32).to_le_bytes());
            buf.extend_from_slice(&stdout);
            buf.extend_from_slice(&stderr);
            leak(buf)
        }
        Err(e) => {
            fail(e);
            0
        }
    }
}

/// NUL-separated builtin names.
#[unsafe(no_mangle)]
pub extern "C" fn bashkit_builtins() -> u64 {
    match with_shell(|bash| Ok(bash.builtin_names().join("\0"))) {
        Ok(names) => leak(names.into_bytes()),
        Err(e) => {
            fail(e);
            0
        }
    }
}

/// Bashkit snapshot bytes (shell state and files), or 0 on error.
#[unsafe(no_mangle)]
pub extern "C" fn bashkit_snapshot() -> u64 {
    match with_shell(|bash| bash.snapshot().map_err(|e| e.to_string())) {
        Ok(bytes) => leak(bytes),
        Err(e) => {
            fail(e);
            0
        }
    }
}

/// Returns 0, or 1 with the reason in `bashkit_last_error`.
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bashkit_restore(ptr: *const u8, len: u32) -> u32 {
    let data = unsafe { input(ptr, len) };
    match with_shell(|bash| bash.restore_snapshot(data).map_err(|e| e.to_string())) {
        Ok(()) => 0,
        Err(e) => {
            fail(e);
            1
        }
    }
}

/// The last error, owned by the module.
#[unsafe(no_mangle)]
pub extern "C" fn bashkit_last_error() -> u64 {
    LAST_ERROR.with(|e| {
        let e = e.borrow();
        pack(e.as_ptr(), e.len())
    })
}
