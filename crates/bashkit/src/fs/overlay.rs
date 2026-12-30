//! Overlay filesystem implementation.
//!
//! [`OverlayFs`] provides copy-on-write semantics by layering a writable upper
//! filesystem on top of a read-only lower (base) filesystem.
//!
//! # Resource Limits
//!
//! Limits apply to the combined filesystem view (upper + lower).
//! See [`FsLimits`](crate::FsLimits) for configuration.
//!
//! # Trust Model (THREAT\[TM-DOS-035\])
//!
//! The upper layer is always [`InMemoryFs`] — enforced by the Rust type system
//! (the `upper` field is `InMemoryFs`, not `Arc<dyn FileSystem>`). This means:
//!
//! - **Writes never reach the host filesystem.** All mutations go to in-memory
//!   storage regardless of what the lower layer is.
//! - **Limit enforcement is defense in depth.** `OverlayFs` checks `FsLimits`
//!   before writes, and the upper `InMemoryFs` mirrors those limits so
//!   pre-populated files cannot bypass quotas.
//! - **Lower-layer usage is advisory.** `compute_usage()` combines upper + lower
//!   usage. When the lower layer is `RealFs`, its `usage()` returns zeros
//!   (walking the host tree is expensive and not useful for limit accounting).
//!   Limits therefore apply only to upper-layer writes — which is correct because
//!   the lower layer is read-only and its content is not controlled by scripts.
//! - **RealFs as lower layer is safe.** Even though `RealFs` returns
//!   `FsLimits::unlimited()`, `OverlayFs` applies its own limits. Scripts cannot
//!   write through to the host filesystem.

// RwLock.read()/write().unwrap() only panics on lock poisoning (prior panic
// while holding lock). This is intentional - corrupted state should not propagate.
#![allow(clippy::unwrap_used)]

