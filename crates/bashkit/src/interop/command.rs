//! Commands from another binary: add-ons for the Python and Node packages.
//!
//! An add-on is a native library of its own (`bashkit-markkit` on PyPI). It
//! links its own copy of this crate, so no Rust type may cross between the two.
//! [`export_command`] turns a [`Command`] into a C handle in the add-on, and
//! [`import_command`] turns the handle back into a [`Command`] in the shell.
//!
//! # Decisions
//!
//! - **Bytes and JSON over structs.** Arguments, environment, limits and HTTP
//!   metadata cross as JSON, which can gain fields without a new ABI version.
//!   File contents and streams cross as plain bytes.
//! - **The shell keeps every decision.** The add-on sees files, streams and the
//!   network only through callbacks into the shell. They run inside the
//!   command's own future, so allowlist, credentials, quotas, budgets and
//!   timeouts apply as they do to a command that is linked in.
//! - **Dropping that future ends everything.** Pending and later callbacks fail
//!   with `Cancelled`, also those of threads that the add-on left behind, and
//!   the add-on polls [`BashkitCommandAbiHostVTableV1::usage`].
//! - **The add-on counts its own work and memory** against what the shell has
//!   left of its [`ExecutionBudget`], and reports it with that poll and at its
//!   end. So a loop of calls cannot refresh a limit; between two polls, several
//!   commands of one pipeline may together hold more memory than the limit.
//! - **A command that starts others** asks the shell, as a linked-in one does
//!   ([`CommandShell`]). It says for which arguments it needs that.
//! - **One runtime per exported command**, made on first use and again after a
//!   `fork()`, whose child has none of its threads. It outlives the calls so
//!   that a command can keep HTTP connections open between them.
//! - THREAT[TM-INT-015]: an add-on is host code with the host's full rights.
//!   Handles are checked for shape, not for intent; bindings check in addition
//!   that a handle is what it claims to be (capsule name, Node-API type tag).

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::{FuturesUnordered, StreamExt};
use futures_util::{FutureExt, TryFutureExt};
use serde::{Deserialize, Serialize};
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::fs::{
    BashkitFsAbiHandleV1, BashkitFsAbiOwnedHandleV1, export_filesystem_on, import_filesystem,
};
use crate::command::{RemoteCall, RemoteIo};
use crate::command_shell::RemoteShell;
use crate::interpreter::output::Stream;
use crate::time_compat::{SystemTime, UNIX_EPOCH};
use crate::{
    Command, CommandContext, CommandInput, CommandOutput, CommandShell, CommandStatus, Error,
    ExecResult, ExecutionBudget, ExecutionBudgetLease, FileSystem, Result, SubCommand, async_trait,
};

/// What a command used so far, and holds now.
pub use crate::limits::BudgetUsage as BashkitCommandAbiUsageV1;

/// Version of the handle and both function tables.
pub const BASHKIT_COMMAND_ABI_VERSION_V1: u32 = 1;

/// Name of the Python capsule that holds a [`BashkitCommandAbiOwnedHandleV1`].
pub const BASHKIT_COMMAND_CAPSULE_NAME: &std::ffi::CStr = c"bashkit.Command.v1";

/// Node-API type tag of an External that holds a
/// [`BashkitCommandAbiOwnedHandleV1`].
pub const BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG: (u64, u64) =
    (0x424b_434d_4441_4249, 0x5d17_e0a4_93c2_4f8b);

/// How often an add-on reports what it used and asks whether to stop.
const REPORT_EVERY: Duration = Duration::from_millis(50);

const OK: u32 = 0;
// Error codes. A reader treats one it does not know as `EXECUTION`.
const EXECUTION: u32 = 1;
const CANCELLED: u32 = 2;
const BROKEN_PIPE: u32 = 3;
const IO: u32 = 4;
const NETWORK: u32 = 5;

/// Borrowed bytes, valid during the call they are passed to.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitCommandAbiBytes {
    /// Start of the bytes; ignored when `len` is 0.
    pub ptr: *const u8,
    /// Number of bytes.
    pub len: usize,
}

/// Bytes that the receiver frees with `free(ptr, len)`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitCommandAbiOwnedBytes {
    /// Start of the bytes; null when there are none.
    pub ptr: *mut u8,
    /// Number of bytes.
    pub len: usize,
    /// Frees the bytes, in the binary that allocated them.
    pub free: Option<unsafe extern "C" fn(ptr: *mut u8, len: usize)>,
}

/// Why a call returned a nonzero status. The status is the kind of error.
pub type BashkitCommandAbiError = BashkitCommandAbiOwnedBytes;

/// What the shell offers to a running command. `host` is the first argument of
/// every function. All of them may block and may be called from any thread,
/// until `release`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitCommandAbiHostVTableV1 {
    /// Add a reference to `host`.
    pub retain: Option<unsafe extern "C" fn(host: *const c_void)>,
    /// Drop a reference to `host`.
    pub release: Option<unsafe extern "C" fn(host: *const c_void)>,
    /// The next chunk of stdin; no bytes at its end.
    pub read_stdin: Option<
        unsafe extern "C" fn(
            host: *const c_void,
            out: *mut BashkitCommandAbiOwnedBytes,
            err: *mut BashkitCommandAbiError,
        ) -> u32,
    >,
    /// Write all bytes to stdout (`fd` 1) or stderr (`fd` 2).
    pub write: Option<
        unsafe extern "C" fn(
            host: *const c_void,
            fd: u32,
            bytes: BashkitCommandAbiBytes,
            err: *mut BashkitCommandAbiError,
        ) -> u32,
    >,
    /// One HTTP request through the shell's client. Redirects are not followed.
    pub http: Option<
        unsafe extern "C" fn(
            host: *const c_void,
            request_json: BashkitCommandAbiBytes,
            body: BashkitCommandAbiBytes,
            response_json: *mut BashkitCommandAbiOwnedBytes,
            response_body: *mut BashkitCommandAbiOwnedBytes,
            err: *mut BashkitCommandAbiError,
        ) -> u32,
    >,
    /// Report the usage of the command. Returns 1 once it must stop: it is
    /// over a limit, or nobody waits for it any more.
    pub usage: Option<
        unsafe extern "C" fn(host: *const c_void, usage: *const BashkitCommandAbiUsageV1) -> u32,
    >,
    /// Run a command of the shell and wait for it. Only for a call that
    /// `runs_commands` announced.
    pub run: Option<
        unsafe extern "C" fn(
            host: *const c_void,
            request_json: BashkitCommandAbiBytes,
            stdin: BashkitCommandAbiBytes,
            exit_code: *mut i32,
            stdout: *mut BashkitCommandAbiOwnedBytes,
            stderr: *mut BashkitCommandAbiOwnedBytes,
            err: *mut BashkitCommandAbiError,
        ) -> u32,
    >,
}

