//! Lazy, provider-backed read-only filesystem.
//!
//! [`LazyFs`] mounts a remote or generated tree without loading it up front.
//! A host implements [`LazyProvider`]: `read_dir` lists one directory and
//! `read_file` returns one file's bytes. A directory is listed the first time
//! a script lists, stats or resolves something inside it; a file is fetched
//! the first time a script reads it. Results are cached per [`LazyFs`]
//! (bounded, see below), and concurrent first accesses to one path share a
//! single provider call. Bindings (Node `FileSystem.lazy()`) implement the
//! provider over their host callbacks; the core owns validation, caching,
//! request sharing and errors.
//!
//! The filesystem is read-only. Writable overlays are deliberately not offered
//! yet: `OverlayFs` pre-creates `/tmp`, `/home` and `/dev` in its upper layer,
//! which would leak into a mount, and it applies no POSIX type checks to the
//! merged view. TODO: add a writable mode once an empty-upper overlay exists.
//!
//! Decision: malformed listings fail in full and are never cached. Silently
//! skipping invalid names would expose and cache a misleading partial tree;
//! providers should filter unsupported names before returning a listing.
//! Listing count caps are fixed; `FsLimits` controls file sizes, content
//! retention and path validation. `read_dir_limited` additionally enforces a
//! caller's per-operation entry cap.
//!
//! Deadlines, cancellation and search are documented on [`LazyFs`].
//!
//! THREAT[TM-DOS-159]: provider output is host data, but scripts drive which
//! paths are requested, so responses and caches are bounded. Only paths a
//! parent listing declared reach the provider; entry names pass the same
//! `validate_path` rules as in-memory files (TM-DOS-013/015) and may not
//! contain `/` or `\`; one listing is capped at 100k entries
//! and all cached listings at 1M entries; a declared size over
//! `max_file_size` is rejected before fetching and providers are told the
//! byte limit; file content is capped by `max_total_bytes`/`max_file_count`
//! with oldest-first eviction; negative entries are capped.
//! Residual: the number of provider calls is not capped (eviction can make
//! repeated walks re-fetch), and cached listings are bounded by entry count,
//! not bytes.

use crate::shared_sort::SharedSort as _;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Error as IoError, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};

use async_trait::async_trait;

use super::backend::FsBackend;
use super::limits::{FsLimits, FsUsage};
use super::traits::{DirEntry, FileType, Metadata, fs_errors};
use super::{ReadCharge, charge_dir_entry, charge_read, normalize_path, vfs_join};
use crate::error::{Error, Result};
use crate::time_compat::SystemTime;

/// Upper bound on entries in one directory listing.
pub(crate) const MAX_DIR_ENTRIES: usize = 100_000;
/// Upper bound on cached directory listings before oldest-first eviction.
const MAX_CACHED_DIRS: usize = 10_000;
/// Upper bound on entries across all cached listings.
const MAX_CACHED_DIR_ENTRIES: usize = 1_000_000;
/// Upper bound on remembered missing paths before the sets are cleared.
const MAX_NEGATIVE_ENTRIES: usize = 100_000;

/// Kind of a [`LazyDirEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LazyEntryKind {
    /// A regular file, fetched with [`LazyProvider::read_file`].
    File,
    /// A directory, listed with [`LazyProvider::read_dir`].
    Directory,
}

/// One entry returned by [`LazyProvider::read_dir`].
///
/// Optional fields fall back to defaults: size 0, mode `0o644` for files and
/// `0o755` for directories (modes above `0o7777` are ignored), and the time
/// the listing was fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LazyDirEntry {
    /// A single path component: not empty, `.` or `..`, and without `/`,
    /// `\`, NUL, other control characters or bidi overrides.
    pub name: String,
    /// File or directory.
    pub kind: LazyEntryKind,
    /// File size in bytes, reported by `stat`/`ls -l` until the file is read.
    /// Ignored for directories.
    pub size: Option<u64>,
    /// Permission bits, e.g. `0o644`.
    pub mode: Option<u32>,
    /// Modification time.
    pub modified: Option<SystemTime>,
}

impl LazyDirEntry {
    /// A file entry with no declared size.
    pub fn file(name: impl Into<String>) -> Self {
        Self::new(name, LazyEntryKind::File)
    }