use crate::shared_sort::SharedSort as _;
use crate::time_compat::{SandboxClock, SystemTime};
use async_trait::async_trait;
use std::collections::HashSet;
use std::io::{Error as IoError, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use super::limits::{FsLimits, FsUsage};
use super::memory::InMemoryFs;
use super::traits::{DirEntry, FileSystem, FileSystemExt, FileType, Metadata};
use super::vfs_join;
use crate::error::Result;

// Keep the recursive-delete budget finite even with unlimited filesystem limits.
const MAX_RECURSIVE_DELETE_ENTRIES: usize = 20_000;

/// Copy-on-write overlay filesystem.
///
/// `OverlayFs` layers a writable upper filesystem on top of a read-only base
/// (lower) filesystem, similar to Docker's overlay storage driver or Linux
/// overlayfs.
///
/// # Behavior
///
/// - **Reads**: Check upper layer first, fall back to lower layer
/// - **Writes**: Always go to the upper layer (copy-on-write)
/// - **Deletes**: Tracked via whiteouts - deleted files are hidden but the lower layer is unchanged
///
/// # Use Cases
///
/// - **Template systems**: Start from a read-only template, allow modifications
/// - **Immutable infrastructure**: Keep base images unchanged while allowing runtime modifications
/// - **Testing**: Run tests against a base state without modifying it
/// - **Undo support**: Discard the upper layer to "reset" to the base state
///
/// # Example
///
/// ```rust
/// use bashkit::{Bash, FileSystem, InMemoryFs, OverlayFs};
/// use std::path::Path;
/// use std::sync::Arc;
///
/// # #[tokio::main]
/// # async fn main() -> bashkit::Result<()> {
/// // Create a base filesystem with template files
/// let base = Arc::new(InMemoryFs::new());
/// base.mkdir(Path::new("/config"), false).await?;
/// base.write_file(Path::new("/config/app.conf"), b"debug=false").await?;
///
/// // Create overlay - base is read-only, changes go to overlay
/// let overlay = Arc::new(OverlayFs::new(base.clone()));
///
/// // Use with Bash
/// let mut bash = Bash::builder().fs(overlay.clone()).build();
///
/// // Read from base layer
/// let result = bash.exec("cat /config/app.conf").await?;
/// assert_eq!(result.stdout, "debug=false");
///
/// // Modify - changes go to overlay only
/// bash.exec("echo 'debug=true' > /config/app.conf").await?;
///
/// // Overlay shows modified content
/// let result = bash.exec("cat /config/app.conf").await?;
/// assert_eq!(result.stdout, "debug=true\n");
///
/// // Base is unchanged!
/// let original = base.read_file(Path::new("/config/app.conf")).await?;
/// assert_eq!(original, b"debug=false");
/// # Ok(())
/// # }
/// ```
///
/// # Whiteouts (Deletion Handling)
///
/// When you delete a file that exists in the base layer, `OverlayFs` creates
/// a "whiteout" marker that hides the file without modifying the base:
///
/// ```rust
/// use bashkit::{Bash, FileSystem, InMemoryFs, OverlayFs};
/// use std::path::Path;
/// use std::sync::Arc;
///
/// # #[tokio::main]
/// # async fn main() -> bashkit::Result<()> {
/// let base = Arc::new(InMemoryFs::new());
/// base.write_file(Path::new("/tmp/secret.txt"), b"sensitive").await?;
///
/// let overlay = Arc::new(OverlayFs::new(base.clone()));
/// let mut bash = Bash::builder().fs(overlay.clone()).build();
///
/// // File exists initially
/// assert!(overlay.exists(Path::new("/tmp/secret.txt")).await?);
///
/// // Delete it
/// bash.exec("rm /tmp/secret.txt").await?;
///
/// // Gone from overlay's view
/// assert!(!overlay.exists(Path::new("/tmp/secret.txt")).await?);
///
/// // But base is unchanged
/// assert!(base.exists(Path::new("/tmp/secret.txt")).await?);
/// # Ok(())
/// # }
/// ```
///
/// Recursive deletion of a lower-layer directory requires support for
/// [`FileSystem::read_dir_limited`] on the lower layer. The overlay checks its
/// traversal and retained whiteout budgets before removing any upper entries.
///
/// # Directory Listing
///
/// When listing directories, entries from both layers are merged, with the
/// upper layer taking precedence for files that exist in both:
///
/// ```rust
/// use bashkit::{FileSystem, InMemoryFs, OverlayFs};
/// use std::path::Path;
/// use std::sync::Arc;
///
/// # #[tokio::main]
/// # async fn main() -> bashkit::Result<()> {
/// let base = Arc::new(InMemoryFs::new());
/// base.write_file(Path::new("/tmp/base.txt"), b"from base").await?;
///
/// let overlay = OverlayFs::new(base);
/// overlay.write_file(Path::new("/tmp/upper.txt"), b"from upper").await?;
///
/// // Both files visible
/// let entries = overlay.read_dir(Path::new("/tmp")).await?;
/// let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
/// assert!(names.contains(&"base.txt"));
/// assert!(names.contains(&"upper.txt"));
/// # Ok(())
/// # }
/// ```
pub struct OverlayFs {
    /// Lower (read-only base) filesystem.
    /// May be InMemoryFs, RealFs (via PosixFs), or any FileSystem impl.
    /// OverlayFs never writes to this layer.
    lower: Arc<dyn FileSystem>,
    /// Upper (writable) filesystem — typed as InMemoryFs (not dyn FileSystem)
    /// to guarantee writes never escape to the host filesystem.
    /// Mirrors overlay limits for defense-in-depth and to enforce quotas on
    /// pre-populated files.
    upper: InMemoryFs,
    /// Paths that have been deleted (whiteouts)
    whiteouts: RwLock<HashSet<PathBuf>>,
    // TM-DOS-035: Hold across admission, copy-up and accounting, including rename
    // rollback. Readers need no guard. Nested mutations use the locked helpers.
    mutation_lock: tokio::sync::Mutex<()>,
    /// Combined limits for the overlay view
    limits: FsLimits,
    // Tracks lower-layer usage that is hidden by upper overrides or whiteouts.
    // Updated incrementally in async methods so compute_usage (sync) stays accurate.
    lower_hidden: RwLock<FsUsage>,
    // THREAT[TM-DOS-038]: Hidden lower usage is keyed by path so recursive
    // delete cannot deduct a copy-on-write-hidden child a second time.
    lower_hidden_paths: RwLock<HashSet<PathBuf>>,
}

impl OverlayFs {
    /// Make sure `path`'s parent exists in the upper layer, copying the
    /// directory chain up from the lower layer like `write_file` does. The
    /// upper `InMemoryFs` refuses entries whose parent it does not hold.
    async fn ensure_upper_parent(&self, path: &Path, allow_missing: bool) -> Result<()> {
        let Some(parent) = path.parent() else {
            return Ok(());
        };
        if self.upper.exists(parent).await? {
            return Ok(());
        }
        let missing = self.count_missing_upper_dirs(parent, true).await?;
        self.check_dir_limits(missing)?;
        let mut current = PathBuf::from("/");
        for component in parent.components().skip(1) {
            current = vfs_join(&current, component);
            if self.upper.exists(&current).await? {
                continue;
            }
            let metadata = match self.stat(&current).await {
                Ok(metadata) => metadata,
                Err(crate::Error::Io(e)) if allow_missing && e.kind() == ErrorKind::NotFound => {
                    return Ok(());
                }
                Err(e) => return Err(e),
            };
            if !metadata.file_type.is_dir() {
                return Err(IoError::new(ErrorKind::NotADirectory, "not a directory").into());
            }
            self.upper.mkdir(&current, true).await?;
            self.upper.chmod(&current, metadata.mode).await?;
        }
        Ok(())
    }

    /// Create a new overlay filesystem with the given base layer and default limits.
    ///
    /// The `lower` filesystem is treated as read-only - all reads will first
    /// check the upper layer, then fall back to the lower layer. All writes
    /// go to a new [`InMemoryFs`] upper layer.
    ///
    /// # Arguments
    ///
    /// * `lower` - The base (read-only) filesystem
    ///
    /// # Example
    ///
    /// ```rust
    /// use bashkit::{FileSystem, InMemoryFs, OverlayFs};
    /// use std::path::Path;
    /// use std::sync::Arc;
    ///
    /// # #[tokio::main]
    /// # async fn main() -> bashkit::Result<()> {
    /// // Create base with some files
    /// let base = Arc::new(InMemoryFs::new());
    /// base.mkdir(Path::new("/data"), false).await?;
    /// base.write_file(Path::new("/data/readme.txt"), b"Read me!").await?;
    ///
    /// // Create overlay
    /// let overlay = OverlayFs::new(base);
    ///
    /// // Can read from base
    /// let content = overlay.read_file(Path::new("/data/readme.txt")).await?;
    /// assert_eq!(content, b"Read me!");
    ///
    /// // Writes go to upper layer
    /// overlay.write_file(Path::new("/data/new.txt"), b"New file").await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(lower: Arc<dyn FileSystem>) -> Self {
        Self::with_limits(lower, FsLimits::default())
    }

    /// Create a new overlay filesystem with custom limits.
    ///
    /// Limits apply to the combined view (upper layer writes + lower layer content).
    ///
    /// # Example
    ///
    /// ```rust
    /// use bashkit::{FileSystem, InMemoryFs, OverlayFs, FsLimits};
    /// use std::path::Path;
    /// use std::sync::Arc;
    ///
    /// # #[tokio::main]
    /// # async fn main() -> bashkit::Result<()> {
    /// let base = Arc::new(InMemoryFs::new());
    /// let limits = FsLimits::new().max_total_bytes(10_000_000); // 10MB
    ///
    /// let overlay = OverlayFs::with_limits(base, limits);
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_limits(lower: Arc<dyn FileSystem>, limits: FsLimits) -> Self {
        Self::with_upper_layout(lower, limits, false, SandboxClock::default())
    }

    // BashBuilder overlays the shell root, where standard directories and
    // device emulation remain part of the shell contract. Project mounts use
    // the public data-overlay constructor and get no synthetic entries.
    pub(crate) fn with_shell_layout(
        lower: Arc<dyn FileSystem>,
        limits: FsLimits,
        clock: SandboxClock,
    ) -> Self {
        Self::with_upper_layout(lower, limits, true, clock)
    }

    fn with_upper_layout(
        lower: Arc<dyn FileSystem>,
        limits: FsLimits,
        shell: bool,
        clock: SandboxClock,
    ) -> Self {
        // Mirror limits on upper layer so pre-populated files cannot bypass quotas.
        Self {
            lower,
            upper: InMemoryFs::with_layout(limits.clone(), shell, clock),
            whiteouts: RwLock::new(HashSet::new()),
            mutation_lock: tokio::sync::Mutex::new(()),
            limits,
            lower_hidden: RwLock::new(FsUsage::default()),
            lower_hidden_paths: RwLock::new(HashSet::new()),
        }
    }

    /// Access the upper (writable) filesystem layer.
    ///
    /// This provides direct access to the [`InMemoryFs`] that stores all writes.
    /// Useful for pre-populating files during construction.
    ///
    /// # Example
    ///
    /// ```rust
    /// use bashkit::{InMemoryFs, OverlayFs};
    /// use std::sync::Arc;
    ///
    /// let base = Arc::new(InMemoryFs::new());
    /// let overlay = OverlayFs::new(base);
    ///
    /// // Add files directly to upper layer
    /// overlay.upper().add_file("/config/app.conf", "debug=true\n", 0o644);
    /// ```
    pub fn upper(&self) -> &InMemoryFs {
        &self.upper
    }

    /// Compute combined usage (upper + visible lower).
    ///
    /// Deducts lower-layer entries that are hidden by upper overrides or whiteouts
    /// to avoid double-counting. The `lower_hidden` accumulator is maintained
    /// incrementally by write_file, remove, chmod, and related async methods.
    fn compute_usage(&self) -> FsUsage {
        let upper_usage = self.upper.usage();
        let lower_usage = self.lower.usage();
        let hidden = self.lower_hidden.read().unwrap();

        let total_bytes = upper_usage
            .total_bytes
            .saturating_add(lower_usage.total_bytes)
            .saturating_sub(hidden.total_bytes);
        let file_count = upper_usage
            .file_count
            .saturating_add(lower_usage.file_count)
            .saturating_sub(hidden.file_count);
        let dir_count = upper_usage
            .dir_count
            .saturating_add(lower_usage.dir_count)
            .saturating_sub(hidden.dir_count);

        FsUsage::new(total_bytes, file_count, dir_count)
    }

    fn hide_lower_entry(&self, path: &Path, metadata: &Metadata) {
        if metadata.file_type.is_dir() {
            self.hide_lower_dir(path);
        } else {
            self.hide_lower_file(path, metadata.size);
        }
    }

    /// Record a lower-layer file as hidden (overridden or whited out).
    fn hide_lower_file(&self, path: &Path, size: u64) {
        if !self.record_hidden_path(path) {
            return;
        }
        let mut h = self.lower_hidden.write().unwrap();
        h.total_bytes = h.total_bytes.saturating_add(size);
        h.file_count = h.file_count.saturating_add(1);
    }

    /// Record a lower-layer directory as hidden.
    fn hide_lower_dir(&self, path: &Path) {
        if !self.record_hidden_path(path) {
            return;
        }
        let mut h = self.lower_hidden.write().unwrap();
        h.dir_count = h.dir_count.saturating_add(1);
    }

    /// Returns true when this path was not already counted as hidden.
    fn record_hidden_path(&self, path: &Path) -> bool {
        let path = Self::normalize_path(path);
        let mut hidden_paths = self.lower_hidden_paths.write().unwrap();
        hidden_paths.insert(path)
    }

    async fn read_dir_with_limit(
        &self,
        path: &Path,
        limit: Option<usize>,
        charge: super::ReadCharge<'_>,
    ) -> Result<Vec<DirEntry>> {
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        // Check for whiteout
        if self.is_whiteout(&path) {
            return Err(IoError::new(ErrorKind::NotFound, "not found").into());
        }

        // Overlay precedence: upper layer decides path type when present.
        let is_dir_upper = if let Ok(meta) = self.upper.stat(&path).await {
            if !meta.file_type.is_dir() {
                return Err(IoError::new(ErrorKind::NotADirectory, "not a directory").into());
            }
            true
        } else {
            false
        };
        let is_dir_lower = if let Ok(meta) = self.lower.stat(&path).await {
            if !meta.file_type.is_dir() {
                if !is_dir_upper {
                    return Err(IoError::new(ErrorKind::NotADirectory, "not a directory").into());
                }
                false
            } else {
                true
            }
        } else {
            false
        };

        if !is_dir_lower && !is_dir_upper {
            return Err(IoError::new(ErrorKind::NotFound, "not found").into());
        }

        let mut entries: std::collections::HashMap<String, DirEntry> =
            std::collections::HashMap::new();

        // Get entries from lower (if not whited out)
        if is_dir_lower {
            let lower_entries = match limit {
                Some(limit) => self.lower.read_dir_limited(&path, limit).await?,
                None if charge.is_some() => self.lower.read_dir_bounded(&path, charge).await?,
                None => self.lower.read_dir(&path).await.unwrap_or_default(),
            };
            for entry in lower_entries {
                // Skip whited out entries
                let entry_path = vfs_join(&path, &entry.name);
                if !self.is_whiteout(&entry_path) {
                    entries.insert(entry.name.clone(), entry);
                }
            }
        }

        // Overlay with entries from upper (overriding lower)
        if is_dir_upper {
            let upper_entries = match limit {
                Some(limit) => self.upper.read_dir_limited(&path, limit).await?,
                None if charge.is_some() => self.upper.read_dir_bounded(&path, charge).await?,
                None => self.upper.read_dir(&path).await.unwrap_or_default(),
            };
            for entry in upper_entries {
                entries.insert(entry.name.clone(), entry);
            }
        }

        if limit.is_some_and(|limit| entries.len() > limit) {
            return Err(super::traits::fs_errors::directory_entry_limit());
        }
        Ok(entries.into_values().collect())
    }

    /// THREAT[TM-DOS-038]: Stage bounded descendant whiteouts before changing either layer.
    /// Keeping child markers prevents the lower subtree from reappearing on recreation.
    async fn stage_recursive_delete(&self, root: &Path) -> Result<Vec<(PathBuf, Metadata)>> {
        let limit = self
            .limits
            .max_file_count
            .saturating_add(self.limits.max_dir_count)
            .min(MAX_RECURSIVE_DELETE_ENTRIES as u64) as usize;
        let retained = self
            .whiteouts
            .read()
            .unwrap()
            .len()
            .max(self.lower_hidden_paths.read().unwrap().len());
        let available = limit
            .saturating_sub(retained)
            .checked_sub(1) // Reserve the root marker.
            .ok_or_else(Self::recursive_delete_limit)?;
        let path_limits = FsLimits::default();
        path_limits
            .validate_path(root)
            .map_err(|_| Self::recursive_delete_limit())?;

        let mut remaining = limit - 1;
        let mut dirs = vec![root.to_path_buf()];
        let mut staged = Vec::new();
        while let Some(dir) = dirs.pop() {
            tokio::task::yield_now().await;
            let entries = self.lower.read_dir_limited(&dir, remaining).await?;
            remaining = remaining
                .checked_sub(entries.len())
                .ok_or_else(Self::recursive_delete_limit)?;
            for entry in entries {
                if entry.name.len() > path_limits.max_filename_length {
                    return Err(Self::recursive_delete_limit());
                }
                let child = vfs_join(&dir, &entry.name);
                if Self::normalize_path(&child) != child || child.parent() != Some(dir.as_path()) {
                    return Err(
                        IoError::new(ErrorKind::InvalidData, "invalid directory entry").into(),
                    );
                }
                for limits in [&self.limits, &path_limits] {
                    limits
                        .validate_path(&child)
                        .map_err(|_| Self::recursive_delete_limit())?;
                }
                if self.is_whiteout(&child) {
                    continue;
                }
                if staged.len() == available {
                    return Err(Self::recursive_delete_limit());
                }
                if entry.metadata.file_type.is_dir() {
                    dirs.push(child.clone());
                }
                staged.push((child, entry.metadata));
            }
        }
        Ok(staged)
    }

    fn recursive_delete_limit() -> crate::error::Error {
        IoError::new(
            ErrorKind::StorageFull,
            "overlay recursive delete limit exceeded",
        )
        .into()
    }

    /// Check limits before writing.
    fn check_write_limits(&self, content_size: usize) -> Result<()> {
        self.check_write_limits_u64(content_size as u64)
    }

    /// Check limits for stat-sized lower-layer files before reading content.
    fn check_write_limits_u64(&self, content_size: u64) -> Result<()> {
        // Check file size limit
        if content_size > self.limits.max_file_size {
            return Err(IoError::other(format!(
                "file too large: {} bytes exceeds {} byte limit",
                content_size, self.limits.max_file_size
            ))
            .into());
        }

        // THREAT[TM-DOS-035]: Check total size against combined usage, not just upper.
        // Using upper-only would allow exceeding limits when lower has existing data.
        let usage = self.compute_usage();
        let new_total = usage.total_bytes + content_size;
        if new_total > self.limits.max_total_bytes {
            return Err(IoError::other(format!(
                "filesystem full: {} bytes would exceed {} byte limit",
                new_total, self.limits.max_total_bytes
            ))
            .into());
        }

        // Check file count limit
        if usage.file_count >= self.limits.max_file_count {
            return Err(IoError::other(format!(
                "too many files: {} files at {} file limit",
                usage.file_count, self.limits.max_file_count
            ))
            .into());
        }

        Ok(())
    }

    /// Check limits before creating directories.
    ///
    /// THREAT[TM-DOS-037]: Prevents unbounded directory creation via chmod CoW
    /// and other paths that create directories in the upper layer.
    fn check_dir_limits(&self, dirs_to_create: u64) -> Result<()> {
        let usage = self.compute_usage();
        let new_total = usage.dir_count.saturating_add(dirs_to_create);
        if new_total > self.limits.max_dir_count {
            return Err(IoError::other(format!(
                "too many directories: {} + {} would exceed {} directory limit",
                usage.dir_count, dirs_to_create, self.limits.max_dir_count
            ))
            .into());
        }
        Ok(())
    }

    /// Count directories that would be created in upper for mkdir/chmod CoW.
    async fn count_missing_upper_dirs(&self, path: &Path, recursive: bool) -> Result<u64> {
        if !recursive {
            return Ok((!self.upper.exists(path).await.unwrap_or(false)) as u64);
        }

        let mut current = PathBuf::from("/");
        let mut missing = 0u64;
        for component in path.components().skip(1) {
            // vfs_join, not `push`: keep `/` separators on Windows (#2933).
            current = vfs_join(&current, component);
            if !self.upper.exists(&current).await.unwrap_or(false) {
                missing = missing.saturating_add(1);
            }
        }
        Ok(missing)
    }

    /// Normalize a path for consistent lookups
    fn normalize_path(path: &Path) -> PathBuf {
        super::normalize_path(path)
    }

    /// Check if a path has been deleted (whiteout)
    fn is_whiteout(&self, path: &Path) -> bool {
        let path = Self::normalize_path(path);
        let whiteouts = self.whiteouts.read().unwrap();
        // THREAT[TM-DOS-038]: Check path itself and all ancestors.
        // Recursive delete whiteouts the directory; children inherit invisibility.
        let mut check = path.as_path();
        loop {
            if whiteouts.contains(check) {
                return true;
            }
            match check.parent() {
                Some(p) if p != check => check = p,
                _ => break,
            }
        }
        false
    }

    /// Mark a path as deleted (add whiteout)
    fn add_whiteout(&self, path: &Path) {
        let path = Self::normalize_path(path);
        let mut whiteouts = self.whiteouts.write().unwrap();
        whiteouts.insert(path);
    }

    /// Remove a whiteout (for when re-creating a deleted file)
    fn remove_whiteout(&self, path: &Path) {
        let path = Self::normalize_path(path);
        let mut whiteouts = self.whiteouts.write().unwrap();
        whiteouts.remove(&path);
    }
}