/// One run of a command.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitCommandAbiCallV1 {
    /// Name, arguments, environment, directory and limits.
    pub request_json: BashkitCommandAbiBytes,
    /// First argument of the functions in `vtable`.
    pub host: *const c_void,
    /// Valid during the call.
    pub vtable: *const BashkitCommandAbiHostVTableV1,
    /// The shell's files. Valid during the call; retain it to keep it longer.
    pub fs: *const BashkitFsAbiHandleV1,
}

/// Functions of an exported command.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitCommandAbiVTableV1 {
    /// Name, version and hint of the command, as JSON.
    pub describe: Option<
        unsafe extern "C" fn(instance: *const c_void, out: *mut BashkitCommandAbiOwnedBytes),
    >,
    /// Run the command. Blocks until it ends.
    pub execute: Option<
        unsafe extern "C" fn(
            instance: *const c_void,
            call: *const BashkitCommandAbiCallV1,
            exit_code: *mut i32,
            err: *mut BashkitCommandAbiError,
        ) -> u32,
    >,
    /// 1 when a call with these arguments (a JSON list) may start commands of
    /// the shell.
    pub runs_commands:
        Option<unsafe extern "C" fn(instance: *const c_void, args: BashkitCommandAbiBytes) -> u32>,
}

/// A command that another binary implements.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitCommandAbiHandleV1 {
    /// [`BASHKIT_COMMAND_ABI_VERSION_V1`]. The rest depends on it.
    pub abi_version: u32,
    #[doc(hidden)]
    pub _reserved: u32,
    /// First argument of every function.
    pub instance: *const c_void,
    /// Add a reference to `instance`.
    pub retain: Option<unsafe extern "C" fn(instance: *const c_void)>,
    /// Drop a reference to `instance`.
    pub release: Option<unsafe extern "C" fn(instance: *const c_void)>,
    /// Lives as long as the binary that exports the command.
    pub vtable: *const BashkitCommandAbiVTableV1,
}

/// A [`BashkitCommandAbiHandleV1`] that holds one reference.
#[repr(C)]
pub struct BashkitCommandAbiOwnedHandleV1 {
    /// The handle.
    pub handle: BashkitCommandAbiHandleV1,
}

impl Clone for BashkitCommandAbiOwnedHandleV1 {
    /// Another reference to the same command.
    fn clone(&self) -> Self {
        if let Some(retain) = self.handle.retain {
            // SAFETY: `self` holds a reference, so the instance is alive.
            unsafe { retain(self.handle.instance) };
        }
        Self {
            handle: self.handle,
        }
    }
}

impl Drop for BashkitCommandAbiOwnedHandleV1 {
    fn drop(&mut self) {
        if let Some(release) = self.handle.release {
            // SAFETY: this value owns one reference to the instance.
            unsafe { release(self.handle.instance) };
        }
    }
}

// SAFETY: the contract of the handle is that its functions work on any thread.
unsafe impl Send for BashkitCommandAbiOwnedHandleV1 {}
unsafe impl Sync for BashkitCommandAbiOwnedHandleV1 {}

/// What a command says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CommandInfo {
    /// Name that the command is registered under by default.
    pub name: String,
    /// Version of the add-on.
    #[serde(default)]
    pub version: String,
    /// The command's [`Command::llm_hint`], filled in by [`export_command`].
    #[serde(default)]
    pub hint: Option<String>,
}

impl CommandInfo {
    /// Describe the command `name` of the add-on version `version`.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            hint: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct WireCall {
    name: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    cwd: PathBuf,
    /// The script's clock, in milliseconds from 1970. A shell from before this
    /// field leaves the add-on with the host's clock.
    #[serde(default)]
    now_ms: Option<i64>,
    #[serde(default)]
    home: Option<String>,
    /// Milliseconds left of the execution's time limit.
    #[serde(default)]
    deadline_ms: Option<u64>,
    /// `None` when the shell has no network access.
    #[serde(default)]
    http: Option<WireHttp>,
    /// What the shell has left of its limits.
    #[serde(default)]
    left: Option<BashkitCommandAbiUsageV1>,
    /// Whether the command may start others.
    #[serde(default)]
    shell: bool,
}

/// A command for the shell to run.
#[derive(Serialize, Deserialize)]
struct WireRun {
    name: String,
    args: Vec<String>,
    #[serde(default)]
    env: Vec<(String, String)>,
    #[serde(default)]
    cwd: Option<PathBuf>,
    #[serde(default)]
    has_stdin: bool,
    /// Its output comes back only, and is not shown.
    #[serde(default)]
    capture: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct WireHttp {
    timeout_ms: u64,
    max_response_bytes: usize,
}

#[cfg(feature = "http_client")]
#[derive(Serialize, Deserialize)]
struct WireRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    #[serde(default)]
    has_body: bool,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    connect_timeout_ms: Option<u64>,
}

#[cfg(feature = "http_client")]
#[derive(Serialize, Deserialize)]
struct WireResponse {
    status: u16,
    headers: Vec<(String, String)>,
}

// ---------------------------------------------------------------------------
// Bytes and errors, on both sides
// ---------------------------------------------------------------------------

unsafe extern "C" fn free_bytes(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        // SAFETY: only `OwnedBytes::from` hands out this function, together
        // with the pointer and length of a boxed slice.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
    }
}

