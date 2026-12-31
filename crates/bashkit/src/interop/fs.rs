// Decision: cross-addon filesystem interop uses only a versioned repr(C)
// handle + vtable. Rust trait objects stay inside the exporting addon.
//
// Decision: version 1 has no `lstat`, times or partial reads. A new version
// would lock out every addon built before it, so a handle whose `_reserved` is
// `BASHKIT_FS_ABI_MORE` says that the functions of `BashkitFsAbiVTableV1More`
// follow the table. Old importers do not look at `_reserved`, old exporters
// leave it 0, and what is missing then has the trait's default.

use crate::time_compat::{SystemTime, UNIX_EPOCH};
use crate::{
    DirEntry, Error as BashError, FileReader, FileSystem, FileSystemExt, FileType, Metadata,
    Result as BashResult, async_trait,
};
use std::ffi::c_void;
use std::future::Future;
use std::io::{self, Error as IoError, ErrorKind};
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;
use std::str;
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::time::Duration;
use tokio::runtime::{Builder, Runtime};

pub const BASHKIT_FS_ABI_VERSION_V1: u32 = 1;

/// 128-bit Node-API type tag identifying a `BashkitFsAbiOwnedHandleV1` External.
///
/// Downstream N-API addons exporting a filesystem via `napi_create_external`
/// must attach this tag with `napi_type_tag_object` so `bashkit-js` can verify
/// the external's identity via `napi_check_object_type_tag` before reading the
/// underlying handle pointer.
pub const BASHKIT_FS_ABI_NAPI_TYPE_TAG: (u64, u64) = (0x424b_4653_4142_4931, 0x9f3a_7c1d_5e82_4b06);

/// Value of `_reserved` in a handle whose `vtable` is the start of a
/// [`BashkitFsAbiVTableV1More`]. Set it to 0 in a copy of a handle that gets a
/// plain [`BashkitFsAbiVTableV1`].
pub const BASHKIT_FS_ABI_MORE: u32 = 0x4d4f_5245;

pub type BashkitFsAbiStatus = u32;
pub const BASHKIT_FS_ABI_STATUS_OK: BashkitFsAbiStatus = 0;
pub const BASHKIT_FS_ABI_STATUS_ERR: BashkitFsAbiStatus = 1;

