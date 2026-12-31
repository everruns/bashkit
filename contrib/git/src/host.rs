//! What one git command gets from the shell it runs in, with every limit
//! applied here once: files, time, network, output, memory and work.
//!
//! THREAT[TM-GIT-025]: repositories are untrusted input. Everything read is
//! charged to the request before it is kept (`Lease`), and every loop over
//! repository data calls [`Host::tick`], which charges work, notices the
//! deadline and gives other tenants on the same worker a turn.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use bashkit::time::{Instant, SystemTime, UNIX_EPOCH};
use bashkit::{
    CommandInput, CommandOutput, DirEntry, ExecutionBudget, ExecutionBudgetLease, FileReader,
    FileSystem, Metadata, vfs_join,
};

use crate::error::{GitError, Res, bail, fatal};

/// Host settings of the command. See [`crate::Git`].
#[derive(Clone, Debug)]
pub(crate) struct Settings {
    pub(crate) author: Option<(String, String)>,
    pub(crate) max_object_bytes: u64,
    pub(crate) cache_bytes: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            author: None,
            max_object_bytes: 16 << 20,
            cache_bytes: 6 << 20,
        }
    }
}

/// Bytes kept in memory, counted against the request until dropped.
#[derive(Debug, Default)]
pub(crate) struct Lease(#[allow(dead_code)] Option<ExecutionBudgetLease>);

/// Where output goes: straight to the shell, or into the result of a plan.
pub(crate) enum Sink {
    Live(CommandOutput),
    Held,
}

struct Stream {
    sink: Sink,
    /// Shared between a command and its copies with another directory.
    buffer: Arc<Mutex<(Vec<u8>, Vec<Lease>)>>,
}

const FLUSH_AT: usize = 32 * 1024;

pub(crate) struct Host {
    pub(crate) fs: Arc<dyn FileSystem>,
    pub(crate) cwd: PathBuf,
    pub(crate) env: HashMap<String, String>,
    pub(crate) settings: Settings,
    #[cfg(feature = "http_client")]
    pub(crate) http: Option<Arc<bashkit::HttpClient>>,
    pub(crate) stdin: Mutex<Option<CommandInput>>,
    now: SystemTime,
    budget: Option<ExecutionBudget>,
    out: Stream,
    err: Stream,
    /// Output kept for the command itself, the innermost last.
    captures: Arc<Mutex<Vec<Capture>>>,
    pending_work: AtomicU64,
    last_yield: Mutex<Instant>,
    serial: AtomicU32,
    /// Set when this command can start others.
    pub(crate) slot: Option<Arc<crate::plan::Slot>>,
}

/// Output that is held back.
#[derive(Default)]
struct Capture {
    bytes: Vec<u8>,
    leases: Vec<Lease>,
    /// What goes to stderr, too.
    all: bool,
}

pub(crate) struct Parts {
    pub(crate) fs: Arc<dyn FileSystem>,
    pub(crate) cwd: PathBuf,
    pub(crate) env: HashMap<String, String>,
    pub(crate) settings: Settings,
    #[cfg(feature = "http_client")]
    pub(crate) http: Option<Arc<bashkit::HttpClient>>,
    pub(crate) stdin: Option<CommandInput>,
    pub(crate) now: SystemTime,
    pub(crate) budget: Option<ExecutionBudget>,
    pub(crate) out: Sink,
    pub(crate) err: Sink,
}

/// A lock that a panic elsewhere cannot poison for good.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn cannot_create(path: &Path, error: bashkit::Error) -> GitError {
    match error {
        bashkit::Error::Io(e) if e.kind() != std::io::ErrorKind::BrokenPipe => {
            fatal!(
                "Unable to create '{}': {}",
                path.display(),
                crate::error::reason(&e)
            )
        }
        other => other.into(),
    }
}

impl Host {
    pub(crate) fn new(parts: Parts) -> Self {
        let stream = |sink| Stream {
            sink,
            buffer: Arc::default(),
        };
        Self {
            fs: parts.fs,
            cwd: parts.cwd,
            env: parts.env,
            settings: parts.settings,
            #[cfg(feature = "http_client")]
            http: parts.http,
            stdin: Mutex::new(parts.stdin),
            now: parts.now,
            budget: parts.budget,
            out: stream(parts.out),
            err: stream(parts.err),
            captures: Arc::default(),
            pending_work: AtomicU64::new(0),
            last_yield: Mutex::new(Instant::now()),
            serial: AtomicU32::new(0),
            slot: None,
        }
    }