    /// A directory entry.
    pub fn dir(name: impl Into<String>) -> Self {
        Self::new(name, LazyEntryKind::Directory)
    }

    /// An entry of `kind`.
    pub fn new(name: impl Into<String>, kind: LazyEntryKind) -> Self {
        Self {
            name: name.into(),
            kind,
            size: None,
            mode: None,
            modified: None,
        }
    }

    /// Declare the file size, so `stat` works and oversized files are
    /// rejected without fetching them.
    pub fn with_size(mut self, size: u64) -> Self {
        self.size = Some(size);
        self
    }

    /// Set the permission bits.
    pub fn with_mode(mut self, mode: u32) -> Self {
        self.mode = Some(mode);
        self
    }

    /// Set the modification time.
    pub fn with_modified(mut self, modified: SystemTime) -> Self {
        self.modified = Some(modified);
        self
    }
}

/// A file returned by [`LazyProvider::read_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LazyFileContent {
    /// The whole file.
    Bytes(Vec<u8>),
    /// The file is larger than the `max_bytes` the provider was given. Lets a
    /// provider refuse without materializing the content; `stat` then reports
    /// `size`.
    TooLarge {
        /// The file's size in bytes.
        size: u64,
    },
}

/// Host callbacks behind a [`LazyFs`].
///
/// Paths are absolute within the lazy filesystem, `/`-separated on every
/// platform and normalized (a mount at `/repo` sees `/repo/src` as `/src`).
/// [`LazyFs`] only requests the root and paths that a parent listing
/// declared. Return `Ok(None)` for a path that no longer exists; other errors
/// reach the script, so keep them free of host details.
///
/// Futures may be dropped at any await point (execution deadline), so
/// implementations must be cancel-safe.
#[async_trait]
pub trait LazyProvider: Send + Sync {
    /// List the directory at `path`.
    ///
    /// Return at most `max_entries` entries; a longer listing fails. Names are
    /// deduplicated (first wins) and sorted by [`LazyFs`].
    async fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Option<Vec<LazyDirEntry>>>;

    /// Return the content of the file at `path`.
    ///
    /// Content longer than `max_bytes` is rejected with `EFBIG`; return
    /// [`LazyFileContent::TooLarge`] to refuse before loading it.
    async fn read_file(&self, path: &Path, max_bytes: u64) -> Result<Option<LazyFileContent>>;

    /// Decide whether a provider call may be made now.
    ///
    /// Runs before every cache miss and before waiting on another caller's
    /// in-flight request. Bindings use it to fail fast when a call would
    /// deadlock; the default allows every call.
    fn check_fetch(&self) -> Result<()> {
        Ok(())
    }
}

/// Share one provider between filesystems or keep a handle to it.
#[async_trait]
impl<P: LazyProvider + ?Sized> LazyProvider for Arc<P> {
    async fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Option<Vec<LazyDirEntry>>> {
        (**self).read_dir(path, max_entries).await
    }

    async fn read_file(&self, path: &Path, max_bytes: u64) -> Result<Option<LazyFileContent>> {
        (**self).read_file(path, max_bytes).await
    }

    fn check_fetch(&self) -> Result<()> {
        (**self).check_fetch()
    }
}

#[derive(Default)]
struct Cache {
    dirs: HashMap<PathBuf, Arc<Vec<DirEntry>>>,
    dir_order: VecDeque<PathBuf>,
    dir_entries: usize,
    files: HashMap<PathBuf, Arc<Vec<u8>>>,
    file_order: VecDeque<PathBuf>,
    file_bytes: u64,
    /// Paths the provider reported missing.
    missing_files: HashSet<PathBuf>,
    missing_dirs: HashSet<PathBuf>,
    /// Files whose content exceeded `max_file_size`, with that size.
    oversize: HashMap<PathBuf, u64>,
}

impl Cache {
    fn insert_dir(&mut self, dir: PathBuf, entries: Arc<Vec<DirEntry>>) {
        self.dir_entries += entries.len();
        match self.dirs.insert(dir.clone(), entries) {
            Some(prev) => self.dir_entries -= prev.len(),
            None => self.dir_order.push_back(dir),
        }
        while (self.dirs.len() > MAX_CACHED_DIRS || self.dir_entries > MAX_CACHED_DIR_ENTRIES)
            && self.dirs.len() > 1
        {
            let Some(old) = self.dir_order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.dirs.remove(&old) {
                self.dir_entries -= evicted.len();
            }
        }
    }