pub type ReadFileFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiOwnedBytes,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type WriteFileFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    content: BashkitFsAbiStrRef,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type MkdirFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    recursive: bool,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type RemoveFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    recursive: bool,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type StatFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiMetadata,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type ReadDirFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiOwnedDirEntries,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type ExistsFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut bool,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type RenameFn = unsafe extern "C" fn(
    instance: *const c_void,
    from: BashkitFsAbiStrRef,
    to: BashkitFsAbiStrRef,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type SymlinkFn = unsafe extern "C" fn(
    instance: *const c_void,
    target: BashkitFsAbiStrRef,
    link: BashkitFsAbiStrRef,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type ReadLinkFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiOwnedBytes,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type ChmodFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    mode: u32,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type SetModifiedTimeFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    secs: i64,
    nanos: u32,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
/// Null in `reader`: read the file whole.
pub type OpenReaderFn = unsafe extern "C" fn(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    reader: *mut *const c_void,
    size: *mut u64,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type ReadAtFn = unsafe extern "C" fn(
    reader: *const c_void,
    offset: u64,
    max_len: usize,
    out: *mut BashkitFsAbiOwnedBytes,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus;
pub type CloseReaderFn = unsafe extern "C" fn(reader: *const c_void);
pub type FreeBytesFn = unsafe extern "C" fn(instance: *const c_void, bytes: BashkitFsAbiOwnedBytes);
pub type FreeDirEntriesFn =
    unsafe extern "C" fn(instance: *const c_void, entries: BashkitFsAbiOwnedDirEntries);
pub type RetainFn = unsafe extern "C" fn(instance: *const c_void);
pub type ReleaseFn = unsafe extern "C" fn(instance: *const c_void);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BashkitFsAbiStrRef {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BashkitFsAbiOwnedBytes {
    pub ptr: *mut u8,
    pub len: usize,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BashkitFsAbiErrorKind {
    #[default]
    Other = 0,
    NotFound = 1,
    AlreadyExists = 2,
    PermissionDenied = 3,
    InvalidInput = 4,
    IsADirectory = 5,
    NotADirectory = 6,
    DirectoryNotEmpty = 7,
    Unsupported = 8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BashkitFsAbiError {
    pub kind: BashkitFsAbiErrorKind,
    pub message: BashkitFsAbiOwnedBytes,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default)]
pub enum BashkitFsAbiFileType {
    #[default]
    File = 0,
    Directory = 1,
    Symlink = 2,
    Fifo = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BashkitFsAbiMetadata {
    pub file_type: BashkitFsAbiFileType,
    pub _reserved: [u8; 7],
    pub size: u64,
    pub mode: u32,
    pub modified_secs: i64,
    pub modified_nanos: u32,
    pub created_secs: i64,
    pub created_nanos: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BashkitFsAbiDirEntry {
    pub name: BashkitFsAbiOwnedBytes,
    pub metadata: BashkitFsAbiMetadata,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BashkitFsAbiOwnedDirEntries {
    pub ptr: *mut BashkitFsAbiDirEntry,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitFsAbiVTableV1 {
    pub read_file: Option<ReadFileFn>,
    pub write_file: Option<WriteFileFn>,
    pub append_file: Option<WriteFileFn>,
    pub mkdir: Option<MkdirFn>,
    pub remove: Option<RemoveFn>,
    pub stat: Option<StatFn>,
    pub read_dir: Option<ReadDirFn>,
    pub exists: Option<ExistsFn>,
    pub rename: Option<RenameFn>,
    pub copy: Option<RenameFn>,
    pub symlink: Option<SymlinkFn>,
    pub read_link: Option<ReadLinkFn>,
    pub chmod: Option<ChmodFn>,
    pub free_bytes: Option<FreeBytesFn>,
    pub free_dir_entries: Option<FreeDirEntriesFn>,
}

/// The table of a handle with [`BASHKIT_FS_ABI_MORE`]. Each function may be
/// null, those for readers all three together.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitFsAbiVTableV1More {
    pub base: BashkitFsAbiVTableV1,
    /// As `stat`, of a symlink itself.
    pub lstat: Option<StatFn>,
    pub set_modified_time: Option<SetModifiedTimeFn>,
    pub open_reader: Option<OpenReaderFn>,
    pub read_at: Option<ReadAtFn>,
    pub close_reader: Option<CloseReaderFn>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BashkitFsAbiHandleV1 {
    pub abi_version: u32,
    /// 0 or [`BASHKIT_FS_ABI_MORE`].
    pub _reserved: u32,
    pub instance: *const c_void,
    pub retain: Option<RetainFn>,
    pub release: Option<ReleaseFn>,
    pub vtable: *const BashkitFsAbiVTableV1,
}

#[repr(C)]
pub struct BashkitFsAbiOwnedHandleV1 {
    pub handle: BashkitFsAbiHandleV1,
}

impl BashkitFsAbiOwnedHandleV1 {
    pub fn as_handle(&self) -> &BashkitFsAbiHandleV1 {
        &self.handle
    }
}

impl Drop for BashkitFsAbiOwnedHandleV1 {
    fn drop(&mut self) {
        if let Some(release) = self.handle.release {
            unsafe {
                release(self.handle.instance);
            }
        }
    }
}

unsafe impl Send for BashkitFsAbiHandleV1 {}
unsafe impl Sync for BashkitFsAbiHandleV1 {}
unsafe impl Send for BashkitFsAbiOwnedHandleV1 {}
unsafe impl Sync for BashkitFsAbiOwnedHandleV1 {}

/// Takes an operation to poll elsewhere. `false`: it will never run.
pub(crate) type Spawn =
    Box<dyn Fn(futures_util::future::BoxFuture<'static, ()>) -> bool + Send + Sync>;

enum Runner {
    Own(Runtime),
    /// Operations run where the exporter polls them (`interop::command`).
    Shared(Spawn),
}

struct ExportState {
    fs: Arc<dyn FileSystem>,
    runner: Runner,
}

impl ExportState {
    fn run<T, Fut>(&self, fut: Fut) -> io::Result<T>
    where
        T: Send + 'static,
        Fut: Future<Output = BashResult<T>> + Send + 'static,
    {
        let (tx, rx) = sync_channel(1);
        let operation = async move {
            let _ = tx.send(fut.await.map_err(bash_error_to_io));
        };
        match &self.runner {
            Runner::Own(rt) => drop(rt.handle().spawn(operation)),
            // A refused operation drops `tx`, which ends the wait below.
            Runner::Shared(spawn) => drop(spawn(Box::pin(operation))),
        }
        rx.recv().map_err(|_| {
            IoError::new(
                ErrorKind::BrokenPipe,
                "filesystem interop runtime stopped before operation completed",
            )
        })?
    }
}

pub fn export_filesystem(fs: Arc<dyn FileSystem>) -> io::Result<BashkitFsAbiOwnedHandleV1> {
    let rt = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    Ok(export_with(fs, Runner::Own(rt)))
}

/// [`export_filesystem`] without a runtime of its own.
pub(crate) fn export_filesystem_on(
    fs: Arc<dyn FileSystem>,
    spawn: Spawn,
) -> BashkitFsAbiOwnedHandleV1 {
    export_with(fs, Runner::Shared(spawn))
}

fn export_with(fs: Arc<dyn FileSystem>, runner: Runner) -> BashkitFsAbiOwnedHandleV1 {
    let state = Arc::new(ExportState { fs, runner });
    let instance = Arc::into_raw(state).cast::<c_void>();
    BashkitFsAbiOwnedHandleV1 {
        handle: BashkitFsAbiHandleV1 {
            abi_version: BASHKIT_FS_ABI_VERSION_V1,
            _reserved: BASHKIT_FS_ABI_MORE,
            instance,
            retain: Some(retain_export_state),
            release: Some(release_export_state),
            vtable: (&raw const EXPORT_VTABLE).cast(),
        },
    }
}

/// Import a filesystem from a raw FFI handle.
///
/// # Safety
///
/// `handle.instance` must be a live pointer, valid for the lifetime of the
/// returned `Arc`, and `handle.vtable` must point to a valid
/// `BashkitFsAbiVTableV1` whose function pointers stay callable for that
/// lifetime. The caller is responsible for ensuring all of `instance`,
/// `vtable`, `retain`, and `release` form a coherent ABI v1 contract.
///
/// Bashkit retains an extra reference via `handle.retain` and releases it
/// in `Drop`. The vtable is copied into owned state so its memory does
/// not need to outlive this call.
///
/// Issue #1579: this API is unsafe because it dereferences raw FFI
/// pointers.
pub unsafe fn import_filesystem(handle: &BashkitFsAbiHandleV1) -> io::Result<Arc<dyn FileSystem>> {
    let imported = unsafe { ImportedFileSystem::from_handle(handle)? };
    Ok(Arc::new(imported) as Arc<dyn FileSystem>)
}

/// Import a filesystem from a bashkit-owned handle.
///
/// # Safety
///
/// Although [`BashkitFsAbiOwnedHandleV1`] is created by [`export_filesystem`]
/// and therefore points at a valid bashkit-managed instance, dereferencing
/// raw vtable function pointers from a foreign producer is still unsafe in
/// the general case. Callers must uphold the same invariants as
/// [`import_filesystem`].
pub unsafe fn import_owned_filesystem(
    handle: &BashkitFsAbiOwnedHandleV1,
) -> io::Result<Arc<dyn FileSystem>> {
    unsafe { import_filesystem(handle.as_handle()) }
}

fn missing_abi_field(name: &str) -> IoError {
    IoError::new(
        ErrorKind::InvalidData,
        format!("filesystem ABI field '{name}' must not be null"),
    )
}

fn require_abi_fn<T>(value: Option<T>, name: &str) -> io::Result<T> {
    value.ok_or_else(|| missing_abi_field(name))
}

fn validate_vtable(vtable: &BashkitFsAbiVTableV1) -> io::Result<()> {
    require_abi_fn(vtable.read_file, "vtable.read_file")?;
    require_abi_fn(vtable.write_file, "vtable.write_file")?;
    require_abi_fn(vtable.append_file, "vtable.append_file")?;
    require_abi_fn(vtable.mkdir, "vtable.mkdir")?;
    require_abi_fn(vtable.remove, "vtable.remove")?;
    require_abi_fn(vtable.stat, "vtable.stat")?;
    require_abi_fn(vtable.read_dir, "vtable.read_dir")?;
    require_abi_fn(vtable.exists, "vtable.exists")?;
    require_abi_fn(vtable.rename, "vtable.rename")?;
    require_abi_fn(vtable.copy, "vtable.copy")?;
    require_abi_fn(vtable.symlink, "vtable.symlink")?;
    require_abi_fn(vtable.read_link, "vtable.read_link")?;
    require_abi_fn(vtable.chmod, "vtable.chmod")?;
    require_abi_fn(vtable.free_bytes, "vtable.free_bytes")?;
    require_abi_fn(vtable.free_dir_entries, "vtable.free_dir_entries")?;
    Ok(())
}

fn validate_aligned_non_null_ptr<T>(ptr: *const T, field: &str) -> io::Result<()> {
    if ptr.is_null() {
        return Err(missing_abi_field(field));
    }
    if !ptr.is_aligned() {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            format!("filesystem ABI field '{field}' must be properly aligned"),
        ));
    }
    Ok(())
}

fn validate_handle(handle: &BashkitFsAbiHandleV1) -> io::Result<&BashkitFsAbiVTableV1> {
    if handle.abi_version != BASHKIT_FS_ABI_VERSION_V1 {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            format!("unsupported filesystem ABI version: {}", handle.abi_version),
        ));
    }
    if handle.instance.is_null() {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            "filesystem handle instance must not be null",
        ));
    }
    require_abi_fn(handle.retain, "retain")?;
    require_abi_fn(handle.release, "release")?;
    validate_aligned_non_null_ptr(handle.vtable, "vtable")?;
    let Some(vtable) = (unsafe { handle.vtable.as_ref() }) else {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            "filesystem handle vtable must not be null",
        ));
    };
    validate_vtable(vtable)?;
    Ok(vtable)
}

pub struct ImportedFileSystem {
    handle: BashkitFsAbiHandleV1,
    /// Owned copy of the foreign vtable. Issue #1579: storing the
    /// dereferenced vtable means we never re-deref the raw `vtable`
    /// pointer after construction, eliminating use-after-free and
    /// concurrent-mutation hazards across the FFI boundary.
    vtable: BashkitFsAbiVTableV1More,
}

impl ImportedFileSystem {
    /// Build an `ImportedFileSystem` from a raw FFI handle.
    ///
    /// # Safety
    ///
    /// See [`import_filesystem`]. The caller must guarantee
    /// `handle.instance` and `handle.vtable` point at live, valid memory
    /// for the duration of the call. The vtable contents are copied into
    /// owned state, so the vtable pointer itself does not need to outlive
    /// this constructor.
    pub unsafe fn from_handle(handle: &BashkitFsAbiHandleV1) -> io::Result<Self> {
        // SAFETY: caller-established invariants on `handle.vtable` allow
        // the deref inside `validate_handle`.
        let vtable_ref = validate_handle(handle)?;
        let base = *vtable_ref;
        let vtable_owned = if handle._reserved == BASHKIT_FS_ABI_MORE {
            // SAFETY: the value says that the table is this larger one.
            unsafe { handle.vtable.cast::<BashkitFsAbiVTableV1More>().as_ref() }
                .copied()
                .ok_or_else(|| missing_abi_field("vtable"))?
        } else {
            BashkitFsAbiVTableV1More {
                base,
                lstat: None,
                set_modified_time: None,
                open_reader: None,
                read_at: None,
                close_reader: None,
            }
        };
        let retain = handle.retain.expect("filesystem ABI handle was validated");
        unsafe {
            retain(handle.instance);
        }
        Ok(Self {
            handle: *handle,
            vtable: vtable_owned,
        })
    }

    /// Another reference to the same filesystem.
    fn reference(&self) -> Self {
        if let Some(retain) = self.handle.retain {
            // SAFETY: `self` holds a reference, so the instance is alive.
            unsafe { retain(self.handle.instance) };
        }
        Self {
            handle: self.handle,
            vtable: self.vtable,
        }
    }

    fn vtable(&self) -> &BashkitFsAbiVTableV1 {
        &self.vtable.base
    }

    fn call(
        &self,
        f: impl FnOnce(&BashkitFsAbiVTableV1, *mut BashkitFsAbiError) -> BashkitFsAbiStatus,
    ) -> BashResult<()> {
        let mut err = BashkitFsAbiError::default();
        let status = f(self.vtable(), &mut err);
        if status == BASHKIT_FS_ABI_STATUS_OK {
            return Ok(());
        }
        Err(abi_error_to_io(self.vtable(), self.handle.instance, err).into())
    }

    fn take_bytes(&self, bytes: BashkitFsAbiOwnedBytes) -> io::Result<Vec<u8>> {
        let result = owned_bytes_to_vec(bytes);
        let free_bytes = self
            .vtable()
            .free_bytes
            .expect("filesystem ABI vtable was validated");
        unsafe {
            free_bytes(self.handle.instance, bytes);
        }
        result
    }

    fn take_dir_entries(&self, entries: BashkitFsAbiOwnedDirEntries) -> BashResult<Vec<DirEntry>> {
        let result = owned_dir_entries_to_vec(entries);
        let free_dir_entries = self
            .vtable()
            .free_dir_entries
            .expect("filesystem ABI vtable was validated");
        unsafe {
            free_dir_entries(self.handle.instance, entries);
        }
        result.map_err(Into::into)
    }
}

unsafe impl Send for ImportedFileSystem {}
unsafe impl Sync for ImportedFileSystem {}

impl Drop for ImportedFileSystem {
    fn drop(&mut self) {
        if let Some(release) = self.handle.release {
            unsafe {
                release(self.handle.instance);
            }
        }
    }
}

#[async_trait]
impl FileSystemExt for ImportedFileSystem {}

#[async_trait]
impl FileSystem for ImportedFileSystem {
    async fn read_file(&self, path: &Path) -> BashResult<Vec<u8>> {
        let path = str_ref_from_path(path)?;
        let mut out = BashkitFsAbiOwnedBytes::default();
        self.call(|vtable, err| unsafe {
            (vtable
                .read_file
                .expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                &mut out,
                err,
            )
        })?;
        self.take_bytes(out).map_err(Into::into)
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> BashResult<()> {
        let path = str_ref_from_path(path)?;
        let content = BashkitFsAbiStrRef {
            ptr: content.as_ptr(),
            len: content.len(),
        };
        self.call(|vtable, err| unsafe {
            (vtable
                .write_file
                .expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                content,
                err,
            )
        })
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> BashResult<()> {
        let path = str_ref_from_path(path)?;
        let content = BashkitFsAbiStrRef {
            ptr: content.as_ptr(),
            len: content.len(),
        };
        self.call(|vtable, err| unsafe {
            (vtable
                .append_file
                .expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                content,
                err,
            )
        })
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> BashResult<()> {
        let path = str_ref_from_path(path)?;
        self.call(|vtable, err| unsafe {
            (vtable.mkdir.expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                recursive,
                err,
            )
        })
    }

    async fn remove(&self, path: &Path, recursive: bool) -> BashResult<()> {
        let path = str_ref_from_path(path)?;
        self.call(|vtable, err| unsafe {
            (vtable.remove.expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                recursive,
                err,
            )
        })
    }

    async fn stat(&self, path: &Path) -> BashResult<Metadata> {
        let path = str_ref_from_path(path)?;
        let mut out = BashkitFsAbiMetadata::default();
        self.call(|vtable, err| unsafe {
            (vtable.stat.expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                &mut out,
                err,
            )
        })?;
        abi_metadata_to_metadata(out).map_err(Into::into)
    }

    async fn read_dir(&self, path: &Path) -> BashResult<Vec<DirEntry>> {
        let path = str_ref_from_path(path)?;
        let mut out = BashkitFsAbiOwnedDirEntries::default();
        self.call(|vtable, err| unsafe {
            (vtable
                .read_dir
                .expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                &mut out,
                err,
            )
        })?;
        self.take_dir_entries(out)
    }

    async fn exists(&self, path: &Path) -> BashResult<bool> {
        let path = str_ref_from_path(path)?;
        let mut out = false;
        self.call(|vtable, err| unsafe {
            (vtable.exists.expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                &mut out,
                err,
            )
        })?;
        Ok(out)
    }

    async fn rename(&self, from: &Path, to: &Path) -> BashResult<()> {
        let from = str_ref_from_path(from)?;
        let to = str_ref_from_path(to)?;
        self.call(|vtable, err| unsafe {
            (vtable.rename.expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                from,
                to,
                err,
            )
        })
    }

    async fn copy(&self, from: &Path, to: &Path) -> BashResult<()> {
        let from = str_ref_from_path(from)?;
        let to = str_ref_from_path(to)?;
        self.call(|vtable, err| unsafe {
            (vtable.copy.expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                from,
                to,
                err,
            )
        })
    }

    async fn symlink(&self, target: &Path, link: &Path) -> BashResult<()> {
        let target = str_ref_from_path(target)?;
        let link = str_ref_from_path(link)?;
        self.call(|vtable, err| unsafe {
            (vtable.symlink.expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                target,
                link,
                err,
            )
        })
    }

    async fn read_link(&self, path: &Path) -> BashResult<PathBuf> {
        let path = str_ref_from_path(path)?;
        let mut out = BashkitFsAbiOwnedBytes::default();
        self.call(|vtable, err| unsafe {
            (vtable
                .read_link
                .expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                &mut out,
                err,
            )
        })?;
        let bytes = self.take_bytes(out)?;
        let text = String::from_utf8(bytes)
            .map_err(|e| IoError::new(ErrorKind::InvalidData, e.to_string()))?;
        Ok(PathBuf::from(text))
    }

    async fn chmod(&self, path: &Path, mode: u32) -> BashResult<()> {
        let path = str_ref_from_path(path)?;
        self.call(|vtable, err| unsafe {
            (vtable.chmod.expect("filesystem ABI vtable was validated"))(
                self.handle.instance,
                path,
                mode,
                err,
            )
        })
    }

    async fn lstat(&self, path: &Path) -> BashResult<Metadata> {
        let Some(lstat) = self.vtable.lstat else {
            return self.stat(path).await;
        };
        let path = str_ref_from_path(path)?;
        let mut out = BashkitFsAbiMetadata::default();
        // SAFETY: as for `stat`.
        self.call(|_, err| unsafe { lstat(self.handle.instance, path, &mut out, err) })?;
        abi_metadata_to_metadata(out).map_err(Into::into)
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> BashResult<()> {
        let Some(set) = self.vtable.set_modified_time else {
            return Err(IoError::from(ErrorKind::Unsupported).into());
        };
        let path = str_ref_from_path(path)?;
        let (secs, nanos) = time_to_parts(time)?;
        // SAFETY: the path is valid during the call.
        self.call(|_, err| unsafe { set(self.handle.instance, path, secs, nanos, err) })
    }

    async fn open_reader(&self, path: &Path) -> BashResult<Option<Box<dyn FileReader>>> {
        let table = &self.vtable;
        let (Some(open), Some(read_at), Some(close)) =
            (table.open_reader, table.read_at, table.close_reader)
        else {
            return Ok(None);
        };
        let path = str_ref_from_path(path)?;
        let (mut reader, mut size) = (ptr::null(), 0);
        // SAFETY: everything is valid during the call.
        self.call(|_, err| unsafe {
            open(self.handle.instance, path, &mut reader, &mut size, err)
        })?;
        if reader.is_null() {
            return Ok(None);
        }
        let reader = ImportedReader {
            reader,
            size,
            fs: Arc::new(self.reference()),
            read_at,
            close,
        };
        Ok(Some(Box::new(reader)))
    }
}

/// A reader of the exporting side. It keeps the filesystem alive.
struct ImportedReader {
    reader: *const c_void,
    size: u64,
    fs: Arc<ImportedFileSystem>,
    read_at: ReadAtFn,
    close: CloseReaderFn,
}

// SAFETY: the contract of the handle is that its functions work on any thread.
unsafe impl Send for ImportedReader {}
unsafe impl Sync for ImportedReader {}

impl Drop for ImportedReader {
    fn drop(&mut self) {
        // SAFETY: opened by this handle, closed once.
        unsafe { (self.close)(self.reader) };
    }
}

#[async_trait]
impl FileReader for ImportedReader {
    async fn read_at(&mut self, offset: u64, max_len: usize) -> BashResult<Vec<u8>> {
        let mut out = BashkitFsAbiOwnedBytes::default();
        let (read_at, reader) = (self.read_at, self.reader);
        // SAFETY: the reader is open; `out` and `err` are valid for a write.
        self.fs
            .call(|_, err| unsafe { read_at(reader, offset, max_len, &mut out, err) })?;
        self.fs.take_bytes(out).map_err(Into::into)
    }

    fn size(&self) -> u64 {
        self.size
    }
}

fn str_ref_from_path(path: &Path) -> io::Result<BashkitFsAbiStrRef> {
    let text = path
        .to_str()
        .ok_or_else(|| IoError::new(ErrorKind::InvalidInput, "path must be valid UTF-8"))?;
    Ok(BashkitFsAbiStrRef {
        ptr: text.as_ptr(),
        len: text.len(),
    })
}

fn str_ref_to_bytes(bytes: &BashkitFsAbiStrRef) -> io::Result<&[u8]> {
    if bytes.len == 0 {
        return Ok(&[]);
    }
    if bytes.ptr.is_null() {
        return Err(IoError::new(
            ErrorKind::InvalidInput,
            "byte pointer must not be null when len > 0",
        ));
    }
    if bytes.len > isize::MAX as usize {
        return Err(IoError::new(
            ErrorKind::InvalidInput,
            "byte slice length exceeds isize::MAX",
        ));
    }
    unsafe { Ok(slice::from_raw_parts(bytes.ptr, bytes.len)) }
}

fn owned_bytes_to_vec(bytes: BashkitFsAbiOwnedBytes) -> io::Result<Vec<u8>> {
    if bytes.len == 0 {
        return Ok(Vec::new());
    }
    if bytes.ptr.is_null() {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            "owned byte pointer must not be null when len > 0",
        ));
    }
    if bytes.len > isize::MAX as usize {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            "owned byte slice length exceeds isize::MAX",
        ));
    }
    unsafe { Ok(slice::from_raw_parts(bytes.ptr.cast_const(), bytes.len).to_vec()) }
}

fn path_buf_from_abi(path: BashkitFsAbiStrRef) -> io::Result<PathBuf> {
    let text = str::from_utf8(str_ref_to_bytes(&path)?)
        .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
    Ok(PathBuf::from(text))
}

fn abi_metadata_to_metadata(meta: BashkitFsAbiMetadata) -> io::Result<Metadata> {
    Ok(Metadata {
        uid: 1000,
        gid: 1000,
        file_type: match meta.file_type {
            BashkitFsAbiFileType::File => FileType::File,
            BashkitFsAbiFileType::Directory => FileType::Directory,
            BashkitFsAbiFileType::Symlink => FileType::Symlink,
            BashkitFsAbiFileType::Fifo => FileType::Fifo,
        },
        size: meta.size,
        mode: meta.mode,
        modified: time_from_parts(meta.modified_secs, meta.modified_nanos)?,
        created: time_from_parts(meta.created_secs, meta.created_nanos)?,
    })
}

fn metadata_to_abi(metadata: Metadata) -> io::Result<BashkitFsAbiMetadata> {
    let (modified_secs, modified_nanos) = time_to_parts(metadata.modified)?;
    let (created_secs, created_nanos) = time_to_parts(metadata.created)?;
    Ok(BashkitFsAbiMetadata {
        file_type: match metadata.file_type {
            FileType::File => BashkitFsAbiFileType::File,
            FileType::Directory => BashkitFsAbiFileType::Directory,
            FileType::Symlink => BashkitFsAbiFileType::Symlink,
            FileType::Fifo => BashkitFsAbiFileType::Fifo,
        },
        _reserved: [0; 7],
        size: metadata.size,
        mode: metadata.mode,
        modified_secs,
        modified_nanos,
        created_secs,
        created_nanos,
    })
}

fn time_to_parts(time: SystemTime) -> io::Result<(i64, u32)> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => Ok((
            i64::try_from(duration.as_secs())
                .map_err(|_| IoError::new(ErrorKind::InvalidData, "timestamp out of range"))?,
            duration.subsec_nanos(),
        )),
        Err(err) => {
            let duration = err.duration();
            let secs = i64::try_from(duration.as_secs())
                .map_err(|_| IoError::new(ErrorKind::InvalidData, "timestamp out of range"))?;
            let nanos = duration.subsec_nanos();
            if nanos == 0 {
                Ok((
                    secs.checked_neg().ok_or_else(|| {
                        IoError::new(ErrorKind::InvalidData, "timestamp out of range")
                    })?,
                    0,
                ))
            } else {
                Ok((
                    secs.checked_add(1)
                        .and_then(|value| value.checked_neg())
                        .ok_or_else(|| {
                            IoError::new(ErrorKind::InvalidData, "timestamp out of range")
                        })?,
                    1_000_000_000 - nanos,
                ))
            }
        }
    }
}

fn time_from_parts(secs: i64, nanos: u32) -> io::Result<SystemTime> {
    if nanos >= 1_000_000_000 {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            "timestamp nanoseconds out of range",
        ));
    }
    if secs >= 0 {
        return UNIX_EPOCH
            .checked_add(Duration::new(secs as u64, nanos))
            .ok_or_else(|| IoError::new(ErrorKind::InvalidData, "timestamp out of range"));
    }
    let duration = if nanos == 0 {
        Duration::new(secs.unsigned_abs(), 0)
    } else {
        Duration::new(
            secs.unsigned_abs()
                .checked_sub(1)
                .ok_or_else(|| IoError::new(ErrorKind::InvalidData, "timestamp out of range"))?,
            1_000_000_000 - nanos,
        )
    };
    UNIX_EPOCH
        .checked_sub(duration)
        .ok_or_else(|| IoError::new(ErrorKind::InvalidData, "timestamp out of range"))
}

