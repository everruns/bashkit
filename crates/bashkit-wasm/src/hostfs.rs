//! Host-backed filesystem bridge for the wasm bindings.
//!
//! Important decisions (see `knowledge/runtimes/browser-package.md`):
//!
//! - **The host owns the bytes.** `new Bash({ fs })` replaces the in-memory VFS
//!   with a JS object the embedder supplies, so the interpreter reads and writes
//!   through the embedder's store (a Durable Object, IndexedDB, an OPFS handle)
//!   instead of a copy. No seeding pass, no write-back diff, no size ceiling
//!   beyond the host's own.
//! - **Async only.** Every host call may return a `Promise`, so a script that
//!   touches the filesystem suspends. `executeSync` cannot await and reports the
//!   suspension; embedders with a host fs use `execute()`.
//! - **`Send` bridging.** `js_sys` values and `JsFuture` are `!Send` while
//!   `FsBackend` is `Send + Sync`. Same treatment as `JsBuiltin`: build and call
//!   inside a synchronous scope, then cross the await point through a
//!   `SendWrapper`, which is sound on single-threaded wasm.
//! - **`FsBackend`, not `FileSystem`.** The host implements raw storage; POSIX
//!   semantics (parent checks, type checks, symlink resolution) stay in
//!   `PosixFs` so every host gets them for free and hosts stay small.
//! - **Optional methods degrade, they do not fail silently.** `append`, `copy`,
//!   `rename`, and `chmod` are synthesized from the required primitives when the
//!   host omits them; `symlink` / `readLink` report `Unsupported` because they
//!   cannot be faked.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use bashkit::{
    DirEntry, FileType, FsBackend, Metadata, ReadCharge, Result as BashkitResult, async_trait,
    charge_dir_entry, charge_read,
};
use send_wrapper::SendWrapper;
use wasm_bindgen::prelude::*;
// `Metadata` timestamps are `web_time::SystemTime` on wasm32 (bashkit's
// `time_compat` alias, which is crate-private). Depend on the same crate at the
// same workspace pin so the types unify.
use web_time::{SystemTime, UNIX_EPOCH};

/// Methods a host filesystem must provide. Missing ones make construction fail
/// loudly instead of surfacing as mid-script errors.
const REQUIRED: &[&str] = &[
    "read", "write", "mkdir", "remove", "stat", "readDir", "exists",
];

/// A `FsBackend` that forwards every operation to a JS object.
pub struct HostFs {
    obj: SendWrapper<js_sys::Object>,
}

impl HostFs {
    /// Validate and adopt a JS host filesystem.
    pub fn new(value: JsValue) -> Result<Self, JsError> {
        if !value.is_object() {
            return Err(JsError::new("fs must be an object"));
        }
        let obj = js_sys::Object::from(value);
        for name in REQUIRED {
            if method(&obj, name).is_none() {
                return Err(JsError::new(&format!(
                    "fs is missing the required method '{name}'"
                )));
            }
        }
        Ok(Self {
            obj: SendWrapper::new(obj),
        })
    }

    fn has(&self, name: &str) -> bool {
        method(&self.obj, name).is_some()
    }

    /// Invoke a host method with already-`Send` arguments.
    ///
    /// Arguments are converted to `JsValue` inside this synchronous scope so no
    /// `!Send` value is ever live across the await in [`HostFs::call`].
    fn invoke(&self, name: &str, args: &[Arg]) -> Result<Invoked, JsValue> {
        let func = method(&self.obj, name)
            .ok_or_else(|| JsValue::from(JsError::new(&format!("fs.{name} is not a function"))))?;
        let js_args = js_sys::Array::new();
        for arg in args {
            js_args.push(&arg.to_js());
        }
        let ret = js_sys::Reflect::apply(&func, &self.obj, &js_args)?;
        match ret.dyn_into::<js_sys::Promise>() {
            Ok(promise) => Ok(Invoked::Pending(SendWrapper::new(
                wasm_bindgen_futures::JsFuture::from(promise),
            ))),
            Err(value) => Ok(Invoked::Done(SendWrapper::new(value))),
        }
    }

    /// Call a host method, awaiting the result when it returns a `Promise`.
    async fn call(&self, name: &str, args: &[Arg]) -> BashkitResult<SendWrapper<JsValue>> {
        self.call_bounded(name, args, None).await
    }

