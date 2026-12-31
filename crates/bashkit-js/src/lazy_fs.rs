//! `FileSystem.lazy()`: a [`LazyProvider`] over JS callbacks.
//!
//! The core [`LazyFs`](bashkit::LazyFs) owns validation, caching, request
//! sharing and errors. This module only dispatches `readDir`/`readFile` to
//! the TS wrapper and keeps those calls from deadlocking the event loop.
//!
//! Decision: callbacks dispatch through a threadsafe function onto the Node
//! event loop. Sync entry points (`executeSync()`, `bash.readFile()`, ...)
//! block that loop, so a callback they wait on could never run.
//! [`JsLazyProvider::check_fetch`] runs before every cache miss, before the
//! per-path lock, and decides:
//! - on the owning JS thread itself: fail at once (a sync entry point is
//!   polling this future);
//! - inside an execution's task ([`in_execution`]): proceed. No sync caller
//!   can be waiting on this task, so if the loop is busy the callback simply
//!   runs once it is free, and the execution deadline (`timeoutMs`) bounds it;
//! - anywhere else, i.e. helper threads such as sqlite's VFS I/O thread: fail
//!   at once. Such threads block a runtime worker (or the JS thread) until
//!   they finish and cannot be reached by the execution deadline, so waiting
//!   on a promise there can starve or hang the runtime. They are served from
//!   the cache only; scripts load content first (for example `cp` it out).
//!
//! Lazy handles are mounted directly (`mountLazyFileSystem`) and refuse
//! `toExternal()`: the C ABI bridge blocks a runtime worker per operation,
//! which pending promises would starve.
//!
//! THREAT[TM-DOS-159]: the TS dispatcher checks content sizes, entry counts
//! and a listing's encoded size before JSON or base64 encoding, and raw
//! responses are length-checked here before parsing. Concurrent callbacks
//! share the process-wide callback semaphore (#982); a callback that never
//! settles holds a permit until `timeoutMs` drops it.

