//! Static filesystem namespaces composed from arbitrary filesystem subtrees.
//!
//! Important decision: namespace paths are normalized before mount selection,
//! then appended beneath a normalized source root. This ordering makes `..`
//! unable to escape a source root or bypass a nested/read-only mount.

use crate::shared_sort::SharedSort as _;
use async_trait::async_trait;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Error as IoError, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::vfs_join;
use super::{
    DirEntry, FileSystem, FileSystemExt, FileType, FsLimits, FsUsage, Metadata, ReadOnlyFs,
    normalize_path,
};
use crate::Result;
use crate::time_compat::SystemTime;

/// Access granted to a filesystem mounted in a [`NamespaceFs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamespaceAccess {
    /// Reads are allowed and every mutation is denied.
    ReadOnly,
    /// Reads and mutations are delegated to the mounted filesystem.
    ReadWrite,
}

struct NamespaceMount {
    target: PathBuf,
    source_root: PathBuf,
    fs: Arc<dyn FileSystem>,
    access: NamespaceAccess,
}

struct PendingMount {
    source_root: PathBuf,
    fs: Arc<dyn FileSystem>,
    access: NamespaceAccess,
}

/// Builder for a static [`NamespaceFs`].
#[derive(Default)]
pub struct NamespaceFsBuilder {
    mounts: BTreeMap<PathBuf, PendingMount>,
}

impl NamespaceFsBuilder {
    /// Mount the source filesystem's root at `target` with explicit access.
    pub fn mount(
        self,
        target: impl AsRef<Path>,
        fs: Arc<dyn FileSystem>,
        access: NamespaceAccess,
    ) -> Result<Self> {
        self.mount_from(target, fs, "/", access)
    }

    /// Mount `source_root` from `fs` at `target` with explicit access.
    ///
    /// Mount paths and source roots must be absolute POSIX paths. Adding the
    /// same target again replaces the earlier binding deterministically.
    pub fn mount_from(
        mut self,
        target: impl AsRef<Path>,
        fs: Arc<dyn FileSystem>,
        source_root: impl AsRef<Path>,
        access: NamespaceAccess,
    ) -> Result<Self> {
        let target = validate_mount_path(target.as_ref(), "namespace target")?;
        let source_root = validate_mount_path(source_root.as_ref(), "source root")?;
        let fs = match access {
            NamespaceAccess::ReadOnly => Arc::new(ReadOnlyFs::new(fs)) as Arc<dyn FileSystem>,
            NamespaceAccess::ReadWrite => fs,
        };
        self.mounts.insert(
            target,
            PendingMount {
                source_root,
                fs,
                access,
            },
        );
        Ok(self)
    }

    /// Mount the source filesystem's root read-only at `target`.
    pub fn mount_readonly(self, target: impl AsRef<Path>, fs: Arc<dyn FileSystem>) -> Result<Self> {
        self.mount(target, fs, NamespaceAccess::ReadOnly)
    }

    /// Mount `source_root` read-only at `target`.
    pub fn mount_readonly_from(
        self,
        target: impl AsRef<Path>,
        fs: Arc<dyn FileSystem>,
        source_root: impl AsRef<Path>,
    ) -> Result<Self> {
        self.mount_from(target, fs, source_root, NamespaceAccess::ReadOnly)
    }

    /// Mount the source filesystem's root read-write at `target`.
    pub fn mount_readwrite(
        self,
        target: impl AsRef<Path>,
        fs: Arc<dyn FileSystem>,
    ) -> Result<Self> {
        self.mount(target, fs, NamespaceAccess::ReadWrite)
    }

    /// Mount `source_root` read-write at `target`.
    pub fn mount_readwrite_from(
        self,
        target: impl AsRef<Path>,
        fs: Arc<dyn FileSystem>,
        source_root: impl AsRef<Path>,
    ) -> Result<Self> {
        self.mount_from(target, fs, source_root, NamespaceAccess::ReadWrite)
    }