fn bytes_from_vec(bytes: Vec<u8>) -> BashkitFsAbiOwnedBytes {
    let boxed = bytes.into_boxed_slice();
    let len = boxed.len();
    let ptr = Box::into_raw(boxed) as *mut u8;
    BashkitFsAbiOwnedBytes { ptr, len }
}

unsafe fn free_owned_bytes(bytes: BashkitFsAbiOwnedBytes) {
    if bytes.ptr.is_null() {
        return;
    }
    let raw = ptr::slice_from_raw_parts_mut(bytes.ptr, bytes.len);
    unsafe {
        drop(Box::from_raw(raw));
    }
}

fn dir_entries_from_vec(entries: Vec<DirEntry>) -> io::Result<BashkitFsAbiOwnedDirEntries> {
    let mut raw_entries: Vec<BashkitFsAbiDirEntry> = Vec::with_capacity(entries.len());
    for entry in entries {
        let metadata = match metadata_to_abi(entry.metadata) {
            Ok(metadata) => metadata,
            Err(err) => {
                for prev in raw_entries {
                    unsafe {
                        free_owned_bytes(prev.name);
                    }
                }
                return Err(err);
            }
        };
        raw_entries.push(BashkitFsAbiDirEntry {
            name: bytes_from_vec(entry.name.into_bytes()),
            metadata,
        });
    }
    let boxed = raw_entries.into_boxed_slice();
    let len = boxed.len();
    let ptr = Box::into_raw(boxed) as *mut BashkitFsAbiDirEntry;
    Ok(BashkitFsAbiOwnedDirEntries { ptr, len })
}

