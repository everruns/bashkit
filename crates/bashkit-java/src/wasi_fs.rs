//! Bashkit filesystem over the WASI directory preopened at `/`.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bashkit::{
    DirEntry, DirListing, FileSystem, FileSystemExt, FileType, FsBackend, FsLimits, FsUsage,
    Metadata, PosixFs, ReadCharge, Result, SearchCapable, VfsEntry, VfsEntryKind, VfsSnapshot,
    WalkOptions, async_trait, normalize_path,
};

unsafe extern "C" {
    #[link_name = "symlink"]
    fn libc_symlink(target: *const std::ffi::c_char, link: *const std::ffi::c_char) -> i32;
}

// `std::os::wasi::fs::symlink_path` is unstable, so go through wasi-libc.
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    // WASI stores only relative targets, resolved from the link's directory.
    let dir = normalize_path(link.parent().unwrap_or(Path::new("/")));
    let target = relative(&normalize_path(&dir.join(target)), &dir);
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

/// Root filesystem: POSIX checks from `PosixFs`, plus snapshot support.
pub struct ZeroRoot(PosixFs<WasiFs>);

impl ZeroRoot {
    pub fn new() -> Arc<Self> {
        Arc::new(Self(PosixFs::new(WasiFs::default())))
    }
}

#[async_trait]
impl FileSystemExt for ZeroRoot {
    fn usage(&self) -> FsUsage {
        self.0.usage()
    }

    fn limits(&self) -> FsLimits {
        self.0.limits()
    }

    fn vfs_snapshot(&self) -> Option<VfsSnapshot> {
        let mut entries = Vec::new();
        self.0
            .backend()
            .walk_into(Path::new("/"), &mut entries)
            .ok()?;
        Some(VfsSnapshot::from_entries(entries))
    }

    fn vfs_restore(&self, snapshot: &VfsSnapshot) -> Result<()> {
        Ok(self.0.backend().restore(snapshot)?)
    }

    async fn mkfifo(&self, path: &Path, mode: u32) -> Result<()> {
        Ok(self.0.backend().mkfifo(&normalize_path(path), mode)?)
    }

    fn backend_kind(&self) -> &'static str {
        "wasi"
    }
}

#[async_trait]
impl FileSystem for ZeroRoot {
    async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        self.0.read_file(path).await
    }

    async fn read_file_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        self.0.read_file_bounded(path, charge).await
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.0.write_file(path, content).await
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.0.append_file(path, content).await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        self.0.mkdir(path, recursive).await
    }

    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        self.0.remove(path, recursive).await
    }

    async fn stat(&self, path: &Path) -> Result<Metadata> {
        self.0.stat(path).await
    }

    async fn lstat(&self, path: &Path) -> Result<Metadata> {
        self.0.lstat(path).await
    }

    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.0.read_dir(path).await
    }

    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        self.0.read_dir_limited(path, max_entries).await
    }

    async fn read_dir_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<DirEntry>> {
        self.0.read_dir_bounded(path, charge).await
    }

    async fn exists(&self, path: &Path) -> Result<bool> {
        self.0.exists(path).await
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.0.rename(from, to).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.0.copy(from, to).await
    }

    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        self.0.symlink(target, link).await
    }

    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        self.0.read_link(path).await
    }

    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        self.0.chmod(path, mode).await
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
        self.0.set_modified_time(path, time).await
    }

    fn as_search_capable(&self) -> Option<&dyn SearchCapable> {
        self.0.as_search_capable()
    }

    async fn walk(&self, root: &Path, opts: WalkOptions) -> Result<Vec<DirListing>> {
        self.0.walk(root, opts).await
    }
}
