//! Files opened to be read in parts.
//!
//! Important decision: an open handle, not a `read_range(path, ..)` call. A
//! command that reads a file in several steps must see one file, also when
//! another command replaces it meanwhile (`sed -i` while a loop reads it),
//! and a path would be looked up and checked again for every part.
//!
//! Files of up to [`IN_PARTS_ABOVE`] bytes are still read whole: that takes
//! one step and little memory.

use async_trait::async_trait;

use super::FileSystem;
use crate::error::Result;
use crate::limits::{BudgetedBytes, ExecutionBudget};
use std::path::Path;

/// A file opened by [`FileSystem::open_reader`].
///
/// It stays the file that was opened when the path is replaced or removed.
#[async_trait]
pub trait FileReader: Send + Sync {
    /// Read up to `max_len` bytes from `offset` on. Fewer may come back, but
    /// none only at the end of the file (or for a `max_len` of 0).
    ///
    /// Implementations bound what they allocate themselves: `max_len` may be
    /// far larger than the file.
    async fn read_at(&mut self, offset: u64, max_len: usize) -> Result<Vec<u8>>;

    /// Size of the file when it was opened. It may have changed since, so do
    /// not rely on it to find the end.
    fn size(&self) -> u64;
}

/// Largest file a backend that can read in parts should still leave to
/// `read_file`.
#[cfg_attr(not(feature = "realfs"), allow(dead_code))]
pub(crate) const IN_PARTS_ABOVE: u64 = 1 << 20;

/// Bytes a command reads at a time.
pub(crate) const PART_BYTES: usize = 64 * 1024;

/// An open file and the position of its next read, charged to the run that
/// reads it.
pub(crate) struct FileParts {
    reader: Box<dyn FileReader>,
    pub(crate) pos: u64,
    budget: Option<ExecutionBudget>,
}

impl FileParts {
    /// The input of a run, which the host reads when the script asks.
    pub(crate) fn of_input(reader: Box<dyn FileReader>, budget: &ExecutionBudget) -> Self {
        Self {
            reader,
            pos: 0,
            budget: Some(budget.clone()),
        }
    }

    /// `None`: read `path` whole. That also reports what is wrong with it.
    pub(crate) async fn open(
        fs: &dyn FileSystem,
        path: &Path,
        budget: Option<&ExecutionBudget>,
    ) -> Result<Option<Self>> {
        let open = fs.open_reader(path);
        let opened = match budget {
            Some(budget) => budget.run(open).await?,
            None => open.await,
        };
        Ok(opened.ok().flatten().map(|reader| Self {
            reader,
            pos: 0,
            budget: budget.cloned(),
        }))
    }

    pub(crate) fn size(&self) -> u64 {
        self.reader.size()
    }

    /// The next part, empty at the end of the file.
    // THREAT[TM-DOS-096]: a file read in parts is not bounded by
    // `max_file_size`, so every part counts against the run's input.
    pub(crate) async fn read(&mut self, max_len: usize) -> Result<Vec<u8>> {
        let read = self.reader.read_at(self.pos, max_len.min(PART_BYTES));
        let part = match &self.budget {
            Some(budget) => {
                let part = budget.run(read).await??;
                budget.consume_input(part.len())?;
                budget.consume_work(1 + part.len().div_ceil(1024) as u64)?;
                part
            }
            None => read.await?,
        };
        self.pos += part.len() as u64;
        Ok(part)
    }

    /// The part from `from` to `to`, which may be past the end.
    pub(crate) async fn read_range(&mut self, from: u64, to: u64) -> Result<BudgetedBytes> {
        self.pos = from;
        let mut data = BudgetedBytes::new(self.budget.as_ref())?;
        while self.pos < to {
            let left = usize::try_from(to - self.pos).unwrap_or(usize::MAX);
            let part = self.read(left).await?;
            if part.is_empty() {
                break;
            }
            data.try_extend_from_slice(&part)?;
        }
        Ok(data)
    }
}
