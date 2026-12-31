//! Bashkit filesystem over the WASI directory preopened at `/`.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bashkit::{
    DirEntry, DirListing, FileReader, FileSystem, FileSystemExt, FileType, FsBackend,
    FsLimitExceeded, FsLimits, FsUsage, Metadata, PosixFs, ReadCharge, Result, SearchCapable,
    VfsEntry, VfsEntryKind, VfsSnapshot, WalkOptions, async_trait, normalize_path,
};

unsafe extern "C" {
    #[link_name = "symlink"]
    fn libc_symlink(target: *const std::ffi::c_char, link: *const std::ffi::c_char) -> i32;
}

// `std::os::wasi::fs::symlink_path` is unstable, so go through wasi-libc.
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    let target = stored_target(target, link);
    let cstr = |p: &Path| {
        std::ffi::CString::new(p.as_os_str().as_encoded_bytes())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
    };
    let (target, link) = (cstr(&target)?, cstr(link)?);
    if unsafe { libc_symlink(target.as_ptr(), link.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// The target WASI stores for a link: only relative targets, resolved from the link's directory.
fn stored_target(target: &Path, link: &Path) -> PathBuf {
    let dir = normalize_path(link.parent().unwrap_or(Path::new("/")));
    relative(&normalize_path(&dir.join(target)), &dir)
}

/// `path` as seen from the directory `base`, both absolute and normalized.
fn relative(path: &Path, base: &Path) -> PathBuf {
    let common = path
        .components()
        .zip(base.components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: PathBuf = base
        .components()
        .skip(common)
        .map(|_| Component::ParentDir)
        .collect();
    out.extend(path.components().skip(common));
    if out.as_os_str().is_empty() {
        out.push(Component::CurDir);
    }
    out
}

// WASI p1 has no permission bits, so `chmod` modes live here and travel with snapshots.
#[derive(Default)]
pub struct WasiFs {
    modes: Mutex<HashMap<PathBuf, u32>>,
    // FIFOs are plain files, as in Bashkit's in-memory fs.
    fifos: Mutex<HashSet<PathBuf>>,
}

impl WasiFs {
    fn meta(&self, path: &Path) -> std::io::Result<Metadata> {
        let m = std::fs::symlink_metadata(path)?;
        let file_type = if m.is_symlink() {
            FileType::Symlink
        } else if m.is_dir() {
            FileType::Directory
        } else if self.fifos.lock().unwrap().contains(path) {
            FileType::Fifo
        } else {
            FileType::File
        };
        let default_mode = match file_type {
            FileType::Directory => 0o755,
            FileType::Symlink => 0o777,
            _ => 0o644,
        };
        let mode = self.modes.lock().unwrap().get(path).copied();
        Ok(Metadata {
            file_type,
            size: if m.is_dir() { 0 } else { m.len() },
            mode: mode.unwrap_or(default_mode),
            // WASI has no owners: the sandbox user, as in Bashkit's in-memory fs.
            uid: 1000,
            gid: 1000,
            modified: m.modified().unwrap_or(UNIX_EPOCH),
            created: m.created().unwrap_or(UNIX_EPOCH),
        })
    }

    /// Charges each buffer before it is allocated.
    fn read_charged(path: &Path, charge: &(dyn Fn(usize) -> Result<()> + Sync)) -> Result<Vec<u8>> {
        let mut file = std::fs::File::open(path)?;
        let size = usize::try_from(file.metadata()?.len()).unwrap_or(usize::MAX);
        charge(size)?;
        let mut data = Vec::with_capacity(size);
        (&mut file).take(size as u64).read_to_end(&mut data)?;
        // Whatever the file grew by since the stat.
        let mut chunk = [0u8; 8192];
        loop {
            let n = file.read(&mut chunk)?;
            if n == 0 {
                return Ok(data);
            }
            charge(n)?;
            data.reserve_exact(n);
            data.extend_from_slice(&chunk[..n]);
        }
    }

    fn list(
        &self,
        path: &Path,
        max_entries: usize,
        charge: ReadCharge<'_>,
    ) -> Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(path)? {
            if out.len() == max_entries {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "directory entry limit exceeded",
                )
                .into());
            }
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            // The same estimate as Bashkit's own backends.
            if let Some(charge) = charge {
                charge(4 * std::mem::size_of::<DirEntry>() + 4 * name.len())?;
            }
            out.push(DirEntry {
                name,
                metadata: self.meta(&entry.path())?,
            });
        }
        Ok(out)
    }

    fn forget(&self, path: &Path) {
        self.modes
            .lock()
            .unwrap()
            .retain(|p, _| !p.starts_with(path));
        self.fifos.lock().unwrap().retain(|p| !p.starts_with(path));
    }

    fn mkfifo(&self, path: &Path, mode: u32) -> std::io::Result<()> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        self.fifos.lock().unwrap().insert(path.to_path_buf());
        self.modes
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), mode & 0o7777);
        Ok(())
    }

    fn walk_into(&self, dir: &Path, out: &mut Vec<VfsEntry>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let meta = self.meta(&path)?;
            let kind = match meta.file_type {
                FileType::Directory => VfsEntryKind::Directory,
                FileType::Symlink => VfsEntryKind::Symlink {
                    target: std::fs::read_link(&path)?,
                },
                FileType::Fifo => VfsEntryKind::Fifo,
                _ => VfsEntryKind::File {
                    content: std::fs::read(&path)?,
                },
            };
            let is_dir = matches!(kind, VfsEntryKind::Directory);
            out.push(VfsEntry {
                path: path.clone(),
                kind,
                mode: meta.mode,
            });
            if is_dir {
                self.walk_into(&path, out)?;
            }
        }
        Ok(())
    }

    fn restore(&self, snapshot: &VfsSnapshot) -> std::io::Result<()> {
        let mut entries: Vec<&VfsEntry> = snapshot.entries().iter().collect();
        for e in &entries {
            let valid = e.path.is_absolute()
                && e.path
                    .components()
                    .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
            if !valid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid snapshot path: {}", e.path.display()),
                ));
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));

        for entry in std::fs::read_dir("/")? {
            let path = entry?.path();
            if std::fs::symlink_metadata(&path)?.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        }
        let mut modes = self.modes.lock().unwrap();
        let mut fifos = self.fifos.lock().unwrap();
        modes.clear();
        fifos.clear();
        for e in entries {
            match &e.kind {
                VfsEntryKind::Directory if e.path == Path::new("/") => continue,
                VfsEntryKind::Directory => std::fs::create_dir_all(&e.path)?,
                VfsEntryKind::File { content } => std::fs::write(&e.path, content)?,
                VfsEntryKind::Symlink { target } => symlink(target, &e.path)?,
                VfsEntryKind::Fifo => {
                    std::fs::write(&e.path, [])?;
                    fifos.insert(e.path.clone());
                }
            }
            modes.insert(e.path.clone(), e.mode);
        }
        Ok(())
    }
}