#[async_trait]
impl FileSystem for OverlayFs {
    async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        self.read_file_bounded(path, None).await
    }

    async fn read_file_bounded(
        &self,
        path: &Path,
        charge: super::ReadCharge<'_>,
    ) -> Result<Vec<u8>> {
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        // Check for whiteout (deleted file)
        if self.is_whiteout(&path) {
            return Err(IoError::new(ErrorKind::NotFound, "file not found").into());
        }

        // Try upper first
        if self.upper.exists(&path).await.unwrap_or(false) {
            return self.upper.read_file_bounded(&path, charge).await;
        }

        // Fall back to lower
        self.lower.read_file_bounded(&path, charge).await
    }

    async fn open_reader(&self, path: &Path) -> Result<Option<Box<dyn super::FileReader>>> {
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);
        // The upper layer is in memory and decides first.
        if self.is_whiteout(&path) || self.upper.exists(&path).await.unwrap_or(false) {
            return Ok(None);
        }
        self.lower.open_reader(&path).await
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        self.write_file_locked(path, content).await
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        self.append_file_locked(path, content).await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        self.mkdir_locked(path, recursive).await
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        self.remove_locked(path, recursive).await
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        // Check for whiteout
        if self.is_whiteout(&path) {
            return Err(IoError::new(ErrorKind::NotFound, "not found").into());
        }

        // Try upper first
        if self.upper.exists(&path).await.unwrap_or(false) {
            return self.upper.stat(&path).await;
        }

        // Fall back to lower
        self.lower.stat(&path).await
    }

    async fn lstat(&self, path: &Path) -> Result<Metadata> {
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        // Check for whiteout
        if self.is_whiteout(&path) {
            return Err(IoError::new(ErrorKind::NotFound, "not found").into());
        }

        // Try upper first (using lstat so dangling symlinks in upper shadow lower)
        if let Ok(meta) = self.upper.lstat(&path).await {
            return Ok(meta);
        }

        // Fall back to lower
        self.lower.lstat(&path).await
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.read_dir_with_limit(path, None, None).await
    }

    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        self.read_dir_with_limit(path, Some(max_entries), None)
            .await
    }

    async fn read_dir_bounded(
        &self,
        path: &Path,
        charge: super::ReadCharge<'_>,
    ) -> Result<Vec<DirEntry>> {
        self.read_dir_with_limit(path, None, charge).await
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        // Check for whiteout
        if self.is_whiteout(&path) {
            return Ok(false);
        }

        // Check upper first
        if self.upper.exists(&path).await.unwrap_or(false) {
            return Ok(true);
        }

        // Check lower
        self.lower.exists(&path).await
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        super::reject_empty_path(from)?;
        super::reject_empty_path(to)?;
        // THREAT[TM-DOS-039]: Validate both paths before use
        self.limits
            .validate_path(from)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        self.limits
            .validate_path(to)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let from = Self::normalize_path(from);
        let to = Self::normalize_path(to);

        let meta = self.stat(&from).await?;
        if meta.file_type == FileType::Directory {
            if to.starts_with(&from) {
                return Err(IoError::new(
                    ErrorKind::InvalidInput,
                    "cannot move a directory into itself",
                )
                .into());
            }
            if let Some(parent) = to.parent() {
                let parent_meta = self
                    .stat(parent)
                    .await
                    .map_err(|_| IoError::new(ErrorKind::NotFound, "parent directory not found"))?;
                if !parent_meta.file_type.is_dir() {
                    return Err(
                        IoError::new(ErrorKind::NotFound, "parent directory not found").into(),
                    );
                }
            }
            if let Ok(destination) = self.stat(&to).await
                && (!destination.file_type.is_dir() || !self.read_dir(&to).await?.is_empty())
            {
                return Err(
                    IoError::new(ErrorKind::DirectoryNotEmpty, "directory not empty").into(),
                );
            }

            enum CapturedEntry {
                Directory(PathBuf, u32),
                File(PathBuf, Vec<u8>, u32),
                Symlink(PathBuf, PathBuf, u32),
                Fifo(PathBuf, Vec<u8>, u32),
            }

            // THREAT[TM-FS-014]: Read the complete source before mutation,
            // then retain snapshots of every overlay state component so an
            // unexpected apply failure can restore the exact prior view.
            let mut captured = Vec::new();
            let mut pending = vec![(from.clone(), PathBuf::new())];
            while let Some((path, relative)) = pending.pop() {
                let metadata = self.stat(&path).await?;
                match metadata.file_type {
                    FileType::Directory => {
                        captured.push(CapturedEntry::Directory(relative.clone(), metadata.mode));
                        for entry in self.read_dir(&path).await? {
                            pending.push((
                                vfs_join(&path, &entry.name),
                                vfs_join(&relative, &entry.name),
                            ));
                        }
                    }
                    FileType::File => captured.push(CapturedEntry::File(
                        relative,
                        self.read_file(&path).await?,
                        metadata.mode,
                    )),
                    FileType::Symlink => captured.push(CapturedEntry::Symlink(
                        relative,
                        self.read_link(&path).await?,
                        metadata.mode,
                    )),
                    FileType::Fifo => captured.push(CapturedEntry::Fifo(
                        relative,
                        self.read_file(&path).await?,
                        metadata.mode,
                    )),
                }
            }
            captured.shared_sort_by_key(|entry| match entry {
                CapturedEntry::Directory(path, _)
                | CapturedEntry::File(path, _, _)
                | CapturedEntry::Symlink(path, _, _)
                | CapturedEntry::Fifo(path, _, _) => path.components().count(),
            });

            let upper_before = self.upper.snapshot();
            let whiteouts_before = self.whiteouts.read().unwrap().clone();
            let hidden_before = self.lower_hidden.read().unwrap().clone();
            let hidden_paths_before = self.lower_hidden_paths.read().unwrap().clone();
            let destination_exists = self.exists(&to).await?;
            let result: Result<()> = async {
                self.remove_locked(&from, true).await?;
                if destination_exists {
                    self.remove_locked(&to, true).await?;
                }
                for entry in captured {
                    match entry {
                        CapturedEntry::Directory(path, mode) => {
                            let path = vfs_join(&to, path);
                            self.mkdir_locked(&path, true).await?;
                            self.chmod_locked(&path, mode).await?;
                        }
                        CapturedEntry::File(path, content, mode) => {
                            let path = vfs_join(&to, path);
                            self.write_file_locked(&path, &content).await?;
                            self.chmod_locked(&path, mode).await?;
                        }
                        CapturedEntry::Symlink(path, target, mode) => {
                            let path = vfs_join(&to, path);
                            self.symlink_locked(&target, &path).await?;
                            self.chmod_locked(&path, mode).await?;
                        }
                        CapturedEntry::Fifo(path, content, mode) => {
                            let path = vfs_join(&to, path);
                            self.mkfifo(&path, mode).await?;
                            self.append_file_locked(&path, &content).await?;
                        }
                    }
                }
                Ok(())
            }
            .await;
            if let Err(error) = result {
                self.upper.restore(&upper_before)?;
                *self.whiteouts.write().unwrap() = whiteouts_before;
                *self.lower_hidden.write().unwrap() = hidden_before;
                *self.lower_hidden_paths.write().unwrap() = hidden_paths_before;
                return Err(error);
            }
            return Ok(());
        }

        // THREAT[TM-ESC-002]: Check if source is a symlink first.
        // Symlinks must be moved as symlinks, not dereferenced via read_file
        // (which would fail since InMemoryFs intentionally doesn't follow them).
        if meta.file_type == FileType::Symlink {
            let target = self.read_link(&from).await?;
            self.check_write_limits(0)?;
            self.remove_whiteout(&to);
            self.ensure_upper_parent(&to, false).await?;
            self.upper.symlink(&target, &to).await?;
            self.remove_locked(&from, false).await?;
            return Ok(());
        }

        // Regular file: read content and write to new location. A rename
        // keeps the inode's mode (`sed -i` relies on it for scripts).
        let content = self.read_file(&from).await?;
        self.write_file_locked(&to, &content).await?;
        self.chmod_locked(&to, meta.mode).await?;
        self.remove_locked(&from, false).await?;

        Ok(())
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        // THREAT[TM-DOS-039]: Validate both paths before use
        self.limits
            .validate_path(from)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        self.limits
            .validate_path(to)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let from = Self::normalize_path(from);
        let to = Self::normalize_path(to);

        // THREAT[TM-ESC-002]: Copy symlinks as symlinks, not via read_file.
        let meta = self.stat(&from).await?;
        if meta.file_type == FileType::Symlink {
            let target = self.read_link(&from).await?;
            self.check_write_limits(0)?;
            self.remove_whiteout(&to);
            self.ensure_upper_parent(&to, false).await?;
            return self.upper.symlink(&target, &to).await;
        }

        // Regular file
        let content = self.read_file(&from).await?;
        let is_new = self.stat(&to).await.is_err();
        self.write_file_locked(&to, &content).await?;
        if is_new {
            self.upper.chmod(&to, meta.mode & 0o777).await?;
        }
        Ok(())
    }

    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        self.symlink_locked(target, link).await
    }

    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        // Check for whiteout
        if self.is_whiteout(&path) {
            return Err(IoError::new(ErrorKind::NotFound, "not found").into());
        }

        // Try upper first
        if self.upper.exists(&path).await.unwrap_or(false) {
            return self.upper.read_link(&path).await;
        }

        // Fall back to lower
        self.lower.read_link(&path).await
    }

    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        self.chmod_locked(path, mode).await
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        self.set_modified_time_locked(path, time).await
    }
}

