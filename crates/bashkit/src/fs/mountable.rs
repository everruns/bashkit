//! Mountable filesystem implementation.
//!
//! [`MountableFs`] allows mounting multiple filesystems at different paths,
//! similar to Unix mount semantics.

// RwLock.read()/write().unwrap() only panics on lock poisoning (prior panic
// while holding lock). This is intentional - corrupted state should not propagate.
#![allow(clippy::unwrap_used)]

use crate::time_compat::SystemTime;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::io::Error as IoError;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use super::limits::{FsLimits, FsUsage};
use super::traits::{DirEntry, FileSystem, FileSystemExt, FileType, Metadata};
use super::vfs_join;
use crate::error::Result;
use std::io::ErrorKind;

/// Returns `true` if `path` is absolute under POSIX semantics (starts with `/`).
///
/// This differs from [`Path::is_absolute`], which on Windows requires a drive
/// prefix (`C:\…`) and rejects POSIX-style absolute paths like `/workspace`.
/// The bashkit VFS is always POSIX-style on every host, so we cannot use the
/// platform-aware predicate.
fn is_posix_absolute(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().starts_with(b"/")
}

/// Filesystem with Unix-style mount points.
///
/// `MountableFs` allows mounting different filesystem implementations at
/// specific paths, similar to how Unix systems mount devices at directories.
/// This enables complex multi-source filesystem setups.
///
/// # Features
///
/// - **Multiple mount points**: Mount different filesystems at different paths
/// - **Nested mounts**: Mount filesystems within other mounts (longest-prefix matching)
/// - **Dynamic mounting**: Add/remove mounts at runtime
/// - **Cross-mount operations**: Copy and rollback-safe move files and symlinks
///
/// # Use Cases
///
/// - **Hybrid storage**: Combine in-memory temp storage with persistent data stores
/// - **Multi-tenant isolation**: Mount separate filesystems for different tenants
/// - **Plugin systems**: Each plugin gets its own mounted filesystem
/// - **Testing**: Mount mock filesystems for specific paths
///
/// # Example: Basic Mounting
///
/// ```rust
/// use bashkit::{Bash, FileSystem, InMemoryFs, MountableFs};
/// use std::path::Path;
/// use std::sync::Arc;
///
/// # #[tokio::main]
/// # async fn main() -> bashkit::Result<()> {
/// // Create root and separate data filesystem
/// let root = Arc::new(InMemoryFs::new());
/// let data_fs = Arc::new(InMemoryFs::new());
///
/// // Pre-populate data filesystem
/// data_fs.write_file(Path::new("/users.json"), br#"["alice", "bob"]"#).await?;
///
/// // Create mountable filesystem
/// let mountable = MountableFs::new(root.clone());
///
/// // Mount data_fs at /mnt/data
/// mountable.mount("/mnt/data", data_fs.clone())?;
///
/// // Use with Bash
/// let mut bash = Bash::builder().fs(Arc::new(mountable)).build();
///
/// // Access mounted filesystem
/// let result = bash.exec("cat /mnt/data/users.json").await?;
/// assert!(result.stdout.contains("alice"));
///
/// // Access root filesystem
/// bash.exec("echo hello > /root.txt").await?;
/// # Ok(())
/// # }
/// ```
///
/// # Example: Nested Mounts
///
/// ```rust
/// use bashkit::{FileSystem, InMemoryFs, MountableFs};
/// use std::path::Path;
/// use std::sync::Arc;
///
/// # #[tokio::main]
/// # async fn main() -> bashkit::Result<()> {
/// let root = Arc::new(InMemoryFs::new());
/// let outer = Arc::new(InMemoryFs::new());
/// let inner = Arc::new(InMemoryFs::new());
///
/// outer.write_file(Path::new("/outer.txt"), b"outer").await?;
/// inner.write_file(Path::new("/inner.txt"), b"inner").await?;
///
/// let mountable = MountableFs::new(root);
/// mountable.mount("/mnt", outer)?;
/// mountable.mount("/mnt/nested", inner)?;
///
/// // Access outer mount
/// let content = mountable.read_file(Path::new("/mnt/outer.txt")).await?;
/// assert_eq!(content, b"outer");
///
/// // Access nested mount (longest-prefix matching)
/// let content = mountable.read_file(Path::new("/mnt/nested/inner.txt")).await?;
/// assert_eq!(content, b"inner");
/// # Ok(())
/// # }
/// ```
///
/// # Example: Dynamic Mount/Unmount
///
/// ```rust
/// use bashkit::{FileSystem, InMemoryFs, MountableFs};
/// use std::path::Path;
/// use std::sync::Arc;
///
/// # #[tokio::main]
/// # async fn main() -> bashkit::Result<()> {
/// let root = Arc::new(InMemoryFs::new());
/// let plugin_fs = Arc::new(InMemoryFs::new());
/// plugin_fs.write_file(Path::new("/plugin.so"), b"binary").await?;
///
/// let mountable = MountableFs::new(root);
///
/// // Mount plugin filesystem
/// mountable.mount("/plugins", plugin_fs)?;
/// assert!(mountable.exists(Path::new("/plugins/plugin.so")).await?);
///
/// // Unmount when done
/// mountable.unmount("/plugins")?;
/// assert!(!mountable.exists(Path::new("/plugins/plugin.so")).await?);
/// # Ok(())
/// # }
/// ```
///
/// # Path Resolution
///
/// When resolving a path, `MountableFs` uses longest-prefix matching to find
/// the appropriate filesystem. For example, with mounts at `/mnt` and `/mnt/data`:
///
/// - `/mnt/file.txt` → resolves to `/mnt` mount
/// - `/mnt/data/file.txt` → resolves to `/mnt/data` mount (longer prefix wins)
/// - `/other/file.txt` → resolves to root filesystem
pub struct MountableFs {
    /// Root filesystem (for paths not covered by any mount)
    root: Arc<dyn FileSystem>,
    /// Mount points: path -> filesystem
    /// BTreeMap ensures iteration in path order
    mounts: RwLock<BTreeMap<PathBuf, Arc<dyn FileSystem>>>,
    /// Bumped on every mount and unmount; search providers handed out before
    /// a change refuse to answer, so callers walk instead of trusting an index
    /// that no longer covers the whole subtree.
    generation: Arc<AtomicU64>,
    /// Paths below a mount that the root filesystem keeps serving. Set once,
    /// when the shell is built. See [`MountableFs::with_root_paths`].
    root_paths: Vec<PathBuf>,
}