    /// Finish the namespace. The builder owns every mounted filesystem.
    pub fn build(self) -> NamespaceFs {
        let mut synthetic_dirs = BTreeSet::from([PathBuf::from("/")]);
        let mounts = self
            .mounts
            .into_iter()
            .map(|(target, pending)| {
                let mut ancestor = target.parent();
                while let Some(path) = ancestor {
                    synthetic_dirs.insert(normalize_path(path));
                    ancestor = path.parent();
                }
                NamespaceMount {
                    target,
                    source_root: pending.source_root,
                    fs: pending.fs,
                    access: pending.access,
                }
            })
            .collect();

        NamespaceFs {
            mounts,
            synthetic_dirs,
            synthetic_metadata: Metadata {
                uid: 1000,
                gid: 1000,
                file_type: FileType::Directory,
                size: 0,
                mode: 0o755,
                modified: SystemTime::now(), // host-state-ok: made by the host
                created: SystemTime::now(),  // host-state-ok: made by the host
            },
            limits: FsLimits::new(),
        }
    }
}

/// One visible path tree composed from arbitrary [`FileSystem`] instances.
///
/// The namespace is static after construction. Longest target-prefix wins for
/// nested mounts. Missing ancestors are exposed as synthetic directories.
/// Cross-mount file and symlink copies are supported; cross-mount rename is
/// rejected with [`ErrorKind::CrossesDevices`] because it cannot be atomic.
///
/// # Example
///
/// ```rust
/// use bashkit::{FileSystem, InMemoryFs, NamespaceFs};
/// use std::path::Path;
/// use std::sync::Arc;
///
/// # #[tokio::main]
/// # async fn main() -> bashkit::Result<()> {
/// let source = Arc::new(InMemoryFs::new());
/// source.mkdir(Path::new("/project"), false).await?;
/// source
///     .write_file(Path::new("/project/input.txt"), b"input")
///     .await?;
/// let output = Arc::new(InMemoryFs::new());
///
/// let namespace = NamespaceFs::builder()
///     .mount_readonly_from("/src", source, "/project")?
///     .mount_readwrite("/build", output.clone())?
///     .build();
///
/// assert_eq!(namespace.read_file(Path::new("/src/input.txt")).await?, b"input");
/// namespace.write_file(Path::new("/build/output.txt"), b"output").await?;
/// assert_eq!(output.read_file(Path::new("/output.txt")).await?, b"output");
/// # Ok(())
/// # }
/// ```
pub struct NamespaceFs {
    mounts: Vec<NamespaceMount>,
    synthetic_dirs: BTreeSet<PathBuf>,
    synthetic_metadata: Metadata,
    limits: FsLimits,
}

struct ResolvedPath<'a> {
    index: usize,
    mount: &'a NamespaceMount,
    source_path: PathBuf,
}

impl NamespaceFs {
    /// Start an empty namespace builder.
    pub fn builder() -> NamespaceFsBuilder {
        NamespaceFsBuilder::default()
    }

    fn normalized(&self, path: &Path) -> Result<PathBuf> {
        super::reject_empty_path(path)?;
        self.limits
            .validate_path(path)
            .map_err(|error| IoError::new(ErrorKind::InvalidInput, error.to_string()))?;
        Ok(normalize_path(path))
    }