impl BashkitCommandAbiOwnedBytes {
    const EMPTY: Self = Self {
        ptr: std::ptr::null_mut(),
        len: 0,
        free: None,
    };

    fn from(bytes: Vec<u8>) -> Self {
        if bytes.is_empty() {
            return Self::EMPTY;
        }
        let bytes = Box::leak(bytes.into_boxed_slice());
        Self {
            ptr: bytes.as_mut_ptr(),
            len: bytes.len(),
            free: Some(free_bytes),
        }
    }

    /// # Safety
    ///
    /// The value must come from the other side and not have been taken before.
    unsafe fn take(self) -> Vec<u8> {
        let bytes = if self.ptr.is_null() || self.len == 0 || self.len > isize::MAX as usize {
            Vec::new()
        } else {
            // SAFETY: promised by the ABI for a non-null pointer.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }.to_vec()
        };
        if let Some(free) = self.free {
            // SAFETY: `free` belongs to these bytes, which are not used again.
            unsafe { free(self.ptr, self.len) };
        }
        bytes
    }
}

impl BashkitCommandAbiBytes {
    fn new(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    /// # Safety
    ///
    /// The bytes must be valid for `'a`.
    unsafe fn get<'a>(self) -> &'a [u8] {
        if self.ptr.is_null() || self.len == 0 || self.len > isize::MAX as usize {
            return &[];
        }
        // SAFETY: promised by the caller.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

fn error_code(error: &Error) -> u32 {
    match error {
        Error::Cancelled => CANCELLED,
        Error::Io(e) if e.kind() == std::io::ErrorKind::BrokenPipe => BROKEN_PIPE,
        Error::Io(_) => IO,
        Error::Network(_) => NETWORK,
        _ => EXECUTION,
    }
}

fn error_text(error: &Error) -> String {
    match error {
        // The kind adds the prefix again on the other side.
        Error::Network(text) | Error::Execution(text) => text.clone(),
        Error::Io(e) => e.to_string(),
        other => other.to_string(),
    }
}

fn error_from(code: u32, text: Vec<u8>) -> Error {
    let text = String::from_utf8_lossy(&text).into_owned();
    match code {
        CANCELLED => Error::Cancelled,
        BROKEN_PIPE => std::io::Error::new(std::io::ErrorKind::BrokenPipe, text).into(),
        IO => std::io::Error::other(text).into(),
        NETWORK => Error::Network(text),
        _ => Error::Execution(text),
    }
}

/// Run the body of an exported function: no panic may leave it.
///
/// # Safety
///
/// `err` must be null or valid for a write.
unsafe fn report(err: *mut BashkitCommandAbiError, body: impl FnOnce() -> Result<()>) -> u32 {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body))
        .unwrap_or_else(|_| Err(Error::Execution("command failed unexpectedly".into())));
    match result {
        Ok(()) => OK,
        Err(error) => {
            if !err.is_null() {
                let text = BashkitCommandAbiOwnedBytes::from(error_text(&error).into_bytes());
                // SAFETY: promised by the caller.
                unsafe { err.write(text) };
            }
            error_code(&error)
        }
    }
}

fn invalid(what: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("command add-on: {what}"),
    )
}

fn missing(what: &str) -> Error {
    Error::Execution(format!("command add-on: missing {what}"))
}

/// # Safety
///
/// `ptr` must be null or point to a `T` that is valid for `'a`.
unsafe fn checked<'a, T>(ptr: *const T, what: &str) -> std::io::Result<&'a T> {
    if ptr.is_null() || !ptr.is_aligned() {
        return Err(invalid(&format!("invalid {what} pointer")));
    }
    // SAFETY: not null, aligned, and valid by the caller's promise.
    Ok(unsafe { &*ptr })
}

unsafe extern "C" fn retain_arc<T>(instance: *const c_void) {
    if !instance.is_null() {
        // SAFETY: handed out together with an `Arc<T>` pointer.
        unsafe { Arc::increment_strong_count(instance.cast::<T>()) };
    }
}

unsafe extern "C" fn release_arc<T>(instance: *const c_void) {
    if !instance.is_null() {
        // SAFETY: as above, for a reference that the caller owns.
        let last = unsafe { Arc::from_raw(instance.cast::<T>()) };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(last)));
    }
}

// ---------------------------------------------------------------------------
// The shell's side: import a command
// ---------------------------------------------------------------------------

/// What callbacks work on. Cloned into each.
#[derive(Clone)]
struct ShellSide {
    stdin: CommandInput,
    stdout: CommandOutput,
    stderr: CommandOutput,
    shell: Option<CommandShell>,
    #[cfg(feature = "http_client")]
    http: Option<Arc<crate::HttpClient>>,
}

type Operation = BoxFuture<'static, ()>;

/// The `host` of one call. Callbacks block on it until the command's future
/// has polled their operation to its end.
struct Bridge {
    side: ShellSide,
    operations: UnboundedSender<Operation>,
    closed: Arc<AtomicBool>,
    /// A limit or cancellation that a callback hit, for the command's result.
    fatal: Mutex<Option<Error>>,
    /// What the add-on reported last, and holds in memory.
    used: Mutex<Option<(BashkitCommandAbiUsageV1, ExecutionBudgetLease)>>,
    budget: Option<ExecutionBudget>,
}

impl Bridge {
    /// Charge what the add-on used since the last report.
    fn charge(&self, now: BashkitCommandAbiUsageV1) -> Result<()> {
        let Some(budget) = &self.budget else {
            return Ok(());
        };
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        let (last, held) = match &mut *used {
            Some(used) => used,
            none => none.insert((Default::default(), budget.lease_bytes(0)?)),
        };
        let size = |bytes: u64| usize::try_from(bytes).unwrap_or(usize::MAX);
        budget.consume_work(now.work_units.saturating_sub(last.work_units))?;
        budget.consume_input(size(now.input_bytes.saturating_sub(last.input_bytes)))?;
        if now.live_bytes > last.live_bytes {
            held.grow(size(now.live_bytes - last.live_bytes))?;
        } else {
            held.release_down_to(size(now.live_bytes));
        }
        *last = now;
        Ok(())
    }