enum CrossMountEntry {
    File { content: Vec<u8>, mode: u32 },
    Symlink { target: PathBuf },
}

impl MountableFs {
    async fn capture_cross_mount_entry(
        fs: &Arc<dyn FileSystem>,
        path: &Path,
    ) -> Result<Option<CrossMountEntry>> {
        if !fs.exists(path).await? {
            return Ok(None);
        }

        let metadata = fs.stat(path).await?;
        match metadata.file_type {
            FileType::File => Ok(Some(CrossMountEntry::File {
                content: fs.read_file(path).await?,
                mode: metadata.mode,
            })),
            FileType::Symlink => Ok(Some(CrossMountEntry::Symlink {
                target: fs.read_link(path).await?,
            })),
            FileType::Directory | FileType::Fifo => Err(IoError::new(
                ErrorKind::Unsupported,
                "cross-mount rename supports files and symlinks only",
            )
            .into()),
        }
    }

    async fn install_cross_mount_entry(
        fs: &Arc<dyn FileSystem>,
        path: &Path,
        entry: &CrossMountEntry,
    ) -> Result<()> {
        match entry {
            CrossMountEntry::File { content, mode } => {
                fs.write_file(path, content).await?;
                fs.chmod(path, *mode).await
            }
            CrossMountEntry::Symlink { target } => fs.symlink(target, path).await,
        }
    }

    async fn restore_cross_mount_destination(
        fs: &Arc<dyn FileSystem>,
        path: &Path,
        entry: Option<&CrossMountEntry>,
    ) -> Result<()> {
        if fs.exists(path).await? {
            fs.remove(path, false).await?;
        }
        if let Some(entry) = entry {
            Self::install_cross_mount_entry(fs, path, entry).await?;
        }
        Ok(())
    }

    async fn cross_mount_rename(
        from_fs: &Arc<dyn FileSystem>,
        from: &Path,
        to_fs: &Arc<dyn FileSystem>,
        to: &Path,
    ) -> Result<()> {
        let source = Self::capture_cross_mount_entry(from_fs, from)
            .await?
            .ok_or_else(|| IoError::new(ErrorKind::NotFound, "source not found"))?;
        let destination = Self::capture_cross_mount_entry(to_fs, to).await?;

        // THREAT[TM-FS-014]: Preserve the previous destination in memory so
        // every failure before source deletion can roll the destination back.
        if destination.is_some() {
            to_fs.remove(to, false).await?;
            // One host directory can be mounted twice. If the source went with
            // the destination, they are one file: put it back.
            if matches!(from_fs.lstat(from).await, Err(crate::Error::Io(e)) if e.kind() == ErrorKind::NotFound)
            {
                Self::restore_cross_mount_destination(to_fs, to, destination.as_ref()).await?;
                return Err(IoError::other("source and destination are the same file").into());
            }
        }
        if let Err(operation_error) = Self::install_cross_mount_entry(to_fs, to, &source).await {
            return match Self::restore_cross_mount_destination(
                to_fs,
                to,
                destination.as_ref(),
            )
            .await
            {
                Ok(()) => Err(operation_error),
                Err(rollback_error) => Err(IoError::other(format!(
                    "cross-mount rename failed: {operation_error}; destination rollback failed: {rollback_error}"
                ))
                .into()),
            };
        }

        if let Err(operation_error) = from_fs.remove(from, false).await {
            return match Self::restore_cross_mount_destination(
                to_fs,
                to,
                destination.as_ref(),
            )
            .await
            {
                Ok(()) => Err(operation_error),
                Err(rollback_error) => Err(IoError::other(format!(
                    "cross-mount rename failed: {operation_error}; destination rollback failed: {rollback_error}"
                ))
                .into()),
            };
        }

        Ok(())
    }