impl OverlayFs {
    async fn write_file_locked(&self, path: &Path, content: &[u8]) -> Result<()> {
        // THREAT[TM-DOS-012, TM-DOS-013, TM-DOS-015]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;

        let path = Self::normalize_path(path);

        // Check limits before writing
        self.check_write_limits(content.len())?;

        // Track whether lower file becomes newly hidden by this write.
        // If the path is not already in upper AND not already whited out,
        // then writing to upper will newly shadow the lower entry.
        let already_in_upper = self.upper.exists(&path).await.unwrap_or(false);
        let already_whited = self.is_whiteout(&path);
        let lower_exists = self.lower.exists(&path).await.unwrap_or(false);

        // Remove any whiteout for this path (upper override takes over hiding)
        self.remove_whiteout(&path);

        // Ensure parent directory exists in upper
        if let Some(parent) = path.parent()
            && !self.upper.exists(parent).await.unwrap_or(false)
        {
            // Copy parent directory structure from lower if it exists
            if self.lower.exists(parent).await.unwrap_or(false) {
                self.upper.mkdir(parent, true).await?;
            } else {
                return Err(IoError::new(ErrorKind::NotFound, "parent directory not found").into());
            }
        }

        // Write to upper
        self.upper.write_file(&path, content).await?;
        // The copy of a lower file keeps its mode, as an overwritten file does.
        if lower_exists
            && !already_in_upper
            && !already_whited
            && let Ok(meta) = self.lower.stat(&path).await
        {
            self.upper.chmod(&path, meta.mode & 0o777).await?;
        }

        // If this write newly hides a lower file (not previously hidden by
        // upper override or whiteout), record the hidden lower contribution.
        if lower_exists
            && !already_in_upper
            && !already_whited
            && let Ok(meta) = self.lower.stat(&path).await
        {
            match meta.file_type {
                FileType::File => self.hide_lower_file(&path, meta.size),
                FileType::Directory => self.hide_lower_dir(&path),
                _ => {}
            }
        }

        Ok(())
    }

    async fn append_file_locked(&self, path: &Path, content: &[u8]) -> Result<()> {
        // THREAT[TM-DOS-012, TM-DOS-013, TM-DOS-015]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;

        let path = Self::normalize_path(path);

        // Check for whiteout
        if self.is_whiteout(&path) {
            return Err(IoError::new(ErrorKind::NotFound, "file not found").into());
        }

        // If file exists in upper, append there
        if self.upper.exists(&path).await.unwrap_or(false) {
            // Check limits for appended content
            self.check_write_limits(content.len())?;
            return self.upper.append_file(&path, content).await;
        }

        // If file exists in lower, copy-on-write
        if self.lower.exists(&path).await.unwrap_or(false) {
            let lower_meta = self.lower.stat(&path).await?;

            // Check limits from metadata before reading lower content.
            self.check_write_limits_u64(lower_meta.size.saturating_add(content.len() as u64))?;
            let existing = self.lower.read_file(&path).await?;

            // Keep enforcing against actual bytes in case a custom lower reports stale metadata.
            self.check_write_limits(existing.len() + content.len())?;

            // Ensure parent exists in upper
            if let Some(parent) = path.parent()
                && !self.upper.exists(parent).await.unwrap_or(false)
            {
                self.upper.mkdir(parent, true).await?;
            }

            // Copy existing content and append new content
            let mut combined = existing;
            combined.extend_from_slice(content);
            self.upper.write_file(&path, &combined).await?;
            self.upper.chmod(&path, lower_meta.mode & 0o777).await?;

            // Lower file is now hidden by the upper copy
            self.hide_lower_file(&path, lower_meta.size);
            return Ok(());
        }

        // Create new file in upper
        self.check_write_limits(content.len())?;
        self.upper.write_file(&path, content).await
    }

    async fn mkdir_locked(&self, path: &Path, recursive: bool) -> Result<()> {
        // THREAT[TM-DOS-012, TM-DOS-013, TM-DOS-015]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;

        let path = Self::normalize_path(path);

        // THREAT[TM-DOS-037]: Check directory count limits before creating
        let dirs_to_create = self.count_missing_upper_dirs(&path, true).await?;
        self.check_dir_limits(dirs_to_create)?;

        // A lower-only parent is a real existing directory, even when mkdir
        // is nonrecursive. Charge its copy-up before changing the namespace.
        self.ensure_upper_parent(&path, recursive).await?;
        self.upper.mkdir(&path, recursive).await?;
        self.remove_whiteout(&path);
        Ok(())
    }

    async fn remove_locked(&self, path: &Path, recursive: bool) -> Result<()> {
        super::reject_empty_path(path)?;
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        let in_upper = self.upper.exists(&path).await.unwrap_or(false);
        let in_lower = !self.is_whiteout(&path) && self.lower.exists(&path).await.unwrap_or(false);

        if !in_upper && !in_lower {
            return Err(IoError::new(ErrorKind::NotFound, "not found").into());
        }

        let lower_metadata = if in_lower {
            Some(self.lower.stat(&path).await?)
        } else {
            None
        };
        let staged = if recursive
            && lower_metadata
                .as_ref()
                .is_some_and(|meta| meta.file_type.is_dir())
        {
            self.stage_recursive_delete(&path).await?
        } else {
            Vec::new()
        };

        if in_upper {
            self.upper.remove(&path, recursive).await?;
        }

        if let Some(meta) = lower_metadata {
            if !in_upper {
                self.hide_lower_entry(&path, &meta);
            }
            for (child, metadata) in staged {
                self.hide_lower_entry(&child, &metadata);
                self.add_whiteout(&child);
            }
            self.add_whiteout(&path);
        }

        Ok(())
    }

    async fn symlink_locked(&self, target: &Path, link: &Path) -> Result<()> {
        // THREAT[TM-DOS-045]: Validate path and enforce limits like other write methods
        self.limits
            .validate_path(link)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;

        let link = Self::normalize_path(link);

        // Check write limits (symlinks count toward file count)
        self.check_write_limits(0)?;

        // Remove any whiteout
        self.remove_whiteout(&link);

        // Create symlink in upper
        self.ensure_upper_parent(&link, false).await?;
        self.upper.symlink(target, &link).await
    }

    async fn chmod_locked(&self, path: &Path, mode: u32) -> Result<()> {
        // THREAT[TM-DOS-039]: Validate path before use
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        // Check for whiteout
        if self.is_whiteout(&path) {
            return Err(IoError::new(ErrorKind::NotFound, "not found").into());
        }

        // If exists in upper, chmod there
        if self.upper.exists(&path).await.unwrap_or(false) {
            return self.upper.chmod(&path, mode).await;
        }

        // If exists in lower, copy-on-write metadata
        if self.lower.exists(&path).await.unwrap_or(false) {
            let stat = self.lower.stat(&path).await?;

            // Create in upper with same content (for files)
            if stat.file_type == FileType::File {
                // Metadata-only CoW must reject over-limit lower files before reading them.
                self.check_write_limits_u64(stat.size)?;
                let content = self.lower.read_file(&path).await?;
                self.check_write_limits(content.len())?;

                // Ensure parent dir exists in upper before write
                if let Some(parent) = path.parent()
                    && !self.upper.exists(parent).await.unwrap_or(false)
                {
                    self.upper.mkdir(parent, true).await?;
                }

                self.upper.write_file(&path, &content).await?;
                self.hide_lower_file(&path, stat.size);
            } else if stat.file_type == FileType::Directory {
                // THREAT[TM-DOS-037]: Check directory limits before CoW mkdir
                let dirs_to_create = self.count_missing_upper_dirs(&path, true).await?;
                self.check_dir_limits(dirs_to_create)?;
                self.upper.mkdir(&path, true).await?;
                self.hide_lower_dir(&path);
            }

            return self.upper.chmod(&path, mode).await;
        }

        Err(IoError::new(ErrorKind::NotFound, "not found").into())
    }