    async fn call_bounded(
        &self,
        name: &str,
        args: &[Arg],
        charge: ReadCharge<'_>,
    ) -> BashkitResult<SendWrapper<JsValue>> {
        let invoked = self
            .invoke(name, args)
            .map_err(|e| host_error(name, &e, charge))?;
        match invoked {
            Invoked::Done(value) => Ok(value),
            Invoked::Pending(future) => match future.await {
                Ok(value) => Ok(SendWrapper::new(value)),
                Err(e) => Err(host_error(name, &e, charge)),
            },
        }
    }

    async fn call_unit(&self, name: &str, args: &[Arg]) -> BashkitResult<()> {
        self.call(name, args).await.map(|_| ())
    }
}

enum Invoked {
    Done(SendWrapper<JsValue>),
    Pending(SendWrapper<wasm_bindgen_futures::JsFuture>),
}

/// A host-call argument. `Send` by construction so it can live in the async
/// method bodies; converted to `JsValue` only inside [`HostFs::invoke`].
enum Arg {
    Str(String),
    Bytes(Vec<u8>),
    Bool(bool),
    Num(f64),
}

impl Arg {
    fn path(path: &Path) -> Self {
        Arg::Str(path.to_string_lossy().into_owned())
    }

    fn to_js(&self) -> JsValue {
        match self {
            Arg::Str(s) => JsValue::from_str(s),
            Arg::Bytes(b) => js_sys::Uint8Array::from(b.as_slice()).into(),
            Arg::Bool(b) => JsValue::from_bool(*b),
            Arg::Num(n) => JsValue::from_f64(*n),
        }
    }
}

#[async_trait]
impl FsBackend for HostFs {
    async fn read(&self, path: &Path) -> BashkitResult<Vec<u8>> {
        self.read_bounded(path, None).await
    }

    async fn read_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> BashkitResult<Vec<u8>> {
        let value = self
            .call_bounded("read", &[Arg::path(path)], charge)
            .await?;
        to_bytes(&value, charge)
    }

    async fn write(&self, path: &Path, content: &[u8]) -> BashkitResult<()> {
        self.call_unit("write", &[Arg::path(path), Arg::Bytes(content.to_vec())])
            .await
    }