    /// Create a new `MountableFs` with the given root filesystem.
    ///
    /// The root filesystem is used for all paths that don't match any mount point.
    ///
    /// # Example
    ///
    /// ```rust
    /// use bashkit::{FileSystem, InMemoryFs, MountableFs};
    /// use std::path::Path;
    /// use std::sync::Arc;
    ///
    /// # #[tokio::main]
    /// # async fn main() -> bashkit::Result<()> {
    /// let root = Arc::new(InMemoryFs::new());
    /// let mountable = MountableFs::new(root);
    ///
    /// // Paths not covered by mounts go to root
    /// mountable.write_file(Path::new("/tmp/test.txt"), b"hello").await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(root: Arc<dyn FileSystem>) -> Self {
        Self {
            root,
            mounts: RwLock::new(BTreeMap::new()),
            generation: Arc::new(AtomicU64::new(0)),
            root_paths: Vec::new(),
        }
    }

    /// Keep serving `paths` from the root filesystem, also below a mount.
    ///
    /// This is how files given to the builder (`mount_text`) appear inside a
    /// host directory while everything else there stays the mount's: its mode
    /// decides about writes, and those reach the host. A directory that only
    /// such a file needs (`sub` in `/mnt/sub/file`) is listed as well, but it
    /// is made in the mount before anything else can go into it.
    #[cfg(feature = "realfs")]
    pub(crate) fn with_root_paths(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.root_paths = paths
            .into_iter()
            .map(|path| Self::normalize_path(&path))
            .collect();
        self
    }

    /// Whether the root filesystem serves `path` (normalized) although a mount
    /// covers it. A mount at or below the kept path is more specific and wins.
    fn is_root_path(&self, path: &Path, mount: &Path) -> bool {
        self.root_paths
            .iter()
            .any(|kept| path.starts_with(kept) && kept.starts_with(mount) && kept != mount)
    }

    /// Whether a kept path sits strictly below `path` (normalized), which a
    /// mount serves, and still exists.
    async fn holds_root_paths(&self, path: &Path) -> bool {
        if self.root_paths.is_empty() {
            return false;
        }
        let Some(mount) = self.mount_point_of(path) else {
            return false;
        };
        for kept in &self.root_paths {
            if kept != path
                && kept.starts_with(path)
                && self.mount_point_of(kept).is_none()
                && kept.starts_with(&mount)
                && self.root.exists(kept).await.unwrap_or(false)
            {
                return true;
            }
        }
        false
    }

    /// Like `fs.exists`, for a directory that only a kept path needs.
    async fn only_for_root_paths(
        &self,
        path: &Path,
        fs: &Arc<dyn FileSystem>,
        resolved: &Path,
    ) -> Result<bool> {
        Ok(self.holds_root_paths(path).await && !fs.exists(resolved).await?)
    }

    /// Make the directory above `path` in its mount if only a kept path needs
    /// it so far. A mount that refuses writes refuses here.
    async fn ensure_parent(&self, path: &Path) -> Result<()> {
        if self.root_paths.is_empty() {
            return Ok(());
        }
        let path = Self::normalize_path(path);
        let Some(parent) = path.parent() else {
            return Ok(());
        };
        let (fs, resolved) = self.resolve(parent);
        if self.mount_point_of(&path) == self.mount_point_of(parent)
            && self.only_for_root_paths(parent, &fs, &resolved).await?
        {
            fs.mkdir(&resolved, true).await?;
        }
        Ok(())
    }

    /// Refuse to move a directory away from under a kept path.
    async fn refuse_holder(&self, path: &Path) -> Result<()> {
        if self.holds_root_paths(&Self::normalize_path(path)).await {
            return Err(IoError::new(ErrorKind::ResourceBusy, "Device or resource busy").into());
        }
        Ok(())
    }

    /// Children of `path` that are kept paths or lead to one, from the root.
    async fn root_path_children(&self, path: &Path) -> Vec<DirEntry> {
        let mut children: Vec<DirEntry> = Vec::new();
        for kept in &self.root_paths {
            let Ok(rest) = kept.strip_prefix(path) else {
                continue;
            };
            let Some(name) = rest.components().next() else {
                continue;
            };
            let name = name.as_os_str().to_string_lossy().into_owned();
            if self.mount_point_of(kept).is_some()
                || children.iter().any(|child| child.name == name)
                || !self.root.exists(kept).await.unwrap_or(false)
            {
                continue;
            }
            if let Ok(metadata) = self.root.stat(&vfs_join(path, &name)).await {
                children.push(DirEntry { name, metadata });
            }
        }
        children
    }

    /// Mount a filesystem at the given path.
    ///
    /// After mounting, all operations on paths under the mount point will be
    /// directed to the mounted filesystem.
    ///
    /// # Arguments
    ///
    /// * `path` - The mount point (must be an absolute path)
    /// * `fs` - The filesystem to mount
    ///
    /// # Errors
    ///
    /// Returns an error if the path is not absolute.
    ///
    /// # Example
    ///
    /// ```rust
    /// use bashkit::{FileSystem, InMemoryFs, MountableFs};
    /// use std::path::Path;
    /// use std::sync::Arc;
    ///
    /// # #[tokio::main]
    /// # async fn main() -> bashkit::Result<()> {
    /// let root = Arc::new(InMemoryFs::new());
    /// let data_fs = Arc::new(InMemoryFs::new());
    /// data_fs.write_file(Path::new("/data.txt"), b"data").await?;
    ///
    /// let mountable = MountableFs::new(root);
    /// mountable.mount("/data", data_fs)?;
    ///
    /// // Access via mount point
    /// let content = mountable.read_file(Path::new("/data/data.txt")).await?;
    /// assert_eq!(content, b"data");
    /// # Ok(())
    /// # }
    /// ```
    pub fn mount(&self, path: impl AsRef<Path>, fs: Arc<dyn FileSystem>) -> Result<()> {
        // THREAT[TM-DOS-058]: Reject direct self-mounts before they can create
        // unbounded recursive delegation through read/write/usage traversal.
        if std::ptr::addr_eq(
            Arc::as_ptr(&fs).cast::<()>(),
            self as *const Self as *const (),
        ) {
            return Err(IoError::other("cannot mount filesystem into itself").into());
        }

        // Validate against the *input* path: the bashkit VFS is always
        // POSIX-style, so mount points must start with `/`. Use a raw
        // slash-prefix check, not platform-aware Path predicates: on Windows,
        // rooted drive/UNC paths are not valid VFS mount points.
        if !is_posix_absolute(path.as_ref()) {
            return Err(IoError::other("mount path must be absolute").into());
        }

        let path = Self::normalize_path(path.as_ref());
        let mut mounts = self.mounts.write().unwrap();
        mounts.insert(path, fs);
        self.generation.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Unmount a filesystem at the given path.
    ///
    /// After unmounting, paths that previously resolved to the mounted filesystem
    /// will fall back to the root filesystem or a shorter mount prefix.
    ///
    /// # Errors
    ///
    /// Returns an error if no filesystem is mounted at the given path.
    ///
    /// # Example
    ///
    /// ```rust
    /// use bashkit::{FileSystem, InMemoryFs, MountableFs};
    /// use std::path::Path;
    /// use std::sync::Arc;
    ///
    /// # #[tokio::main]
    /// # async fn main() -> bashkit::Result<()> {
    /// let root = Arc::new(InMemoryFs::new());
    /// let plugin = Arc::new(InMemoryFs::new());
    /// plugin.write_file(Path::new("/lib.so"), b"binary").await?;
    ///
    /// let mountable = MountableFs::new(root);
    /// mountable.mount("/plugin", plugin)?;
    ///
    /// // File is accessible
    /// assert!(mountable.exists(Path::new("/plugin/lib.so")).await?);
    ///
    /// // Unmount
    /// mountable.unmount("/plugin")?;
    ///
    /// // No longer accessible
    /// assert!(!mountable.exists(Path::new("/plugin/lib.so")).await?);
    /// # Ok(())
    /// # }
    /// ```
    pub fn unmount(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = Self::normalize_path(path.as_ref());

        let mut mounts = self.mounts.write().unwrap();
        mounts
            .remove(&path)
            .ok_or_else(|| IoError::other("mount not found"))?;
        self.generation.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Normalize a path for consistent lookups
    fn normalize_path(path: &Path) -> PathBuf {
        super::normalize_path(path)
    }

    /// THREAT[TM-DOS-046]: Validate path using root filesystem limits before delegation.
    fn validate_path(&self, path: &Path) -> Result<()> {
        super::reject_empty_path(path)?;
        self.root
            .limits()
            .validate_path(path)
            .map_err(|e| IoError::new(ErrorKind::InvalidInput, e.to_string()))?;
        Ok(())
    }

    /// Resolve a path to the appropriate filesystem and relative path.
    ///
    /// Returns (filesystem, path_within_mount).
    fn resolve(&self, path: &Path) -> (Arc<dyn FileSystem>, PathBuf) {
        let path = Self::normalize_path(path);
        let mounts = self.mounts.read().unwrap();

        // Find the longest matching mount point
        // BTreeMap iteration is in key order, but we need longest match
        // So we iterate and keep track of the best match
        let mut best_mount: Option<(&PathBuf, &Arc<dyn FileSystem>)> = None;

        for (mount_path, fs) in mounts.iter() {
            if path.starts_with(mount_path) {
                match best_mount {
                    None => best_mount = Some((mount_path, fs)),
                    Some((best_path, _)) => {
                        if mount_path.components().count() > best_path.components().count() {
                            best_mount = Some((mount_path, fs));
                        }
                    }
                }
            }
        }

        match best_mount.filter(|(mount, _)| !self.is_root_path(&path, mount)) {
            Some((mount_path, fs)) => {
                // Calculate relative path within mount
                let relative = path
                    .strip_prefix(mount_path)
                    .unwrap_or(Path::new(""))
                    .to_path_buf();

                // Ensure we have an absolute path
                let resolved = if relative.as_os_str().is_empty() {
                    PathBuf::from("/")
                } else {
                    vfs_join(Path::new("/"), relative)
                };

                (Arc::clone(fs), resolved)
            }
            None => {
                // Use root filesystem
                (Arc::clone(&self.root), path)
            }
        }
    }

    /// Mount point that serves `path` (`None`: the root filesystem).
    fn mount_point_of(&self, path: &Path) -> Option<PathBuf> {
        let mounts = self.mounts.read().unwrap();
        mounts
            .keys()
            .filter(|m| path.starts_with(m))
            .max_by_key(|m| m.components().count())
            .filter(|m| !self.is_root_path(path, m))
            .cloned()
    }

    /// Whether a mount or a kept path sits strictly below `path`, so one
    /// backend cannot answer a subtree query for it alone.
    fn has_mount_below(&self, path: &Path) -> bool {
        if self
            .root_paths
            .iter()
            .any(|kept| kept != path && kept.starts_with(path))
        {
            return true;
        }
        let mounts = self.mounts.read().unwrap();
        mounts.keys().any(|m| m != path && m.starts_with(path))
    }

    async fn read_dir_with_limit(
        &self,
        path: &Path,
        limit: Option<usize>,
        charge: super::ReadCharge<'_>,
    ) -> Result<Vec<DirEntry>> {
        self.validate_path(path)?;
        let path = Self::normalize_path(path);
        let (fs, resolved) = self.resolve(&path);

        let kept = if self.root_paths.is_empty() || self.mount_point_of(&path).is_none() {
            Vec::new()
        } else {
            self.root_path_children(&path).await
        };
        let listed = match limit {
            Some(limit) => fs.read_dir_limited(&resolved, limit).await,
            None => fs.read_dir_bounded(&resolved, charge).await,
        };
        let mut entries = match listed {
            Err(crate::Error::Io(e)) if e.kind() == ErrorKind::NotFound && !kept.is_empty() => {
                Vec::new()
            }
            listed => listed?,
        };
        for child in kept {
            match entries.iter_mut().find(|e| e.name == child.name) {
                // The mount's own directory on the way to a kept path.
                Some(_) if !self.root_paths.contains(&vfs_join(&path, &child.name)) => {}
                Some(entry) => *entry = child,
                None => {
                    if limit == Some(entries.len()) {
                        return Err(super::traits::fs_errors::directory_entry_limit());
                    }
                    super::charge_dir_entry(charge, child.name.len())?;
                    entries.push(child);
                }
            }
        }

        // Add mount points that are direct children of this directory. Their
        // entry carries the mounted root's metadata, the same `stat` returns,
        // so callers can trust listing metadata without a per-entry `stat`.
        let children: Vec<(String, Arc<dyn FileSystem>)> = {
            let mounts = self.mounts.read().unwrap();
            mounts
                .iter()
                .filter(|(mount_path, _)| mount_path.parent() == Some(&path))
                .filter_map(|(mount_path, mfs)| {
                    let name = mount_path.file_name()?;
                    Some(
                        super::charge_dir_entry(charge, name.len())
                            .map(|()| (name.to_string_lossy().into_owned(), Arc::clone(mfs))),
                    )
                })
                .take(limit.map_or(usize::MAX, |limit| limit.saturating_add(1)))
                .collect::<Result<_>>()?
        };
        if limit.is_some_and(|limit| children.len() > limit) {
            return Err(super::traits::fs_errors::directory_entry_limit());
        }
        for (name, mfs) in children {
            let metadata = mfs.stat(Path::new("/")).await.unwrap_or_else(|_| Metadata {
                uid: 1000,
                gid: 1000,
                file_type: FileType::Directory,
                size: 0,
                mode: 0o755,
                modified: crate::time_compat::SystemTime::now(), // host-state-ok: the host's mount
                created: crate::time_compat::SystemTime::now(),  // host-state-ok: the host's mount
            });
            match entries.iter_mut().find(|e| e.name == name) {
                Some(entry) => entry.metadata = metadata,
                None => {
                    if limit == Some(entries.len()) {
                        return Err(super::traits::fs_errors::directory_entry_limit());
                    }
                    entries.push(DirEntry { name, metadata });
                }
            }
        }

        Ok(entries)
    }
}

/// Map a backend-relative path back under its mount point.
fn under_mount(mount: Option<&Path>, inner: &Path) -> PathBuf {
    match mount {
        None => inner.to_path_buf(),
        Some(m) => {
            let rel = inner.strip_prefix("/").unwrap_or(inner);
            if rel.as_os_str().is_empty() {
                m.to_path_buf()
            } else {
                vfs_join(m, rel)
            }
        }
    }
}

/// Search provider of a mounted backend, translating paths at the mount.
struct MountedSearchProvider {
    inner: Box<dyn super::SearchProvider>,
    mount: Option<PathBuf>,
    /// Mount table generation when the provider was handed out.
    generation: u64,
    current: Arc<AtomicU64>,
}

impl super::SearchProvider for MountedSearchProvider {
    fn search(&self, query: &super::SearchQuery) -> Result<super::SearchResults> {
        // A mount added or removed since `search_provider` may sit below the
        // root: the index would no longer cover the subtree. Erroring makes
        // callers fall back to the walk instead of trusting a partial answer.
        if self.current.load(Ordering::SeqCst) != self.generation {
            return Err(IoError::other("mount table changed during search").into());
        }
        let Some(mount) = &self.mount else {
            return self.inner.search(query);
        };
        let root = MountableFs::normalize_path(&query.root);
        // This backend only holds paths under its mount point.
        let Ok(rel) = root.strip_prefix(mount) else {
            return Ok(super::SearchResults::default());
        };
        let mut translated = query.clone();
        translated.root = vfs_join(Path::new("/"), rel);
        let mut results = self.inner.search(&translated)?;
        for m in &mut results.matches {
            let inner = if is_posix_absolute(&m.path) {
                m.path.clone()
            } else {
                vfs_join(&translated.root, &m.path)
            };
            m.path = under_mount(Some(mount), &inner);
        }
        Ok(results)
    }

    fn capabilities(&self) -> super::SearchCapabilities {
        self.inner.capabilities()
    }
}

/// Indexed search passes through to the backend that serves the whole
/// requested subtree. A subtree with another mount below it has no single
/// index, so callers fall back to walking.
impl super::SearchCapable for MountableFs {
    fn search_provider(&self, path: &Path) -> Option<Box<dyn super::SearchProvider>> {
        self.validate_path(path).ok()?;
        let path = Self::normalize_path(path);
        // Read before checking the table: a change after this read fails the
        // provider's `search`.
        let generation = self.generation.load(Ordering::SeqCst);
        if self.has_mount_below(&path) {
            return None;
        }
        let mount = self.mount_point_of(&path);
        let (fs, resolved) = self.resolve(&path);
        let inner = fs.as_search_capable()?.search_provider(&resolved)?;
        Some(Box::new(MountedSearchProvider {
            inner,
            mount,
            generation,
            current: Arc::clone(&self.generation),
        }))
    }
}

#[async_trait]
impl FileSystem for MountableFs {
    async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        self.read_file_bounded(path, None).await
    }

    async fn read_file_bounded(
        &self,
        path: &Path,
        charge: super::ReadCharge<'_>,
    ) -> Result<Vec<u8>> {
        // THREAT[TM-DOS-046]: validate before delegation so mounted backends
        // never receive control-character / depth-limit / length-limit
        // violating paths through any read API.
        self.validate_path(path)?;
        let (fs, resolved) = self.resolve(path);
        fs.read_file_bounded(&resolved, charge).await
    }

    async fn open_reader(&self, path: &Path) -> Result<Option<Box<dyn super::FileReader>>> {
        // THREAT[TM-DOS-046]: Validate path before delegation
        self.validate_path(path)?;
        let (fs, resolved) = self.resolve(path);
        fs.open_reader(&resolved).await
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        // THREAT[TM-DOS-046]: Validate path before delegation
        self.validate_path(path)?;
        self.ensure_parent(path).await?;
        let (fs, resolved) = self.resolve(path);
        fs.write_file(&resolved, content).await
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.validate_path(path)?;
        self.ensure_parent(path).await?;
        let (fs, resolved) = self.resolve(path);
        fs.append_file(&resolved, content).await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        self.validate_path(path)?;
        self.ensure_parent(path).await?;
        let (fs, resolved) = self.resolve(path);
        if !recursive
            && self
                .only_for_root_paths(&Self::normalize_path(path), &fs, &resolved)
                .await?
        {
            return Err(IoError::new(ErrorKind::AlreadyExists, "directory exists").into());
        }
        fs.mkdir(&resolved, recursive).await
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        self.validate_path(path)?;
        let (fs, resolved) = self.resolve(path);
        let path = Self::normalize_path(path);
        if !self.holds_root_paths(&path).await {
            return fs.remove(&resolved, recursive).await;
        }
        if !recursive {
            return Err(IoError::new(ErrorKind::DirectoryNotEmpty, "directory not empty").into());
        }
        // The mount first: when it refuses, the kept files stay as well.
        if fs.exists(&resolved).await? {
            fs.remove(&resolved, true).await?;
        }
        for kept in &self.root_paths {
            if kept.starts_with(&path) && self.root.exists(kept).await? {
                self.root.remove(kept, true).await?;
            }
        }
        Ok(())
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        self.validate_path(path)?;
        let (fs, resolved) = self.resolve(path);
        match fs.stat(&resolved).await {
            Err(crate::Error::Io(e))
                if e.kind() == ErrorKind::NotFound
                    && self.holds_root_paths(&Self::normalize_path(path)).await =>
            {
                self.root.stat(path).await
            }
            found => found,
        }
    }

    async fn lstat(&self, path: &Path) -> Result<Metadata> {
        self.validate_path(path)?;
        let (fs, resolved) = self.resolve(path);
        match fs.lstat(&resolved).await {
            Err(crate::Error::Io(e))
                if e.kind() == ErrorKind::NotFound
                    && self.holds_root_paths(&Self::normalize_path(path)).await =>
            {
                self.root.lstat(path).await
            }
            found => found,
        }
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

    async fn walk(&self, root: &Path, opts: super::WalkOptions) -> Result<Vec<super::DirListing>> {
        self.validate_path(root)?;
        let root = Self::normalize_path(root);
        if self.has_mount_below(&root) {
            return super::walk_with_read_dir(self, &root, opts).await;
        }
        let mount = self.mount_point_of(&root);
        let (fs, resolved) = self.resolve(&root);
        let mut listings = fs.walk(&resolved, opts).await?;
        for listing in &mut listings {
            listing.path = under_mount(mount.as_deref(), &listing.path);
        }
        Ok(listings)
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        self.validate_path(path)?;
        let path = Self::normalize_path(path);

        // Check if this is a mount point
        {
            let mounts = self.mounts.read().unwrap();
            if mounts.contains_key(&path) {
                return Ok(true);
            }
        }

        let (fs, resolved) = self.resolve(&path);
        Ok(fs.exists(&resolved).await? || self.holds_root_paths(&path).await)
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.validate_path(from)?;
        self.validate_path(to)?;
        self.refuse_holder(from).await?;
        self.refuse_holder(to).await?;
        self.ensure_parent(to).await?;
        let (from_fs, from_resolved) = self.resolve(from);
        let (to_fs, to_resolved) = self.resolve(to);

        if Arc::ptr_eq(&from_fs, &to_fs) {
            from_fs.rename(&from_resolved, &to_resolved).await
        } else {
            Self::cross_mount_rename(&from_fs, &from_resolved, &to_fs, &to_resolved).await
        }
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.validate_path(from)?;
        self.validate_path(to)?;
        self.ensure_parent(to).await?;
        let (from_fs, from_resolved) = self.resolve(from);
        let (to_fs, to_resolved) = self.resolve(to);

        if Arc::ptr_eq(&from_fs, &to_fs) {
            from_fs.copy(&from_resolved, &to_resolved).await
        } else {
            // Cross-mount copy: handle symlinks specially (THREAT[TM-ESC-002]).
            let meta = from_fs.stat(&from_resolved).await?;
            if meta.file_type == FileType::Symlink {
                let target = from_fs.read_link(&from_resolved).await?;
                to_fs.symlink(&target, &to_resolved).await
            } else {
                let content = from_fs.read_file(&from_resolved).await?;
                let is_new = to_fs.stat(&to_resolved).await.is_err();
                to_fs.write_file(&to_resolved, &content).await?;
                if is_new {
                    // Not every backend keeps modes; the content is copied.
                    let _ = to_fs.chmod(&to_resolved, meta.mode & 0o777).await;
                }
                Ok(())
            }
        }
    }

    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        self.validate_path(link)?;
        self.ensure_parent(link).await?;
        let (fs, resolved) = self.resolve(link);
        fs.symlink(target, &resolved).await
    }

    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        self.validate_path(path)?;
        let (fs, resolved) = self.resolve(path);
        fs.read_link(&resolved).await
    }

    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        self.validate_path(path)?;
        let (fs, resolved) = self.resolve(path);
        fs.chmod(&resolved, mode).await
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
        self.validate_path(path)?;
        let (fs, resolved) = self.resolve(path);
        fs.set_modified_time(&resolved, time).await
    }

    fn as_search_capable(&self) -> Option<&dyn super::SearchCapable> {
        Some(self)
    }
}

