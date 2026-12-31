//! `FileSystem.host(obj)`: a file system that a Python object answers (#3322).
//!
//! Important decisions:
//!
//! - **The object has the methods of `bashkit.FileSystem`**, with the same
//!   names, arguments and shapes (`stat` returns what `FileSystem.stat`
//!   returns). So a `FileSystem` is a valid host, and wrapping one is a test
//!   of the contract.
//! - **Raw storage only.** Type checks and parent checks are `PosixFs`'s, as
//!   for the `fs` object of the WASM bindings (`bashkit-wasm/src/hostfs.rs`).
//! - **`stat`, `read_dir` and `read_file` are required.** `exists`, `copy`,
//!   `rename` and `append_file` are made from others when they are missing.
//!   A host without `write_file` is read-only. What cannot be made up is
//!   reported as unsupported.
//! - **Plain callables.** They run on the thread that runs the script, with
//!   the GIL, like the `request` callable of `mcp=`. Nothing is cached.
//! - THREAT[TM-INF-036]: a script sees the fixed text of an errno, never the
//!   text of an exception: `str(FileNotFoundError)` holds a host path. Any
//!   other exception is a bug of the host. It goes to `sys.unraisablehook`,
//!   and the script sees only its type.
//! - THREAT[TM-DOS-159]: sizes and entry counts are checked before content is
//!   copied out of Python.

use std::io::{Error as IoError, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bashkit::{
    DirEntry, FileReader, FileType, FsBackend, Metadata, ReadCharge, Result, async_trait,
    charge_dir_entry, charge_read, too_many_dir_entries,
};
use pyo3::exceptions::{
    PyFileExistsError, PyFileNotFoundError, PyIsADirectoryError, PyNotADirectoryError, PyOSError,
    PyPermissionError, PyRuntimeError, PyTypeError,
};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyInt, PyString};

const REQUIRED: [&str; 3] = ["stat", "read_dir", "read_file"];
const OPTIONAL: [&str; 11] = [
    "read_range",
    "exists",
    "read_link",
    "write_file",
    "append_file",
    "mkdir",
    "remove",
    "rename",
    "copy",
    "symlink",
    "chmod",
];
/// Files up to this size are read whole, also by a host with `read_range`.
const IN_PARTS_ABOVE: u64 = 1 << 20;
/// Most bytes asked of `read_range` at a time.
const MAX_PART_BYTES: usize = 1 << 20;
/// Default for the most entries one `read_dir` may return, as in `LazyFs`.
pub(crate) const MAX_DIR_ENTRIES: usize = 100_000;

/// An [`FsBackend`] over the methods of a Python object.
pub(crate) struct PyHostFs {
    host: Arc<Py<PyAny>>,
    max_file_size: u64,
    max_dir_entries: usize,
}

impl PyHostFs {
    pub(crate) fn new(
        host: &Bound<'_, PyAny>,
        max_file_size: u64,
        max_dir_entries: usize,
    ) -> PyResult<Self> {
        for name in REQUIRED {
            if method(host, name)?.is_none() {
                return Err(PyTypeError::new_err(format!(
                    "FileSystem.host() needs an object with the method '{name}'"
                )));
            }
        }
        for name in REQUIRED.into_iter().chain(OPTIONAL) {
            if let Some(callable) = method(host, name)?
                && crate::is_coroutine_callable(host.py(), &callable)?
            {
                return Err(PyTypeError::new_err(format!(
                    "'{name}' must be a plain method, not an async one"
                )));
            }
        }
        Ok(Self {
            host: Arc::new(host.clone().unbind()),
            max_file_size,
            max_dir_entries,
        })
    }

    fn has(&self, name: &str) -> Result<bool> {
        crate::attach_worker(|py| {
            method(self.host.bind(py), name)
                .map(|found| found.is_some())
                .map_err(|e| host_error(py, e))
        })
    }