    fn wait<T: Send + 'static>(
        &self,
        operation: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let operation = async move {
            let _ = tx.send(operation.await);
        };
        // When the command's future is gone, so are the queue and `tx`.
        self.operations
            .send(Box::pin(operation))
            .map_err(|_| Error::Cancelled)?;
        let result = rx.recv().unwrap_or(Err(Error::Cancelled));
        if let Err(error @ (Error::ResourceLimit(_) | Error::Cancelled)) = result {
            let copy = Error::Execution(error.to_string());
            let copy = if matches!(error, Error::Cancelled) {
                Error::Cancelled
            } else {
                copy
            };
            let mut fatal = self.fatal.lock().unwrap_or_else(|e| e.into_inner());
            fatal.get_or_insert(error);
            return Err(copy);
        }
        result
    }
}

/// # Safety
///
/// `host` must be the pointer of an `Arc<Bridge>` that is still referenced.
unsafe fn bridge<'a>(host: *const c_void) -> Result<&'a Bridge> {
    // SAFETY: promised by the caller.
    Ok(unsafe { checked(host.cast::<Bridge>(), "host") }?)
}

unsafe extern "C" fn host_read_stdin(
    host: *const c_void,
    out: *mut BashkitCommandAbiOwnedBytes,
    err: *mut BashkitCommandAbiError,
) -> u32 {
    let body = || {
        // SAFETY: the add-on holds a reference to `host`.
        let bridge = unsafe { bridge(host) }?;
        let stdin = bridge.side.stdin.clone();
        let chunk = bridge
            .wait(async move { stdin.read_chunk().await })?
            .unwrap_or_default();
        // SAFETY: `out` is valid for a write.
        unsafe { out.write(BashkitCommandAbiOwnedBytes::from(chunk)) };
        Ok(())
    };
    // SAFETY: `err` is valid for a write.
    unsafe { report(err, body) }
}

unsafe extern "C" fn host_write(
    host: *const c_void,
    fd: u32,
    bytes: BashkitCommandAbiBytes,
    err: *mut BashkitCommandAbiError,
) -> u32 {
    let body = || {
        // SAFETY: the add-on holds a reference to `host`.
        let bridge = unsafe { bridge(host) }?;
        let output = match fd {
            1 => bridge.side.stdout.clone(),
            2 => bridge.side.stderr.clone(),
            _ => return Err(std::io::Error::other("Bad file descriptor").into()),
        };
        // SAFETY: valid during this call.
        let bytes = unsafe { bytes.get() }.to_vec();
        bridge.wait(async move { output.write_all(&bytes).await })
    };
    // SAFETY: `err` is valid for a write.
    unsafe { report(err, body) }
}

const NO_NETWORK: &str = "access denied: network access not configured";

unsafe extern "C" fn host_http(
    host: *const c_void,
    request_json: BashkitCommandAbiBytes,
    body: BashkitCommandAbiBytes,
    response_json: *mut BashkitCommandAbiOwnedBytes,
    response_body: *mut BashkitCommandAbiOwnedBytes,
    err: *mut BashkitCommandAbiError,
) -> u32 {
    #[cfg(not(feature = "http_client"))]
    let run = || {
        let _ = (host, request_json, body, response_json, response_body);
        Err(Error::Network(NO_NETWORK.into()))
    };
    #[cfg(feature = "http_client")]
    let run = || {
        // SAFETY: the add-on holds a reference to `host`.
        let bridge = unsafe { bridge(host) }?;
        let Some(http) = bridge.side.http.clone() else {
            return Err(Error::Network(NO_NETWORK.into()));
        };
        // SAFETY: valid during this call.
        let request: WireRequest = serde_json::from_slice(unsafe { request_json.get() })
            .map_err(|_| Error::Network("invalid request".into()))?;
        // SAFETY: valid during this call.
        let body = request.has_body.then(|| unsafe { body.get() }.to_vec());
        let method = crate::HttpMethod::from_name(&request.method)
            .ok_or_else(|| Error::Network(format!("unsupported method: {}", request.method)))?;
        let response = bridge.wait(async move {
            // The client clamps both to its own bounds.
            let seconds = |ms: Option<u64>| ms.map(|ms| ms.div_ceil(1000));
            http.request_with_timeouts(
                method,
                &request.url,
                body.as_deref(),
                &request.headers,
                seconds(request.timeout_ms),
                seconds(request.connect_timeout_ms),
            )
            .await
        })?;
        let head = to_json(&WireResponse {
            status: response.status,
            headers: response.headers,
        })?;
        // SAFETY: both are valid for a write.
        unsafe {
            response_json.write(BashkitCommandAbiOwnedBytes::from(head));
            response_body.write(BashkitCommandAbiOwnedBytes::from(response.body));
        }
        Ok(())
    };
    // SAFETY: `err` is valid for a write.
    unsafe { report(err, run) }
}

unsafe extern "C" fn host_usage(
    host: *const c_void,
    usage: *const BashkitCommandAbiUsageV1,
) -> u32 {
    let body = || {
        // SAFETY: the add-on holds a reference to `host`, and `usage` is valid
        // during this call.
        let (bridge, usage) = unsafe { (bridge(host)?, *checked(usage, "usage")?) };
        if bridge.closed.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        bridge.charge(usage).inspect_err(|error| {
            if let Error::ResourceLimit(limit) = error {
                let mut fatal = bridge.fatal.lock().unwrap_or_else(|e| e.into_inner());
                fatal.get_or_insert(Error::ResourceLimit(limit.clone()));
            }
        })
    };
    // SAFETY: null is allowed.
    let status = unsafe { report(std::ptr::null_mut(), body) };
    (status != OK).into()
}