    // ---- limits ----

    /// Charge `units` of work. Called from every loop over repository data.
    pub(crate) async fn tick(&self, units: u64) -> Res<()> {
        let pending = self.pending_work.fetch_add(units, Ordering::Relaxed) + units;
        if pending < 256 {
            return Ok(());
        }
        self.pending_work.store(0, Ordering::Relaxed);
        if let Some(budget) = &self.budget {
            budget
                .consume_work(pending)
                .map_err(|e| GitError::Shell(e.into()))?;
        }
        let due = {
            let mut last = lock(&self.last_yield);
            let due = last.elapsed().as_millis() >= 2;
            if due {
                *last = Instant::now();
            }
            due
        };
        if due {
            YieldNow(false).await;
        }
        Ok(())
    }

    /// Count `bytes` as held in memory until the lease drops.
    pub(crate) fn lease(&self, bytes: usize) -> Res<Lease> {
        match &self.budget {
            Some(budget) => Ok(Lease(Some(
                budget
                    .lease_bytes(bytes)
                    .map_err(|e| GitError::Shell(e.into()))?,
            ))),
            None => Ok(Lease(None)),
        }
    }

    fn charge_input(&self, bytes: usize) -> bashkit::Result<()> {
        if let Some(budget) = &self.budget {
            budget.consume_input(bytes)?;
        }
        Ok(())
    }

    #[cfg(feature = "http_client")]
    /// Charge bytes that came in some other way than a file.
    pub(crate) fn received(&self, bytes: usize) -> Res<()> {
        Ok(self.charge_input(bytes)?)
    }

    // ---- time ----

    /// Seconds since 1970, on the clock of the script.
    pub(crate) fn now(&self) -> i64 {
        epoch(self.now).0
    }

    pub(crate) fn var(&self, name: &str) -> Option<&str> {
        self.env.get(name).map(String::as_str)
    }

    /// Whether a variable switches something on.
    pub(crate) fn is_yes(&self, name: &str) -> bool {
        self.var(name).and_then(crate::config::parse_bool) == Some(true)
    }

    /// `var`, without the empty value.
    pub(crate) fn var_set(&self, name: &str) -> Option<&str> {
        self.var(name).filter(|v| !v.is_empty())
    }

    // ---- output ----

    pub(crate) async fn out(&self, bytes: impl AsRef<[u8]>) -> Res<()> {
        self.emit(&self.out, bytes.as_ref()).await
    }

    pub(crate) async fn err(&self, bytes: impl AsRef<[u8]>) -> Res<()> {
        // Keep the order between the two streams.
        self.flush_stream(&self.out).await?;
        self.emit(&self.err, bytes.as_ref()).await?;
        self.flush_stream(&self.err).await
    }

    /// Keep what goes to stdout, until `end_capture`.
    pub(crate) fn capture(&self) {
        lock(&self.captures).push(Capture::default());
    }

    /// The same with what goes to stderr.
    pub(crate) fn capture_all(&self) {
        lock(&self.captures).push(Capture {
            all: true,
            ..Default::default()
        });
    }

    pub(crate) fn end_capture(&self) -> Vec<u8> {
        lock(&self.captures)
            .pop()
            .map(|c| c.bytes)
            .unwrap_or_default()
    }

    async fn emit(&self, stream: &Stream, bytes: &[u8]) -> Res<()> {
        if let Some(held) = lock(&self.captures).last_mut()
            && (held.all || std::ptr::eq(stream, &self.out))
        {
            held.leases.push(self.lease(bytes.len())?);
            held.bytes.extend_from_slice(bytes);
            return Ok(());
        }
        let full = {
            let mut buffer = lock(&stream.buffer);
            if matches!(stream.sink, Sink::Held) {
                buffer.1.push(self.lease(bytes.len())?);
            }
            buffer.0.extend_from_slice(bytes);
            buffer.0.len() >= FLUSH_AT
        };
        if full {
            self.flush_stream(stream).await?;
        }
        Ok(())
    }

