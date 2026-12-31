//! The container's root without the shell's own program.
//!
//! Every command is part of this one program, and the interpreter shows a stub
//! for each in `/bin`. Only `sh` exists as a real file there, a machine program
//! that an interpreter cannot run: hidden, it gets its stub like the others, so
//! `/bin/sh -c ...` and `#!/bin/sh` start a child shell.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use bashkit::{
    DirEntry, FileReader, FsBackend, FsLimits, FsUsage, Metadata, ReadCharge, Result, async_trait,
};

pub struct Root {
    real: Box<dyn FsBackend>,
    shell: PathBuf,
}

impl Root {
    pub fn new(real: impl FsBackend + 'static, shell: PathBuf) -> Self {
        Self {
            real: Box::new(real),
            shell,
        }
    }

    fn visible(&self, path: &Path) -> Result<()> {
        if path == self.shell {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into());
        }
        Ok(())
    }

    /// The shell cannot be replaced from inside: `docker exec` needs it.
    fn writable(&self, path: &Path) -> Result<()> {
        if path == self.shell {
            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into());
        }
        Ok(())
    }

    fn without_shell(&self, dir: &Path, mut entries: Vec<DirEntry>) -> Vec<DirEntry> {
        if self.shell.parent() == Some(dir) {
            entries.retain(|e| Some(e.name.as_ref()) != self.shell.file_name());
        }
        entries
    }
}

#[async_trait]
impl FsBackend for Root {
    async fn read(&self, path: &Path) -> Result<Vec<u8>> {
        self.visible(path)?;
        self.real.read(path).await
    }
    async fn read_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<u8>> {
        self.visible(path)?;
        self.real.read_bounded(path, charge).await
    }
    async fn open_reader(&self, path: &Path) -> Result<Option<Box<dyn FileReader>>> {
        self.visible(path)?;
        self.real.open_reader(path).await
    }
    async fn write(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.writable(path)?;
        match self.real.write(path, content).await {
            // `RealFs` puts a new file in the place of the old one. That cannot be
            // done to a file that is a mount of its own (`-v file:/file`), nor in
            // a directory where the user may change files but not add any.
            Err(bashkit::Error::Io(e))
                if matches!(
                    e.kind(),
                    ErrorKind::ResourceBusy | ErrorKind::PermissionDenied
                ) =>
            {
                let mut old = std::fs::OpenOptions::new();
                let file = old.write(true).truncate(true).open(path);
                Ok(file.and_then(|mut f| f.write_all(content)).map_err(|_| e)?)
            }
            result => result,
        }
    }
    async fn append(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.writable(path)?;
        self.real.append(path, content).await
    }
    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        self.writable(path)?;
        self.real.mkdir(path, recursive).await
    }
    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        self.writable(path)?;
        self.real.remove(path, recursive).await
    }
    async fn stat(&self, path: &Path) -> Result<Metadata> {
        self.visible(path)?;
        #[allow(unused_mut)]
        let mut stat = self.real.stat(path).await?;
        // WASI does not tell permissions, and `./script` needs them.
        #[cfg(target_os = "wasi")]
        if stat.file_type.is_file() && stat.mode & 0o111 == 0 && is_script(path) {
            stat.mode |= 0o111;
        }
        Ok(stat)
    }
    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        Ok(self.without_shell(path, self.real.read_dir(path).await?))
    }
    async fn read_dir_limited(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>> {
        let entries = self.real.read_dir_limited(path, max_entries).await?;
        Ok(self.without_shell(path, entries))
    }
    async fn read_dir_bounded(&self, path: &Path, charge: ReadCharge<'_>) -> Result<Vec<DirEntry>> {
        let entries = self.real.read_dir_bounded(path, charge).await?;
        Ok(self.without_shell(path, entries))
    }
    async fn exists(&self, path: &Path) -> Result<bool> {
        Ok(path != self.shell && self.real.exists(path).await?)
    }
    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.visible(from)?;
        self.writable(to)?;
        self.real.rename(from, to).await
    }
    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.visible(from)?;
        self.writable(to)?;
        self.real.copy(from, to).await
    }
    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        self.writable(link)?;
        self.real.symlink(target, link).await
    }
    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        self.visible(path)?;
        self.real.read_link(path).await
    }
    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        self.writable(path)?;
        self.real.chmod(path, mode).await
    }
    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> Result<()> {
        self.writable(path)?;
        self.real.set_modified_time(path, time).await
    }
    fn usage(&self) -> FsUsage {
        self.real.usage()
    }
    fn limits(&self) -> FsLimits {
        self.real.limits()
    }
}

#[cfg(target_os = "wasi")]
fn is_script(path: &Path) -> bool {
    use std::io::Read;
    let mut start = [0; 2];
    std::fs::File::open(path).is_ok_and(|mut f| f.read_exact(&mut start).is_ok()) && start == *b"#!"
}