unsafe extern "C" fn host_run(
    host: *const c_void,
    request_json: BashkitCommandAbiBytes,
    stdin: BashkitCommandAbiBytes,
    exit_code: *mut i32,
    stdout: *mut BashkitCommandAbiOwnedBytes,
    stderr: *mut BashkitCommandAbiOwnedBytes,
    err: *mut BashkitCommandAbiError,
) -> u32 {
    let body = || {
        // SAFETY: the add-on holds a reference to `host`.
        let bridge = unsafe { bridge(host) }?;
        let shell = bridge.side.shell.clone().ok_or_else(|| missing("shell"))?;
        // SAFETY: valid during this call.
        let request: WireRun = serde_json::from_slice(unsafe { request_json.get() })
            .map_err(|_| missing("command"))?;
        // SAFETY: valid during this call.
        let stdin = request.has_stdin.then(|| unsafe { stdin.get() }.to_vec());
        let command = SubCommand {
            name: request.name,
            args: request.args,
            stdin: stdin.map(Into::into),
            assignments: request.env,
        };
        let done = bridge.wait(async move {
            let run = shell.start(command, request.cwd, request.capture);
            run.await
        })?;
        // SAFETY: all are valid for a write.
        unsafe {
            exit_code.write(done.exit_code);
            stdout.write(BashkitCommandAbiOwnedBytes::from(
                done.stdout.as_bytes().to_vec(),
            ));
            stderr.write(BashkitCommandAbiOwnedBytes::from(
                done.stderr.as_bytes().to_vec(),
            ));
        }
        Ok(())
    };
    // SAFETY: `err` is valid for a write.
    unsafe { report(err, body) }
}

static HOST_VTABLE: BashkitCommandAbiHostVTableV1 = BashkitCommandAbiHostVTableV1 {
    retain: Some(retain_arc::<Bridge>),
    release: Some(release_arc::<Bridge>),
    read_stdin: Some(host_read_stdin),
    write: Some(host_write),
    http: Some(host_http),
    usage: Some(host_usage),
    run: Some(host_run),
};

fn to_json(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|e| Error::Execution(e.to_string()))
}

/// Closes the bridge when the command's future ends or is dropped.
struct CloseOnDrop(Arc<AtomicBool>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A command that runs in another binary. Clones share it.
#[derive(Clone)]
pub struct ImportedCommand {
    owned: Arc<BashkitCommandAbiOwnedHandleV1>,
    vtable: BashkitCommandAbiVTableV1,
    info: CommandInfo,
    hint: Option<&'static str>,
}

impl ImportedCommand {
    /// What the command says about itself.
    pub fn info(&self) -> &CommandInfo {
        &self.info
    }

    /// The command as a builtin with this name, for APIs that take one.
    pub fn into_builtin(self, name: impl Into<String>) -> Box<dyn crate::Builtin> {
        Box::new(crate::command::CommandAdapter {
            name: name.into(),
            command: Arc::new(self),
        })
    }
}

/// `llm_hint` returns `&'static str`. Add-ons bring few distinct hints, so each
/// is kept once for the rest of the process.
fn keep_hint(hint: &str) -> &'static str {
    static HINTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut hints = HINTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(kept) = hints.iter().find(|kept| **kept == hint) {
        return kept;
    }
    let kept: &'static str = Box::leak(hint.into());
    hints.push(kept);
    kept
}

/// Use a command from another binary in this one.
///
/// # Errors
///
/// If the handle has another version or lacks a function.
///
/// # Safety
///
/// `handle` must follow the contract of its version: it holds a reference to a
/// live `instance`, and its functions stay callable until the last reference is
/// released.
pub unsafe fn import_command(
    handle: &BashkitCommandAbiHandleV1,
) -> std::io::Result<ImportedCommand> {
    if handle.abi_version != BASHKIT_COMMAND_ABI_VERSION_V1 {
        return Err(invalid(&format!(
            "it speaks version {} of the command interface, this bashkit version {}; \
             update both packages",
            handle.abi_version, BASHKIT_COMMAND_ABI_VERSION_V1
        )));
    }
    let retain = handle.retain.ok_or_else(|| invalid("missing retain"))?;
    if handle.instance.is_null() || handle.release.is_none() {
        return Err(invalid("incomplete handle"));
    }
    // SAFETY: valid by the contract of the handle.
    let vtable = *unsafe { checked(handle.vtable, "vtable") }?;
    let describe = vtable
        .describe
        .filter(|_| vtable.execute.is_some())
        .ok_or_else(|| invalid("incomplete vtable"))?;
    // SAFETY: valid by the contract of the handle.
    unsafe { retain(handle.instance) };
    let owned = Arc::new(BashkitCommandAbiOwnedHandleV1 { handle: *handle });
    let mut info = BashkitCommandAbiOwnedBytes::EMPTY;
    // SAFETY: as above; `info` is written once and taken once.
    let info = unsafe {
        describe(handle.instance, &mut info);
        info.take()
    };
    let info: CommandInfo =
        serde_json::from_slice(&info).map_err(|_| invalid("invalid description"))?;
    if info.name.is_empty() {
        return Err(invalid("the command has no name"));
    }
    Ok(ImportedCommand {
        owned,
        vtable,
        hint: info.hint.as_deref().map(keep_hint),
        info,
    })
}

impl ImportedCommand {
    /// Blocks until the command ends.
    fn call(
        &self,
        request: &[u8],
        bridge: Arc<Bridge>,
        fs: &BashkitFsAbiOwnedHandleV1,
    ) -> Result<i32> {
        let execute = self.vtable.execute.ok_or_else(|| missing("execute"))?;
        let call = BashkitCommandAbiCallV1 {
            request_json: BashkitCommandAbiBytes::new(request),
            host: Arc::as_ptr(&bridge).cast(),
            vtable: &HOST_VTABLE,
            fs: fs.as_handle(),
        };
        let mut exit_code = 1;
        let mut err = BashkitCommandAbiOwnedBytes::EMPTY;
        // SAFETY: the handle was checked on import; `call` and what it points
        // to outlive the call.
        let (status, text) = unsafe {
            let status = execute(self.owned.handle.instance, &call, &mut exit_code, &mut err);
            (status, err.take())
        };
        let fatal = bridge
            .fatal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        match fatal {
            Some(fatal) if status != OK || matches!(fatal, Error::ResourceLimit(_)) => Err(fatal),
            _ if status == OK => Ok(exit_code),
            _ => Err(error_from(status, text)),
        }
    }
}