use std::io::{Error as IoError, ErrorKind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::ThreadId;
use std::time::Duration;

use base64::Engine;
use bashkit::time::UNIX_EPOCH;
use bashkit::{
    LazyDirEntry, LazyEntryKind, LazyFileContent, LazyProvider, async_trait, too_many_dir_entries,
};
use napi::bindgen_prelude::Promise;
use serde::Deserialize;

/// Upper bound on one raw `readDir` response. The TS dispatcher keeps the
/// encoded listing below [`MAX_LISTING_ENTRY_BYTES`] so this never trips on
/// a valid listing.
pub(crate) const MAX_LISTING_RESPONSE_BYTES: u64 = 128 * 1024 * 1024;
/// Byte budget the TS dispatcher applies to a listing's encoded entries.
pub(crate) const MAX_LISTING_ENTRY_BYTES: u64 =
    MAX_LISTING_RESPONSE_BYTES - RESPONSE_OVERHEAD_BYTES;
/// JSON escapes one content byte to at most six (`\u0001`); base64 needs 4/3.
const MAX_JSON_EXPANSION: u64 = 6;
/// Room for the response envelope and bounded error messages.
const RESPONSE_OVERHEAD_BYTES: u64 = 4096;
const LAZY_EXPORT_ERROR: &str =
    "filesystems of instances with a lazy mount cannot be exported with toExternal()";
const LAZY_AFTER_EXPORT_ERROR: &str = "cannot mount a lazy filesystem into an instance whose filesystem was exported with toExternal()";

/// Per-instance bookkeeping that keeps lazy mounts off the C ABI bridge,
/// whichever happens first: a lazy mount refuses an instance whose
/// filesystem was exported, and an export refuses an instance with a lazy
/// mount. Both flags are sticky (never cleared by `unmount`) and set only
/// once the mount or export succeeded. Mounts and exports run on the same JS
/// thread, so neither can slip in while the other is in progress.
#[derive(Default)]
pub(crate) struct LazyMountGuard {
    has_lazy_mounts: AtomicBool,
    exported: AtomicBool,
}

impl LazyMountGuard {
    /// Run `export` unless the instance has a lazy mount.
    pub(crate) fn export<T>(&self, export: impl FnOnce() -> napi::Result<T>) -> napi::Result<T> {
        if self.has_lazy_mounts.load(Ordering::SeqCst) {
            return Err(napi::Error::from_reason(LAZY_EXPORT_ERROR));
        }
        let exported = export()?;
        self.exported.store(true, Ordering::SeqCst);
        Ok(exported)
    }

    /// Run `mount` unless the instance was exported.
    pub(crate) fn mount_lazy(&self, mount: impl FnOnce() -> napi::Result<()>) -> napi::Result<()> {
        if self.exported.load(Ordering::SeqCst) {
            return Err(napi::Error::from_reason(LAZY_AFTER_EXPORT_ERROR));
        }
        mount()?;
        self.has_lazy_mounts.store(true, Ordering::SeqCst);
        Ok(())
    }
}

tokio::task_local! {
    static IN_EXECUTION: ();
}

/// Run an execution future so lazy filesystem reads polled by it know that
/// no synchronous caller can be waiting on them.
pub(crate) async fn in_execution<F: std::future::Future>(future: F) -> F::Output {
    IN_EXECUTION.scope((), future).await
}

pub(crate) fn in_execution_scope() -> bool {
    IN_EXECUTION.try_with(|_| ()).is_ok()
}

pub(crate) const LAZY_FS_SYNC_ERROR: &str = "lazy filesystem callbacks require async access (execute()); synchronous calls such as executeSync() or bash.readFile() would deadlock because the JS event loop is blocked";
const LAZY_FS_HELPER_THREAD_ERROR: &str = "lazy file not loaded yet: helper threads (such as sqlite -backend vfs) only see lazy files a script has already read, e.g. with cat FILE > /dev/null";

/// `(requestJson) => Promise<responseJson>`; the TS wrapper adapts user callbacks.
pub(crate) type LazyFsTsfn = napi::threadsafe_function::ThreadsafeFunction<
    String,
    Promise<String>,
    String,
    napi::Status,
    false,
    true,
>;

#[derive(Deserialize)]
struct WireEntry {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<f64>,
    mode: Option<f64>,
    modified: Option<f64>,
}

#[derive(Deserialize)]
struct WireResponse {
    #[serde(default)]
    missing: bool,
    /// Already sanitized and bounded by the TS dispatcher (TM-INF-036).
    error: Option<String>,
    /// `error.code`, when it is a string.
    code: Option<String>,
    entries: Option<Vec<WireEntry>>,
    text: Option<String>,
    base64: Option<String>,
    /// Byte size of content the dispatcher refused to encode.
    oversize: Option<f64>,
    /// Why the dispatcher refused a listing, see [`listing_refused`].
    refused: Option<String>,
}

/// The error of a listing over a limit: too many entries, or names too long to
/// send. A glob ends the script with it instead of matching nothing (#3360).
pub(crate) fn listing_refused(reason: &str, max_entries: usize) -> bashkit::Error {
    if reason == "entries" {
        return too_many_dir_entries(max_entries);
    }
    IoError::new(ErrorKind::QuotaExceeded, "directory listing is too large").into()
}

pub(crate) fn invalid(msg: impl Into<String>) -> bashkit::Error {
    IoError::new(ErrorKind::InvalidData, msg.into()).into()
}

fn callback_failed() -> bashkit::Error {
    IoError::other("lazy filesystem callback failed").into()
}

/// Dispatch one request to JS under the process-wide callback semaphore and
/// return the raw JSON response.
pub(crate) async fn dispatch(
    callback: Arc<LazyFsTsfn>,
    request: String,
) -> bashkit::Result<String> {
    // Bound concurrent JS callbacks across all instances (issue #982).
    let _permit = crate::callback_semaphore()
        .acquire()
        .await
        .map_err(|_| callback_failed())?;
    // TSFN/promise failures carry napi status noise; the TS dispatcher
    // already turns user errors into `{error}`, so only a generic message is
    // surfaced here (TM-INF-028).
    let promise = callback
        .call_async(request)
        .await
        .map_err(|_| callback_failed())?;
    promise.await.map_err(|_| callback_failed())
}

/// Non-negative finite number truncated to an integer, else `None`.
pub(crate) fn whole(n: Option<f64>) -> Option<u64> {
    n.filter(|v| v.is_finite() && *v >= 0.0).map(|v| v as u64)
}

/// Largest raw response accepted for a `readFile` of up to `max_bytes` bytes.
pub(crate) fn max_file_response_bytes(max_bytes: u64) -> u64 {
    max_bytes
        .saturating_mul(MAX_JSON_EXPANSION)
        .saturating_add(RESPONSE_OVERHEAD_BYTES)
}

fn entry_from_wire(e: WireEntry) -> bashkit::Result<LazyDirEntry> {
    let kind = match e.kind.as_str() {
        "file" => LazyEntryKind::File,
        "dir" | "directory" => LazyEntryKind::Directory,
        other => {
            return Err(invalid(format!(
                "lazy filesystem readDir returned unsupported entry type {:?}",
                other.chars().take(32).collect::<String>()
            )));
        }
    };
    let mut entry = LazyDirEntry::new(e.name, kind);
    // Out-of-range optional fields fall back to defaults rather than failing
    // the whole listing.
    entry.size = whole(e.size);
    entry.mode = whole(e.mode).and_then(|m| u32::try_from(m).ok());
    entry.modified =
        whole(e.modified).and_then(|ms| UNIX_EPOCH.checked_add(Duration::from_millis(ms)));
    Ok(entry)
}

/// [`LazyProvider`] that forwards to the TS dispatcher.
pub(crate) struct JsLazyProvider {
    callback: Arc<LazyFsTsfn>,
    js_thread: ThreadId,
}

impl JsLazyProvider {
    pub(crate) fn new(callback: LazyFsTsfn) -> Self {
        Self {
            callback: Arc::new(callback),
            js_thread: std::thread::current().id(),
        }
    }

    async fn call(
        &self,
        request: serde_json::Value,
        max_response_bytes: u64,
    ) -> bashkit::Result<WireResponse> {
        // Inside an execution, so the execution deadline (`timeoutMs`) drops
        // this future if the callback never settles.
        let raw = dispatch(self.callback.clone(), request.to_string()).await?;
        if raw.len() as u64 > max_response_bytes {
            return Err(invalid("lazy filesystem callback response is too large"));
        }
        let resp: WireResponse = serde_json::from_str(&raw)
            .map_err(|_| invalid("lazy filesystem callback returned a malformed response"))?;
        if let Some(message) = resp.error {
            // A known errno name (`EACCES`) is the error of the read; its text
            // is ours, so nothing of the host's message is in it.
            if let Some(error) = resp.code.as_deref().and_then(bashkit::from_errno_name) {
                return Err(error.into());
            }
            return Err(IoError::other(message).into());
        }
        Ok(resp)
    }
}

fn path_str(path: &Path) -> bashkit::Result<&str> {
    // `LazyFs` currently builds UTF-8 paths, but a future caller must never
    // turn an invalid path into a request for a different resource.
    path.to_str().ok_or_else(|| {
        IoError::new(
            ErrorKind::InvalidInput,
            "lazy filesystem path must be valid UTF-8",
        )
        .into()
    })
}

#[async_trait]
impl LazyProvider for JsLazyProvider {
    async fn read_dir(
        &self,
        path: &Path,
        max_entries: usize,
    ) -> bashkit::Result<Option<Vec<LazyDirEntry>>> {
        let request = serde_json::json!({
            "op": "readDir",
            "path": path_str(path)?,
            "limit": max_entries,
            "maxBytes": MAX_LISTING_ENTRY_BYTES,
        });
        let resp = self.call(request, MAX_LISTING_RESPONSE_BYTES).await?;
        if resp.missing {
            return Ok(None);
        }
        if let Some(refused) = resp.refused {
            return Err(listing_refused(&refused, max_entries));
        }
        let wire = resp
            .entries
            .ok_or_else(|| invalid("lazy filesystem readDir returned no entries"))?;
        if wire.len() > max_entries {
            return Err(too_many_dir_entries(max_entries));
        }
        wire.into_iter()
            .map(entry_from_wire)
            .collect::<bashkit::Result<_>>()
            .map(Some)
    }

    async fn read_file(
        &self,
        path: &Path,
        max_bytes: u64,
    ) -> bashkit::Result<Option<LazyFileContent>> {
        let request = serde_json::json!({
            "op": "readFile",
            "path": path_str(path)?,
            "limit": max_bytes,
        });
        let resp = self
            .call(request, max_file_response_bytes(max_bytes))
            .await?;
        if let Some(size) = whole(resp.oversize) {
            return Ok(Some(LazyFileContent::TooLarge { size }));
        }
        if resp.missing {
            return Ok(None);
        }
        let bytes = match (resp.text, resp.base64) {
            (Some(text), _) => text.into_bytes(),
            (None, Some(b64)) => base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|_| invalid("lazy filesystem readFile returned invalid base64"))?,
            (None, None) => return Err(invalid("lazy filesystem readFile returned no content")),
        };
        Ok(Some(LazyFileContent::Bytes(bytes)))
    }

    /// See the module docs.
    fn check_fetch(&self) -> bashkit::Result<()> {
        if std::thread::current().id() == self.js_thread {
            return Err(IoError::new(ErrorKind::WouldBlock, LAZY_FS_SYNC_ERROR).into());
        }
        if in_execution_scope() {
            return Ok(());
        }
        Err(IoError::new(ErrorKind::WouldBlock, LAZY_FS_HELPER_THREAD_ERROR).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn provider_paths_reject_non_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let path = Path::new(OsStr::from_bytes(b"/invalid\xff"));
        assert!(matches!(
            path_str(path),
            Err(bashkit::Error::Io(error)) if error.kind() == ErrorKind::InvalidInput
        ));
        assert_eq!(path_str(Path::new("/src/file")).unwrap(), "/src/file");
    }

    #[test]
    fn whole_rejects_out_of_range_numbers() {
        assert_eq!(whole(Some(12.9)), Some(12));
        assert_eq!(whole(Some(-1.0)), None);
        assert_eq!(whole(Some(f64::NAN)), None);
        assert_eq!(whole(None), None);
    }

    #[test]
    fn wire_entries_keep_out_of_range_fields_optional() {
        let entry = entry_from_wire(WireEntry {
            name: "f".into(),
            kind: "file".into(),
            size: Some(-1.0),
            mode: Some(1e12),
            modified: Some(f64::INFINITY),
        })
        .unwrap();
        assert_eq!((entry.size, entry.mode, entry.modified), (None, None, None));
        let unsupported = WireEntry {
            name: "l".into(),
            kind: "symlink".into(),
            size: None,
            mode: None,
            modified: None,
        };
        assert!(entry_from_wire(unsupported).is_err());
    }
}