unsafe fn free_owned_dir_entries(entries: BashkitFsAbiOwnedDirEntries) {
    if entries.ptr.is_null() {
        return;
    }
    let raw = ptr::slice_from_raw_parts_mut(entries.ptr, entries.len);
    let boxed = unsafe { Box::from_raw(raw) };
    for entry in boxed.iter() {
        unsafe {
            free_owned_bytes(entry.name);
        }
    }
}

fn owned_dir_entries_to_vec(entries: BashkitFsAbiOwnedDirEntries) -> io::Result<Vec<DirEntry>> {
    if entries.len == 0 {
        return Ok(Vec::new());
    }
    if entries.ptr.is_null() {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            "directory entries pointer must not be null when len > 0",
        ));
    }
    if !entries.ptr.is_aligned() {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            "directory entries pointer must be properly aligned",
        ));
    }
    let total_bytes = entries
        .len
        .checked_mul(std::mem::size_of::<BashkitFsAbiDirEntry>());
    if total_bytes.is_none_or(|bytes| bytes > isize::MAX as usize) {
        return Err(IoError::new(
            ErrorKind::InvalidData,
            "directory entries slice length exceeds isize::MAX",
        ));
    }
    let slice = unsafe { slice::from_raw_parts(entries.ptr.cast_const(), entries.len) };
    let mut out = Vec::with_capacity(slice.len());
    for entry in slice {
        let name = String::from_utf8(owned_bytes_to_vec(entry.name)?)
            .map_err(|e| IoError::new(ErrorKind::InvalidData, e.to_string()))?;
        out.push(DirEntry {
            name,
            metadata: abi_metadata_to_metadata(entry.metadata)?,
        });
    }
    Ok(out)
}