/// An open file, read in parts so that a large one does not have to fit in memory.
struct WasiFile {
    file: std::fs::File,
    size: u64,
}

#[async_trait]
impl FileReader for WasiFile {
    async fn read_at(&mut self, offset: u64, max_len: usize) -> Result<Vec<u8>> {
        use std::io::{Seek, SeekFrom};
        let max_len = max_len.min(1 << 20);
        let mut part = Vec::with_capacity(max_len);
        self.file.seek(SeekFrom::Start(offset))?;
        (&mut self.file)
            .take(max_len as u64)
            .read_to_end(&mut part)?;
        Ok(part)
    }

    fn size(&self) -> u64 {
        self.size
    }
}

#[async_trait]
impl FsBackend for WasiFs {
    async fn read(&self, path: &Path) -> Result<Vec<u8>> {
        Ok(std::fs::read(path)?)
    }

    async fn read_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        match charge {
            Some(charge) => Self::read_charged(path, charge),
            None => self.read(path).await,
        }
    }

    async fn open_reader(&self, path: &Path) -> Result<Option<Box<dyn FileReader>>> {
        if !std::fs::symlink_metadata(path)?.is_file() || self.fifos.lock().unwrap().contains(path)
        {
            return Ok(None);
        }
        let file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        Ok(Some(Box::new(WasiFile { file, size })))
    }

    async fn write(&self, path: &Path, content: &[u8]) -> Result<()> {
        Ok(std::fs::write(path, content)?)
    }

    async fn append(&self, path: &Path, content: &[u8]) -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        Ok(file.write_all(content)?)
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        if recursive {
            std::fs::create_dir_all(path)?;
        } else {
            std::fs::create_dir(path)?;
        }
        Ok(())
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_dir() {
            std::fs::remove_file(path)?;
        } else if recursive {
            std::fs::remove_dir_all(path)?;
        } else {
            std::fs::remove_dir(path)?;
        }
        self.forget(path);
        Ok(())
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        Ok(self.meta(path)?)
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.list(path, usize::MAX, None)
    }

    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        self.list(path, max_entries, None)
    }

    async fn read_dir_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<DirEntry>> {
        self.list(path, usize::MAX, charge)
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        Ok(path.try_exists().unwrap_or(false))
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        std::fs::rename(from, to)?;
        let mut modes = self.modes.lock().unwrap();
        let moved: Vec<(PathBuf, u32)> = modes
            .iter()
            .filter_map(|(p, m)| p.strip_prefix(from).ok().map(|rest| (to.join(rest), *m)))
            .collect();
        modes.retain(|p, _| !p.starts_with(from) && !p.starts_with(to));
        modes.extend(moved);
        let mut fifos = self.fifos.lock().unwrap();
        let moved: Vec<PathBuf> = fifos
            .iter()
            .filter_map(|p| p.strip_prefix(from).ok().map(|rest| to.join(rest)))
            .collect();
        fifos.retain(|p| !p.starts_with(from) && !p.starts_with(to));
        fifos.extend(moved);
        Ok(())
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        if std::fs::symlink_metadata(from)?.is_symlink() {
            symlink(&std::fs::read_link(from)?, to)?;
        } else {
            std::fs::copy(from, to)?;
        }
        let mut modes = self.modes.lock().unwrap();
        match modes.get(from).copied() {
            Some(mode) => modes.insert(to.to_path_buf(), mode),
            None => modes.remove(to),
        };
        let mut fifos = self.fifos.lock().unwrap();
        if fifos.contains(from) {
            fifos.insert(to.to_path_buf());
        } else {
            fifos.remove(to);
        }
        Ok(())
    }

    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        Ok(symlink(target, link)?)
    }

    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        Ok(std::fs::read_link(path)?)
    }

    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        std::fs::symlink_metadata(path)?;
        self.modes
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), mode & 0o7777);
        Ok(())
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
        Ok(std::fs::File::open(path)?.set_modified(time)?)
    }
}