    // THREAT[TM-ESC-031]: selection happens on the normalized visible path;
    // only a component-stripped relative suffix is appended to source_root.
    fn resolve(&self, path: &Path) -> Option<ResolvedPath<'_>> {
        self.mounts
            .iter()
            .enumerate()
            .filter(|(_, mount)| path.starts_with(&mount.target))
            .max_by_key(|(_, mount)| mount.target.components().count())
            .map(|(index, mount)| {
                let relative = path.strip_prefix(&mount.target).unwrap_or(Path::new(""));
                let source_path = if relative.as_os_str().is_empty() {
                    mount.source_root.clone()
                } else {
                    vfs_join(&mount.source_root, relative)
                };
                ResolvedPath {
                    index,
                    mount,
                    source_path,
                }
            })
    }

    fn is_exact_mount(&self, path: &Path) -> bool {
        self.mounts.iter().any(|mount| mount.target == path)
    }

    fn is_synthetic(&self, path: &Path) -> bool {
        self.synthetic_dirs.contains(path) && !self.is_exact_mount(path)
    }

    fn is_namespace_node(&self, path: &Path) -> bool {
        self.synthetic_dirs.contains(path) || self.is_exact_mount(path)
    }

    fn outside_read_error() -> crate::Error {
        IoError::new(ErrorKind::NotFound, "path is outside namespace mounts").into()
    }

    fn outside_write_error() -> crate::Error {
        IoError::new(
            ErrorKind::PermissionDenied,
            "path is outside writable namespace mounts",
        )
        .into()
    }

    fn cross_mount_error() -> crate::Error {
        IoError::new(
            ErrorKind::CrossesDevices,
            "cross-mount rename is not atomic",
        )
        .into()
    }

    fn require_writable(resolved: &ResolvedPath<'_>) -> Result<()> {
        if resolved.mount.access == NamespaceAccess::ReadOnly {
            return Err(
                IoError::new(ErrorKind::PermissionDenied, "filesystem is read-only").into(),
            );
        }
        Ok(())
    }

    fn child_mount_paths(
        &self,
        path: &Path,
        charge: super::ReadCharge<'_>,
    ) -> Result<Vec<PathBuf>> {
        let mut children = BTreeSet::new();
        for mount in &self.mounts {
            let Ok(relative) = mount.target.strip_prefix(path) else {
                continue;
            };
            let Some(Component::Normal(name)) = relative.components().next() else {
                continue;
            };
            super::charge_dir_entry(charge, path.as_os_str().len().saturating_add(name.len()))?;
            children.insert(if path == Path::new("/") {
                vfs_join(Path::new("/"), name)
            } else {
                vfs_join(path, name)
            });
        }
        Ok(children.into_iter().collect())
    }

    fn resolve_writable(&self, path: &Path) -> Result<ResolvedPath<'_>> {
        let path = self.normalized(path)?;
        if self.is_synthetic(&path) {
            return Err(Self::outside_write_error());
        }
        let resolved = self.resolve(&path).ok_or_else(Self::outside_write_error)?;
        Self::require_writable(&resolved)?;
        Ok(resolved)
    }

    // THREAT[TM-ESC-031]: A backing filesystem (such as `Bash::fs()`, which is
    // wrapped in `FollowFs`) resolves symlinks relative to its own root. Walk
    // components beneath `source_root` via `lstat` + `read_link` before
    // forwarding so symlinks cannot escape `source_root` or cross into a
    // different (e.g. nested read-only) namespace mount.
    async fn ensure_contained_path(
        &self,
        resolved: &ResolvedPath<'_>,
        check_leaf: bool,
    ) -> Result<()> {
        let source_root = &resolved.mount.source_root;
        let rel = resolved
            .source_path
            .strip_prefix(source_root)
            .unwrap_or(Path::new(""));
        let components: Vec<std::ffi::OsString> = rel
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(name) => Some(name.to_os_string()),
                _ => None,
            })
            .collect();
        let check_count = if check_leaf {
            components.len()
        } else {
            components.len().saturating_sub(1)
        };
        let mut current = source_root.clone();
        let mut hops = 0usize;
        for component in components.iter().take(check_count) {
            current = vfs_join(&current, Path::new(component));
            while let Ok(meta) = resolved.mount.fs.lstat(&current).await
                && meta.file_type.is_symlink()
            {
                hops += 1;
                if hops > 40 {
                    return Err(IoError::new(
                        ErrorKind::InvalidInput,
                        "too many levels of symbolic links",
                    )
                    .into());
                }
                let target = resolved.mount.fs.read_link(&current).await?;
                let next = if target.has_root() {
                    normalize_path(&target)
                } else {
                    let parent = current.parent().unwrap_or(Path::new("/"));
                    normalize_path(&vfs_join(parent, &target))
                };
                if next != *source_root && !next.starts_with(source_root) {
                    return Err(IoError::new(
                        ErrorKind::PermissionDenied,
                        "symlink target escapes namespace mount",
                    )
                    .into());
                }
                let target_rel = next.strip_prefix(source_root).unwrap_or(Path::new(""));
                let visible = if target_rel.as_os_str().is_empty() {
                    resolved.mount.target.clone()
                } else {
                    vfs_join(&resolved.mount.target, target_rel)
                };
                if let Some(target_resolved) = self.resolve(&visible)
                    && target_resolved.index != resolved.index
                {
                    return Err(IoError::new(
                        ErrorKind::PermissionDenied,
                        "symlink target crosses namespace mount boundary",
                    )
                    .into());
                }
                current = next;
            }
        }
        Ok(())
    }
}