    async fn set_modified_time_locked(&self, path: &Path, time: SystemTime) -> Result<()> {
        self.limits
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        let path = Self::normalize_path(path);

        if self.is_whiteout(&path) {
            return Err(IoError::new(ErrorKind::NotFound, "not found").into());
        }

        if self.upper.exists(&path).await.unwrap_or(false) {
            return self.upper.set_modified_time(&path, time).await;
        }

        if self.lower.exists(&path).await.unwrap_or(false) {
            let stat = self.lower.stat(&path).await?;

            match stat.file_type {
                FileType::File | FileType::Fifo => {
                    // `touch` is metadata-only; reject over-limit lower files before reading.
                    self.check_write_limits_u64(stat.size)?;
                    let content = self.lower.read_file(&path).await?;
                    self.check_write_limits(content.len())?;
                    if let Some(parent) = path.parent()
                        && !self.upper.exists(parent).await.unwrap_or(false)
                    {
                        self.upper.mkdir(parent, true).await?;
                    }
                    self.upper.write_file(&path, &content).await?;
                    self.hide_lower_file(&path, stat.size);
                }
                FileType::Directory => {
                    let dirs_to_create = self.count_missing_upper_dirs(&path, true).await?;
                    self.check_dir_limits(dirs_to_create)?;
                    self.upper.mkdir(&path, true).await?;
                    self.hide_lower_dir(&path);
                }
                FileType::Symlink => {
                    let target = self.lower.read_link(&path).await?;
                    self.check_write_limits(0)?;
                    if let Some(parent) = path.parent()
                        && !self.upper.exists(parent).await.unwrap_or(false)
                    {
                        self.upper.mkdir(parent, true).await?;
                    }
                    self.upper.symlink(&target, &path).await?;
                    // Symlinks contribute their target byte length toward usage
                    // (TM-DOS-013), so deduct the real size, not 0, to keep
                    // compute_usage accurate now that hides are de-duplicated.
                    self.hide_lower_file(&path, stat.size);
                }
            }

            return self.upper.set_modified_time(&path, time).await;
        }

        Err(IoError::new(ErrorKind::NotFound, "not found").into())
    }
}