    async fn flush_stream(&self, stream: &Stream) -> Res<()> {
        let Sink::Live(output) = &stream.sink else {
            return Ok(());
        };
        let bytes = std::mem::take(&mut lock(&stream.buffer).0);
        if !bytes.is_empty() {
            output.write_all(&bytes).await?;
        }
        Ok(())
    }

    pub(crate) async fn flush(&self) -> Res<()> {
        self.flush_stream(&self.out).await?;
        self.flush_stream(&self.err).await
    }

    /// Output that was held: (stdout, stderr).
    pub(crate) fn take_held(&self) -> (Vec<u8>, Vec<u8>) {
        let out = std::mem::take(&mut *lock(&self.out.buffer)).0;
        let err = std::mem::take(&mut *lock(&self.err.buffer)).0;
        (out, err)
    }

    /// All of standard input.
    pub(crate) async fn read_stdin(&self) -> Res<Vec<u8>> {
        let input = lock(&self.stdin).take();
        let Some(input) = input else {
            return Ok(Vec::new());
        };
        let mut all = Vec::new();
        let mut leases = Vec::new();
        while let Some(chunk) = input.read_chunk().await? {
            leases.push(self.lease(chunk.len())?);
            all.extend_from_slice(&chunk);
        }
        Ok(all)
    }

    // ---- files ----

    /// An absolute path for an argument of the user.
    pub(crate) fn resolve(&self, path: &str) -> PathBuf {
        resolve(&self.cwd, path)
    }

    /// `None`: there is nothing at `path`.
    pub(crate) async fn read_opt(&self, path: &Path) -> Res<Option<Vec<u8>>> {
        let result = if self.budget.is_some() {
            let charge = |bytes: usize| self.charge_input(bytes);
            self.fs.read_file_bounded(path, Some(&charge)).await
        } else {
            self.fs.read_file(path).await
        };
        let result = match result {
            // A backend that cannot charge before it reads.
            Err(bashkit::Error::Io(e)) if e.kind() == std::io::ErrorKind::Unsupported => {
                let bytes = self.fs.read_file(path).await;
                if let Ok(bytes) = &bytes {
                    self.charge_input(bytes.len())?;
                }
                bytes
            }
            // More than a file system hands out at once: an index of 90,000 files
            // is that large. In parts it is charged and leased like the rest.
            Err(bashkit::Error::Io(e)) if e.kind() == std::io::ErrorKind::FileTooLarge => {
                match self.read_in_parts(path).await? {
                    Some(bytes) => Ok(bytes),
                    None => Err(e.into()),
                }
            }
            other => other,
        };
        self.tick(4).await?;
        match result {
            Ok(bytes) => Ok(Some(bytes)),
            Err(bashkit::Error::Io(e)) if is_missing(&e) => Ok(None),
            Err(bashkit::Error::Io(e)) => bail!(
                "unable to read '{}': {}",
                path.display(),
                crate::error::reason(&e)
            ),
            Err(e) => Err(e.into()),
        }
    }

    /// `None`: this file system reads only whole files.
    async fn read_in_parts(&self, path: &Path) -> Res<Option<Vec<u8>>> {
        let Ok(Some(mut reader)) = self.fs.open_reader(path).await else {
            return Ok(None);
        };
        let _lease = self.lease(reader.size() as usize)?;
        let mut bytes = Vec::new();
        loop {
            let part = reader.read_at(bytes.len() as u64, 1 << 20).await?;
            if part.is_empty() {
                return Ok(Some(bytes));
            }
            self.charge_input(part.len())?;
            bytes.extend_from_slice(&part);
        }
    }

    pub(crate) async fn read(&self, path: &Path) -> Res<Vec<u8>> {
        self.read_opt(path).await?.ok_or_else(|| {
            fatal!(
                "could not open '{}' for reading: No such file or directory",
                path.display()
            )
        })
    }