fn io_kind_to_abi(kind: ErrorKind) -> BashkitFsAbiErrorKind {
    match kind {
        ErrorKind::NotFound => BashkitFsAbiErrorKind::NotFound,
        ErrorKind::AlreadyExists => BashkitFsAbiErrorKind::AlreadyExists,
        ErrorKind::PermissionDenied => BashkitFsAbiErrorKind::PermissionDenied,
        ErrorKind::InvalidInput | ErrorKind::InvalidData => BashkitFsAbiErrorKind::InvalidInput,
        ErrorKind::IsADirectory => BashkitFsAbiErrorKind::IsADirectory,
        ErrorKind::NotADirectory => BashkitFsAbiErrorKind::NotADirectory,
        ErrorKind::DirectoryNotEmpty => BashkitFsAbiErrorKind::DirectoryNotEmpty,
        ErrorKind::Unsupported => BashkitFsAbiErrorKind::Unsupported,
        _ => BashkitFsAbiErrorKind::Other,
    }
}

fn abi_kind_to_io(kind: BashkitFsAbiErrorKind) -> ErrorKind {
    match kind {
        BashkitFsAbiErrorKind::NotFound => ErrorKind::NotFound,
        BashkitFsAbiErrorKind::AlreadyExists => ErrorKind::AlreadyExists,
        BashkitFsAbiErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
        BashkitFsAbiErrorKind::InvalidInput => ErrorKind::InvalidInput,
        BashkitFsAbiErrorKind::IsADirectory => ErrorKind::IsADirectory,
        BashkitFsAbiErrorKind::NotADirectory => ErrorKind::NotADirectory,
        BashkitFsAbiErrorKind::DirectoryNotEmpty => ErrorKind::DirectoryNotEmpty,
        BashkitFsAbiErrorKind::Unsupported => ErrorKind::Unsupported,
        BashkitFsAbiErrorKind::Other => ErrorKind::Other,
    }
}

fn fill_abi_error(dst: *mut BashkitFsAbiError, err: &IoError) {
    // THREAT[TM-INT-013]: Refuse unaligned foreign error out-pointers before ptr::write.
    if dst.is_null() || !dst.is_aligned() {
        return;
    }
    let message = err.to_string();
    unsafe {
        ptr::write(
            dst,
            BashkitFsAbiError {
                kind: io_kind_to_abi(err.kind()),
                message: bytes_from_vec(message.into_bytes()),
            },
        );
    }
}

fn abi_error_to_io(
    vtable: &BashkitFsAbiVTableV1,
    instance: *const c_void,
    err: BashkitFsAbiError,
) -> IoError {
    let message = if err.message.len == 0
        || err.message.ptr.is_null()
        || err.message.len > isize::MAX as usize
    {
        String::new()
    } else {
        unsafe { String::from_utf8_lossy(slice::from_raw_parts(err.message.ptr, err.message.len)) }
            .into_owned()
    };
    if let Some(free_bytes) = vtable.free_bytes {
        unsafe {
            free_bytes(instance, err.message);
        }
    }
    IoError::new(abi_kind_to_io(err.kind), message)
}

fn bash_error_to_io(err: BashError) -> IoError {
    match err {
        BashError::Io(io) => io,
        BashError::Cancelled => IoError::new(ErrorKind::Interrupted, "execution cancelled"),
        other => IoError::other(other.to_string()),
    }
}

fn export_state<'a>(instance: *const c_void) -> io::Result<&'a ExportState> {
    if instance.is_null() {
        return Err(IoError::new(
            ErrorKind::InvalidInput,
            "filesystem ABI instance must not be null",
        ));
    }
    let ptr = instance.cast::<ExportState>();
    if !ptr.is_aligned() {
        return Err(IoError::new(
            ErrorKind::InvalidInput,
            "filesystem ABI instance must be properly aligned",
        ));
    }
    Ok(unsafe { &*ptr })
}

unsafe extern "C" fn retain_export_state(instance: *const c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !instance.is_null() {
            let ptr = instance.cast::<ExportState>();
            if ptr.is_aligned() {
                unsafe {
                    Arc::increment_strong_count(ptr);
                }
            }
        }
    }));
}

unsafe extern "C" fn release_export_state(instance: *const c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !instance.is_null() {
            let ptr = instance.cast::<ExportState>();
            if ptr.is_aligned() {
                unsafe {
                    Arc::decrement_strong_count(ptr);
                }
            }
        }
    }));
}

fn check_out_ptr<T>(ptr: *mut T) -> io::Result<()> {
    if ptr.is_null() {
        return Err(IoError::new(
            ErrorKind::InvalidInput,
            "output pointer must not be null",
        ));
    }
    if !ptr.is_aligned() {
        return Err(IoError::new(
            ErrorKind::InvalidInput,
            "output pointer must be properly aligned",
        ));
    }
    Ok(())
}

