//! `FileSystem.host()`: a file system that a JS object answers (#3322).
//!
//! Important decisions:
//!
//! - **The object is the one the WASM bindings take as `fs`**
//!   (`bashkit-wasm/src/hostfs.rs`): the same methods and shapes, so one object
//!   works in both packages. Only `read`, `stat` and `readDir` are required
//!   here; without `write` the file system is read-only, as in Python
//!   (`bashkit-python/src/host_fs.rs`).
//! - **Raw storage only.** Type checks and parent checks are `PosixFs`'s.
//! - **Nothing is cached**, unlike `FileSystem.lazy()`.
//! - **Transport and its rules are those of `lazy_fs.rs`**: JSON requests to a
//!   dispatcher in the TS wrapper, no calls while the JS thread waits, none
//!   from helper threads, no C ABI. Each call checks this itself
//!   ([`JsHostFs::call`]), since no content is served without a call.
//! - THREAT[TM-DOS-159]: the dispatcher checks sizes and entry counts before it
//!   encodes; responses are length-checked here before parsing.
//! - THREAT[TM-INF-036]: a known errno `code` gives fixed text; any other
//!   message is stripped of paths and addresses by the dispatcher.

use std::io::{Error as IoError, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::ThreadId;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bashkit::time::{SystemTime, UNIX_EPOCH};
use bashkit::{
    DirEntry, FileReader, FileType, FsBackend, Metadata, ReadCharge, Result, async_trait,
    charge_dir_entry, charge_read, too_many_dir_entries,
};
use serde::Deserialize;
use serde_json::json;

use crate::lazy_fs::{
    LazyFsTsfn, MAX_LISTING_ENTRY_BYTES, MAX_LISTING_RESPONSE_BYTES, dispatch, in_execution_scope,
    invalid, listing_refused, max_file_response_bytes, whole,
};

/// Files up to this size are read whole, also by a host with `readRange`.
const IN_PARTS_ABOVE: u64 = 1 << 20;
/// Most bytes asked of `readRange` at a time.
const MAX_PART_BYTES: usize = 1 << 20;
/// Default for the most entries one `readDir` may return, as in `LazyFs`.
pub(crate) const MAX_DIR_ENTRIES: usize = 100_000;
/// Largest response without content: metadata, a link target, an error.
const MAX_SMALL_RESPONSE_BYTES: u64 = 64 * 1024;

const SYNC_ERROR: &str = "host filesystem calls require async access (execute()); synchronous calls such as executeSync() or bash.readFile() would deadlock because the JS event loop is blocked";
const HELPER_THREAD_ERROR: &str = "helper threads (such as sqlite -backend vfs) cannot call a host filesystem; copy the file first";

#[derive(Deserialize)]
struct WireStat {
    #[serde(default)]
    name: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<f64>,
    mode: Option<f64>,
    modified: Option<f64>,
    uid: Option<f64>,
    gid: Option<f64>,
}

#[derive(Deserialize)]
struct WireResponse {
    /// Already sanitized and bounded by the TS dispatcher.
    error: Option<String>,
    code: Option<String>,
    entries: Option<Vec<WireStat>>,
    stat: Option<WireStat>,
    exists: Option<bool>,
    link: Option<String>,
    text: Option<String>,
    base64: Option<String>,
    /// Set for content that the dispatcher refused to encode.
    oversize: Option<f64>,
    /// Why the dispatcher refused a listing, see `listing_refused`.
    refused: Option<String>,
}

/// Room for `max_entries` entries, as the dispatcher estimates them: 512 bytes
/// and twice the name. V8 has no longer strings than 512 MiB.
fn listing_response_bytes(max_entries: usize) -> u64 {
    (max_entries as u64)
        .saturating_mul(640)
        .clamp(MAX_LISTING_RESPONSE_BYTES, 512 << 20)
}

/// The calls, shared by the backend and its readers.
struct Calls {
    callback: Arc<LazyFsTsfn>,
    js_thread: ThreadId,
}

impl Calls {
    async fn call(&self, request: serde_json::Value, max_bytes: u64) -> Result<WireResponse> {
        // See `lazy_fs.rs` for the three cases.
        if std::thread::current().id() == self.js_thread {
            return Err(IoError::new(ErrorKind::WouldBlock, SYNC_ERROR).into());
        }
        if !in_execution_scope() {
            return Err(IoError::new(ErrorKind::WouldBlock, HELPER_THREAD_ERROR).into());
        }
        let raw = dispatch(self.callback.clone(), request.to_string()).await?;
        if raw.len() as u64 > max_bytes {
            return Err(invalid("host filesystem response is too large"));
        }
        let resp: WireResponse = serde_json::from_str(&raw)
            .map_err(|_| invalid("host filesystem returned a malformed response"))?;
        if let Some(message) = resp.error {
            return Err(resp
                .code
                .as_deref()
                .and_then(bashkit::from_errno_name)
                .unwrap_or_else(|| IoError::other(message))
                .into());
        }
        Ok(resp)
    }

    /// Content of `read` or `readRange`, at most `limit` bytes.
    async fn content(
        &self,
        request: serde_json::Value,
        limit: u64,
        charge: ReadCharge<'_>,
    ) -> Result<Vec<u8>> {
        let resp = self.call(request, max_file_response_bytes(limit)).await?;
        if resp.oversize.is_some() {
            return Err(errno("EFBIG"));
        }
        let bytes = match (resp.text, resp.base64) {
            (Some(text), _) => text.into_bytes(),
            (None, Some(encoded)) => BASE64
                .decode(encoded)
                .map_err(|_| invalid("host filesystem returned invalid base64"))?,
            (None, None) => return Err(invalid("host filesystem returned no content")),
        };
        if bytes.len() as u64 > limit {
            return Err(errno("EFBIG"));
        }
        charge_read(charge, bytes.len())?;
        Ok(bytes)
    }
}

/// An [`FsBackend`] over the methods of a JS object.
pub(crate) struct JsHostFs {
    calls: Arc<Calls>,
    /// Names of the methods the object has, fixed when it was made.
    methods: Vec<String>,
    max_file_size: u64,
    max_dir_entries: usize,
}

impl JsHostFs {
    pub(crate) fn new(
        callback: LazyFsTsfn,
        methods: Vec<String>,
        max_file_size: u64,
        max_dir_entries: usize,
    ) -> Self {
        Self {
            calls: Arc::new(Calls {
                callback: Arc::new(callback),
                js_thread: std::thread::current().id(),
            }),
            methods,
            max_file_size,
            max_dir_entries,
        }
    }

    fn has(&self, name: &str) -> bool {
        self.methods.iter().any(|method| method == name)
    }

    async fn small(&self, request: serde_json::Value) -> Result<WireResponse> {
        self.calls.call(request, MAX_SMALL_RESPONSE_BYTES).await
    }

    fn check_writable(&self) -> Result<()> {
        if self.has("write") {
            return Ok(());
        }
        Err(IoError::new(ErrorKind::PermissionDenied, "filesystem is read-only").into())
    }

    /// A change: refused by a host that takes no writes, "not supported" by
    /// one that only lacks this method.
    async fn change(&self, name: &str, request: serde_json::Value) -> Result<()> {
        self.check_writable()?;
        if !self.has(name) {
            return Err(errno("ENOTSUP"));
        }
        self.small(request).await.map(|_| ())
    }

    async fn list(
        &self,
        path: &Path,
        max_entries: usize,
        charge: ReadCharge<'_>,
    ) -> Result<Vec<DirEntry>> {
        let max_bytes = listing_response_bytes(max_entries);
        let request = json!({
            "op": "readDir",
            "path": path_str(path)?,
            "limit": max_entries,
            "maxBytes": max_bytes - (MAX_LISTING_RESPONSE_BYTES - MAX_LISTING_ENTRY_BYTES),
        });
        let resp = self.calls.call(request, max_bytes).await?;
        if let Some(refused) = resp.refused {
            return Err(listing_refused(&refused, max_entries));
        }
        let wire = resp
            .entries
            .ok_or_else(|| invalid("host filesystem returned no entries"))?;
        if wire.len() > max_entries {
            return Err(too_many_dir_entries(max_entries));
        }
        let mut entries = Vec::new();
        for entry in wire {
            // `\` splits a path on Windows, so the entry would be listed and
            // not found.
            if matches!(entry.name.as_str(), "" | "." | "..")
                || entry.name.contains(['/', '\\', '\0'])
            {
                return Err(invalid("host filesystem returned an invalid entry name"));
            }
            charge_dir_entry(charge, entry.name.len())?;
            entries.push(DirEntry {
                metadata: metadata_from_wire(&entry)?,
                name: entry.name,
            });
        }
        Ok(entries)
    }
}

#[async_trait]
impl FsBackend for JsHostFs {
    async fn read(&self, path: &Path) -> Result<Vec<u8>> {
        self.read_bounded(path, None).await
    }

    async fn read_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        let limit = self.max_file_size;
        let request = json!({"op": "read", "path": path_str(path)?, "limit": limit});
        self.calls.content(request, limit, charge).await
    }

    async fn open_reader(&self, path: &Path) -> Result<Option<Box<dyn FileReader>>> {
        if !self.has("readRange") {
            return Ok(None);
        }
        let meta = self.stat(path).await?;
        // What `read` refuses for its size can still be read in parts.
        if !meta.file_type.is_file() || meta.size <= IN_PARTS_ABOVE.min(self.max_file_size) {
            return Ok(None);
        }
        Ok(Some(Box::new(JsHostReader {
            calls: Arc::clone(&self.calls),
            path: path_str(path)?.to_string(),
            size: meta.size,
        })))
    }

    async fn write(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.check_writable()?;
        let request =
            json!({"op": "write", "path": path_str(path)?, "base64": BASE64.encode(content)});
        self.change("write", request).await
    }

    async fn append(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.check_writable()?;
        if self.has("append") {
            let request =
                json!({"op": "append", "path": path_str(path)?, "base64": BASE64.encode(content)});
            return self.change("append", request).await;
        }
        let mut all = match self.read(path).await {
            Ok(bytes) => bytes,
            Err(e) if is_not_found(&e) => Vec::new(),
            Err(e) => return Err(e),
        };
        all.extend_from_slice(content);
        self.write(path, &all).await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        let request = json!({"op": "mkdir", "path": path_str(path)?, "recursive": recursive});
        self.change("mkdir", request).await
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        let request = json!({"op": "remove", "path": path_str(path)?, "recursive": recursive});
        self.change("remove", request).await
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        let resp = self
            .small(json!({"op": "stat", "path": path_str(path)?}))
            .await?;
        metadata_from_wire(
            &resp
                .stat
                .ok_or_else(|| invalid("host filesystem returned no stat"))?,
        )
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.list(path, self.max_dir_entries, None).await
    }

    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        self.list(path, max_entries.min(self.max_dir_entries), None)
            .await
    }

    async fn read_dir_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<DirEntry>> {
        self.list(path, self.max_dir_entries, charge).await
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        if self.has("exists") {
            return self
                .small(json!({"op": "exists", "path": path_str(path)?}))
                .await?
                .exists
                .ok_or_else(|| invalid("host filesystem returned no answer to exists"));
        }
        match self.stat(path).await {
            Ok(_) => Ok(true),
            Err(e) if is_not_found(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.check_writable()?;
        if self.has("rename") {
            let request = json!({"op": "rename", "path": path_str(from)?, "to": path_str(to)?});
            return self.change("rename", request).await;
        }
        // A directory would need a copy of its tree, which is not atomic.
        if !self.stat(from).await?.file_type.is_file() || !self.has("remove") {
            return Err(errno("ENOTSUP"));
        }
        self.copy(from, to).await?;
        self.remove(from, false).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.check_writable()?;
        if self.has("copy") {
            let request = json!({"op": "copy", "path": path_str(from)?, "to": path_str(to)?});
            return self.change("copy", request).await;
        }
        let content = self.read(from).await?;
        self.write(to, &content).await
    }

    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        let request = json!({"op": "symlink", "path": path_str(target)?, "to": path_str(link)?});
        self.change("symlink", request).await
    }

    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        if !self.has("readLink") {
            return Err(errno("ENOTSUP"));
        }
        self.small(json!({"op": "readLink", "path": path_str(path)?}))
            .await?
            .link
            .map(PathBuf::from)
            .ok_or_else(|| invalid("host filesystem returned no link target"))
    }

    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        self.check_writable()?;
        if !self.has("chmod") {
            // A host without modes keeps the ones it reports. Failing would
            // break `chmod +x build.sh` for no benefit.
            return self.stat(path).await.map(|_| ());
        }
        let request = json!({"op": "chmod", "path": path_str(path)?, "mode": mode});
        self.change("chmod", request).await
    }
}