    fn remember_missing_file(&mut self, path: PathBuf) {
        if self.missing_files.len() >= MAX_NEGATIVE_ENTRIES {
            self.missing_files.clear();
        }
        self.missing_files.insert(path);
    }

    fn remember_missing_dir(&mut self, dir: PathBuf) {
        if self.missing_dirs.len() >= MAX_NEGATIVE_ENTRIES {
            self.missing_dirs.clear();
        }
        self.missing_dirs.insert(dir);
    }

    /// Whether the provider returned `None` for this path, which overrides
    /// the parent listing.
    fn is_missing(&self, path: &Path) -> bool {
        self.missing_files.contains(path) || self.missing_dirs.contains(path)
    }

    /// Size learned by fetching: cached content or a rejected oversize file.
    fn known_size(&self, path: &Path) -> Option<u64> {
        self.files
            .get(path)
            .map(|c| c.len() as u64)
            .or_else(|| self.oversize.get(path).copied())
    }

    fn remember_oversize(&mut self, path: PathBuf, size: u64) {
        if self.oversize.len() >= MAX_NEGATIVE_ENTRIES {
            self.oversize.clear();
        }
        self.oversize.insert(path, size);
    }

    fn insert_file(&mut self, path: PathBuf, bytes: Arc<Vec<u8>>, limits: &FsLimits) {
        let len = bytes.len() as u64;
        // A readable file need not fit the retained cache. In-flight callers
        // share its bytes through FlightOutcome instead.
        if limits.max_file_count == 0 || len > limits.max_total_bytes {
            return;
        }
        if let Some(prev) = self.files.insert(path.clone(), bytes) {
            self.file_bytes -= prev.len() as u64;
        } else {
            self.file_order.push_back(path);
        }
        self.file_bytes += len;
        while (self.file_bytes > limits.max_total_bytes
            || self.files.len() as u64 > limits.max_file_count)
            && self.files.len() > 1
        {
            let Some(old) = self.file_order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.files.remove(&old) {
                self.file_bytes -= evicted.len() as u64;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Op {
    ReadDir,
    ReadFile,
}

type InflightKey = (Op, PathBuf);

/// A failed provider call, kept for the requests that were already waiting.
struct FlightError {
    kind: ErrorKind,
    message: String,
}

impl FlightError {
    fn new(error: &Error) -> Self {
        match error {
            Error::Io(e) => Self {
                kind: e.kind(),
                message: e.to_string(),
            },
            other => Self {
                kind: ErrorKind::Other,
                message: other.to_string(),
            },
        }
    }

    fn to_error(&self) -> Error {
        IoError::new(self.kind, self.message.clone()).into()
    }
}

/// Keep completed results for callers already waiting, even when the cache
/// cannot retain a file or another request evicts the result.
enum FlightOutcome {
    Directory(Arc<Vec<DirEntry>>),
    File(Arc<Vec<u8>>),
    Failed(FlightError),
}

type Flight = tokio::sync::Mutex<Option<FlightOutcome>>;

/// In-flight request bookkeeping, shared by all `LazyFs` instantiations.
#[derive(Default)]
struct Inflight {
    map: StdMutex<HashMap<InflightKey, Arc<Flight>>>,
}

impl Inflight {
    fn map(&self) -> MutexGuard<'_, HashMap<InflightKey, Arc<Flight>>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn entry(&self, op: Op, path: &Path) -> InflightEntry<'_> {
        let key = (op, path.to_path_buf());
        let lock = self
            .map()
            .entry(key.clone())
            .or_insert_with(|| Arc::new(Flight::new(None)))
            .clone();
        InflightEntry {
            inflight: self,
            key,
            lock,
        }
    }

    /// Remove `lock` if it is still the current flight for `key`.
    fn retire(&self, key: &InflightKey, lock: &Arc<Flight>) {
        let mut map = self.map();
        if map
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, lock))
        {
            map.remove(key);
        }
    }

    fn release(&self, key: &InflightKey, lock: &Arc<Flight>) {
        let mut map = self.map();
        // Two strong refs: the map's and the caller's. More means waiters
        // still hold the entry; the last one out removes it. Runs under the
        // map mutex, so the count cannot change underneath us. A retired
        // flight must not remove its successor.
        if Arc::strong_count(lock) <= 2
            && map
                .get(key)
                .is_some_and(|current| Arc::ptr_eq(current, lock))
        {
            map.remove(key);
        }
    }
}

/// Holds a per-path in-flight lock entry and removes it from the map when
/// dropped, including when the waiting future is dropped (deadline).
struct InflightEntry<'a> {
    inflight: &'a Inflight,
    key: InflightKey,
    lock: Arc<Flight>,
}

impl InflightEntry<'_> {
    /// Share `error` with current waiters and retire this flight, so requests
    /// that arrive later start a new call.
    fn fail(&self, outcome: &mut Option<FlightOutcome>, error: &Error) {
        *outcome = Some(FlightOutcome::Failed(FlightError::new(error)));
        self.inflight.retire(&self.key, &self.lock);
    }
}