    /// What is at `path`, behind symlinks.
    pub(crate) async fn stat(&self, path: &Path) -> Res<Option<Metadata>> {
        self.tick(2).await?;
        match self.fs.stat(path).await {
            Ok(meta) => Ok(Some(meta)),
            Err(bashkit::Error::Io(e)) if is_missing(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// `None`: there is nothing at `path`. Does not follow a symlink.
    pub(crate) async fn lstat(&self, path: &Path) -> Res<Option<Metadata>> {
        self.tick(2).await?;
        match self.fs.lstat(path).await {
            Ok(meta) => Ok(Some(meta)),
            Err(bashkit::Error::Io(e)) if is_missing(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) async fn is_dir(&self, path: &Path) -> Res<bool> {
        self.tick(2).await?;
        match self.fs.stat(path).await {
            Ok(meta) => Ok(meta.file_type.is_dir()),
            Err(bashkit::Error::Io(_)) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) async fn is_file(&self, path: &Path) -> Res<bool> {
        self.tick(2).await?;
        match self.fs.stat(path).await {
            Ok(meta) => Ok(meta.file_type.is_file()),
            Err(bashkit::Error::Io(_)) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) async fn exists(&self, path: &Path) -> Res<bool> {
        Ok(self.lstat(path).await?.is_some())
    }

    /// Entries in name order. Empty when there is no such directory.
    /// The path without symlinks. What does not exist stays as it is.
    pub(crate) async fn real_path(&self, path: &Path) -> Res<PathBuf> {
        let mut out = PathBuf::from("/");
        let mut rest: Vec<std::ffi::OsString> = path.iter().rev().map(Into::into).collect();
        let mut links = 0;
        while let Some(part) = rest.pop() {
            if part == "/" || part == "." {
                continue;
            }
            if part == ".." {
                out.pop();
                continue;
            }
            let next = out.join(&part);
            self.tick(1).await?;
            match self.fs.read_link(&next).await {
                Ok(target) if links < 40 => {
                    links += 1;
                    if target.has_root() {
                        out = PathBuf::from("/");
                    }
                    rest.extend(target.iter().rev().map(std::ffi::OsString::from));
                }
                _ => out = next,
            }
        }
        Ok(out)
    }

    pub(crate) async fn list(&self, path: &Path) -> Res<Vec<DirEntry>> {
        let mut entries = match self.fs.read_dir(path).await {
            Ok(entries) => entries,
            Err(bashkit::Error::Io(e)) if is_missing(&e) => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        self.tick(2 + entries.len() as u64).await?;
        entries.retain(|e| e.name != "." && e.name != "..");
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub(crate) async fn mkdirs(&self, path: &Path) -> Res<()> {
        self.tick(4).await?;
        match self.fs.mkdir(path, true).await {
            Err(bashkit::Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            other => other.map_err(|e| cannot_create(path, e)),
        }
    }

    /// Write a file, making its directory if that is missing.
    pub(crate) async fn write(&self, path: &Path, content: &[u8]) -> Res<()> {
        self.tick(8 + content.len() as u64 / 1024).await?;
        match self.fs.write_file(path, content).await {
            Err(bashkit::Error::Io(e)) if is_missing(&e) => {
                if let Some(parent) = path.parent() {
                    self.mkdirs(parent).await?;
                }
                self.fs
                    .write_file(path, content)
                    .await
                    .map_err(|e| cannot_create(path, e))
            }
            other => other.map_err(|e| cannot_create(path, e)),
        }
    }

    /// Replace a file in one step, so that a reader, or git on the other side
    /// of a mount, never sees half of it.
    pub(crate) async fn replace(&self, path: &Path, content: &[u8]) -> Res<()> {
        let temp = self.temp_beside(path);
        self.write(&temp, content).await?;
        self.rename(&temp, path).await
    }

    pub(crate) fn temp_beside(&self, path: &Path) -> PathBuf {
        let n = self.serial.fetch_add(1, Ordering::Relaxed);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let dir = path.parent().unwrap_or(Path::new("/"));
        vfs_join(dir, format!("tmp_{}_{n}_{name}", self.now()))
    }

    /// Change a file that real git locks: take `path.lock`, write, rename.
    pub(crate) async fn replace_locked(&self, path: &Path, content: &[u8]) -> Res<()> {
        let lock = with_suffix(path, ".lock");
        if self.exists(&lock).await? {
            bail!(
                "Unable to create '{}': File exists.\n\n\
                 Another git process seems to be running in this repository, or the lock file may be stale",
                lock.display()
            );
        }
        self.write(&lock, content).await?;
        if let Err(e) = self.rename(&lock, path).await {
            let _ = self.fs.remove(&lock, false).await;
            return Err(e);
        }
        Ok(())
    }

    pub(crate) async fn rename(&self, from: &Path, to: &Path) -> Res<()> {
        self.tick(4).await?;
        Ok(self.fs.rename(from, to).await?)
    }

    pub(crate) async fn append(&self, path: &Path, content: &[u8]) -> Res<()> {
        self.tick(4).await?;
        match self.fs.append_file(path, content).await {
            Err(bashkit::Error::Io(e)) if is_missing(&e) => self.write(path, content).await,
            other => other.map_err(|e| cannot_create(path, e)),
        }
    }

    /// Remove a file. Nothing there is not an error.
    pub(crate) async fn remove(&self, path: &Path) -> Res<()> {
        self.tick(4).await?;
        match self.fs.remove(path, false).await {
            Err(bashkit::Error::Io(e)) if is_missing(&e) => Ok(()),
            other => Ok(other?),
        }
    }

    pub(crate) async fn remove_all(&self, path: &Path) -> Res<()> {
        self.tick(8).await?;
        match self.fs.remove(path, true).await {
            Err(bashkit::Error::Io(e)) if is_missing(&e) => Ok(()),
            other => Ok(other?),
        }
    }

    /// Remove directories from `dir` up that became empty, but not `top`.
    pub(crate) async fn prune_empty(&self, dir: &Path, top: &Path) -> Res<()> {
        let mut dir = dir.to_path_buf();
        while dir != top && dir.starts_with(top) {
            if !self.is_dir(&dir).await? || !self.list(&dir).await?.is_empty() {
                break;
            }
            if self.fs.remove(&dir, false).await.is_err() {
                break;
            }
            if !dir.pop() {
                break;
            }
        }
        Ok(())
    }

    /// Open a file to read parts of it.
    pub(crate) async fn open(
        self: &Arc<Self>,
        path: &Path,
        access: Access,
    ) -> Res<Option<PartFile>> {
        self.tick(4).await?;
        let reader = match self.fs.open_reader(path).await {
            Ok(reader) => reader,
            Err(bashkit::Error::Io(_)) => None,
            Err(e) => return Err(e.into()),
        };
        let (source, size) = match reader {
            Some(reader) => {
                let size = reader.size();
                (Source::Reader(Mutex::new(Some(reader))), size)
            }
            None => {
                let Some(bytes) = self.read_opt(path).await? else {
                    return Ok(None);
                };
                let lease = self.lease(bytes.len())?;
                let size = bytes.len() as u64;
                (Source::Memory(bytes, lease), size)
            }
        };
        Ok(Some(PartFile {
            host: self.clone(),
            source,
            size,
            block: access as u64,
            blocks: Mutex::default(),
        }))
    }
}

enum Source {
    Memory(Vec<u8>, #[allow(dead_code)] Lease),
    /// Taken out while a read is under way: a command reads one part at a time.
    Reader(Mutex<Option<Box<dyn FileReader>>>),
}

/// A file read in parts, with the last blocks kept.
pub(crate) struct PartFile {
    host: Arc<Host>,
    source: Source,
    pub(crate) size: u64,
    block: u64,
    blocks: Mutex<Blocks>,
}

#[derive(Default)]
struct Blocks {
    by_start: HashMap<u64, (u64, Arc<Vec<u8>>, Lease)>,
    clock: u64,
}

/// How a file is read: the size of a block, and how many are kept.
#[derive(Clone, Copy)]
pub(crate) enum Access {
    /// One place, then another far away, as in an index by hash.
    Scattered = 4 * 1024,
    /// Mostly forward.
    Runs = 64 * 1024,
}

const KEPT_BYTES: usize = 4 << 20;

impl PartFile {
    /// Up to `len` bytes from `offset`. Fewer only at the end of the file.
    pub(crate) async fn read(&self, offset: u64, len: usize) -> Res<Vec<u8>> {
        let end = offset.saturating_add(len as u64).min(self.size);
        if offset >= end {
            return Ok(Vec::new());
        }
        if let Source::Memory(bytes, _) = &self.source {
            return Ok(bytes[offset as usize..end as usize].to_vec());
        }
        let mut out = Vec::with_capacity((end - offset) as usize);
        let mut at = offset;
        while at < end {
            let start = at / self.block * self.block;
            let block = self.block_at(start).await?;
            let from = (at - start) as usize;
            let to = ((end - start) as usize).min(block.len());
            if from >= to {
                bail!("file ended early while it was read");
            }
            out.extend_from_slice(&block[from..to]);
            at = start + to as u64;
        }
        Ok(out)
    }

    pub(crate) async fn read_exact(&self, offset: u64, len: usize) -> Res<Vec<u8>> {
        let bytes = self.read(offset, len).await?;
        if bytes.len() != len {
            bail!("file ended early while it was read");
        }
        Ok(bytes)
    }

    async fn block_at(&self, start: u64) -> Res<Arc<Vec<u8>>> {
        let Source::Reader(slot) = &self.source else {
            bail!("no reader");
        };
        {
            let mut blocks = lock(&self.blocks);
            blocks.clock += 1;
            let clock = blocks.clock;
            if let Some(entry) = blocks.by_start.get_mut(&start) {
                entry.0 = clock;
                return Ok(entry.1.clone());
            }
        }
        let want = self.block.min(self.size - start) as usize;
        let mut reader = lock(slot).take().ok_or_else(|| fatal!("file is busy"))?;
        let mut bytes = Vec::new();
        let result = loop {
            match reader
                .read_at(start + bytes.len() as u64, want - bytes.len())
                .await
            {
                Ok(part) if part.is_empty() => break Ok(()),
                Ok(part) => bytes.extend_from_slice(&part),
                Err(e) => break Err(e),
            }
            if bytes.len() >= want {
                break Ok(());
            }
        };
        *lock(slot) = Some(reader);
        result?;
        self.host.charge_input(bytes.len())?;
        self.host.tick(8).await?;
        let lease = self.host.lease(bytes.len())?;
        let bytes = Arc::new(bytes);
        let mut blocks = lock(&self.blocks);
        let kept = KEPT_BYTES / self.block as usize;
        if blocks.by_start.len() >= kept {
            let mut ages: Vec<_> = blocks.by_start.iter().map(|(k, v)| (v.0, *k)).collect();
            ages.sort_unstable();
            for (_, key) in ages.into_iter().take(kept / 4) {
                blocks.by_start.remove(&key);
            }
        }
        let clock = blocks.clock;
        blocks.by_start.insert(start, (clock, bytes.clone(), lease));
        Ok(bytes)
    }
}

/// Lets the executor run something else once.
struct YieldNow(bool);

impl std::future::Future for YieldNow {
    type Output = ();
    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if self.0 {
            return std::task::Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    }
}

pub(crate) fn is_missing(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Seconds and nanoseconds since 1970.
pub(crate) fn epoch(time: SystemTime) -> (i64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => (-(e.duration().as_secs() as i64), 0),
    }
}

pub(crate) fn resolve(cwd: &Path, path: &str) -> PathBuf {
    bashkit::normalize_path(&vfs_join(cwd, path))
}

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

impl Host {
    /// The same command in another directory (`git -C`).
    pub(crate) fn at(&self, cwd: PathBuf) -> Self {
        let share = |stream: &Stream| Stream {
            sink: match &stream.sink {
                Sink::Live(out) => Sink::Live(out.clone()),
                Sink::Held => Sink::Held,
            },
            buffer: stream.buffer.clone(),
        };
        Self {
            fs: self.fs.clone(),
            cwd,
            env: self.env.clone(),
            settings: self.settings.clone(),
            #[cfg(feature = "http_client")]
            http: self.http.clone(),
            stdin: Mutex::new(lock(&self.stdin).clone()),
            now: self.now,
            budget: self.budget.clone(),
            out: share(&self.out),
            err: share(&self.err),
            captures: self.captures.clone(),
            pending_work: AtomicU64::new(0),
            last_yield: Mutex::new(Instant::now()),
            serial: AtomicU32::new(0),
            slot: self.slot.clone(),
        }
    }

    /// The same command, looking at another repository: variables that
    /// describe this one do not count there.
    pub(crate) fn elsewhere(&self, cwd: PathBuf) -> Self {
        let mut this = self.at(cwd);
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
            "GIT_PREFIX",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
        ] {
            this.env.remove(name);
        }
        this
    }

    /// The same command with other environment variables.
    pub(crate) fn with_env(&self, more: &[(&str, &str)]) -> Self {
        let mut this = self.at(self.cwd.clone());
        this.env
            .extend(more.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        this
    }
}