#[async_trait]
impl Command for ImportedCommand {
    fn llm_hint(&self) -> Option<&'static str> {
        self.hint
    }

    fn runs_commands(&self, args: &[String]) -> bool {
        let (Some(ask), Ok(args)) = (self.vtable.runs_commands, to_json(&args)) else {
            return false;
        };
        // SAFETY: the handle was checked on import; `args` outlives the call.
        unsafe {
            ask(
                self.owned.handle.instance,
                BashkitCommandAbiBytes::new(&args),
            ) != 0
        }
    }

    async fn execute(&self, ctx: CommandContext<'_>) -> Result<CommandStatus> {
        let budget = ctx
            .execution_extension::<ExecutionBudget>()
            .and_then(|budget| budget.try_with(Clone::clone).ok());
        #[cfg(feature = "http_client")]
        let http = ctx.http_client.as_ref().map(|http| WireHttp {
            timeout_ms: millis(http.default_timeout()),
            max_response_bytes: http.max_response_bytes(),
        });
        #[cfg(not(feature = "http_client"))]
        let http = None;
        let request = to_json(&WireCall {
            name: ctx.name.to_string(),
            args: ctx.args.to_vec(),
            env: ctx.env.clone(),
            cwd: ctx.cwd.to_path_buf(),
            now_ms: Some(to_unix_ms(ctx.now())),
            home: ctx.home().map(str::to_string),
            deadline_ms: ctx.remaining_deadline().map(millis),
            http,
            left: budget.as_ref().map(ExecutionBudget::remaining),
            shell: ctx.shell.is_some(),
        })?;
        let (operations, mut queue) = unbounded_channel::<Operation>();
        let closed = Arc::new(AtomicBool::new(false));
        let _close = CloseOnDrop(closed.clone());
        let spawn = operations.clone();
        let spawn = Box::new(move |operation| spawn.send(operation).is_ok());
        let fs = export_filesystem_on(ctx.fs.clone(), spawn);
        let bridge = Arc::new(Bridge {
            side: ShellSide {
                stdin: ctx.stdin,
                stdout: ctx.stdout,
                stderr: ctx.stderr,
                shell: ctx.shell,
                #[cfg(feature = "http_client")]
                http: ctx.http_client,
            },
            operations,
            closed,
            fatal: Mutex::new(None),
            used: Mutex::new(None),
            budget,
        });
        let command = self.clone();
        let mut call = tokio::task::spawn_blocking(move || command.call(&request, bridge, &fs));
        let mut running = FuturesUnordered::new();
        loop {
            tokio::select! {
                biased;
                Some(()) = running.next(), if !running.is_empty() => {}
                Some(operation) = queue.recv() => running.push(operation),
                result = &mut call => {
                    return result
                        .map_err(|_| Error::Execution("command failed unexpectedly".into()))?
                        .map(CommandStatus::with_code);
                }
            }
        }
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

// ---------------------------------------------------------------------------
// The add-on's side: export a command
// ---------------------------------------------------------------------------

struct Exported {
    info: CommandInfo,
    command: Arc<dyn Command>,
    /// With the process that made it: a forked child has none of its threads.
    runtime: Mutex<Option<(u32, Runtime)>>,
}

impl Exported {
    fn runtime(&self) -> Result<Handle> {
        let mut slot = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let process = std::process::id(); // host-state-ok: notices a fork
        if let Some((made_in, runtime)) = &*slot
            && *made_in == process
        {
            return Ok(runtime.handle().clone());
        }
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("bashkit-command")
            .enable_all()
            .build()?;
        let handle = runtime.handle().clone();
        if let Some((_, stale)) = slot.replace((process, runtime)) {
            // Its threads do not exist here, so waiting for them would hang.
            std::mem::forget(stale);
        }
        Ok(handle)
    }
}

impl Drop for Exported {
    fn drop(&mut self) {
        let slot = self.runtime.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some((made_in, runtime)) = slot.take() {
            if made_in == std::process::id() {
                // host-state-ok: notices a fork
                // The last reference can go on any thread, also an async one.
                runtime.shutdown_background();
            } else {
                std::mem::forget(runtime);
            }
        }
    }
}

/// Make `command` usable from another binary.
///
/// The returned handle goes to the language binding of the shell: in a capsule
/// named [`BASHKIT_COMMAND_CAPSULE_NAME`] for Python, or an External with
/// [`BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG`] for Node.
pub fn export_command(
    mut info: CommandInfo,
    command: impl Command + 'static,
) -> BashkitCommandAbiOwnedHandleV1 {
    if info.hint.is_none() {
        info.hint = command.llm_hint().map(str::to_string);
    }
    let exported = Arc::new(Exported {
        info,
        command: Arc::new(command),
        runtime: Mutex::new(None),
    });
    BashkitCommandAbiOwnedHandleV1 {
        handle: BashkitCommandAbiHandleV1 {
            abi_version: BASHKIT_COMMAND_ABI_VERSION_V1,
            _reserved: 0,
            instance: Arc::into_raw(exported).cast(),
            retain: Some(retain_arc::<Exported>),
            release: Some(release_arc::<Exported>),
            vtable: &COMMAND_VTABLE,
        },
    }
}

static COMMAND_VTABLE: BashkitCommandAbiVTableV1 = BashkitCommandAbiVTableV1 {
    describe: Some(command_describe),
    execute: Some(command_execute),
    runs_commands: Some(command_runs_commands),
};

unsafe extern "C" fn command_runs_commands(
    instance: *const c_void,
    args: BashkitCommandAbiBytes,
) -> u32 {
    let mut runs = false;
    let body = || {
        // SAFETY: the caller holds a reference to `instance`, and `args` is
        // valid during this call.
        let (exported, args) = unsafe {
            (
                checked(instance.cast::<Exported>(), "instance")?,
                args.get(),
            )
        };
        let args: Vec<String> = serde_json::from_slice(args).map_err(|_| missing("arguments"))?;
        runs = exported.command.runs_commands(&args);
        Ok(())
    };
    // SAFETY: null is allowed.
    let status = unsafe { report(std::ptr::null_mut(), body) };
    (status == OK && runs).into()
}

unsafe extern "C" fn command_describe(
    instance: *const c_void,
    out: *mut BashkitCommandAbiOwnedBytes,
) {
    let body = || {
        // SAFETY: the caller holds a reference to `instance`.
        let exported = unsafe { checked(instance.cast::<Exported>(), "instance") }?;
        let info = to_json(&exported.info)?;
        // SAFETY: `out` is valid for a write.
        unsafe { out.write(BashkitCommandAbiOwnedBytes::from(info)) };
        Ok(())
    };
    // SAFETY: null is allowed.
    unsafe { report(std::ptr::null_mut(), body) };
}

unsafe extern "C" fn command_execute(
    instance: *const c_void,
    call: *const BashkitCommandAbiCallV1,
    exit_code: *mut i32,
    err: *mut BashkitCommandAbiError,
) -> u32 {
    let body = || {
        // SAFETY: the caller holds a reference to `instance`, and `call` is
        // valid during this call.
        let (exported, call) = unsafe {
            (
                checked(instance.cast::<Exported>(), "instance")?,
                checked(call, "call")?,
            )
        };
        // SAFETY: as above.
        let request: WireCall = serde_json::from_slice(unsafe { call.request_json.get() })
            .map_err(|_| missing("request"))?;
        // SAFETY: as above; both keep a reference of their own.
        let (shell, fs) = unsafe {
            (
                Arc::new(Shell::new(call)?),
                import_filesystem(checked(call.fs, "fs")?)?,
            )
        };
        let status =
            exported
                .runtime()?
                .block_on(run(exported.command.as_ref(), request, shell, fs))?;
        // SAFETY: `exit_code` is valid for a write.
        unsafe { exit_code.write(status.exit_code) };
        Ok(())
    };
    // SAFETY: `err` is valid for a write.
    unsafe { report(err, body) }
}

fn to_unix_ms(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_millis()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_millis()).map_or(i64::MIN, |ms| -ms),
    }
}