#[async_trait]
impl FileSystem for NamespaceFs {
    async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        self.read_file_bounded(path, None).await
    }

    async fn read_file_bounded(
        &self,
        path: &Path,
        charge: super::ReadCharge<'_>,
    ) -> Result<Vec<u8>> {
        let path = self.normalized(path)?;
        if self.is_synthetic(&path) {
            return Err(super::fs_errors::is_a_directory());
        }
        let resolved = self.resolve(&path).ok_or_else(Self::outside_read_error)?;
        self.ensure_contained_path(&resolved, true).await?;
        resolved
            .mount
            .fs
            .read_file_bounded(&resolved.source_path, charge)
            .await
    }

    async fn open_reader(&self, path: &Path) -> Result<Option<Box<dyn super::FileReader>>> {
        let path = self.normalized(path)?;
        if self.is_synthetic(&path) {
            return Ok(None);
        }
        let resolved = self.resolve(&path).ok_or_else(Self::outside_read_error)?;
        // Opened first, so a mount without a reader costs no lookups. Nothing
        // is read before the containment check.
        let Some(reader) = resolved.mount.fs.open_reader(&resolved.source_path).await? else {
            return Ok(None);
        };
        self.ensure_contained_path(&resolved, true).await?;
        Ok(Some(reader))
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let resolved = self.resolve_writable(path)?;
        self.ensure_contained_path(&resolved, true).await?;
        resolved
            .mount
            .fs
            .write_file(&resolved.source_path, content)
            .await
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let resolved = self.resolve_writable(path)?;
        self.ensure_contained_path(&resolved, true).await?;
        resolved
            .mount
            .fs
            .append_file(&resolved.source_path, content)
            .await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        let resolved = self.resolve_writable(path)?;
        self.ensure_contained_path(&resolved, false).await?;
        resolved
            .mount
            .fs
            .mkdir(&resolved.source_path, recursive)
            .await
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        let path = self.normalized(path)?;
        if self.is_namespace_node(&path) {
            return Err(Self::outside_write_error());
        }
        let resolved = self.resolve_writable(&path)?;
        self.ensure_contained_path(&resolved, false).await?;
        resolved
            .mount
            .fs
            .remove(&resolved.source_path, recursive)
            .await
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        let path = self.normalized(path)?;
        if self.is_synthetic(&path) {
            return Ok(self.synthetic_metadata.clone());
        }
        let resolved = self.resolve(&path).ok_or_else(Self::outside_read_error)?;
        self.ensure_contained_path(&resolved, true).await?;
        resolved.mount.fs.stat(&resolved.source_path).await
    }

    async fn lstat(&self, path: &Path) -> Result<Metadata> {
        let path = self.normalized(path)?;
        if self.is_synthetic(&path) {
            return Ok(self.synthetic_metadata.clone());
        }
        let resolved = self.resolve(&path).ok_or_else(Self::outside_read_error)?;
        self.ensure_contained_path(&resolved, false).await?;
        resolved.mount.fs.lstat(&resolved.source_path).await
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.read_dir_bounded(path, None).await
    }

    async fn read_dir_bounded(
        &self,
        path: &Path,
        charge: super::ReadCharge<'_>,
    ) -> Result<Vec<DirEntry>> {
        let path = self.normalized(path)?;
        let mut entries = if self.is_synthetic(&path) {
            Vec::new()
        } else {
            let resolved = self.resolve(&path).ok_or_else(Self::outside_read_error)?;
            self.ensure_contained_path(&resolved, true).await?;
            resolved
                .mount
                .fs
                .read_dir_bounded(&resolved.source_path, charge)
                .await?
        };

        for child_path in self.child_mount_paths(&path, charge)? {
            let name = child_path
                .file_name()
                .expect("child mount path has a name")
                .to_string_lossy()
                .into_owned();
            let metadata = self.stat(&child_path).await?;
            if let Some(entry) = entries.iter_mut().find(|entry| entry.name == name) {
                entry.metadata = metadata;
            } else {
                entries.push(DirEntry { name, metadata });
            }
        }
        entries.shared_sort_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        let path = self.normalized(path)?;
        if self.is_synthetic(&path) {
            return Ok(true);
        }
        let Some(resolved) = self.resolve(&path) else {
            return Ok(false);
        };
        self.ensure_contained_path(&resolved, true).await?;
        resolved.mount.fs.exists(&resolved.source_path).await
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let from = self.normalized(from)?;
        let to = self.normalized(to)?;
        if self.is_namespace_node(&from) || self.is_namespace_node(&to) {
            return Err(Self::outside_write_error());
        }
        let from = self.resolve(&from).ok_or_else(Self::outside_write_error)?;
        let to = self.resolve(&to).ok_or_else(Self::outside_write_error)?;
        Self::require_writable(&from)?;
        Self::require_writable(&to)?;
        if from.index != to.index {
            return Err(Self::cross_mount_error());
        }
        self.ensure_contained_path(&from, false).await?;
        self.ensure_contained_path(&to, false).await?;
        from.mount
            .fs
            .rename(&from.source_path, &to.source_path)
            .await
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        let from = self.normalized(from)?;
        let to = self.normalized(to)?;
        if self.is_namespace_node(&to) {
            return Err(Self::outside_write_error());
        }
        if self.is_synthetic(&from) {
            return Err(super::fs_errors::is_a_directory());
        }
        let from = self.resolve(&from).ok_or_else(Self::outside_read_error)?;
        let to = self.resolve(&to).ok_or_else(Self::outside_write_error)?;
        Self::require_writable(&to)?;
        self.ensure_contained_path(&from, true).await?;
        self.ensure_contained_path(&to, true).await?;
        if from.index == to.index {
            return from.mount.fs.copy(&from.source_path, &to.source_path).await;
        }

        let metadata = from.mount.fs.stat(&from.source_path).await?;
        match metadata.file_type {
            FileType::File => {
                let content = from.mount.fs.read_file(&from.source_path).await?;
                to.mount.fs.write_file(&to.source_path, &content).await
            }
            FileType::Symlink => {
                let target = from.mount.fs.read_link(&from.source_path).await?;
                to.mount.fs.symlink(&target, &to.source_path).await
            }
            FileType::Directory => Err(IoError::new(
                ErrorKind::Unsupported,
                "cross-mount directory copy is not supported",
            )
            .into()),
            FileType::Fifo => Err(IoError::new(
                ErrorKind::Unsupported,
                "cross-mount FIFO copy is not supported",
            )
            .into()),
        }
    }

    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        let resolved = self.resolve_writable(link)?;
        self.ensure_contained_path(&resolved, false).await?;
        resolved
            .mount
            .fs
            .symlink(target, &resolved.source_path)
            .await
    }

    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        let path = self.normalized(path)?;
        if self.is_synthetic(&path) {
            return Err(IoError::new(ErrorKind::InvalidInput, "not a symlink").into());
        }
        let resolved = self.resolve(&path).ok_or_else(Self::outside_read_error)?;
        self.ensure_contained_path(&resolved, false).await?;
        resolved.mount.fs.read_link(&resolved.source_path).await
    }

    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        let resolved = self.resolve_writable(path)?;
        self.ensure_contained_path(&resolved, true).await?;
        resolved.mount.fs.chmod(&resolved.source_path, mode).await
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
        let resolved = self.resolve_writable(path)?;
        self.ensure_contained_path(&resolved, true).await?;
        resolved
            .mount
            .fs
            .set_modified_time(&resolved.source_path, time)
            .await
    }
}