/// Bytes, files and directories at `path`, itself included; anything but a directory is a file.
fn tree_usage(path: &Path) -> std::io::Result<FsUsage> {
    let meta = std::fs::symlink_metadata(path)?;
    let mut usage = FsUsage::default();
    if meta.is_dir() {
        usage.dir_count = 1;
        for entry in std::fs::read_dir(path)? {
            let sub = tree_usage(&entry?.path())?;
            usage.total_bytes += sub.total_bytes;
            usage.file_count += sub.file_count;
            usage.dir_count += sub.dir_count;
        }
    } else {
        usage.file_count = 1;
        usage.total_bytes = meta.len();
    }
    Ok(usage)
}

/// `path` and, for a directory, everything under it.
fn subtree(path: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    out.push(path.to_path_buf());
    if std::fs::symlink_metadata(path)?.is_dir() {
        for entry in std::fs::read_dir(path)? {
            subtree(&entry?.path(), out)?;
        }
    }
    Ok(())
}

/// The size of the file at `path`, or `None` when there is none.
fn file_size(path: &Path) -> Option<u64> {
    std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| !m.is_dir())
        .map(|m| m.len())
}

/// Like `file_size`, but through symlinks, as writes and appends follow them.
fn written_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .filter(|m| !m.is_dir())
        .map(|m| m.len())
}