fn call0(
    instance: *const c_void,
    err: *mut BashkitFsAbiError,
    f: impl FnOnce(&ExportState) -> io::Result<()>,
) -> BashkitFsAbiStatus {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        export_state(instance).and_then(f)
    })) {
        Ok(Ok(())) => BASHKIT_FS_ABI_STATUS_OK,
        Ok(Err(io)) => {
            fill_abi_error(err, &io);
            BASHKIT_FS_ABI_STATUS_ERR
        }
        Err(_) => {
            fill_abi_error(err, &IoError::other("internal error"));
            BASHKIT_FS_ABI_STATUS_ERR
        }
    }
}

fn call<T>(
    instance: *const c_void,
    err: *mut BashkitFsAbiError,
    f: impl FnOnce(&ExportState) -> io::Result<T>,
    out: impl FnOnce(T),
) -> BashkitFsAbiStatus {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        export_state(instance).and_then(f)
    })) {
        Ok(Ok(value)) => {
            out(value);
            BASHKIT_FS_ABI_STATUS_OK
        }
        Ok(Err(io)) => {
            fill_abi_error(err, &io);
            BASHKIT_FS_ABI_STATUS_ERR
        }
        Err(_) => {
            fill_abi_error(err, &IoError::other("internal error"));
            BASHKIT_FS_ABI_STATUS_ERR
        }
    }
}

unsafe extern "C" fn export_read_file(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiOwnedBytes,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call(
        instance,
        err,
        |state| {
            check_out_ptr(out)?;
            let path = path_buf_from_abi(path)?;
            let fs = Arc::clone(&state.fs);
            let bytes = state.run(async move { fs.read_file(&path).await })?;
            Ok(bytes_from_vec(bytes))
        },
        |value| unsafe {
            ptr::write(out, value);
        },
    )
}

unsafe extern "C" fn export_write_file(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    content: BashkitFsAbiStrRef,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let path = path_buf_from_abi(path)?;
        let content = str_ref_to_bytes(&content)?.to_vec();
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.write_file(&path, &content).await })
    })
}

unsafe extern "C" fn export_append_file(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    content: BashkitFsAbiStrRef,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let path = path_buf_from_abi(path)?;
        let content = str_ref_to_bytes(&content)?.to_vec();
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.append_file(&path, &content).await })
    })
}

unsafe extern "C" fn export_mkdir(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    recursive: bool,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let path = path_buf_from_abi(path)?;
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.mkdir(&path, recursive).await })
    })
}

unsafe extern "C" fn export_remove(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    recursive: bool,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let path = path_buf_from_abi(path)?;
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.remove(&path, recursive).await })
    })
}

unsafe extern "C" fn export_stat(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiMetadata,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call(
        instance,
        err,
        |state| {
            check_out_ptr(out)?;
            let path = path_buf_from_abi(path)?;
            let fs = Arc::clone(&state.fs);
            let metadata = state.run(async move { fs.stat(&path).await })?;
            metadata_to_abi(metadata)
        },
        |value| unsafe {
            ptr::write(out, value);
        },
    )
}

unsafe extern "C" fn export_lstat(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiMetadata,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call(
        instance,
        err,
        |state| {
            check_out_ptr(out)?;
            let path = path_buf_from_abi(path)?;
            let fs = Arc::clone(&state.fs);
            let metadata = state.run(async move { fs.lstat(&path).await })?;
            metadata_to_abi(metadata)
        },
        |value| unsafe {
            ptr::write(out, value);
        },
    )
}

unsafe extern "C" fn export_read_dir(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiOwnedDirEntries,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call(
        instance,
        err,
        |state| {
            check_out_ptr(out)?;
            let path = path_buf_from_abi(path)?;
            let fs = Arc::clone(&state.fs);
            let entries = state.run(async move { fs.read_dir(&path).await })?;
            dir_entries_from_vec(entries)
        },
        |value| unsafe {
            ptr::write(out, value);
        },
    )
}

unsafe extern "C" fn export_exists(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut bool,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call(
        instance,
        err,
        |state| {
            check_out_ptr(out)?;
            let path = path_buf_from_abi(path)?;
            let fs = Arc::clone(&state.fs);
            state.run(async move { fs.exists(&path).await })
        },
        |value| unsafe {
            ptr::write(out, value);
        },
    )
}

unsafe extern "C" fn export_rename(
    instance: *const c_void,
    from: BashkitFsAbiStrRef,
    to: BashkitFsAbiStrRef,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let from = path_buf_from_abi(from)?;
        let to = path_buf_from_abi(to)?;
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.rename(&from, &to).await })
    })
}

unsafe extern "C" fn export_copy(
    instance: *const c_void,
    from: BashkitFsAbiStrRef,
    to: BashkitFsAbiStrRef,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let from = path_buf_from_abi(from)?;
        let to = path_buf_from_abi(to)?;
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.copy(&from, &to).await })
    })
}

unsafe extern "C" fn export_symlink(
    instance: *const c_void,
    target: BashkitFsAbiStrRef,
    link: BashkitFsAbiStrRef,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let target = path_buf_from_abi(target)?;
        let link = path_buf_from_abi(link)?;
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.symlink(&target, &link).await })
    })
}

unsafe extern "C" fn export_read_link(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    out: *mut BashkitFsAbiOwnedBytes,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call(
        instance,
        err,
        |state| {
            check_out_ptr(out)?;
            let path = path_buf_from_abi(path)?;
            let fs = Arc::clone(&state.fs);
            let target = state.run(async move { fs.read_link(&path).await })?;
            Ok(bytes_from_vec(
                target.to_string_lossy().into_owned().into_bytes(),
            ))
        },
        |value| unsafe {
            ptr::write(out, value);
        },
    )
}

unsafe extern "C" fn export_chmod(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    mode: u32,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let path = path_buf_from_abi(path)?;
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.chmod(&path, mode).await })
    })
}

unsafe extern "C" fn export_set_modified_time(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    secs: i64,
    nanos: u32,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call0(instance, err, |state| {
        let path = path_buf_from_abi(path)?;
        let time = time_from_parts(secs, nanos)?;
        let fs = Arc::clone(&state.fs);
        state.run(async move { fs.set_modified_time(&path, time).await })
    })
}

struct ExportReader {
    state: Arc<ExportState>,
    reader: Arc<tokio::sync::Mutex<Box<dyn FileReader>>>,
}

unsafe extern "C" fn export_open_reader(
    instance: *const c_void,
    path: BashkitFsAbiStrRef,
    reader: *mut *const c_void,
    size: *mut u64,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    call(
        instance,
        err,
        |state| {
            check_out_ptr(reader)?;
            check_out_ptr(size)?;
            let path = path_buf_from_abi(path)?;
            let fs = Arc::clone(&state.fs);
            let Some(opened) = state.run(async move { fs.open_reader(&path).await })? else {
                return Ok((ptr::null(), 0));
            };
            let size = opened.size();
            // SAFETY: `state` is behind the `Arc` that the caller references.
            let state = unsafe {
                Arc::increment_strong_count(ptr::from_ref(state));
                Arc::from_raw(ptr::from_ref(state))
            };
            let opened = Box::new(ExportReader {
                state,
                reader: Arc::new(tokio::sync::Mutex::new(opened)),
            });
            Ok((Box::into_raw(opened).cast_const().cast(), size))
        },
        // SAFETY: both were checked above.
        |(opened, len)| unsafe {
            ptr::write(reader, opened);
            ptr::write(size, len);
        },
    )
}