impl Drop for InflightEntry<'_> {
    fn drop(&mut self) {
        self.inflight.release(&self.key, &self.lock);
    }
}

fn not_found() -> Error {
    // "file not found" renders as "No such file or directory" (error.rs).
    IoError::new(ErrorKind::NotFound, "file not found").into()
}

fn not_a_directory() -> Error {
    IoError::new(ErrorKind::NotADirectory, "not a directory").into()
}

fn read_only() -> Error {
    IoError::new(ErrorKind::PermissionDenied, "filesystem is read-only").into()
}

fn invalid(msg: impl Into<String>) -> Error {
    IoError::new(ErrorKind::InvalidData, msg.into()).into()
}

fn too_large() -> Error {
    // EFBIG strerror; the limit itself is documented, not echoed.
    IoError::new(ErrorKind::FileTooLarge, "File too large").into()
}

/// A read-only [`FsBackend`] whose tree is loaded on demand from a
/// [`LazyProvider`]. Wrap it in [`PosixFs`](super::PosixFs) to mount it.
///
/// Nothing is fetched up front: a directory is listed the first time a script
/// lists, stats or resolves something inside it, and a file is fetched the
/// first time it is read. Listings (up to 10k directories and 1M entries) and
/// file content (up to `max_total_bytes`/`max_file_count`) are cached with
/// oldest-first eviction; paths the provider reports missing stay hidden for
/// the life of the filesystem. There is no invalidation: create a new
/// `LazyFs` to see changes. Concurrent first accesses to one path share a
/// single provider call, including its error; later accesses retry. Files
/// larger than the total cache budget are readable without being retained;
/// a zero file-count budget disables content caching.
///
/// # Deadlines and cancellation
///
/// Provider calls are ordinary futures polled by the execution.
/// - The execution deadline (`ExecutionLimits::timeout`,
///   `ExecOptions::timeout`) drops pending provider calls. A dropped call is
///   neither cached nor shared as a failure; the next access starts a new one.
/// - [`Bash::cancellation_token`](crate::Bash::cancellation_token) is
///   cooperative and checked between commands, so a pending call finishes or
///   hits the deadline before the script stops.
/// - [`LazyProvider::check_fetch`] runs before every cache miss; cached
///   content stays readable when it refuses.
///
/// # Search
///
/// `LazyFs` does not implement [`SearchCapable`](crate::SearchCapable), so
/// `grep -r` and `rg` walk the tree and fetch what they read. A backend with
/// a complete in-process index can implement `SearchCapable` instead.
///
/// # Example
///
/// ```rust
/// use bashkit::{
///     Bash, LazyDirEntry, LazyFileContent, LazyFs, LazyProvider, PosixFs, async_trait,
/// };
/// use std::path::Path;
/// use std::sync::Arc;
///
/// struct Docs;
///
/// #[async_trait]
/// impl LazyProvider for Docs {
///     async fn read_dir(
///         &self,
///         path: &Path,
///         _max_entries: usize,
///     ) -> bashkit::Result<Option<Vec<LazyDirEntry>>> {
///         Ok((path == Path::new("/")).then(|| vec![LazyDirEntry::file("README").with_size(6)]))
///     }
///
///     async fn read_file(
///         &self,
///         path: &Path,
///         _max_bytes: u64,
///     ) -> bashkit::Result<Option<LazyFileContent>> {
///         Ok((path == Path::new("/README")).then(|| LazyFileContent::Bytes(b"hello\n".to_vec())))
///     }
/// }
///
/// # #[tokio::main]
/// # async fn main() -> bashkit::Result<()> {
/// let mut bash = Bash::new();
/// bash.mount("/docs", Arc::new(PosixFs::new(LazyFs::new(Docs))))?;
/// let result = bash.exec("cat /docs/README").await?;
/// assert_eq!(result.stdout, "hello\n");
/// # Ok(())
/// # }
/// ```
pub struct LazyFs<P> {
    provider: P,
    limits: FsLimits,
    cache: StdMutex<Cache>,
    /// Per-request locks so concurrent first accesses share one call.
    inflight: Inflight,
}