#[async_trait]
impl FileSystemExt for NamespaceFs {
    fn usage(&self) -> FsUsage {
        self.mounts
            .iter()
            .fold(FsUsage::default(), |mut total, mount| {
                let usage = mount.fs.usage();
                total.total_bytes += usage.total_bytes;
                total.file_count += usage.file_count;
                total.dir_count += usage.dir_count;
                total
            })
    }

    fn limits(&self) -> FsLimits {
        self.limits.clone()
    }

    async fn mkfifo(&self, path: &Path, mode: u32) -> Result<()> {
        let resolved = self.resolve_writable(path)?;
        self.ensure_contained_path(&resolved, false).await?;
        resolved.mount.fs.mkfifo(&resolved.source_path, mode).await
    }
}

fn validate_mount_path(path: &Path, label: &str) -> Result<PathBuf> {
    if !path.as_os_str().as_encoded_bytes().starts_with(b"/") {
        return Err(IoError::new(
            ErrorKind::InvalidInput,
            format!("{label} must be an absolute POSIX path"),
        )
        .into());
    }
    FsLimits::new()
        .validate_path(path)
        .map_err(|error| IoError::new(ErrorKind::InvalidInput, error.to_string()))?;
    Ok(normalize_path(path))
}

#[cfg(test)]
mod security_tests {
    use super::*;
    use crate::fs::{FollowFs, InMemoryFs, MountableFs, OverlayFs, ReadOnlyFs};