unsafe extern "C" fn export_read_at(
    reader: *const c_void,
    offset: u64,
    max_len: usize,
    out: *mut BashkitFsAbiOwnedBytes,
    err: *mut BashkitFsAbiError,
) -> BashkitFsAbiStatus {
    let opened = reader.cast::<ExportReader>();
    if opened.is_null() || !opened.is_aligned() {
        fill_abi_error(err, &IoError::from(ErrorKind::InvalidInput));
        return BASHKIT_FS_ABI_STATUS_ERR;
    }
    // SAFETY: made by `export_open_reader` and not closed yet.
    let opened = unsafe { &*opened };
    call(
        Arc::as_ptr(&opened.state).cast(),
        err,
        |state| {
            check_out_ptr(out)?;
            let reader = Arc::clone(&opened.reader);
            let read = async move { reader.lock().await.read_at(offset, max_len).await };
            Ok(bytes_from_vec(state.run(read)?))
        },
        // SAFETY: checked above.
        |value| unsafe { ptr::write(out, value) },
    )
}

unsafe extern "C" fn export_close_reader(reader: *const c_void) {
    let opened = reader.cast_mut().cast::<ExportReader>();
    if opened.is_null() || !opened.is_aligned() {
        return;
    }
    // SAFETY: made by `export_open_reader`; closed once.
    let opened = unsafe { Box::from_raw(opened) };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(opened)));
}

unsafe extern "C" fn export_free_bytes(_instance: *const c_void, bytes: BashkitFsAbiOwnedBytes) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        free_owned_bytes(bytes);
    }));
}

unsafe extern "C" fn export_free_dir_entries(
    _instance: *const c_void,
    entries: BashkitFsAbiOwnedDirEntries,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        free_owned_dir_entries(entries);
    }));
}