#[async_trait]
impl FileSystemExt for MountableFs {
    // Delegates: a MountableFs wrapping an in-memory root restores exactly
    // like that root, so it must not read as a different backend.
    fn backend_kind(&self) -> &'static str {
        self.root.backend_kind()
    }

    fn usage(&self) -> FsUsage {
        // Aggregate usage from root and all mounts
        let mut total = self.root.usage();

        let mounts = self.mounts.read().unwrap();
        for fs in mounts.values() {
            let mount_usage = fs.usage();
            total.total_bytes += mount_usage.total_bytes;
            total.file_count += mount_usage.file_count;
            total.dir_count += mount_usage.dir_count;
        }

        total
    }

    fn limits(&self) -> FsLimits {
        // Return root filesystem limits as the overall limits
        self.root.limits()
    }

    async fn mkfifo(&self, path: &Path, mode: u32) -> Result<()> {
        self.validate_path(path)?;
        self.ensure_parent(path).await?;
        let (fs, resolved) = self.resolve(path);
        fs.mkfifo(&resolved, mode).await
    }

    fn vfs_snapshot(&self) -> Option<super::VfsSnapshot> {
        // Delegate to root filesystem
        self.root.vfs_snapshot()
    }

    fn vfs_restore(&self, snapshot: &super::VfsSnapshot) -> crate::Result<()> {
        // Delegate to root filesystem
        self.root.vfs_restore(snapshot)
    }
}