// The same errors as Bashkit's in-memory fs.
fn exceeded(e: FsLimitExceeded) -> bashkit::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string()).into()
}

/// Root filesystem: POSIX checks from `PosixFs`, `FsLimits`, and snapshot support.
pub struct ZeroRoot {
    fs: PosixFs<WasiFs>,
    // THREAT[TM-DOS-160]: `None` only for a caller's root with no limits set.
    limits: Option<FsLimits>,
    // Walked again after `resync`, since the host may change the files between execs.
    usage: Mutex<Option<FsUsage>>,
    // Held from check to usage update, so concurrent jobs cannot pass the same check
    // (`InMemoryFs` holds its entries lock the same way).
    mutating: tokio::sync::Mutex<()>,
}

impl ZeroRoot {
    pub fn new(limits: Option<FsLimits>) -> Arc<Self> {
        Arc::new(Self {
            fs: PosixFs::new(WasiFs::default()),
            limits,
            usage: Mutex::new(None),
            mutating: tokio::sync::Mutex::new(()),
        })
    }

    pub fn resync(&self) {
        *self.usage.lock().unwrap() = None;
    }

    fn current(&self) -> Result<FsUsage> {
        let mut usage = self.usage.lock().unwrap();
        if usage.is_none() {
            let mut root = tree_usage(Path::new("/"))?;
            root.dir_count = root.dir_count.saturating_sub(1);
            *usage = Some(root);
        }
        Ok(usage.clone().unwrap())
    }

    /// Whether checks need the usage, which costs a walk of `/`.
    fn counted(limits: &FsLimits) -> bool {
        limits.max_total_bytes != u64::MAX
            || limits.max_file_count != u64::MAX
            || limits.max_dir_count != u64::MAX
    }

    /// `InMemoryFs` checks every path it is given, reads included.
    fn validate(&self, path: &Path) -> Result<()> {
        match &self.limits {
            Some(limits) => limits.validate_path(path).map_err(exceeded),
            None => Ok(()),
        }
    }

    fn update(&self, f: impl FnOnce(&mut FsUsage)) {
        if let Some(usage) = self.usage.lock().unwrap().as_mut() {
            f(usage);
        }
    }

    fn remove_usage(&self, gone: &FsUsage) {
        self.update(|u| {
            u.total_bytes = u.total_bytes.saturating_sub(gone.total_bytes);
            u.file_count = u.file_count.saturating_sub(gone.file_count);
            u.dir_count = u.dir_count.saturating_sub(gone.dir_count);
        });
    }

    /// Checks one file at `path` going from `old` bytes (`None`: no file) to `new`.
    fn check_file(&self, path: &Path, old: Option<u64>, new: u64) -> Result<()> {
        let Some(limits) = &self.limits else {
            return Ok(());
        };
        limits.validate_path(path).map_err(exceeded)?;
        limits.check_file_size(new).map_err(exceeded)?;
        if !Self::counted(limits) {
            return Ok(());
        }
        let usage = self.current()?;
        if old.is_none() {
            limits
                .check_file_count(usage.file_count)
                .map_err(exceeded)?;
        }
        let total = usage
            .total_bytes
            .saturating_sub(old.unwrap_or(0))
            .saturating_add(new);
        if total > limits.max_total_bytes {
            return Err(std::io::Error::other(format!(
                "filesystem full: {} bytes would exceed {} byte limit",
                total, limits.max_total_bytes
            ))
            .into());
        }
        Ok(())
    }

    fn added_file(&self, old: Option<u64>, new: u64) {
        self.update(|u| {
            u.total_bytes = u.total_bytes.saturating_sub(old.unwrap_or(0)) + new;
            u.file_count += u64::from(old.is_none());
        });
    }

