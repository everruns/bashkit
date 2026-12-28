//! A file opened for writing by a redirect, with its own write position.
//!
//! Decision: the `FileSystem` trait has no open files, only whole-file writes
//! and appends, so the position lives here. Copies of a descriptor (`2>&1`,
//! a job, a child shell) share it; opening the file again gives another one,
//! and `exec > log 2> log` overwrites as it does in bash. A write at the end
//! of the file is an append; any other one reads the file, puts the data in
//! and writes it back.
//!
//! Left out: files are found by name at each write, so after `rm f` or
//! `mv f g` the next write makes a new `f`, where bash goes on in the old
//! file. Two jobs that write *inside* one file through different positions
//! at the same moment may undo each other's write on a slow backend.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::stdin::ShellStdin;
use crate::error::Result;
use crate::fs::{FileSystem, FileType};
use crate::limits::ExecutionBudget;

#[derive(Clone)]
pub(crate) struct OpenFile {
    pub(super) path: PathBuf,
    /// As the script wrote it, for messages.
    pub(super) word: String,
    position: Position,
}

#[derive(Clone)]
enum Position {
    /// `>>`: always the end of the file.
    End,
    At(Arc<AtomicU64>),
    /// `N<>f`: where reading from the same descriptor is, plus what was
    /// written past what there was to read.
    Reading {
        input: ShellStdin,
        opened_len: u64,
        past: Arc<AtomicU64>,
    },
}

impl std::fmt::Debug for OpenFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OpenFile")
    }
}

impl OpenFile {
    pub(super) fn new(path: PathBuf, word: String, append: bool) -> Self {
        let position = if append {
            Position::End
        } else {
            Position::At(Arc::default())
        };
        Self {
            path,
            word,
            position,
        }
    }

    /// `N<>f`, read through `input`.
    pub(super) fn reading(path: PathBuf, word: String, input: ShellStdin) -> Self {
        let opened_len = input.buffered_len() as u64;
        Self {
            path,
            word,
            position: Position::Reading {
                input,
                opened_len,
                past: Arc::default(),
            },
        }
    }

    pub(crate) fn storage_len(&self) -> usize {
        self.path.as_os_str().len() + self.word.len()
    }

    pub(super) fn appends(&self) -> bool {
        matches!(self.position, Position::End)
    }

    /// Whether both are copies of one descriptor.
    pub(super) fn is_same(&self, other: &Self) -> bool {
        self.path == other.path
            && match (&self.position, &other.position) {
                (Position::End, Position::End) => true,
                (Position::At(a), Position::At(b)) => Arc::ptr_eq(a, b),
                (Position::Reading { past: a, .. }, Position::Reading { past: b, .. }) => {
                    Arc::ptr_eq(a, b)
                }
                _ => false,
            }
    }

    /// The position before a write of `len` bytes, and moves it past them.
    pub(super) fn advance(&self, len: usize) -> Option<u64> {
        let len = len as u64;
        match &self.position {
            Position::End => None,
            Position::At(at) => Some(at.fetch_add(len, Ordering::Relaxed)),
            Position::Reading {
                input,
                opened_len,
                past,
            } => {
                let (left, skipped) = input.skip(len);
                let past = past.fetch_add(len - skipped, Ordering::Relaxed);
                Some(opened_len.saturating_sub(left) + past)
            }
        }
    }

    /// Whether a write that was cut off can be done again ([`Self::write_once`]).
    pub(super) fn can_write_again(&self) -> bool {
        !matches!(self.position, Position::Reading { .. })
    }

    /// [`Self::write`] that leaves the position where it was if it fails or
    /// is dropped half-way, so that the same data can be written again.
    pub(super) async fn write_once(
        &self,
        fs: &dyn FileSystem,
        data: &[u8],
        budget: &ExecutionBudget,
    ) -> Result<()> {
        struct Undo<'a>(Option<&'a AtomicU64>, u64);
        impl Drop for Undo<'_> {
            fn drop(&mut self) {
                if let Some(at) = self.0 {
                    at.fetch_sub(self.1, Ordering::Relaxed);
                }
            }
        }
        // The position moves when the write is first polled, as this does.
        let mut undo = Undo(
            match &self.position {
                Position::At(at) => Some(at),
                _ => None,
            },
            data.len() as u64,
        );
        self.write(fs, data, budget).await?;
        undo.0 = None;
        Ok(())
    }

    /// Write `data` at this descriptor's position.
    pub(crate) async fn write(
        &self,
        fs: &dyn FileSystem,
        data: &[u8],
        budget: &ExecutionBudget,
    ) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let Some(at) = self.advance(data.len()) else {
            return fs.append_file(&self.path, data).await;
        };
        // Devices and descriptors have no position.
        if self.path.starts_with(Path::new("/dev")) {
            return fs.append_file(&self.path, data).await;
        }
        let len = match fs.stat(&self.path).await {
            Ok(meta) if matches!(meta.file_type, FileType::File) => meta.size,
            // Gone, or a fifo: nothing to write into.
            _ => return fs.append_file(&self.path, data).await,
        };
        if len == at {
            return fs.append_file(&self.path, data).await;
        }
        // THREAT[TM-DOS-103]: the whole file is held and rewritten for each
        // such write, so it is leased and charged at its full size.
        let end = at.saturating_add(data.len() as u64).max(len);
        let size = usize::try_from(end).unwrap_or(usize::MAX);
        let _lease = budget.lease_bytes(size)?;
        budget.consume_work(1 + end / 1024)?;
        let mut content = if len == 0 {
            Vec::new()
        } else {
            fs.read_file(&self.path).await?
        };
        let start = usize::try_from(at).unwrap_or(usize::MAX);
        // The file was cut meanwhile: what is missing reads as zeros.
        if content.len() < start + data.len() {
            content.resize(start + data.len(), 0);
        }
        content[start..start + data.len()].copy_from_slice(data);
        fs.write_file(&self.path, &content).await
    }
}