#[cfg(test)]
mod tests {

    /// A mount added after a provider was handed out fails its search, so
    /// callers walk instead of trusting an index that no longer covers the
    /// subtree.
    #[tokio::test]
    async fn search_provider_refuses_after_mount_table_changes() {
        use crate::fs::SearchCapable;
        let indexed = Arc::new(crate::testing::CountingFs::new().with_index());
        indexed.mkdir(Path::new("/a"), true).await.unwrap();
        indexed
            .write_file(Path::new("/a/f.txt"), b"needle")
            .await
            .unwrap();
        let fs = MountableFs::new(indexed);
        let provider = fs.search_provider(Path::new("/")).expect("indexed root");
        let query = super::super::SearchQuery {
            pattern: "needle".into(),
            is_regex: false,
            case_insensitive: false,
            root: "/".into(),
            glob_filter: None,
            max_results: None,
        };
        assert_eq!(provider.search(&query).unwrap().matches.len(), 1);
        fs.mount("/a/m", Arc::new(InMemoryFs::new())).unwrap();
        assert!(provider.search(&query).is_err());
        // A fresh provider sees the mount below the root and is withheld.
        assert!(fs.search_provider(Path::new("/")).is_none());
    }
    use super::*;
    use crate::fs::InMemoryFs;

    /// A copy or a move to another mount takes the mode along (#3251).
    #[tokio::test]
    async fn modes_cross_mounts() {
        let fs = MountableFs::new(Arc::new(InMemoryFs::new()));
        fs.mount("/m", Arc::new(InMemoryFs::new())).unwrap();
        let file = Path::new("/tmp/f");
        fs.write_file(file, b"a").await.unwrap();
        fs.chmod(file, 0o751).await.unwrap();
        fs.copy(file, Path::new("/m/copy")).await.unwrap();
        fs.rename(file, Path::new("/m/moved")).await.unwrap();
        for path in ["/m/copy", "/m/moved"] {
            assert_eq!(fs.stat(Path::new(path)).await.unwrap().mode, 0o751);
        }
    }