    /// Usage under `path` if checks track it, before it goes away.
    fn usage_at(&self, path: &Path) -> Option<FsUsage> {
        let tracked = self.usage.lock().unwrap().is_some();
        tracked.then(|| tree_usage(path).ok()).flatten()
    }

    /// The whole snapshot against the limits, as `InMemoryFs::restore` checks it.
    fn check_snapshot(&self, snapshot: &VfsSnapshot) -> Result<()> {
        let Some(limits) = &self.limits else {
            return Ok(());
        };
        let (mut total_bytes, mut file_count, mut dir_count) = (0u64, 0u64, 0u64);
        for entry in snapshot.entries() {
            limits.validate_path(&entry.path).map_err(exceeded)?;
            match &entry.kind {
                VfsEntryKind::File { content } => {
                    limits
                        .check_file_size(content.len() as u64)
                        .map_err(exceeded)?;
                    total_bytes = total_bytes.saturating_add(content.len() as u64);
                }
                VfsEntryKind::Directory => dir_count += 1,
                VfsEntryKind::Symlink { target } => {
                    limits.validate_path(target).map_err(exceeded)?;
                    total_bytes = total_bytes.saturating_add(target.as_os_str().len() as u64);
                }
                VfsEntryKind::Fifo => {}
            }
            file_count += u64::from(!matches!(entry.kind, VfsEntryKind::Directory));
        }
        if total_bytes > limits.max_total_bytes {
            return Err(std::io::Error::other("snapshot total bytes exceed limit").into());
        }
        if dir_count > limits.max_dir_count {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "snapshot directory count exceeds limit",
            )
            .into());
        }
        limits
            .check_final_file_count(file_count)
            .map_err(exceeded)?;
        Ok(())
    }
}

#[async_trait]
impl FileSystemExt for ZeroRoot {
    fn usage(&self) -> FsUsage {
        self.current().unwrap_or_default()
    }

    fn limits(&self) -> FsLimits {
        self.limits.clone().unwrap_or_else(FsLimits::unlimited)
    }

    fn vfs_snapshot(&self) -> Option<VfsSnapshot> {
        let mut entries = Vec::new();
        self.fs
            .backend()
            .walk_into(Path::new("/"), &mut entries)
            .ok()?;
        Some(VfsSnapshot::from_entries(entries))
    }

    fn vfs_restore(&self, snapshot: &VfsSnapshot) -> Result<()> {
        self.check_snapshot(snapshot)?;
        let restored = self.fs.backend().restore(snapshot);
        self.resync();
        Ok(restored?)
    }

    async fn mkfifo(&self, path: &Path, mode: u32) -> Result<()> {
        let path = normalize_path(path);
        let _guard = self.mutating.lock().await;
        self.check_file(&path, None, 0)?;
        self.fs.backend().mkfifo(&path, mode)?;
        self.added_file(None, 0);
        Ok(())
    }

    fn backend_kind(&self) -> &'static str {
        "wasi"
    }
}