    /// Call `name` and turn its result into a Rust value while attached.
    fn call<T>(
        &self,
        name: &str,
        args: &[Arg<'_>],
        convert: impl FnOnce(&Bound<'_, PyAny>) -> Result<T>,
    ) -> Result<T> {
        call(&self.host, name, args, convert)
    }

    fn call_unit(&self, name: &str, args: &[Arg<'_>]) -> Result<()> {
        self.call(name, args, |_| Ok(()))
    }

    /// A change: refused by a host that takes no writes, "not supported" by
    /// one that only lacks this method.
    fn change(&self, name: &str, args: &[Arg<'_>]) -> Result<()> {
        self.check_writable()?;
        if !self.has(name)? {
            return Err(errno("ENOTSUP"));
        }
        self.call_unit(name, args)
    }

    fn check_writable(&self) -> Result<()> {
        if self.has("write_file")? {
            return Ok(());
        }
        Err(IoError::new(ErrorKind::PermissionDenied, "filesystem is read-only").into())
    }

    fn list(
        &self,
        path: &Path,
        max_entries: usize,
        charge: ReadCharge<'_>,
    ) -> Result<Vec<DirEntry>> {
        self.call("read_dir", &[Arg::Path(path)], |value| {
            let malformed = || invalid("read_dir must return a list of {'name', 'metadata'}");
            let mut entries = Vec::new();
            for item in value.try_iter().map_err(|_| malformed())? {
                let item = item.map_err(|e| host_error(value.py(), e))?;
                if entries.len() == max_entries {
                    return Err(too_many_dir_entries(max_entries));
                }
                let item = item.cast::<PyDict>().map_err(|_| malformed())?;
                let name = field(item, "name")?.ok_or_else(malformed)?;
                let name = name.cast::<PyString>().map_err(|_| malformed())?;
                let name = name
                    .to_cow()
                    .map_err(|_| invalid("read_dir returned a name that is not valid text"))?;
                // `\` splits a path on Windows, so the entry would be listed
                // and not found.
                if matches!(&*name, "" | "." | "..") || name.contains(['/', '\\', '\0']) {
                    return Err(invalid("read_dir returned an invalid name"));
                }
                charge_dir_entry(charge, name.len())?;
                let metadata = field(item, "metadata")?.ok_or_else(malformed)?;
                entries.push(DirEntry {
                    metadata: metadata_from_py(&metadata)?,
                    name: name.into_owned(),
                });
            }
            Ok(entries)
        })
    }
}

/// One argument of a host method.
enum Arg<'a> {
    Path(&'a Path),
    Bytes(&'a [u8]),
    Bool(bool),
    Num(u64),
}

/// The method `name` of `host`. A missing one and `None` are the same.
fn method<'py>(host: &Bound<'py, PyAny>, name: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    let Some(value) = host.getattr_opt(name)? else {
        return Ok(None);
    };
    if value.is_none() {
        return Ok(None);
    }
    if !value.is_callable() {
        return Err(PyTypeError::new_err(format!("'{name}' must be callable")));
    }
    Ok(Some(value))
}

fn call<T>(
    host: &Py<PyAny>,
    name: &str,
    args: &[Arg<'_>],
    convert: impl FnOnce(&Bound<'_, PyAny>) -> Result<T>,
) -> Result<T> {
    if crate::interpreter_at_exit() {
        return Err(IoError::other("interpreter is shutting down").into());
    }
    crate::attach_worker(|py| {
        let args = args
            .iter()
            .map(|arg| {
                Ok(match arg {
                    // The VFS separator is `/` on every platform.
                    Arg::Path(path) => {
                        let path = path.to_str().ok_or_else(|| errno("EINVAL"))?;
                        PyString::new(py, path).into_any()
                    }
                    Arg::Bytes(bytes) => PyBytes::new(py, bytes).into_any(),
                    Arg::Bool(value) => PyBool::new(py, *value).to_owned().into_any(),
                    Arg::Num(value) => PyInt::new(py, *value).into_any(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let args = pyo3::types::PyTuple::new(py, args).map_err(|e| host_error(py, e))?;
        let value = method(host.bind(py), name)
            .map_err(|e| host_error(py, e))?
            .ok_or_else(|| errno("ENOTSUP"))
            .and_then(|method| {
                crate::call_in_own_context(&method, args).map_err(|e| host_error(py, e))
            })?;
        if value.hasattr("__await__").unwrap_or(false) {
            // Closed, or Python warns that it was never awaited.
            let _ = value.call_method0("close");
            return Err(invalid(&format!(
                "{name} must be a plain method (returned an awaitable)"
            )));
        }
        convert(&value)
    })
}

#[async_trait]
impl FsBackend for PyHostFs {
    async fn read(&self, path: &Path) -> Result<Vec<u8>> {
        self.read_bounded(path, None).await
    }

    async fn read_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        self.call("read_file", &[Arg::Path(path)], |value| {
            bytes_from_py("read_file", value, self.max_file_size, charge)
        })
    }

    async fn open_reader(&self, path: &Path) -> Result<Option<Box<dyn FileReader>>> {
        if !self.has("read_range")? {
            return Ok(None);
        }
        let meta = self.stat(path).await?;
        // What `read_file` refuses for its size can still be read in parts.
        if !meta.file_type.is_file() || meta.size <= IN_PARTS_ABOVE.min(self.max_file_size) {
            return Ok(None);
        }
        Ok(Some(Box::new(PyHostReader {
            host: Arc::clone(&self.host),
            path: path.to_path_buf(),
            size: meta.size,
        })))
    }

    async fn write(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.change("write_file", &[Arg::Path(path), Arg::Bytes(content)])
    }

    async fn append(&self, path: &Path, content: &[u8]) -> Result<()> {
        if self.has("append_file")? {
            return self.change("append_file", &[Arg::Path(path), Arg::Bytes(content)]);
        }
        self.check_writable()?;
        let mut all = match self.read(path).await {
            Ok(bytes) => bytes,
            Err(e) if is_not_found(&e) => Vec::new(),
            Err(e) => return Err(e),
        };
        all.extend_from_slice(content);
        self.write(path, &all).await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        self.change("mkdir", &[Arg::Path(path), Arg::Bool(recursive)])
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        self.change("remove", &[Arg::Path(path), Arg::Bool(recursive)])
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        self.call("stat", &[Arg::Path(path)], metadata_from_py)
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.list(path, self.max_dir_entries, None)
    }

    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        self.list(path, max_entries.min(self.max_dir_entries), None)
    }

    async fn read_dir_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<DirEntry>> {
        self.list(path, self.max_dir_entries, charge)
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        if self.has("exists")? {
            return self.call("exists", &[Arg::Path(path)], |value| {
                value
                    .extract::<bool>()
                    .map_err(|_| invalid("exists must return a bool"))
            });
        }
        match self.stat(path).await {
            Ok(_) => Ok(true),
            Err(e) if is_not_found(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        if self.has("rename")? {
            return self.change("rename", &[Arg::Path(from), Arg::Path(to)]);
        }
        self.check_writable()?;
        // A directory would need a copy of its tree, which is not atomic.
        if !self.stat(from).await?.file_type.is_file() {
            return Err(errno("ENOTSUP"));
        }
        self.copy(from, to).await?;
        self.remove(from, false).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        if self.has("copy")? {
            return self.change("copy", &[Arg::Path(from), Arg::Path(to)]);
        }
        self.check_writable()?;
        let content = self.read(from).await?;
        self.write(to, &content).await
    }

    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        self.change("symlink", &[Arg::Path(target), Arg::Path(link)])
    }

    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        self.call("read_link", &[Arg::Path(path)], |value| {
            value
                .extract::<String>()
                .map(PathBuf::from)
                .map_err(|_| invalid("read_link must return str"))
        })
    }

    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        self.check_writable()?;
        if !self.has("chmod")? {
            // A host without modes keeps the ones it reports. Failing would
            // break `chmod +x build.sh` for no benefit.
            return self.stat(path).await.map(|_| ());
        }
        self.call_unit("chmod", &[Arg::Path(path), Arg::Num(u64::from(mode))])
    }
}

/// Reads a file with `read_range`, one call a part. The host keeps no open
/// file, so a file that changes meanwhile is read as it is at each call.
struct PyHostReader {
    host: Arc<Py<PyAny>>,
    path: PathBuf,
    size: u64,
}

#[async_trait]
impl FileReader for PyHostReader {
    async fn read_at(&mut self, offset: u64, max_len: usize) -> Result<Vec<u8>> {
        let len = max_len.min(MAX_PART_BYTES) as u64;
        if len == 0 {
            return Ok(Vec::new());
        }
        let args = [Arg::Path(&self.path), Arg::Num(offset), Arg::Num(len)];
        call(&self.host, "read_range", &args, |value| {
            bytes_from_py("read_range", value, len, None)
        })
    }

    fn size(&self) -> u64 {
        self.size
    }
}

// ---------------------------------------------------------------------------
// Python -> Rust conversions
// ---------------------------------------------------------------------------

fn bytes_from_py(
    method: &str,
    value: &Bound<'_, PyAny>,
    max_len: u64,
    charge: ReadCharge<'_>,
) -> Result<Vec<u8>> {
    let bytes = value
        .cast::<PyBytes>()
        .map_err(|_| invalid(&format!("{method} must return bytes")))?
        .as_bytes();
    if bytes.len() as u64 > max_len {
        return Err(if method == "read_range" {
            invalid("read_range returned more bytes than asked for")
        } else {
            errno("EFBIG")
        });
    }
    charge_read(charge, bytes.len())?;
    Ok(bytes.to_vec())
}

fn field<'py>(dict: &Bound<'py, PyDict>, key: &str) -> Result<Option<Bound<'py, PyAny>>> {
    dict.get_item(key)
        .map(|value| value.filter(|value| !value.is_none()))
        .map_err(|e| host_error(dict.py(), e))
}

fn metadata_from_py(value: &Bound<'_, PyAny>) -> Result<Metadata> {
    let malformed = || {
        invalid(
            "metadata must be a dict with 'file_type' (\"file\", \"directory\" or \"symlink\") \
             and optional numbers 'size', 'mode', 'modified', 'created', 'uid', 'gid'",
        )
    };
    let dict = value.cast::<PyDict>().map_err(|_| malformed())?;
    let file_type = field(dict, "file_type")?.ok_or_else(malformed)?;
    let file_type = file_type.extract::<String>().map_err(|_| malformed())?;
    let (file_type, default_mode) = match file_type.as_str() {
        "file" => (FileType::File, 0o644),
        "directory" => (FileType::Directory, 0o755),
        "symlink" => (FileType::Symlink, 0o777),
        "fifo" => (FileType::Fifo, 0o644),
        _ => return Err(malformed()),
    };
    let time = |key: &str| -> Result<Option<SystemTime>> {
        let Some(value) = field(dict, key)? else {
            return Ok(None);
        };
        let seconds = value.extract::<f64>().map_err(|_| malformed())?;
        // Before 1970, or not a number: the start of the epoch.
        let since = Duration::try_from_secs_f64(seconds).unwrap_or_default();
        Ok(UNIX_EPOCH.checked_add(since))
    };
    let number = |key: &str| -> Result<Option<u32>> {
        field(dict, key)?
            .map(|value| value.extract::<u32>().map_err(|_| malformed()))
            .transpose()
    };
    let modified = time("modified")?.unwrap_or(UNIX_EPOCH);
    let defaults = Metadata::default();
    Ok(Metadata {
        file_type,
        size: field(dict, "size")?
            .map(|value| value.extract::<u64>().map_err(|_| malformed()))
            .transpose()?
            .unwrap_or(0),
        mode: number("mode")?.unwrap_or(default_mode),
        modified,
        created: time("created")?.unwrap_or(modified),
        uid: number("uid")?.unwrap_or(defaults.uid),
        gid: number("gid")?.unwrap_or(defaults.gid),
    })
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// The error a script sees for an errno name.
fn errno(name: &str) -> bashkit::Error {
    bashkit::from_errno_name(name)
        .unwrap_or_else(|| IoError::other("Input/output error"))
        .into()
}

fn host_error(py: Python<'_>, error: PyErr) -> bashkit::Error {
    let name = error
        .value(py)
        .getattr("errno")
        .and_then(|number| {
            py.import("errno")?
                .getattr("errorcode")?
                .get_item(number)?
                .extract::<String>()
        })
        .ok();
    // `FileSystem`'s own errors are RuntimeErrors with an errno.
    let known = error.is_instance_of::<PyOSError>(py)
        || (name.is_some() && error.is_instance_of::<PyRuntimeError>(py));
    if !known {
        let kind = error
            .get_type(py)
            .name()
            .map_or_else(|_| "error".to_string(), |name| name.to_string());
        let kind: String = kind.chars().take(64).collect();
        error.write_unraisable(py, None);
        return IoError::other(format!("the host file system failed ({kind})")).into();
    }
    // `raise FileNotFoundError(path)` has no errno.
    let name = name.as_deref().unwrap_or_else(|| {
        if error.is_instance_of::<PyFileNotFoundError>(py) {
            "ENOENT"
        } else if error.is_instance_of::<PyPermissionError>(py) {
            "EACCES"
        } else if error.is_instance_of::<PyIsADirectoryError>(py) {
            "EISDIR"
        } else if error.is_instance_of::<PyNotADirectoryError>(py) {
            "ENOTDIR"
        } else if error.is_instance_of::<PyFileExistsError>(py) {
            "EEXIST"
        } else {
            "EIO"
        }
    });
    errno(name)
}

fn invalid(message: &str) -> bashkit::Error {
    IoError::new(
        ErrorKind::InvalidData,
        format!("host file system: {message}"),
    )
    .into()
}

fn is_not_found(error: &bashkit::Error) -> bool {
    matches!(error, bashkit::Error::Io(e) if e.kind() == ErrorKind::NotFound)
}