impl<P: LazyProvider> LazyFs<P> {
    /// Create a lazy filesystem with [`FsLimits::default`].
    pub fn new(provider: P) -> Self {
        Self::with_limits(provider, FsLimits::default())
    }

    /// Create a lazy filesystem with custom limits. `max_file_size` bounds a
    /// single file, and `max_total_bytes`/`max_file_count` bound the content
    /// cache; path limits apply to entry names.
    pub fn with_limits(provider: P, limits: FsLimits) -> Self {
        Self {
            provider,
            limits,
            cache: StdMutex::new(Cache::default()),
            inflight: Inflight::default(),
        }
    }

    /// The provider behind this filesystem.
    pub fn provider(&self) -> &P {
        &self.provider
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn parse_listing(&self, dir: &Path, listed: Vec<LazyDirEntry>) -> Result<Vec<DirEntry>> {
        if listed.len() > MAX_DIR_ENTRIES {
            return Err(invalid(format!(
                "lazy filesystem listing has more than {MAX_DIR_ENTRIES} entries"
            )));
        }
        // One timestamp per listing so mtimes stay stable across stats.
        let listed_at = SystemTime::now(); // host-state-ok: made by the host
        let mut seen = HashSet::new();
        let mut entries = Vec::with_capacity(listed.len());
        for e in listed {
            // `\` is rejected too: Windows hosts would split on it when the
            // path is normalized, so the entry could be listed but not read.
            let name_ok = !e.name.is_empty()
                && e.name != "."
                && e.name != ".."
                && !e.name.contains(['/', '\\', '\0'])
                && self.limits.validate_path(&vfs_join(dir, &e.name)).is_ok();
            if !name_ok {
                return Err(invalid(format!(
                    "lazy filesystem listing has an invalid entry name {:?}",
                    e.name.chars().take(64).collect::<String>()
                )));
            }
            if !seen.insert(e.name.clone()) {
                continue;
            }
            let file_type = match e.kind {
                LazyEntryKind::File => FileType::File,
                LazyEntryKind::Directory => FileType::Directory,
            };
            let is_dir = file_type.is_dir();
            let modified = e.modified.unwrap_or(listed_at);
            let mode =
                e.mode
                    .filter(|m| *m <= 0o7777)
                    .unwrap_or(if is_dir { 0o755 } else { 0o644 });
            entries.push(DirEntry {
                name: e.name,
                metadata: Metadata {
                    file_type,
                    size: if is_dir { 0 } else { e.size.unwrap_or(0) },
                    mode,
                    modified,
                    created: modified,
                    ..Metadata::default()
                },
            });
        }
        entries.shared_sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    fn cached_listing(&self, dir: &Path) -> Option<Result<Arc<Vec<DirEntry>>>> {
        let cache = self.cache();
        if let Some(hit) = cache.dirs.get(dir) {
            return Some(Ok(hit.clone()));
        }
        cache.missing_dirs.contains(dir).then(|| Err(not_found()))
    }

    /// List `dir` (normalized), fetching and caching on first use.
    async fn list(&self, dir: &Path) -> Result<Arc<Vec<DirEntry>>> {
        if let Some(hit) = self.cached_listing(dir) {
            return hit;
        }
        // Only list paths whose parent says they are directories, so scripts
        // cannot make the provider enumerate arbitrary invented paths.
        if dir != Path::new("/") {
            let meta = self.stat_inner(dir).await?;
            if !meta.file_type.is_dir() {
                return Err(not_a_directory());
            }
        }
        self.provider.check_fetch()?;
        let entry = self.inflight.entry(Op::ReadDir, dir);
        let mut outcome = entry.lock.lock().await;
        match outcome.as_ref() {
            Some(FlightOutcome::Directory(entries)) => return Ok(entries.clone()),
            Some(FlightOutcome::Failed(error)) => return Err(error.to_error()),
            _ => {}
        }
        if let Some(hit) = self.cached_listing(dir) {
            return hit;
        }
        let result = self.fetch_listing(dir).await;
        match &result {
            Ok(entries) => *outcome = Some(FlightOutcome::Directory(entries.clone())),
            Err(error) => entry.fail(&mut outcome, error),
        }
        result
    }

    async fn fetch_listing(&self, dir: &Path) -> Result<Arc<Vec<DirEntry>>> {
        let Some(listed) = self.provider.read_dir(dir, MAX_DIR_ENTRIES).await? else {
            self.cache().remember_missing_dir(dir.to_path_buf());
            return Err(not_found());
        };
        let entries = Arc::new(self.parse_listing(dir, listed)?);
        self.cache().insert_dir(dir.to_path_buf(), entries.clone());
        Ok(entries)
    }

    async fn stat_inner(&self, path: &Path) -> Result<Metadata> {
        let Some(parent) = path.parent() else {
            return Ok(Metadata {
                file_type: FileType::Directory,
                size: 0,
                mode: 0o755,
                ..Metadata::default()
            });
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let listing = Box::pin(self.list(parent)).await?;
        let entry = listing
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(not_found)?;
        let mut meta = entry.metadata.clone();
        let cache = self.cache();
        if cache.is_missing(path) {
            return Err(not_found());
        }
        if meta.file_type.is_file()
            && let Some(len) = cache.known_size(path)
        {
            meta.size = len;
        }
        Ok(meta)
    }

    /// Content of the file at `path` (normalized), fetched on first use.
    async fn load(&self, path: &Path) -> Result<Arc<Vec<u8>>> {
        if let Some(hit) = self.cache().files.get(path) {
            return Ok(hit.clone());
        }
        let meta = self.stat_inner(path).await?;
        if meta.file_type.is_dir() {
            return Err(fs_errors::is_a_directory());
        }
        // Reject before transferring anything when the listing already says
        // the file is too large (no script-driven fetch amplification).
        if meta.size > self.limits.max_file_size {
            return Err(too_large());
        }
        self.provider.check_fetch()?;
        let entry = self.inflight.entry(Op::ReadFile, path);
        let mut outcome = entry.lock.lock().await;
        // The joined flight's result wins over a later retry's cache entry.
        match outcome.as_ref() {
            Some(FlightOutcome::File(bytes)) => return Ok(bytes.clone()),
            Some(FlightOutcome::Failed(error)) => return Err(error.to_error()),
            _ => {}
        }
        {
            let cache = self.cache();
            if let Some(hit) = cache.files.get(path) {
                return Ok(hit.clone());
            }
            if cache.missing_files.contains(path) {
                return Err(not_found());
            }
            if cache.oversize.contains_key(path) {
                return Err(too_large());
            }
        }
        let result = self.fetch_file(path).await;
        match &result {
            Ok(bytes) => *outcome = Some(FlightOutcome::File(bytes.clone())),
            Err(error) => entry.fail(&mut outcome, error),
        }
        result
    }

    async fn fetch_file(&self, path: &Path) -> Result<Arc<Vec<u8>>> {
        let limit = self.limits.max_file_size;
        let content = self.provider.read_file(path, limit).await?;
        let bytes = match content {
            None => {
                self.cache().remember_missing_file(path.to_path_buf());
                return Err(not_found());
            }
            Some(LazyFileContent::TooLarge { size }) => {
                self.cache().remember_oversize(path.to_path_buf(), size);
                return Err(too_large());
            }
            Some(LazyFileContent::Bytes(bytes)) => bytes,
        };
        if bytes.len() as u64 > limit {
            self.cache()
                .remember_oversize(path.to_path_buf(), bytes.len() as u64);
            return Err(too_large());
        }
        let bytes = Arc::new(bytes);
        self.cache()
            .insert_file(path.to_path_buf(), bytes.clone(), &self.limits);
        Ok(bytes)
    }

    /// Validate before recursive parent lookup, including paths a listing
    /// never declared. Normalization may introduce separators on Windows.
    fn checked_path(&self, path: &Path) -> Result<PathBuf> {
        let validate = |path: &Path| {
            self.limits
                .validate_path(path)
                .map_err(|e| Error::from(IoError::new(ErrorKind::InvalidInput, e.to_string())))
        };
        validate(path)?;
        let path = normalize_path(path);
        validate(&path)?;
        Ok(path)
    }

    /// Admit each visible entry before copying its name and metadata.
    async fn visible_entries(
        &self,
        dir: &Path,
        max_entries: usize,
        charge: ReadCharge<'_>,
    ) -> Result<Vec<DirEntry>> {
        let listing = self.list(dir).await?;
        let cache = self.cache();
        let mut entries = Vec::new();
        for entry in listing.iter() {
            let path = vfs_join(dir, &entry.name);
            if cache.is_missing(&path) {
                continue;
            }
            if entries.len() == max_entries {
                return Err(fs_errors::directory_entry_limit());
            }
            charge_dir_entry(charge, entry.name.len())?;
            let mut entry = entry.clone();
            if entry.metadata.file_type.is_file()
                && let Some(len) = cache.known_size(&path)
            {
                entry.metadata.size = len;
            }
            entries.push(entry);
        }
        Ok(entries)
    }
}

#[async_trait]
impl<P: LazyProvider + 'static> FsBackend for LazyFs<P> {
    async fn read(&self, path: &Path) -> Result<Vec<u8>> {
        self.read_bounded(path, None).await
    }

    /// The provider's own copy is bounded by `max_file_size`; `charge` covers
    /// the copy returned to the caller.
    async fn read_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        let content = self.load(&self.checked_path(path)?).await?;
        charge_read(charge, content.len())?;
        Ok(content.as_ref().clone())
    }

    async fn write(&self, _path: &Path, _content: &[u8]) -> Result<()> {
        Err(read_only())
    }

    async fn append(&self, _path: &Path, _content: &[u8]) -> Result<()> {
        Err(read_only())
    }

    async fn mkdir(&self, _path: &Path, _recursive: bool) -> Result<()> {
        Err(read_only())
    }

    async fn remove(&self, _path: &Path, _recursive: bool) -> Result<()> {
        Err(read_only())
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        self.stat_inner(&self.checked_path(path)?).await
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.visible_entries(&self.checked_path(path)?, usize::MAX, None)
            .await
    }

    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        self.visible_entries(&self.checked_path(path)?, max_entries, None)
            .await
    }