    async fn append(&self, path: &Path, content: &[u8]) -> BashkitResult<()> {
        if self.has("append") {
            return self
                .call_unit("append", &[Arg::path(path), Arg::Bytes(content.to_vec())])
                .await;
        }
        // Synthesized: read-modify-write. A host that cares about concurrent
        // appends implements `append` itself.
        let mut merged = match self.read(path).await {
            Ok(existing) => existing,
            Err(e) if is_not_found(&e) => Vec::new(),
            Err(e) => return Err(e),
        };
        merged.extend_from_slice(content);
        self.write(path, &merged).await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> BashkitResult<()> {
        self.call_unit("mkdir", &[Arg::path(path), Arg::Bool(recursive)])
            .await
    }

    async fn remove(&self, path: &Path, recursive: bool) -> BashkitResult<()> {
        self.call_unit("remove", &[Arg::path(path), Arg::Bool(recursive)])
            .await
    }

    async fn stat(&self, path: &Path) -> BashkitResult<Metadata> {
        let value = self.call("stat", &[Arg::path(path)]).await?;
        parse_metadata(&value).ok_or_else(|| invalid("fs.stat must resolve to a stat object"))
    }

    async fn read_dir(&self, path: &Path) -> BashkitResult<Vec<DirEntry>> {
        self.read_dir_bounded(path, None).await
    }

    async fn read_dir_bounded(
        &self,
        path: &Path,
        charge: ReadCharge<'_>,
    ) -> BashkitResult<Vec<DirEntry>> {
        let value = self
            .call_bounded("readDir", &[Arg::path(path)], charge)
            .await?;
        parse_dir_entries(&value, charge)
    }

    async fn exists(&self, path: &Path) -> BashkitResult<bool> {
        let value = self.call("exists", &[Arg::path(path)]).await?;
        // Not `unwrap_or(false)`: a host that answers with `undefined`
        // is broken, and reading that as "missing" turns every probe
        // into a silent miss — `test -f`, PATH lookups, and `mkdir -p`
        // would all quietly do the wrong thing.
        value
            .as_bool()
            .ok_or_else(|| invalid("fs.exists must resolve to a boolean"))
    }

    async fn rename(&self, from: &Path, to: &Path) -> BashkitResult<()> {
        if self.has("rename") {
            return self
                .call_unit("rename", &[Arg::path(from), Arg::path(to)])
                .await;
        }
        self.copy(from, to).await?;
        self.remove(from, false).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> BashkitResult<()> {
        if self.has("copy") {
            return self
                .call_unit("copy", &[Arg::path(from), Arg::path(to)])
                .await;
        }
        let content = self.read(from).await?;
        self.write(to, &content).await
    }

    async fn symlink(&self, target: &Path, link: &Path) -> BashkitResult<()> {
        if self.has("symlink") {
            return self
                .call_unit("symlink", &[Arg::path(target), Arg::path(link)])
                .await;
        }
        Err(unsupported("symlink"))
    }

    async fn read_link(&self, path: &Path) -> BashkitResult<PathBuf> {
        if !self.has("readLink") {
            return Err(unsupported("readLink"));
        }
        let value = self.call("readLink", &[Arg::path(path)]).await?;
        value
            .as_string()
            .map(PathBuf::from)
            .ok_or_else(|| invalid("fs.readLink must resolve to a string"))
    }

    async fn chmod(&self, path: &Path, mode: u32) -> BashkitResult<()> {
        if !self.has("chmod") {
            // Hosts without a permission model accept the call and keep the
            // mode they already report from `stat`. Failing here would break
            // ordinary scripts (`chmod +x build.sh`) for no benefit.
            return Ok(());
        }
        self.call_unit("chmod", &[Arg::path(path), Arg::Num(f64::from(mode))])
            .await
    }
}

// ---------------------------------------------------------------------------
// JS <-> Rust conversions
// ---------------------------------------------------------------------------

fn method(obj: &js_sys::Object, name: &str) -> Option<js_sys::Function> {
    js_sys::Reflect::get(obj, &JsValue::from_str(name))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
}

fn to_bytes(value: &JsValue, charge: ReadCharge<'_>) -> BashkitResult<Vec<u8>> {
    if let Some(text) = value.dyn_ref::<js_sys::JsString>() {
        if charge.is_some() {
            // Reject oversized inputs before scanning them. Each UTF-16 unit
            // needs at least one UTF-8 byte. Count the rest without copying.
            let units = text.length() as usize;
            charge_read(charge, units)?;
            let chars = || {
                char::decode_utf16(text.iter()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            };
            let bytes = chars()
                .map(char::len_utf8)
                .fold(0usize, usize::saturating_add);
            if bytes > units {
                charge_read(charge, bytes - units)?;
            }
            // wasm-bindgen's string conversion can allocate up to three times
            // the input length. Encode into exactly the storage we reserved.
            let mut result = String::with_capacity(bytes);
            for c in chars() {
                result.push(c);
            }
            return Ok(result.into_bytes());
        }
        return Ok(String::from(text).into_bytes());
    }
    let view;
    let array = if let Some(array) = value.dyn_ref::<js_sys::Uint8Array>() {
        array
    } else if let Some(buffer) = value.dyn_ref::<js_sys::ArrayBuffer>() {
        view = js_sys::Uint8Array::new(buffer);
        &view
    } else {
        return Err(invalid(
            "fs.read must resolve to a Uint8Array, ArrayBuffer, or string",
        ));
    };
    charge_read(charge, array.length() as usize)?;
    Ok(array.to_vec())
}

fn get(value: &JsValue, key: &str) -> Option<JsValue> {
    js_sys::Reflect::get(value, &JsValue::from_str(key)).ok()
}

// Check host-controlled metadata and diagnostic lengths before wasm-bindgen
// copies the strings. Invalid fields must not trigger an unbounded allocation.
fn short_string(value: &JsValue, max_units: u32) -> Option<String> {
    let text = value.dyn_ref::<js_sys::JsString>()?;
    (text.length() <= max_units).then(|| String::from(text))
}

fn file_type(value: &JsValue) -> Option<FileType> {
    match short_string(&get(value, "type")?, 9)?.as_str() {
        "file" => Some(FileType::File),
        "dir" | "directory" => Some(FileType::Directory),
        "symlink" => Some(FileType::Symlink),
        "fifo" => Some(FileType::Fifo),
        _ => None,
    }
}

fn parse_metadata(value: &JsValue) -> Option<Metadata> {
    if !value.is_object() {
        return None;
    }
    let file_type = file_type(value)?;
    let default_mode = if file_type.is_dir() { 0o755 } else { 0o644 };
    Some(Metadata {
        file_type,
        uid: owner_id(value, "uid")?,
        gid: owner_id(value, "gid")?,
        size: get(value, "size").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64,
        mode: get(value, "mode")
            .and_then(|v| v.as_f64())
            .map_or(default_mode, |m| m as u32),
        modified: get(value, "mtimeMs")
            .and_then(|v| v.as_f64())
            .map_or_else(SystemTime::now, from_epoch_ms),
        created: SystemTime::now(),
    })
}

fn owner_id(value: &JsValue, key: &str) -> Option<u32> {
    let value = get(value, key)?;
    if value.is_undefined() {
        return Some(1000);
    }
    let id = value.as_f64()?;
    (id.is_finite() && id.fract() == 0.0 && (0.0..=u32::MAX as f64).contains(&id))
        .then_some(id as u32)
}

fn from_epoch_ms(ms: f64) -> SystemTime {
    let ms = if ms.is_finite() && ms > 0.0 { ms } else { 0.0 };
    UNIX_EPOCH + std::time::Duration::from_millis(ms as u64)
}

fn parse_dir_entries(value: &JsValue, charge: ReadCharge<'_>) -> BashkitResult<Vec<DirEntry>> {
    let malformed = || invalid("fs.readDir must resolve to an array of dirent objects");
    let array = value.dyn_ref::<js_sys::Array>().ok_or_else(malformed)?;
    // Never preallocate from a host-supplied length on the metered path.
    let mut entries = if charge.is_some() {
        Vec::new()
    } else {
        Vec::with_capacity(array.length() as usize)
    };
    for item in array.iter() {
        let name = get(&item, "name")
            .and_then(|v| v.dyn_into::<js_sys::JsString>().ok())
            .ok_or_else(malformed)?;
        // Three UTF-8 bytes per UTF-16 unit covers even lone surrogates.
        charge_dir_entry(charge, (name.length() as usize).saturating_mul(3))?;
        entries.push(DirEntry {
            name: name.into(),
            metadata: parse_metadata(&item).ok_or_else(malformed)?,
        });
    }
    Ok(entries)
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Map a thrown/rejected host error onto an `io::ErrorKind` so builtins print
/// the message bash users expect ("No such file or directory", not "host
/// error"). Hosts opt in by setting `error.code`; anything else is `Other`.
fn host_error(method: &str, value: &JsValue, charge: ReadCharge<'_>) -> bashkit::Error {
    let code = get(value, "code").and_then(|v| short_string(&v, 9));
    // A runtime that bounds its response gets the start of the host's text:
    // its length is up to the host, and it is copied before any charge.
    let max_units = charge.map_or(u32::MAX, |_| MAX_BOUNDED_MESSAGE_UNITS);
    let message = error_message(value, max_units).unwrap_or_else(|| format!("fs.{method} failed"));
    let kind = match code.as_deref() {
        Some("ENOENT") => ErrorKind::NotFound,
        Some("EEXIST") => ErrorKind::AlreadyExists,
        Some("EACCES") | Some("EPERM") => ErrorKind::PermissionDenied,
        Some("EISDIR") => ErrorKind::IsADirectory,
        Some("ENOTDIR") => ErrorKind::NotADirectory,
        Some("ENOTEMPTY") => ErrorKind::DirectoryNotEmpty,
        Some("EXDEV") => ErrorKind::CrossesDevices,
        Some("ENOSYS") => ErrorKind::Unsupported,
        _ => ErrorKind::Other,
    };
    std::io::Error::new(kind, message).into()
}

/// Longest host error text, in UTF-16 units, for a bounded read or listing.
const MAX_BOUNDED_MESSAGE_UNITS: u32 = 256;

fn error_message(value: &JsValue, max_units: u32) -> Option<String> {
    let text = value
        .dyn_ref::<js_sys::JsString>()
        .cloned()
        .or_else(|| get(value, "message")?.dyn_into().ok())?;
    if text.length() <= max_units {
        return Some(text.into());
    }
    Some(String::from(text.slice(0, max_units)) + "...")
}

fn invalid(message: &str) -> bashkit::Error {
    std::io::Error::new(ErrorKind::InvalidData, message.to_string()).into()
}

fn unsupported(method: &str) -> bashkit::Error {
    std::io::Error::new(
        ErrorKind::Unsupported,
        format!("the host filesystem does not implement {method}"),
    )
    .into()
}

fn is_not_found(error: &bashkit::Error) -> bool {
    matches!(error, bashkit::Error::Io(e) if e.kind() == ErrorKind::NotFound)
}