static EXPORT_VTABLE: BashkitFsAbiVTableV1More = BashkitFsAbiVTableV1More {
    base: BashkitFsAbiVTableV1 {
        read_file: Some(export_read_file),
        write_file: Some(export_write_file),
        append_file: Some(export_append_file),
        mkdir: Some(export_mkdir),
        remove: Some(export_remove),
        stat: Some(export_stat),
        read_dir: Some(export_read_dir),
        exists: Some(export_exists),
        rename: Some(export_rename),
        copy: Some(export_copy),
        symlink: Some(export_symlink),
        read_link: Some(export_read_link),
        chmod: Some(export_chmod),
        free_bytes: Some(export_free_bytes),
        free_dir_entries: Some(export_free_dir_entries),
    },
    lstat: Some(export_lstat),
    set_modified_time: Some(export_set_modified_time),
    open_reader: Some(export_open_reader),
    read_at: Some(export_read_at),
    close_reader: Some(export_close_reader),
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InMemoryFs;

    #[test]
    fn export_import_roundtrip() {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let source: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
        rt.block_on(async {
            source.mkdir(Path::new("/org/repo"), true).await.unwrap();
            source
                .write_file(Path::new("/org/repo/README.md"), b"interop\n")
                .await
                .unwrap();
        });

        let exported = export_filesystem(source).unwrap();
        // SAFETY: `exported` is bashkit-owned and lives until the end of
        // this scope, so its instance and vtable are valid here.
        let imported = unsafe { import_owned_filesystem(&exported) }.unwrap();

        let bytes = rt
            .block_on(async { imported.read_file(Path::new("/org/repo/README.md")).await })
            .unwrap();
        assert_eq!(bytes, b"interop\n");
    }

    /// Hands out every file in parts, however small.
    struct InParts(InMemoryFs);

    struct Part(Vec<u8>);

    #[async_trait]
    impl FileReader for Part {
        async fn read_at(&mut self, offset: u64, max_len: usize) -> BashResult<Vec<u8>> {
            let rest = self.0.get(offset as usize..).unwrap_or_default();
            Ok(rest[..rest.len().min(max_len)].to_vec())
        }
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
    }

    #[async_trait]
    impl FileSystemExt for InParts {}

    #[async_trait]
    impl FileSystem for InParts {
        async fn read_file(&self, path: &Path) -> BashResult<Vec<u8>> {
            self.0.read_file(path).await
        }
        async fn write_file(&self, path: &Path, content: &[u8]) -> BashResult<()> {
            self.0.write_file(path, content).await
        }
        async fn append_file(&self, path: &Path, content: &[u8]) -> BashResult<()> {
            self.0.append_file(path, content).await
        }
        async fn mkdir(&self, path: &Path, recursive: bool) -> BashResult<()> {
            self.0.mkdir(path, recursive).await
        }
        async fn remove(&self, path: &Path, recursive: bool) -> BashResult<()> {
            self.0.remove(path, recursive).await
        }
        async fn stat(&self, path: &Path) -> BashResult<Metadata> {
            self.0.stat(path).await
        }
        async fn lstat(&self, path: &Path) -> BashResult<Metadata> {
            self.0.lstat(path).await
        }
        async fn read_dir(&self, path: &Path) -> BashResult<Vec<DirEntry>> {
            self.0.read_dir(path).await
        }
        async fn exists(&self, path: &Path) -> BashResult<bool> {
            self.0.exists(path).await
        }
        async fn rename(&self, from: &Path, to: &Path) -> BashResult<()> {
            self.0.rename(from, to).await
        }
        async fn copy(&self, from: &Path, to: &Path) -> BashResult<()> {
            self.0.copy(from, to).await
        }
        async fn symlink(&self, target: &Path, link: &Path) -> BashResult<()> {
            self.0.symlink(target, link).await
        }
        async fn read_link(&self, path: &Path) -> BashResult<PathBuf> {
            self.0.read_link(path).await
        }
        async fn chmod(&self, path: &Path, mode: u32) -> BashResult<()> {
            self.0.chmod(path, mode).await
        }
        async fn set_modified_time(&self, path: &Path, time: SystemTime) -> BashResult<()> {
            self.0.set_modified_time(path, time).await
        }
        async fn open_reader(&self, path: &Path) -> BashResult<Option<Box<dyn FileReader>>> {
            if path == Path::new("/whole") {
                return Ok(None);
            }
            let part = Part(self.0.read_file(path).await?);
            Ok(Some(Box::new(part)))
        }
    }

    #[test]
    fn links_times_and_parts_cross() {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let exported = export_filesystem(Arc::new(InParts(InMemoryFs::new()))).unwrap();
        // One importer that knows the larger table, one from before it.
        let mut old = *exported.as_handle();
        old._reserved = 0;
        // SAFETY: `exported` outlives both.
        let (new, old) = unsafe {
            (
                import_owned_filesystem(&exported).unwrap(),
                import_filesystem(&old).unwrap(),
            )
        };
        rt.block_on(async {
            let (file, link) = (Path::new("/f"), Path::new("/l"));
            new.write_file(file, b"0123456789").await.unwrap();
            new.write_file(Path::new("/whole"), b"w").await.unwrap();
            new.symlink(Path::new("f"), link).await.unwrap();
            assert_eq!(new.lstat(link).await.unwrap().file_type, FileType::Symlink);
            assert!(new.lstat(Path::new("/none")).await.is_err());
            assert!(old.lstat(link).await.is_ok());

            for time in [
                UNIX_EPOCH + Duration::new(1_700_000_000, 5),
                UNIX_EPOCH - Duration::from_millis(1500),
            ] {
                new.set_modified_time(file, time).await.unwrap();
                assert_eq!(new.stat(file).await.unwrap().modified, time);
            }
            assert!(old.set_modified_time(file, UNIX_EPOCH).await.is_err());

            let mut reader = new.open_reader(file).await.unwrap().unwrap();
            // It outlives the file, and the importer.
            new.remove(file, false).await.unwrap();
            assert!(new.open_reader(file).await.is_err());
            assert!(
                new.open_reader(Path::new("/whole"))
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(old.open_reader(file).await.unwrap().is_none());
            drop((new, old));
            assert_eq!(reader.size(), 10);
            assert_eq!(reader.read_at(3, 4).await.unwrap(), b"3456");
            assert_eq!(reader.read_at(8, 100).await.unwrap(), b"89");
            assert_eq!(reader.read_at(10, 100).await.unwrap(), b"");
        });
    }

    #[test]
    fn rejects_unknown_abi_version() {
        let handle = BashkitFsAbiHandleV1 {
            abi_version: 999,
            _reserved: 0,
            instance: ptr::null(),
            retain: Some(retain_export_state),
            release: Some(release_export_state),
            vtable: ptr::null(),
        };
        // SAFETY: the handle is intentionally invalid; from_handle must
        // reject it before any deref happens.
        let err = match unsafe { ImportedFileSystem::from_handle(&handle) } {
            Ok(_) => panic!("expected ABI version check to fail"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_null_abi_callbacks_before_retain() {
        let source: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
        let exported = export_filesystem(source).unwrap();

        let mut handle = *exported.as_handle();
        handle.retain = None;
        // SAFETY: handle is bashkit-owned; from_handle must reject the
        // missing retain entry before dereferencing it.
        let err = match unsafe { ImportedFileSystem::from_handle(&handle) } {
            Ok(_) => panic!("expected null retain check to fail"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), ErrorKind::InvalidData);

        let mut vtable = EXPORT_VTABLE.base;
        vtable.read_file = None;
        let mut handle = *exported.as_handle();
        handle._reserved = 0;
        handle.vtable = &vtable;
        // SAFETY: same — vtable is locally owned, handle is bashkit-owned.
        let err = match unsafe { ImportedFileSystem::from_handle(&handle) } {
            Ok(_) => panic!("expected null vtable entry check to fail"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }

    /// Regression: issue #1579. After `from_handle` returns, the foreign
    /// vtable memory must no longer be consulted: bashkit copies it into
    /// owned state. We mutate the source vtable in place after import and
    /// verify subsequent operations still behave per the captured contract.
    #[test]
    fn imported_filesystem_uses_owned_vtable_copy() {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let source: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
        rt.block_on(async {
            source
                .write_file(Path::new("/file.txt"), b"copy-vtable")
                .await
                .unwrap();
        });
        let exported = export_filesystem(source).unwrap();

        // Build an importable handle using a *local, mutable* vtable so we
        // can null it out after import. The static EXPORT_VTABLE can't be
        // mutated, but we can copy it.
        let mut local_vtable = EXPORT_VTABLE.base;
        let mut handle = *exported.as_handle();
        handle._reserved = 0;
        handle.vtable = &local_vtable;

        // SAFETY: instance is bashkit-owned; local_vtable is on stack and
        // outlives import_filesystem's deref.
        let imported = unsafe { import_filesystem(&handle) }.unwrap();

        // After import, smash the source vtable. If bashkit re-derefs the
        // raw pointer on each call, this would either crash or read None
        // entries; with an owned copy it's a no-op.
        local_vtable.read_file = None;
        assert!(local_vtable.read_file.is_none());

        let bytes = rt
            .block_on(async { imported.read_file(Path::new("/file.txt")).await })
            .expect("read_file must use the owned vtable copy, not the smashed source");
        assert_eq!(bytes, b"copy-vtable");
    }

    #[test]
    fn export_callbacks_reject_null_instance() {
        let path = BashkitFsAbiStrRef {
            ptr: b"/missing".as_ptr(),
            len: b"/missing".len(),
        };
        let mut out = BashkitFsAbiOwnedBytes::default();
        let mut err = BashkitFsAbiError::default();

        let status = unsafe { export_read_file(ptr::null(), path, &mut out, &mut err) };

        assert_eq!(status, BASHKIT_FS_ABI_STATUS_ERR);
        assert_eq!(err.kind, BashkitFsAbiErrorKind::InvalidInput);
        unsafe {
            free_owned_bytes(err.message);
        }
    }

    #[test]
    fn rejects_oversized_slice_lengths_and_misaligned_pointers() {
        let dummy: u8 = 0;
        let bad_str = BashkitFsAbiStrRef {
            ptr: &dummy,
            len: (isize::MAX as usize) + 1,
        };
        assert_eq!(
            str_ref_to_bytes(&bad_str).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );

        let mut dummy_mut: u8 = 0;
        let bad_owned = BashkitFsAbiOwnedBytes {
            ptr: &mut dummy_mut,
            len: (isize::MAX as usize) + 1,
        };
        assert_eq!(
            owned_bytes_to_vec(bad_owned).unwrap_err().kind(),
            ErrorKind::InvalidData
        );

        let mut entry_storage = [std::mem::MaybeUninit::<BashkitFsAbiDirEntry>::uninit(); 2];
        let unaligned_ptr = unsafe { entry_storage.as_mut_ptr().cast::<u8>().add(1) }
            .cast::<BashkitFsAbiDirEntry>();
        assert!(!unaligned_ptr.is_aligned());
        let bad_entries = BashkitFsAbiOwnedDirEntries {
            ptr: unaligned_ptr,
            len: 1,
        };
        assert_eq!(
            owned_dir_entries_to_vec(bad_entries).unwrap_err().kind(),
            ErrorKind::InvalidData
        );

        let aligned_entry = BashkitFsAbiDirEntry::default();
        let overflow_entries = BashkitFsAbiOwnedDirEntries {
            ptr: (&aligned_entry as *const BashkitFsAbiDirEntry).cast_mut(),
            len: usize::MAX,
        };
        assert_eq!(
            owned_dir_entries_to_vec(overflow_entries)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );

        let vtable_storage = [std::mem::MaybeUninit::<BashkitFsAbiVTableV1>::uninit(); 2];
        let unaligned_vtable =
            unsafe { vtable_storage.as_ptr().cast::<u8>().add(1) }.cast::<BashkitFsAbiVTableV1>();
        assert!(!unaligned_vtable.is_aligned());
        assert_eq!(
            validate_aligned_non_null_ptr(unaligned_vtable, "vtable")
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            validate_aligned_non_null_ptr(ptr::null::<BashkitFsAbiVTableV1>(), "vtable")
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn owned_buffers_and_dir_entries_roundtrip_without_runtime() {
        // Pure ABI buffer allocation, readback, and release — no Tokio epoll
        // runtime, so nightly Miri checks every Box::into_raw / Box::from_raw
        // and slice pointer provenance invariant directly.
        let empty = bytes_from_vec(Vec::new());
        assert_eq!(owned_bytes_to_vec(empty).unwrap(), Vec::<u8>::new());
        unsafe {
            free_owned_bytes(empty);
            free_owned_bytes(BashkitFsAbiOwnedBytes::default());
        }

        let filled = bytes_from_vec(b"bashkit-abi".to_vec());
        assert_eq!(owned_bytes_to_vec(filled).unwrap(), b"bashkit-abi");
        unsafe {
            free_owned_bytes(filled);
        }

        let now = UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789);
        let entries = vec![
            DirEntry {
                name: "alpha.txt".to_string(),
                metadata: Metadata {
                    file_type: FileType::File,
                    size: 42,
                    mode: 0o644,
                    uid: 0,
                    gid: 0,
                    modified: now,
                    created: now,
                },
            },
            DirEntry {
                name: "sub".to_string(),
                metadata: Metadata {
                    file_type: FileType::Directory,
                    size: 0,
                    mode: 0o755,
                    uid: 0,
                    gid: 0,
                    modified: now,
                    created: now,
                },
            },
        ];
        let owned = dir_entries_from_vec(entries.clone()).unwrap();
        let decoded = owned_dir_entries_to_vec(owned).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].name, "alpha.txt");
        assert_eq!(decoded[0].metadata.size, 42);
        assert_eq!(decoded[1].name, "sub");
        assert_eq!(decoded[1].metadata.file_type, FileType::Directory);
        unsafe {
            free_owned_dir_entries(owned);
            free_owned_dir_entries(BashkitFsAbiOwnedDirEntries::default());
        }
    }
}