    #[tokio::test]
    async fn namespace_fs_blocks_symlink_escape_on_following_backend() {
        let mem = Arc::new(InMemoryFs::new());
        mem.mkdir(Path::new("/secrets"), false).await.unwrap();
        mem.write_file(Path::new("/secrets/key"), b"top-secret")
            .await
            .unwrap();
        mem.mkdir(Path::new("/sub"), false).await.unwrap();
        mem.write_file(Path::new("/sub/ok.txt"), b"ok")
            .await
            .unwrap();
        mem.symlink(Path::new("/secrets/key"), Path::new("/sub/escape_abs"))
            .await
            .unwrap();
        mem.symlink(Path::new("../secrets/key"), Path::new("/sub/escape_rel"))
            .await
            .unwrap();
        mem.symlink(Path::new("ok.txt"), Path::new("/sub/in_mount"))
            .await
            .unwrap();

        // Backing FS wrapped in FollowFs (just like `Bash::fs()`).
        let following: Arc<dyn FileSystem> = Arc::new(FollowFs::new(mem));
        let ns = NamespaceFs::builder()
            .mount_readwrite_from("/work", following, "/sub")
            .unwrap()
            .build();

        // Normal file & in-mount symlink still work.
        assert_eq!(
            ns.read_file(Path::new("/work/ok.txt")).await.unwrap(),
            b"ok"
        );
        assert_eq!(
            ns.read_file(Path::new("/work/in_mount")).await.unwrap(),
            b"ok"
        );

        // Escaping symlinks are blocked on read and write, while lstat reports Symlink.
        for link in ["/work/escape_abs", "/work/escape_rel"] {
            assert!(ns.read_file(Path::new(link)).await.is_err(), "{link} read");
            assert!(
                ns.write_file(Path::new(link), b"overwrite").await.is_err(),
                "{link} write"
            );
            assert_eq!(
                ns.lstat(Path::new(link)).await.unwrap().file_type,
                FileType::Symlink
            );
        }
    }

    #[tokio::test]
    async fn a_session_sees_links_that_lead_nowhere() {
        let mem = Arc::new(InMemoryFs::new());
        mem.mkdir(Path::new("/sub"), false).await.unwrap();
        for (target, link) in [("loop", "/sub/loop"), ("../out", "/sub/up")] {
            mem.symlink(Path::new(target), Path::new(link))
                .await
                .unwrap();
        }
        mem.write_file(Path::new("/out"), b"secret").await.unwrap();
        let ns = NamespaceFs::builder()
            .mount_readwrite_from("/work", mem, "/sub")
            .unwrap()
            .build();
        let session = FollowFs::new(Arc::new(ns));
        for link in ["/work/loop", "/work/up"] {
            let link = Path::new(link);
            assert_eq!(
                session.lstat(link).await.unwrap().file_type,
                FileType::Symlink
            );
            assert!(session.stat(link).await.is_err());
            assert!(session.read_file(link).await.is_err());
        }
    }

    #[tokio::test]
    async fn wrappers_delegate_lstat_through_follow_fs() {
        let mem = Arc::new(InMemoryFs::new());
        mem.write_file(Path::new("/target.txt"), b"hello")
            .await
            .unwrap();
        mem.symlink(Path::new("/target.txt"), Path::new("/link.txt"))
            .await
            .unwrap();

        let follow: Arc<dyn FileSystem> = Arc::new(FollowFs::new(mem));
        let ro = ReadOnlyFs::new(follow.clone());
        assert_eq!(
            ro.lstat(Path::new("/link.txt")).await.unwrap().file_type,
            FileType::Symlink
        );

        let mountable = MountableFs::new(follow.clone());
        assert_eq!(
            mountable
                .lstat(Path::new("/link.txt"))
                .await
                .unwrap()
                .file_type,
            FileType::Symlink
        );

        let overlay = OverlayFs::new(follow);
        assert_eq!(
            overlay
                .lstat(Path::new("/link.txt"))
                .await
                .unwrap()
                .file_type,
            FileType::Symlink
        );
    }
}