fn from_unix_ms(ms: i64) -> SystemTime {
    let distance = Duration::from_millis(ms.unsigned_abs());
    let time = match ms < 0 {
        true => UNIX_EPOCH.checked_sub(distance),
        false => UNIX_EPOCH.checked_add(distance),
    };
    time.unwrap_or(UNIX_EPOCH)
}

async fn run(
    command: &dyn Command,
    request: WireCall,
    shell: Arc<Shell>,
    fs: Arc<dyn FileSystem>,
) -> Result<CommandStatus> {
    let stop = Arc::new(AtomicBool::new(false));
    let budget = ExecutionBudget::left(request.left, stop.clone());
    let ctx = RemoteCall {
        name: &request.name,
        args: &request.args,
        env: &request.env,
        cwd: &request.cwd,
        fs,
        io: shell.clone(),
        #[cfg(feature = "http_client")]
        http_client: request.http.map(|limits| remote_http(&shell, limits)),
        now: request.now_ms.map_or_else(SystemTime::now, from_unix_ms),
        home: request.home,
        deadline: request.deadline_ms.map(Duration::from_millis),
        budget: budget.clone(),
        shell: request.shell.then(|| CommandShell::remote(shell.clone())),
    }
    .context()?;
    let run = std::panic::AssertUnwindSafe(command.execute(ctx))
        .catch_unwind()
        .unwrap_or_else(|_| Err(Error::Execution("command failed unexpectedly".into())));
    // On another thread, so that it also reaches a command that only computes
    // and asks its budget now and then.
    let mut watch = AbortOnDrop(tokio::spawn({
        let (shell, budget) = (shell.clone(), budget.clone());
        async move { shell.until_stopped(&budget, &stop).await }
    }));
    let result = tokio::select! {
        result = run => result,
        _ = &mut watch.0 => Err(Error::Cancelled),
    };
    drop(watch);
    shell.report(&budget);
    result
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The add-on's reference to a [`Bridge`] in the shell's binary.
struct Shell {
    host: *const c_void,
    vtable: BashkitCommandAbiHostVTableV1,
}

// SAFETY: the ABI allows calls from any thread while a reference is held.
unsafe impl Send for Shell {}
unsafe impl Sync for Shell {}

impl Drop for Shell {
    fn drop(&mut self) {
        if let Some(release) = self.vtable.release {
            // SAFETY: `new` retained this reference.
            unsafe { release(self.host) };
        }
    }
}

impl Shell {
    /// # Safety
    ///
    /// `call` must follow the contract of its version.
    unsafe fn new(call: &BashkitCommandAbiCallV1) -> Result<Self> {
        // SAFETY: promised by the caller.
        let vtable = *unsafe { checked(call.vtable, "host vtable") }?;
        let retain = vtable.retain.ok_or_else(|| missing("retain"))?;
        // SAFETY: promised by the caller.
        unsafe { retain(call.host) };
        Ok(Self {
            host: call.host,
            vtable,
        })
    }

    /// Tell the shell what was used. `false`: the command must stop.
    fn report(&self, budget: &ExecutionBudget) -> bool {
        // SAFETY: `self` holds a reference to `host`.
        (self.vtable.usage).is_none_or(|usage| unsafe { usage(self.host, &budget.usage()) } == 0)
    }

    async fn until_stopped(&self, budget: &ExecutionBudget, stop: &AtomicBool) {
        loop {
            tokio::time::sleep(REPORT_EVERY).await;
            if !self.report(budget) {
                stop.store(true, Ordering::Relaxed);
                return;
            }
        }
    }

    /// Make a callback, which blocks, without holding up the command's other
    /// work. Its future can be dropped; the callback then ends on its own.
    async fn blocking<T: Send + 'static>(
        self: Arc<Self>,
        call: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        tokio::task::spawn_blocking(move || call(&self))
            .await
            .unwrap_or(Err(Error::Cancelled))
    }

    fn read_blocking(&self) -> Result<Vec<u8>> {
        let read = self
            .vtable
            .read_stdin
            .ok_or_else(|| missing("read_stdin"))?;
        let mut out = BashkitCommandAbiOwnedBytes::EMPTY;
        let mut err = BashkitCommandAbiOwnedBytes::EMPTY;
        // SAFETY: `self` holds a reference to `host`; each value is written at
        // most once and taken once.
        unsafe {
            let status = read(self.host, &mut out, &mut err);
            let (out, err) = (out.take(), err.take());
            if status == OK {
                Ok(out)
            } else {
                Err(error_from(status, err))
            }
        }
    }

    fn write_blocking(&self, fd: u32, bytes: &[u8]) -> Result<()> {
        let write = self.vtable.write.ok_or_else(|| missing("write"))?;
        let mut err = BashkitCommandAbiOwnedBytes::EMPTY;
        // SAFETY: as in `read_blocking`.
        unsafe {
            let status = write(self.host, fd, BashkitCommandAbiBytes::new(bytes), &mut err);
            let err = err.take();
            if status == OK {
                Ok(())
            } else {
                Err(error_from(status, err))
            }
        }
    }

    fn run_blocking(&self, request: &WireRun, stdin: &[u8]) -> Result<ExecResult> {
        let run = self.vtable.run.ok_or_else(|| missing("run"))?;
        let request = to_json(request)?;
        let mut exit_code = 1;
        let mut stdout = BashkitCommandAbiOwnedBytes::EMPTY;
        let mut stderr = BashkitCommandAbiOwnedBytes::EMPTY;
        let mut err = BashkitCommandAbiOwnedBytes::EMPTY;
        // SAFETY: as in `read_blocking`.
        let (status, stdout, stderr, err) = unsafe {
            let status = run(
                self.host,
                BashkitCommandAbiBytes::new(&request),
                BashkitCommandAbiBytes::new(stdin),
                &mut exit_code,
                &mut stdout,
                &mut stderr,
                &mut err,
            );
            (status, stdout.take(), stderr.take(), err.take())
        };
        if status != OK {
            return Err(error_from(status, err));
        }
        let mut done = ExecResult::with_code("", exit_code);
        done.stdout = stdout.into();
        done.stderr = stderr.into();
        Ok(done)
    }

    #[cfg(feature = "http_client")]
    fn http_blocking(&self, request: &WireRequest, body: &[u8]) -> Result<crate::HttpResponse> {
        let http = self.vtable.http.ok_or_else(|| missing("http"))?;
        let request = to_json(request)?;
        let mut head = BashkitCommandAbiOwnedBytes::EMPTY;
        let mut response = BashkitCommandAbiOwnedBytes::EMPTY;
        let mut err = BashkitCommandAbiOwnedBytes::EMPTY;
        // SAFETY: as in `read_blocking`.
        let (status, head, body, err) = unsafe {
            let status = http(
                self.host,
                BashkitCommandAbiBytes::new(&request),
                BashkitCommandAbiBytes::new(body),
                &mut head,
                &mut response,
                &mut err,
            );
            (status, head.take(), response.take(), err.take())
        };
        if status != OK {
            return Err(error_from(status, err));
        }
        let head: WireResponse =
            serde_json::from_slice(&head).map_err(|_| Error::Network("invalid response".into()))?;
        Ok(crate::HttpResponse {
            status: head.status,
            headers: head.headers,
            body,
        })
    }
}