    #[test]
    fn test_rejects_self_mount() {
        let root = Arc::new(InMemoryFs::new());
        let mfs = Arc::new(MountableFs::new(root));
        let self_fs = Arc::clone(&mfs) as Arc<dyn FileSystem>;

        let err = mfs
            .mount("/", self_fs)
            .expect_err("mounting MountableFs into itself must be rejected");

        assert!(
            err.to_string()
                .contains("cannot mount filesystem into itself"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn test_mount_and_access() {
        let root = Arc::new(InMemoryFs::new());
        let mounted = Arc::new(InMemoryFs::new());

        // Write to mounted fs
        mounted
            .write_file(Path::new("/data.txt"), b"mounted data")
            .await
            .unwrap();

        let mfs = MountableFs::new(root.clone());
        mfs.mount("/mnt/data", mounted.clone()).unwrap();

        // Access through mountable fs
        let content = mfs
            .read_file(Path::new("/mnt/data/data.txt"))
            .await
            .unwrap();
        assert_eq!(content, b"mounted data");
    }

    #[tokio::test]
    async fn test_write_to_mount() {
        let root = Arc::new(InMemoryFs::new());
        let mounted = Arc::new(InMemoryFs::new());

        let mfs = MountableFs::new(root);
        mfs.mount("/mnt", mounted.clone()).unwrap();

        // Create directory and write file through mountable
        mfs.mkdir(Path::new("/mnt/subdir"), false).await.unwrap();
        mfs.write_file(Path::new("/mnt/subdir/test.txt"), b"hello")
            .await
            .unwrap();

        // Verify it's in the mounted fs
        let content = mounted
            .read_file(Path::new("/subdir/test.txt"))
            .await
            .unwrap();
        assert_eq!(content, b"hello");
    }

    #[tokio::test]
    async fn test_nested_mounts() {
        let root = Arc::new(InMemoryFs::new());
        let outer = Arc::new(InMemoryFs::new());
        let inner = Arc::new(InMemoryFs::new());

        outer
            .write_file(Path::new("/outer.txt"), b"outer")
            .await
            .unwrap();
        inner
            .write_file(Path::new("/inner.txt"), b"inner")
            .await
            .unwrap();

        let mfs = MountableFs::new(root);
        mfs.mount("/mnt", outer).unwrap();
        mfs.mount("/mnt/nested", inner).unwrap();

        // Access outer mount
        let content = mfs.read_file(Path::new("/mnt/outer.txt")).await.unwrap();
        assert_eq!(content, b"outer");

        // Access nested mount
        let content = mfs
            .read_file(Path::new("/mnt/nested/inner.txt"))
            .await
            .unwrap();
        assert_eq!(content, b"inner");
    }

    #[tokio::test]
    async fn test_root_fallback() {
        let root = Arc::new(InMemoryFs::new());
        root.write_file(Path::new("/root.txt"), b"root data")
            .await
            .unwrap();

        let mfs = MountableFs::new(root);

        // Should access root fs
        let content = mfs.read_file(Path::new("/root.txt")).await.unwrap();
        assert_eq!(content, b"root data");
    }

    #[tokio::test]
    async fn test_mount_point_in_readdir() {
        let root = Arc::new(InMemoryFs::new());
        let mounted = Arc::new(InMemoryFs::new());

        let mfs = MountableFs::new(root);
        mfs.mount("/mnt", mounted).unwrap();

        // Read root directory should show mnt
        let entries = mfs.read_dir(Path::new("/")).await.unwrap();
        let names: Vec<_> = entries.iter().map(|e| &e.name).collect();
        assert!(names.contains(&&"mnt".to_string()));
    }

    #[tokio::test]
    async fn test_unmount() {
        let root = Arc::new(InMemoryFs::new());
        let mounted = Arc::new(InMemoryFs::new());
        mounted
            .write_file(Path::new("/data.txt"), b"data")
            .await
            .unwrap();

        let mfs = MountableFs::new(root);
        mfs.mount("/mnt", mounted).unwrap();

        // Should exist
        assert!(mfs.exists(Path::new("/mnt/data.txt")).await.unwrap());

        // Unmount
        mfs.unmount("/mnt").unwrap();

        // Should no longer exist (falls back to root which doesn't have it)
        assert!(!mfs.exists(Path::new("/mnt/data.txt")).await.unwrap());
    }

    #[test]
    fn test_is_posix_absolute_accepts_root_paths() {
        // Paths starting with `/` are POSIX-absolute on every host.
        // `Path::is_absolute` would reject these on Windows.
        assert!(is_posix_absolute(Path::new("/")));
        assert!(is_posix_absolute(Path::new("/workspace")));
        assert!(is_posix_absolute(Path::new("/data/sub")));
    }

    #[test]
    fn test_is_posix_absolute_rejects_relative_paths() {
        assert!(!is_posix_absolute(Path::new("relative")));
        assert!(!is_posix_absolute(Path::new("relative/path")));
        assert!(!is_posix_absolute(Path::new("./foo")));
        assert!(!is_posix_absolute(Path::new("")));
    }

    #[test]
    fn test_is_posix_absolute_rejects_windows_rooted_paths() {
        assert!(!is_posix_absolute(Path::new(r"C:\workspace")));
        assert!(!is_posix_absolute(Path::new(r"\workspace")));
        assert!(!is_posix_absolute(Path::new(r"\\server\share\workspace")));
    }

    #[test]
    fn test_mount_accepts_posix_absolute_path_on_any_host() {
        // Regression: mount("/workspace", ...) must succeed on Windows.
        // Before the `has_root` switch, `Path::is_absolute` rejected POSIX
        // paths on Windows, breaking the JS interop FS roundtrip test.
        let root = Arc::new(InMemoryFs::new());
        let mounted = Arc::new(InMemoryFs::new());

        let mfs = MountableFs::new(root);
        mfs.mount("/workspace", mounted.clone()).unwrap();
        mfs.mount("/data/sub", mounted).unwrap();
    }

    #[tokio::test]
    async fn test_mount_rejects_windows_rooted_path() {
        let root = Arc::new(InMemoryFs::new());
        let mounted = Arc::new(InMemoryFs::new());

        let mfs = MountableFs::new(root);
        let err = mfs.mount(r"C:\workspace", mounted).unwrap_err();
        assert!(
            err.to_string().contains("absolute"),
            "expected 'absolute' in error, got: {err}"
        );
    }

    #[tokio::test]
    async fn test_mount_rejects_relative_path() {
        let root = Arc::new(InMemoryFs::new());
        let mounted = Arc::new(InMemoryFs::new());

        let mfs = MountableFs::new(root);
        let err = mfs.mount("relative/path", mounted).unwrap_err();
        assert!(
            err.to_string().contains("absolute"),
            "expected 'absolute' in error, got: {err}"
        );
    }
}