#[async_trait]
impl FileSystemExt for OverlayFs {
    fn backend_kind(&self) -> &'static str {
        "overlay"
    }

    fn usage(&self) -> FsUsage {
        self.compute_usage()
    }

    fn limits(&self) -> FsLimits {
        self.limits.clone()
    }

    fn vfs_snapshot(&self) -> Option<super::VfsSnapshot> {
        Some(self.upper.snapshot())
    }

    fn vfs_restore(&self, snapshot: &super::VfsSnapshot) -> crate::Result<()> {
        self.upper.restore(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ReadTrackingFs {
        inner: Arc<InMemoryFs>,
        read_called: AtomicBool,
    }

    impl ReadTrackingFs {
        fn new(inner: Arc<InMemoryFs>) -> Self {
            Self {
                inner,
                read_called: AtomicBool::new(false),
            }
        }

        fn read_called(&self) -> bool {
            self.read_called.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl FileSystemExt for ReadTrackingFs {
        fn usage(&self) -> FsUsage {
            self.inner.usage()
        }

        fn limits(&self) -> FsLimits {
            self.inner.limits()
        }
    }

    #[async_trait]
    impl FileSystem for ReadTrackingFs {
        async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
            self.read_called.store(true, Ordering::SeqCst);
            self.inner.read_file(path).await
        }

        async fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
            self.inner.write_file(path, content).await
        }

        async fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
            self.inner.append_file(path, content).await
        }

        async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
            self.inner.mkdir(path, recursive).await
        }

        async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
            self.inner.remove(path, recursive).await
        }

        async fn stat(&self, path: &Path) -> Result<Metadata> {
            self.inner.stat(path).await
        }

        async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
            self.inner.read_dir(path).await
        }

        async fn exists(&self, path: &Path) -> Result<bool> {
            // Model a lower layer whose lookup suspends between admission and commit.
            tokio::task::yield_now().await;
            self.inner.exists(path).await
        }

        async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
            self.inner.rename(from, to).await
        }

        async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
            self.inner.copy(from, to).await
        }

        async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
            self.inner.symlink(target, link).await
        }

        async fn read_link(&self, path: &Path) -> Result<PathBuf> {
            self.inner.read_link(path).await
        }

        async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
            self.inner.chmod(path, mode).await
        }

        async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
            self.inner.set_modified_time(path, time).await
        }
    }

    #[tokio::test]
    async fn concurrent_writes_share_combined_quota() {
        for (size, remaining) in [(15, 20), (15, 15), (60, 60)] {
            let lower = Arc::new(InMemoryFs::new());
            lower
                .write_file(Path::new("/base"), &[0; 80])
                .await
                .unwrap();
            let overlay = OverlayFs::with_limits(
                Arc::new(ReadTrackingFs::new(lower)),
                FsLimits::new().max_total_bytes(80 + remaining),
            );
            overlay.mkdir(Path::new("/nested"), false).await.unwrap();
            let data = vec![1; size];
            let (a, b) = tokio::join!(
                overlay.write_file(Path::new("/nested/a"), &data),
                overlay.write_file(Path::new("/nested/b"), &data),
            );
            assert_ne!(a.is_ok(), b.is_ok());
            assert_eq!(overlay.usage().total_bytes, 80 + size as u64);
        }
    }

    #[tokio::test]
    async fn test_read_from_lower() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/test.txt"), b"hello")
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        let content = overlay.read_file(Path::new("/tmp/test.txt")).await.unwrap();
        assert_eq!(content, b"hello");
    }

    #[tokio::test]
    async fn test_write_to_upper() {
        let lower = Arc::new(InMemoryFs::new());
        let overlay = OverlayFs::new(lower.clone());

        overlay
            .write_file(Path::new("/tmp/new.txt"), b"new file")
            .await
            .unwrap();

        // Should be readable from overlay
        let content = overlay.read_file(Path::new("/tmp/new.txt")).await.unwrap();
        assert_eq!(content, b"new file");

        // Should NOT be in lower
        assert!(!lower.exists(Path::new("/tmp/new.txt")).await.unwrap());
    }

    /// Writing to a file keeps its mode, also when that copies it up (#3251).
    #[tokio::test]
    async fn writing_keeps_the_mode() {
        let lower = Arc::new(InMemoryFs::new());
        let below = Path::new("/tmp/below");
        lower.write_file(below, b"a").await.unwrap();
        lower.chmod(below, 0o750).await.unwrap();
        let fs = OverlayFs::new(lower.clone());
        let above = Path::new("/tmp/above");
        fs.write_file(above, b"a").await.unwrap();
        fs.chmod(above, 0o750).await.unwrap();
        for path in [below, above] {
            fs.append_file(path, b"b").await.unwrap();
            assert_eq!(fs.stat(path).await.unwrap().mode, 0o750);
            fs.write_file(path, b"c").await.unwrap();
            assert_eq!(fs.stat(path).await.unwrap().mode, 0o750);
        }
        let copy = Path::new("/tmp/copy");
        fs.copy(below, copy).await.unwrap();
        assert_eq!(fs.stat(copy).await.unwrap().mode, 0o750);
        assert_eq!(lower.read_file(below).await.unwrap(), b"a");
        // A new file of the same name starts over.
        fs.remove(below, false).await.unwrap();
        fs.write_file(below, b"d").await.unwrap();
        assert_eq!(fs.stat(below).await.unwrap().mode, 0o644);
    }

    /// `sed -i` replaces a file by renaming a chmod-ed temp over it; a plain
    /// file rename must keep the source mode or an executable script loses
    /// its exec bit (found by the eval repo_workflow reference solutions).
    #[tokio::test]
    async fn test_rename_file_preserves_mode() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/lower.sh"), b"#!/bin/bash\n")
            .await
            .unwrap();
        lower
            .chmod(Path::new("/tmp/lower.sh"), 0o755)
            .await
            .unwrap();
        let overlay = OverlayFs::new(lower);
        overlay
            .write_file(Path::new("/tmp/upper.sh"), b"#!/bin/bash\n")
            .await
            .unwrap();
        overlay
            .chmod(Path::new("/tmp/upper.sh"), 0o750)
            .await
            .unwrap();

        for (from, to, mode) in [
            ("/tmp/lower.sh", "/tmp/a.sh", 0o755),
            ("/tmp/upper.sh", "/tmp/b.sh", 0o750),
        ] {
            overlay
                .rename(Path::new(from), Path::new(to))
                .await
                .unwrap();
            let meta = overlay.stat(Path::new(to)).await.unwrap();
            assert_eq!(meta.mode & 0o777, mode, "{from} -> {to}");
        }
    }

    #[tokio::test]
    async fn test_copy_on_write() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/test.txt"), b"original")
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower.clone());

        // Modify through overlay
        overlay
            .write_file(Path::new("/tmp/test.txt"), b"modified")
            .await
            .unwrap();

        // Overlay should show modified
        let content = overlay.read_file(Path::new("/tmp/test.txt")).await.unwrap();
        assert_eq!(content, b"modified");

        // Lower should still have original
        let lower_content = lower.read_file(Path::new("/tmp/test.txt")).await.unwrap();
        assert_eq!(lower_content, b"original");
    }

    #[tokio::test]
    async fn test_delete_with_whiteout() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/test.txt"), b"hello")
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower.clone());

        // Delete through overlay
        overlay
            .remove(Path::new("/tmp/test.txt"), false)
            .await
            .unwrap();

        // Should not be visible through overlay
        assert!(!overlay.exists(Path::new("/tmp/test.txt")).await.unwrap());

        // But should still exist in lower
        assert!(lower.exists(Path::new("/tmp/test.txt")).await.unwrap());
    }

    #[tokio::test]
    async fn test_recreate_after_delete() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/test.txt"), b"original")
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);

        // Delete
        overlay
            .remove(Path::new("/tmp/test.txt"), false)
            .await
            .unwrap();
        assert!(!overlay.exists(Path::new("/tmp/test.txt")).await.unwrap());

        // Recreate
        overlay
            .write_file(Path::new("/tmp/test.txt"), b"new content")
            .await
            .unwrap();

        // Should now exist with new content
        assert!(overlay.exists(Path::new("/tmp/test.txt")).await.unwrap());
        let content = overlay.read_file(Path::new("/tmp/test.txt")).await.unwrap();
        assert_eq!(content, b"new content");
    }

    #[tokio::test]
    async fn test_chmod_cow_enforces_write_limits() {
        // Issue #417: chmod copy-on-write must check limits before writing to upper
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/big.txt"), &vec![b'x'; 5000])
            .await
            .unwrap();

        // Limit upper layer to 1000 bytes total - the 5000 byte file shouldn't fit
        let limits = FsLimits::new().max_total_bytes(1000);
        let overlay = OverlayFs::with_limits(lower, limits);

        // chmod triggers CoW from lower -> upper; must be rejected
        let result = overlay.chmod(Path::new("/tmp/big.txt"), 0o755).await;
        assert!(
            result.is_err(),
            "chmod CoW should fail when content exceeds write limits"
        );
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("filesystem full"),
            "expected 'filesystem full' error, got: {err}"
        );

        // File should NOT exist in upper layer
        assert!(
            !overlay
                .upper
                .exists(Path::new("/tmp/big.txt"))
                .await
                .unwrap(),
            "file should not have been copied to upper layer"
        );
    }

    #[tokio::test]
    async fn test_set_modified_time_rejects_large_lower_file_before_reading() {
        let inner = Arc::new(InMemoryFs::new());
        inner
            .write_file(Path::new("/tmp/big.txt"), &[b'x'; 2048])
            .await
            .unwrap();
        let lower = Arc::new(ReadTrackingFs::new(inner));

        let limits = FsLimits::new().max_file_size(1024);
        let overlay = OverlayFs::with_limits(lower.clone(), limits);

        let result = overlay
            .set_modified_time(Path::new("/tmp/big.txt"), SystemTime::now())
            .await;

        assert!(result.is_err(), "over-limit lower file should be rejected");
        assert!(
            result.unwrap_err().to_string().contains("file too large"),
            "expected file size limit error"
        );
        assert!(
            !lower.read_called(),
            "set_modified_time must check stat size before reading lower content"
        );
    }

    #[tokio::test]
    async fn test_usage_no_double_count_override() {
        // Issue #418: overwriting a lower file in upper should not double-count
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/file.txt"), b"lower data") // 10 bytes
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);

        // Snapshot before override
        let usage_before = overlay.usage();

        // Override in upper with smaller content
        overlay
            .write_file(Path::new("/tmp/file.txt"), b"upper!") // 6 bytes
            .await
            .unwrap();

        let usage_after = overlay.usage();
        // File count should not change: same file, just overridden
        assert_eq!(
            usage_after.file_count, usage_before.file_count,
            "overridden file should not increase file_count"
        );
        // Bytes should decrease by (10 - 6) = 4 because lower's 10 bytes are
        // replaced by upper's 6 bytes
        assert_eq!(
            usage_after.total_bytes,
            usage_before.total_bytes - 4,
            "overridden file bytes should reflect upper size, not sum"
        );
    }

    #[tokio::test]
    async fn test_usage_no_double_count_whiteout() {
        // Issue #418: deleting a lower file should deduct it from usage
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/gone.txt"), b"12345") // 5 bytes
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower.clone());
        let usage_before = overlay.usage();

        // Delete through overlay (creates whiteout)
        overlay
            .remove(Path::new("/tmp/gone.txt"), false)
            .await
            .unwrap();

        let usage_after = overlay.usage();
        assert_eq!(
            usage_after.file_count,
            usage_before.file_count - 1,
            "whited-out file should not be counted"
        );
        assert_eq!(
            usage_after.total_bytes,
            usage_before.total_bytes - 5,
            "whited-out file bytes should be deducted"
        );
    }

    #[tokio::test]
    async fn test_usage_unique_files_both_layers() {
        // Files unique to each layer should each count once
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/lower.txt"), b"aaa") // 3 bytes
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        let usage_before = overlay.usage();

        overlay
            .write_file(Path::new("/tmp/upper.txt"), b"bbbbb") // 5 bytes
            .await
            .unwrap();

        let usage_after = overlay.usage();
        // Adding a unique upper file: +1 file, +5 bytes
        assert_eq!(
            usage_after.file_count,
            usage_before.file_count + 1,
            "unique upper file adds one to count"
        );
        assert_eq!(
            usage_after.total_bytes,
            usage_before.total_bytes + 5,
            "unique upper file adds its bytes"
        );
    }

    #[tokio::test]
    async fn test_usage_recreate_after_whiteout() {
        // Delete then recreate: file should count once with new size
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/file.txt"), b"old data 10") // 11 bytes
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        let usage_before = overlay.usage();

        // Delete
        overlay
            .remove(Path::new("/tmp/file.txt"), false)
            .await
            .unwrap();

        // Recreate with different size
        overlay
            .write_file(Path::new("/tmp/file.txt"), b"new") // 3 bytes
            .await
            .unwrap();

        let usage_after = overlay.usage();
        // Net effect: replaced 11-byte file with 3-byte file => -8 bytes, same count
        assert_eq!(
            usage_after.file_count, usage_before.file_count,
            "recreated file counted once"
        );
        assert_eq!(
            usage_after.total_bytes,
            usage_before.total_bytes - 8,
            "recreated file uses new size"
        );
    }

    #[tokio::test]
    async fn test_read_dir_merged() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/lower.txt"), b"lower")
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        overlay
            .write_file(Path::new("/tmp/upper.txt"), b"upper")
            .await
            .unwrap();

        let entries = overlay.read_dir(Path::new("/tmp")).await.unwrap();
        let names: Vec<_> = entries.iter().map(|e| &e.name).collect();

        assert!(names.contains(&&"lower.txt".to_string()));
        assert!(names.contains(&&"upper.txt".to_string()));
    }

    /// Regression: read_dir on a file must return Err, not Ok(vec![])
    #[tokio::test]
    async fn test_read_dir_on_file_returns_error() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/file.txt"), b"data")
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        let result = overlay.read_dir(Path::new("/tmp/file.txt")).await;
        assert!(result.is_err(), "read_dir on a file should return Err");
    }

    /// Regression: upper directory must override lower non-directory in read_dir.
    #[tokio::test]
    async fn test_read_dir_prefers_upper_directory_over_lower_file() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/work"), b"lower-file")
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        overlay.mkdir(Path::new("/work"), false).await.unwrap();
        overlay
            .write_file(Path::new("/work/upper.txt"), b"upper")
            .await
            .unwrap();

        let entries = overlay.read_dir(Path::new("/work")).await.unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(
            names.contains(&"upper.txt"),
            "upper directory should remain readable when lower has file"
        );
    }

    // Issue #418: usage should deduct whited-out files
    #[tokio::test]
    async fn test_usage_deducts_whiteouts() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/deleted.txt"), &[b'X'; 50])
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        let before = overlay.usage();

        overlay
            .remove(Path::new("/tmp/deleted.txt"), false)
            .await
            .unwrap();

        let after = overlay.usage();
        assert_eq!(
            after.total_bytes,
            before.total_bytes - 50,
            "whited-out file bytes should be deducted"
        );
        assert_eq!(
            after.file_count,
            before.file_count - 1,
            "whited-out file should be deducted from count"
        );
    }

    // Issue #418: append CoW should not double-count lower file
    #[tokio::test]
    async fn test_usage_no_double_count_append_cow() {
        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/log.txt"), &[b'A'; 100])
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        let before = overlay.usage();

        overlay
            .append_file(Path::new("/tmp/log.txt"), &[b'B'; 10])
            .await
            .unwrap();

        let after = overlay.usage();
        assert_eq!(
            after.total_bytes,
            before.total_bytes + 10,
            "CoW append should add only new content bytes"
        );
        assert_eq!(after.file_count, before.file_count);
    }

    /// THREAT[TM-DOS-035]: Verify check_write_limits uses combined usage.
    #[tokio::test]
    async fn test_write_limits_include_lower_layer() {
        use super::super::limits::FsLimits;

        let lower = Arc::new(InMemoryFs::new());
        // Write 80 bytes to lower
        lower
            .write_file(Path::new("/tmp/big.txt"), &[b'A'; 80])
            .await
            .unwrap();

        // Create overlay with 100 byte total limit
        let limits = FsLimits::new().max_total_bytes(100);
        let overlay = OverlayFs::with_limits(lower, limits);

        // Writing 30 bytes should fail: 80 (lower) + 30 (new) = 110 > 100
        let result = overlay
            .write_file(Path::new("/tmp/extra.txt"), &[b'B'; 30])
            .await;
        assert!(
            result.is_err(),
            "should reject write that exceeds combined limit"
        );

        // Writing 15 bytes should succeed: 80 + 15 = 95 < 100
        let result = overlay
            .write_file(Path::new("/tmp/small.txt"), &[b'C'; 15])
            .await;
        assert!(result.is_ok(), "should allow write within combined limit");
    }

    /// THREAT[TM-DOS-035]: Verify file count limit includes lower files.
    #[tokio::test]
    async fn test_file_count_limit_includes_lower() {
        use super::super::limits::FsLimits;

        let lower = Arc::new(InMemoryFs::new());
        lower
            .write_file(Path::new("/tmp/existing.txt"), b"data")
            .await
            .unwrap();

        // Get actual combined count (includes default entries from both layers)
        let temp_overlay = OverlayFs::new(lower.clone());
        let base_count = temp_overlay.usage().file_count;

        // Set file count limit to base_count + 1
        let limits = FsLimits::new().max_file_count(base_count + 1);
        let overlay = OverlayFs::with_limits(lower, limits);

        // First new file should succeed (base_count + 1 <= limit)
        overlay
            .write_file(Path::new("/tmp/new1.txt"), b"ok")
            .await
            .unwrap();

        // Second new file should fail (base_count + 2 > limit)
        let result = overlay
            .write_file(Path::new("/tmp/new2.txt"), b"fail")
            .await;
        assert!(
            result.is_err(),
            "should reject when combined file count exceeds limit"
        );
    }

    #[tokio::test]
    async fn recursive_delete_budget_preserves_overlay_on_refusal() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/dir/sub"), true).await.unwrap();
        for name in 'a'..='l' {
            let path = format!("/dir/sub/{name}");
            lower.write_file(Path::new(&path), b"a").await.unwrap();
        }
        let limits = FsLimits::new().max_file_count(4).max_dir_count(8);
        let overlay = Arc::new(OverlayFs::with_limits(lower, limits));
        overlay.upper.mkdir(Path::new("/dir"), false).await.unwrap();
        overlay
            .upper
            .write_file(Path::new("/dir/local"), b"local")
            .await
            .unwrap();
        let before = overlay.usage();

        let mut bash = crate::Bash::builder().fs(overlay.clone()).build();
        let result = bash.exec("rm -rf /dir").await.unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("directory entry limit exceeded"));

        let after = overlay.usage();
        assert_eq!(after.total_bytes, before.total_bytes);
        assert_eq!(after.file_count, before.file_count);
        assert_eq!(after.dir_count, before.dir_count);
        assert_eq!(
            overlay.read_file(Path::new("/dir/local")).await.unwrap(),
            b"local"
        );
        assert_eq!(
            overlay.read_file(Path::new("/dir/sub/a")).await.unwrap(),
            b"a"
        );
        assert!(overlay.whiteouts.read().unwrap().is_empty());
        assert!(overlay.lower_hidden_paths.read().unwrap().is_empty());
    }

    #[tokio::test]
    async fn recursive_deletes_share_the_retained_path_budget() {
        let lower = Arc::new(InMemoryFs::new());
        for dir in ["/left", "/right"] {
            lower.mkdir(Path::new(dir), false).await.unwrap();
            for name in 'a'..='e' {
                let path = format!("{dir}/{name}");
                lower.write_file(Path::new(&path), b"a").await.unwrap();
            }
        }
        let limits = FsLimits::new().max_file_count(3).max_dir_count(8);
        let overlay = OverlayFs::with_limits(lower, limits);

        let (left, right) = tokio::join!(
            overlay.remove(Path::new("/left"), true),
            overlay.remove(Path::new("/right"), true),
        );

        assert!(left.is_ok() ^ right.is_ok());
        assert_eq!(overlay.whiteouts.read().unwrap().len(), 6);
        assert_eq!(overlay.lower_hidden_paths.read().unwrap().len(), 6);
    }

    #[tokio::test]
    async fn recursive_delete_requires_bounded_lower_listings() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/dir"), false).await.unwrap();
        let overlay = OverlayFs::new(Arc::new(ReadTrackingFs::new(lower)));

        let err = overlay.remove(Path::new("/dir"), true).await.unwrap_err();

        assert!(matches!(err, crate::Error::Io(err) if err.kind() == ErrorKind::Unsupported));
        assert!(overlay.exists(Path::new("/dir")).await.unwrap());
    }

    #[tokio::test]
    async fn recursive_delete_works_with_a_text_mount_overlay() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/dir"), false).await.unwrap();
        lower
            .write_file(Path::new("/dir/file"), b"data")
            .await
            .unwrap();
        let mut bash = crate::Bash::builder()
            .fs(Arc::new(OverlayFs::new(lower)))
            .mount_text("/mounted", "text")
            .build();

        let result = bash
            .exec("rm -rf /dir; mkdir /dir; test ! -e /dir/file")
            .await
            .unwrap();

        assert_eq!(result.exit_code, 0);
        assert!(result.stderr.is_empty());
    }

    // Issue #420: recursive delete should whiteout child paths from lower layer
    #[tokio::test]
    async fn test_recursive_delete_whiteouts_children() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/data"), true).await.unwrap();
        lower
            .write_file(Path::new("/data/a.txt"), b"aaa")
            .await
            .unwrap();
        lower
            .write_file(Path::new("/data/b.txt"), b"bbb")
            .await
            .unwrap();
        lower.mkdir(Path::new("/data/sub"), true).await.unwrap();
        lower
            .write_file(Path::new("/data/sub/c.txt"), b"ccc")
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);

        // rm -r /data
        overlay.remove(Path::new("/data"), true).await.unwrap();

        // All children should be invisible
        assert!(
            !overlay.exists(Path::new("/data/a.txt")).await.unwrap(),
            "child file should be hidden after recursive delete"
        );
        assert!(
            !overlay.exists(Path::new("/data/sub/c.txt")).await.unwrap(),
            "nested child should be hidden after recursive delete"
        );
        assert!(
            !overlay.exists(Path::new("/data")).await.unwrap(),
            "directory itself should be hidden"
        );

        // read_file should fail
        assert!(overlay.read_file(Path::new("/data/a.txt")).await.is_err());
    }

    // Issue #420: usage should account for all recursively deleted lower files
    #[tokio::test]
    async fn test_recursive_delete_deducts_all_children() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/stuff"), true).await.unwrap();
        lower
            .write_file(Path::new("/stuff/x.txt"), &[b'X'; 100])
            .await
            .unwrap();
        lower
            .write_file(Path::new("/stuff/y.txt"), &[b'Y'; 200])
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        let before = overlay.usage();

        overlay.remove(Path::new("/stuff"), true).await.unwrap();

        let after = overlay.usage();
        assert_eq!(
            after.total_bytes,
            before.total_bytes - 300,
            "should deduct all child file bytes"
        );
        assert_eq!(
            after.file_count,
            before.file_count - 2,
            "should deduct all child file counts"
        );
    }

    #[tokio::test]
    async fn test_recursive_delete_recreate_keeps_lower_children_hidden() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/dir"), true).await.unwrap();
        lower
            .write_file(Path::new("/dir/a"), &[b'a'; 80])
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);

        overlay.remove(Path::new("/dir"), true).await.unwrap();
        overlay.mkdir(Path::new("/dir"), false).await.unwrap();

        assert!(
            overlay.exists(Path::new("/dir")).await.unwrap(),
            "recreated directory should exist"
        );
        assert!(
            !overlay.exists(Path::new("/dir/a")).await.unwrap(),
            "recursive delete child whiteout must survive parent recreation"
        );
        assert!(
            overlay.read_file(Path::new("/dir/a")).await.is_err(),
            "lower child must not reappear after mkdir removes parent whiteout"
        );
    }

    #[tokio::test]
    async fn test_recursive_delete_skips_cow_hidden_children_for_limits() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/dir"), true).await.unwrap();
        lower
            .write_file(Path::new("/dir/a"), &[b'a'; 10])
            .await
            .unwrap();
        lower
            .write_file(Path::new("/dir/b"), &[b'b'; 20])
            .await
            .unwrap();
        lower
            .write_file(Path::new("/keep"), &[b'k'; 50])
            .await
            .unwrap();

        let probe = OverlayFs::new(lower.clone());
        let base = probe.usage();
        let limits = FsLimits::new()
            .max_total_bytes(base.total_bytes + 1)
            .max_file_count(base.file_count + 10)
            .max_dir_count(base.dir_count + 10);
        let overlay = OverlayFs::with_limits(lower, limits);

        overlay.write_file(Path::new("/dir/a"), b"x").await.unwrap();
        overlay.remove(Path::new("/dir"), true).await.unwrap();

        let result = overlay.write_file(Path::new("/new.txt"), &[b'n'; 40]).await;
        assert!(
            result.is_err(),
            "write should fail: recursive delete must not double-deduct a CoW-hidden child"
        );
    }

    #[tokio::test]
    async fn test_cow_symlink_touch_deducts_hidden_lower_bytes() {
        // THREAT[TM-DOS-013]: A lower symlink contributes its target byte
        // length toward usage. Copying it up via set_modified_time must hide the
        // lower entry with the real size so total_bytes is not double counted.
        let lower = Arc::new(InMemoryFs::new());
        lower
            .symlink(Path::new("/some/target/path"), Path::new("/link"))
            .await
            .unwrap();

        let overlay = OverlayFs::new(lower);
        let before = overlay.usage();

        overlay
            .set_modified_time(Path::new("/link"), SystemTime::now())
            .await
            .unwrap();

        let after = overlay.usage();
        assert_eq!(
            before.total_bytes, after.total_bytes,
            "CoW touch of a lower symlink must not change total byte usage"
        );
    }

    #[tokio::test]
    async fn test_recursive_delete_skips_already_hidden_children() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/dir"), true).await.unwrap();
        lower
            .write_file(Path::new("/dir/a"), &[b'a'; 10])
            .await
            .unwrap();
        lower
            .write_file(Path::new("/dir/b"), &[b'b'; 20])
            .await
            .unwrap();
        lower
            .write_file(Path::new("/keep"), &[b'k'; 50])
            .await
            .unwrap();

        let probe = OverlayFs::new(lower.clone());
        let base = probe.usage();
        let limits = FsLimits::new()
            .max_total_bytes(base.total_bytes - 25)
            .max_file_count(base.file_count + 10)
            .max_dir_count(base.dir_count + 10);
        let overlay = OverlayFs::with_limits(lower, limits);

        // First remove a child, then recursively remove parent.
        // Child must not be deducted twice from lower_hidden.
        overlay.remove(Path::new("/dir/a"), false).await.unwrap();
        overlay.remove(Path::new("/dir"), true).await.unwrap();

        let result = overlay.write_file(Path::new("/new.txt"), &[b'n'; 10]).await;
        assert!(
            result.is_err(),
            "write should fail: recursive delete must not undercount usage"
        );
    }

    // --- Issue #1183: OverlayFs limit enforcement with backend layers ---

    /// THREAT[TM-DOS-035]: Upper layer is InMemoryFs by type — compile-time guarantee
    /// that writes never reach host filesystem. This test validates the runtime
    /// behaviour: even with unlimited lower, overlay limits are the enforcement point.
    #[tokio::test]
    async fn test_upper_is_inmemoryfs_limits_enforced() {
        let lower = Arc::new(InMemoryFs::with_limits(FsLimits::unlimited()));

        // Query baseline to account for default dirs/files in InMemoryFs
        let probe = OverlayFs::new(lower.clone());
        let base = probe.usage();

        let limits = FsLimits::new()
            .max_total_bytes(base.total_bytes + 200)
            .max_file_count(base.file_count + 5)
            .max_dir_count(base.dir_count + 5);
        let overlay = OverlayFs::with_limits(lower, limits);

        // Write within limits
        overlay
            .write_file(Path::new("/tmp/a.txt"), &[b'a'; 100])
            .await
            .unwrap();

        // Exceeds total bytes (100 existing + 500 new > 200 headroom)
        let result = overlay
            .write_file(Path::new("/tmp/b.txt"), &[b'b'; 500])
            .await;
        assert!(result.is_err(), "should reject write exceeding total bytes");
        assert!(
            result.unwrap_err().to_string().contains("filesystem full"),
            "expected filesystem full error"
        );
    }

    /// Issue #1183: Directory count limits enforced at overlay level.
    #[tokio::test]
    async fn test_dir_count_limit_enforced() {
        let lower = Arc::new(InMemoryFs::new());
        let base = OverlayFs::new(lower.clone());
        let base_dirs = base.usage().dir_count;

        // Allow only base + 1 more directory
        let limits = FsLimits::new().max_dir_count(base_dirs + 1);
        let overlay = OverlayFs::with_limits(lower, limits);

        // First mkdir should succeed
        overlay.mkdir(Path::new("/newdir"), false).await.unwrap();

        // Second mkdir should fail
        let result = overlay.mkdir(Path::new("/another"), false).await;
        assert!(
            result.is_err(),
            "should reject mkdir exceeding dir count limit"
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("too many directories"),
            "expected 'too many directories' error"
        );
    }

    /// Issue #1183: Usage stays synchronized through write → delete → re-write cycles.
    #[tokio::test]
    async fn test_usage_sync_write_delete_rewrite() {
        let lower = Arc::new(InMemoryFs::new());
        let limits = FsLimits::new().max_total_bytes(200).max_file_count(10);
        let overlay = OverlayFs::with_limits(lower, limits);

        let initial = overlay.usage();

        // Write 100 bytes
        overlay
            .write_file(Path::new("/tmp/data.txt"), &[b'X'; 100])
            .await
            .unwrap();
        let after_write = overlay.usage();
        assert_eq!(after_write.total_bytes, initial.total_bytes + 100);
        assert_eq!(after_write.file_count, initial.file_count + 1);

        // Delete the file
        overlay
            .remove(Path::new("/tmp/data.txt"), false)
            .await
            .unwrap();
        let after_delete = overlay.usage();
        assert_eq!(
            after_delete.total_bytes, initial.total_bytes,
            "bytes should return to initial after delete"
        );
        assert_eq!(
            after_delete.file_count, initial.file_count,
            "file count should return to initial after delete"
        );

        // Re-write with different size — should fit within limits again
        overlay
            .write_file(Path::new("/tmp/data.txt"), &[b'Y'; 150])
            .await
            .unwrap();
        let after_rewrite = overlay.usage();
        assert_eq!(after_rewrite.total_bytes, initial.total_bytes + 150);
        assert_eq!(after_rewrite.file_count, initial.file_count + 1);
    }

    /// Issue #1183: With lower layer returning zero usage (like RealFs),
    /// overlay limits still enforce correctly on upper-layer writes.
    #[tokio::test]
    async fn test_limits_enforced_with_zero_usage_lower() {
        // InMemoryFs::with_limits(unlimited) returns zero usage for files
        // (only default dirs like /tmp exist), similar to RealFs behaviour.
        let lower = Arc::new(InMemoryFs::with_limits(FsLimits::unlimited()));

        // Query baseline to set limits relative to it
        let probe = OverlayFs::new(lower.clone());
        let base = probe.usage();

        let limits = FsLimits::new()
            .max_total_bytes(base.total_bytes + 100)
            .max_file_count(base.file_count + 10)
            .max_file_size(50);
        let overlay = OverlayFs::with_limits(lower, limits);

        // Single file within limits
        overlay
            .write_file(Path::new("/tmp/ok.txt"), &[b'a'; 40])
            .await
            .unwrap();

        // Exceeds per-file limit (50 bytes)
        let result = overlay
            .write_file(Path::new("/tmp/toobig.txt"), &[b'b'; 60])
            .await;
        assert!(
            result.is_err(),
            "should reject file exceeding max_file_size"
        );
        assert!(
            result.unwrap_err().to_string().contains("file too large"),
            "expected 'file too large' error"
        );

        // Within per-file but would exceed total (40 existing + 49 + base > base + 100)
        // Only if 40+49 = 89 < 100, this should succeed. Let's test the boundary:
        // write 50 more bytes → 40 + 50 = 90 < 100 headroom, should succeed
        overlay
            .write_file(Path::new("/tmp/second.txt"), &[b'c'; 49])
            .await
            .unwrap();

        // Now at 40 + 49 = 89 of 100 headroom. 20 more → 109 > 100 → should fail
        let result = overlay
            .write_file(Path::new("/tmp/overflow.txt"), &[b'd'; 20])
            .await;
        assert!(
            result.is_err(),
            "should reject write that would exceed total bytes limit"
        );
        assert!(
            result.unwrap_err().to_string().contains("filesystem full"),
            "expected 'filesystem full' error"
        );
    }

    /// Issue #1183: Overwriting a file in upper does not leak usage accounting.
    #[tokio::test]
    async fn test_overwrite_upper_usage_stays_correct() {
        let lower = Arc::new(InMemoryFs::new());
        let overlay = OverlayFs::new(lower);

        // Write initial file
        overlay
            .write_file(Path::new("/tmp/file.txt"), &[b'A'; 50])
            .await
            .unwrap();
        let after_first = overlay.usage();

        // Overwrite with larger content
        overlay
            .write_file(Path::new("/tmp/file.txt"), &[b'B'; 80])
            .await
            .unwrap();
        let after_second = overlay.usage();

        // File count unchanged, bytes should reflect new size
        assert_eq!(after_second.file_count, after_first.file_count);
        assert_eq!(
            after_second.total_bytes,
            after_first.total_bytes + 30,
            "overwrite should reflect size difference (80 - 50 = +30)"
        );
    }

    /// Issue #652: path validation must reject malformed paths in every
    /// `FileSystem` entry point, not just `write_file`. Moved here from
    /// `tests/integration/overlay_path_validation_tests.rs` — these
    /// tests construct `OverlayFs` directly and never touch `Bash`, so
    /// they belong with the type they exercise.
    mod path_validation {
        use super::*;

        fn make_overlay() -> OverlayFs {
            let lower = Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
            let limits = FsLimits::default();
            OverlayFs::with_limits(lower, limits)
        }

        fn bidi_path() -> &'static str {
            "/tmp/evil\u{202E}txt"
        }

        fn deep_path() -> String {
            let mut p = String::from("/");
            for i in 0..200 {
                p.push_str(&format!("d{}/", i));
            }
            p.push_str("file.txt");
            p
        }

        #[tokio::test]
        async fn read_file_rejects_bidi_path() {
            let fs = make_overlay();
            let result = fs.read_file(Path::new(bidi_path())).await;
            assert!(result.is_err(), "read_file should reject bidi path");
        }

        #[tokio::test]
        async fn stat_rejects_bidi_path() {
            let fs = make_overlay();
            let result = fs.stat(Path::new(bidi_path())).await;
            assert!(result.is_err(), "stat should reject bidi path");
        }

        #[tokio::test]
        async fn exists_rejects_bidi_path() {
            let fs = make_overlay();
            let result = fs.exists(Path::new(bidi_path())).await;
            assert!(result.is_err(), "exists should reject bidi path");
        }

        #[tokio::test]
        async fn read_dir_rejects_bidi_path() {
            let fs = make_overlay();
            let result = fs.read_dir(Path::new(bidi_path())).await;
            assert!(result.is_err(), "read_dir should reject bidi path");
        }

        #[tokio::test]
        async fn remove_rejects_bidi_path() {
            let fs = make_overlay();
            let result = fs.remove(Path::new(bidi_path()), false).await;
            assert!(result.is_err(), "remove should reject bidi path");
        }

        #[tokio::test]
        async fn rename_rejects_bidi_source() {
            let fs = make_overlay();
            let result = fs
                .rename(Path::new(bidi_path()), Path::new("/tmp/ok.txt"))
                .await;
            assert!(result.is_err(), "rename should reject bidi source path");
        }

        #[tokio::test]
        async fn rename_rejects_bidi_dest() {
            let fs = make_overlay();
            fs.write_file(Path::new("/tmp/src.txt"), b"data")
                .await
                .unwrap();
            let result = fs
                .rename(Path::new("/tmp/src.txt"), Path::new(bidi_path()))
                .await;
            assert!(result.is_err(), "rename should reject bidi dest path");
        }

        #[tokio::test]
        async fn copy_rejects_bidi_source() {
            let fs = make_overlay();
            let result = fs
                .copy(Path::new(bidi_path()), Path::new("/tmp/ok.txt"))
                .await;
            assert!(result.is_err(), "copy should reject bidi source path");
        }

        #[tokio::test]
        async fn read_link_rejects_bidi_path() {
            let fs = make_overlay();
            let result = fs.read_link(Path::new(bidi_path())).await;
            assert!(result.is_err(), "read_link should reject bidi path");
        }

        #[tokio::test]
        async fn chmod_rejects_bidi_path() {
            let fs = make_overlay();
            let result = fs.chmod(Path::new(bidi_path()), 0o644).await;
            assert!(result.is_err(), "chmod should reject bidi path");
        }

        #[tokio::test]
        async fn read_file_rejects_deep_path() {
            let fs = make_overlay();
            let result = fs.read_file(Path::new(&deep_path())).await;
            assert!(result.is_err(), "read_file should reject deep path");
        }

        #[tokio::test]
        async fn stat_rejects_deep_path() {
            let fs = make_overlay();
            let result = fs.stat(Path::new(&deep_path())).await;
            assert!(result.is_err(), "stat should reject deep path");
        }

        #[tokio::test]
        async fn normal_paths_still_work() {
            let fs = make_overlay();
            fs.write_file(Path::new("/tmp/normal.txt"), b"hello")
                .await
                .unwrap();
            let content = fs.read_file(Path::new("/tmp/normal.txt")).await.unwrap();
            assert_eq!(content, b"hello");
            assert!(fs.exists(Path::new("/tmp/normal.txt")).await.unwrap());
            assert!(fs.stat(Path::new("/tmp/normal.txt")).await.is_ok());
        }
    }
}