#[async_trait]
impl FileSystem for ZeroRoot {
    async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        self.validate(&normalize_path(path))?;
        self.fs.read_file(path).await
    }

    async fn read_file_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        self.validate(&normalize_path(path))?;
        self.fs.read_file_bounded(path, charge).await
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let path = normalize_path(path);
        let _guard = self.mutating.lock().await;
        let (old, new) = (written_size(&path), content.len() as u64);
        self.check_file(&path, old, new)?;
        self.fs.write_file(&path, content).await?;
        self.added_file(old, new);
        Ok(())
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let path = normalize_path(path);
        let _guard = self.mutating.lock().await;
        let old = written_size(&path);
        let new = old.unwrap_or(0).saturating_add(content.len() as u64);
        self.check_file(&path, old, new)?;
        self.fs.append_file(&path, content).await?;
        self.added_file(old, new);
        Ok(())
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        let path = normalize_path(path);
        let _guard = self.mutating.lock().await;
        let created = if recursive {
            path.ancestors().take_while(|p| !p.exists()).count() as u64
        } else {
            u64::from(!path.exists())
        };
        if let Some(limits) = &self.limits {
            limits.validate_path(&path).map_err(exceeded)?;
            if created > 0 && Self::counted(limits) {
                let dirs = self.current()?.dir_count;
                limits
                    .check_dir_count(dirs + created - 1)
                    .map_err(exceeded)?;
            }
        }
        self.fs.mkdir(&path, recursive).await?;
        self.update(|u| u.dir_count += created);
        Ok(())
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        let path = normalize_path(path);
        self.validate(&path)?;
        let _guard = self.mutating.lock().await;
        let gone = self.usage_at(&path);
        self.fs.remove(&path, recursive).await?;
        if let Some(gone) = gone {
            self.remove_usage(&gone);
        }
        Ok(())
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        self.validate(&normalize_path(path))?;
        self.fs.stat(path).await
    }

    async fn lstat(&self, path: &Path) -> Result<Metadata> {
        self.validate(&normalize_path(path))?;
        self.fs.lstat(path).await
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.validate(&normalize_path(path))?;
        self.fs.read_dir(path).await
    }

    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        self.validate(&normalize_path(path))?;
        self.fs.read_dir_limited(path, max_entries).await
    }

    async fn read_dir_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<DirEntry>> {
        self.validate(&normalize_path(path))?;
        self.fs.read_dir_bounded(path, charge).await
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        self.validate(&normalize_path(path))?;
        self.fs.exists(path).await
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let (from, to) = (normalize_path(from), normalize_path(to));
        self.validate(&from)?;
        let _guard = self.mutating.lock().await;
        if let Some(limits) = &self.limits {
            // THREAT[TM-DOS-012/013]: a moved directory's descendants get new paths too.
            let mut moved = Vec::new();
            // A missing source fails in the rename itself.
            let _ = subtree(&from, &mut moved);
            for path in moved {
                let suffix = path.strip_prefix(&from).unwrap_or(Path::new(""));
                limits.validate_path(&to.join(suffix)).map_err(exceeded)?;
            }
        }
        let replaced = (from != to).then(|| self.usage_at(&to)).flatten();
        self.fs.rename(&from, &to).await?;
        if let Some(replaced) = replaced {
            self.remove_usage(&replaced);
        }
        Ok(())
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        let (from, to) = (normalize_path(from), normalize_path(to));
        self.validate(&from)?;
        let _guard = self.mutating.lock().await;
        let old = file_size(&to);
        let new = file_size(&from).unwrap_or(0);
        self.check_file(&to, old, new)?;
        self.fs.copy(&from, &to).await?;
        // A copied symlink's target is stored relative to its new place.
        self.added_file(old, file_size(&to).unwrap_or(new));
        Ok(())
    }

    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        let link = normalize_path(link);
        if let Some(limits) = &self.limits {
            limits.validate_path(target).map_err(exceeded)?;
        }
        let _guard = self.mutating.lock().await;
        // WASI stores the target relative to the link: check and count those bytes.
        let stored = stored_target(target, &link).as_os_str().len() as u64;
        self.check_file(&link, None, stored)?;
        self.fs.symlink(target, &link).await?;
        self.added_file(None, file_size(&link).unwrap_or(stored));
        Ok(())
    }

    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        self.validate(&normalize_path(path))?;
        self.fs.read_link(path).await
    }

    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        self.validate(&normalize_path(path))?;
        self.fs.chmod(path, mode).await
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
        self.validate(&normalize_path(path))?;
        self.fs.set_modified_time(path, time).await
    }

    fn as_search_capable(&self) -> Option<&dyn SearchCapable> {
        self.fs.as_search_capable()
    }

    async fn walk(&self, root: &Path, opts: WalkOptions) -> Result<Vec<DirListing>> {
        self.fs.walk(root, opts).await
    }
}