    async fn read_dir_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<DirEntry>> {
        self.visible_entries(&self.checked_path(path)?, usize::MAX, charge)
            .await
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        match self.stat_inner(&self.checked_path(path)?).await {
            Ok(_) => Ok(true),
            Err(Error::Io(e))
                if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    async fn rename(&self, _from: &Path, _to: &Path) -> Result<()> {
        Err(read_only())
    }

    async fn copy(&self, _from: &Path, _to: &Path) -> Result<()> {
        Err(read_only())
    }

    async fn symlink(&self, _target: &Path, _link: &Path) -> Result<()> {
        Err(read_only())
    }

    async fn read_link(&self, _path: &Path) -> Result<PathBuf> {
        Err(IoError::new(ErrorKind::InvalidInput, "not a symbolic link").into())
    }

    async fn chmod(&self, _path: &Path, _mode: u32) -> Result<()> {
        Err(read_only())
    }

    async fn set_modified_time(&self, _path: &Path, _time: SystemTime) -> Result<()> {
        Err(read_only())
    }

    /// Cached provider content is not sandbox-written data, so it does not
    /// count toward quotas (like `RealFs`); the cache has its own bound.
    fn usage(&self) -> FsUsage {
        FsUsage::default()
    }

    fn limits(&self) -> FsLimits {
        self.limits.clone()
    }
}

#[cfg(test)]
mod tests;