/// Reads a file with `readRange`, one call a part.
struct JsHostReader {
    calls: Arc<Calls>,
    path: String,
    size: u64,
}

#[async_trait]
impl FileReader for JsHostReader {
    async fn read_at(&mut self, offset: u64, max_len: usize) -> Result<Vec<u8>> {
        let len = max_len.min(MAX_PART_BYTES) as u64;
        if len == 0 {
            return Ok(Vec::new());
        }
        let request = json!({"op": "readRange", "path": self.path, "offset": offset, "limit": len});
        self.calls.content(request, len, None).await
    }

    fn size(&self) -> u64 {
        self.size
    }
}

fn metadata_from_wire(wire: &WireStat) -> Result<Metadata> {
    let (file_type, default_mode) = match wire.kind.as_str() {
        "file" => (FileType::File, 0o644),
        "dir" | "directory" => (FileType::Directory, 0o755),
        "symlink" => (FileType::Symlink, 0o777),
        "fifo" => (FileType::Fifo, 0o644),
        _ => {
            return Err(invalid(
                "host filesystem returned an entry whose type is not \"file\", \"dir\" or \"symlink\"",
            ));
        }
    };
    let number = |value: Option<f64>| whole(value).and_then(|n| u32::try_from(n).ok());
    let modified: SystemTime = whole(wire.modified)
        .and_then(|ms| UNIX_EPOCH.checked_add(Duration::from_millis(ms)))
        .unwrap_or(UNIX_EPOCH);
    let defaults = Metadata::default();
    Ok(Metadata {
        file_type,
        size: whole(wire.size).unwrap_or(0),
        mode: number(wire.mode).unwrap_or(default_mode),
        modified,
        created: modified,
        uid: number(wire.uid).unwrap_or(defaults.uid),
        gid: number(wire.gid).unwrap_or(defaults.gid),
    })
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| errno("EINVAL"))
}

fn errno(name: &str) -> bashkit::Error {
    bashkit::from_errno_name(name)
        .unwrap_or_else(|| IoError::other("Input/output error"))
        .into()
}

fn is_not_found(error: &bashkit::Error) -> bool {
    matches!(error, bashkit::Error::Io(e) if e.kind() == ErrorKind::NotFound)
}