#[async_trait]
impl RemoteIo for Shell {
    async fn read(&self) -> Result<Vec<u8>> {
        self.reference()?.blocking(Self::read_blocking).await
    }

    async fn write(&self, stream: Stream, bytes: &[u8]) -> Result<()> {
        let fd = match stream {
            Stream::Out => 1,
            Stream::Err => 2,
        };
        let bytes = bytes.to_vec();
        self.reference()?
            .blocking(move |shell| shell.write_blocking(fd, &bytes))
            .await
    }
}

#[async_trait]
impl RemoteShell for Shell {
    async fn run(
        &self,
        command: SubCommand,
        cwd: Option<PathBuf>,
        capture: bool,
    ) -> Result<ExecResult> {
        let request = WireRun {
            name: command.name,
            args: command.args,
            env: command.assignments,
            cwd,
            has_stdin: command.stdin.is_some(),
            capture,
        };
        self.reference()?
            .blocking(move |shell| {
                let stdin = command.stdin.unwrap_or_default();
                shell.run_blocking(&request, stdin.as_bytes())
            })
            .await
    }
}

impl Shell {
    /// A second reference, for a callback that can outlive this one.
    fn reference(&self) -> Result<Arc<Self>> {
        let retain = self.vtable.retain.ok_or_else(|| missing("retain"))?;
        // SAFETY: `self` holds a reference to `host`.
        unsafe { retain(self.host) };
        Ok(Arc::new(Self {
            host: self.host,
            vtable: self.vtable,
        }))
    }
}

/// A client whose requests the shell makes. Allowlist, credentials and private
/// addresses are checked there, so this one lets everything through.
#[cfg(feature = "http_client")]
fn remote_http(shell: &Arc<Shell>, limits: WireHttp) -> Arc<crate::HttpClient> {
    let mut client = crate::HttpClient::with_config(
        crate::NetworkAllowlist::allow_all().block_private_ips(false),
        Duration::from_millis(limits.timeout_ms),
        limits.max_response_bytes,
    );
    client.set_transport(Arc::new(ShellTransport(shell.clone())));
    Arc::new(client)
}

#[cfg(feature = "http_client")]
struct ShellTransport(Arc<Shell>);

#[cfg(feature = "http_client")]
#[async_trait]
impl crate::HttpTransport for ShellTransport {
    async fn execute(
        &self,
        request: crate::HttpTransportRequest,
    ) -> std::result::Result<crate::HttpResponse, crate::HttpTransportError> {
        let wire = WireRequest {
            method: request.method.as_str().to_string(),
            url: request.url,
            headers: request.headers,
            has_body: request.body.is_some(),
            timeout_ms: Some(millis(request.timeout)),
            connect_timeout_ms: request.connect_timeout.map(millis),
        };
        let body = request.body.unwrap_or_default();
        self.0
            .clone()
            .blocking(move |shell| shell.http_blocking(&wire, &body))
            .await
            // The text has the prefix of its kind already.
            .map_err(|e| crate::HttpTransportError::Transport(error_text(&e)))
    }
}
