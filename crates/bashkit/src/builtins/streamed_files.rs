//! Files a streaming filter writes besides its stdout (`tee FILE`, sed's `w`).
//!
//! Decision: a filter that waits for its next line has written the last one,
//! so somebody can follow the file, and `timeout` loses little. But a write
//! per line is a round trip per line on a remote filesystem. So text waits up
//! to [`FLUSH_AFTER`] for more, and input that ends sooner is one write.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::InputChunks;
use crate::error::{Error, Result};
use crate::fs::FileSystem;
use crate::limits::{BudgetedBytes, ExecutionBudget};
use crate::time_compat::{InstanceTimer, Instant};

const FLUSH_AFTER: Duration = Duration::from_millis(100);
const FLUSH_BYTES: usize = 32 * 1024;

struct File {
    name: String,
    path: PathBuf,
    held: BudgetedBytes,
    append: bool,
    /// It exists with what was sent to it, but for `held`.
    written: bool,
    failed: bool,
}

pub(crate) struct StreamedFiles {
    fs: Arc<dyn FileSystem>,
    timer: InstanceTimer,
    budget: Option<ExecutionBudget>,
    files: Vec<File>,
    /// When the oldest text now held came.
    since: Option<Instant>,
    /// Files that could not be written, each reported once.
    pub(crate) errors: Vec<(String, Error)>,
}

impl StreamedFiles {
    pub(crate) fn new(ctx: &super::Context<'_>) -> Self {
        Self::with(
            Arc::clone(&ctx.fs),
            ctx.timer(),
            ctx.shell.as_ref().map(|s| s.execution_budget.clone()),
        )
    }

    pub(crate) fn with(
        fs: Arc<dyn FileSystem>,
        timer: InstanceTimer,
        budget: Option<ExecutionBudget>,
    ) -> Self {
        Self {
            fs,
            timer,
            budget,
            files: Vec::new(),
            since: None,
            errors: Vec::new(),
        }
    }

    /// Open a file. It is created, or emptied unless `append`, with the
    /// first write.
    pub(crate) fn add(&mut self, name: &str, path: PathBuf, append: bool) -> Result<usize> {
        self.files.push(File {
            name: name.to_string(),
            path,
            held: BudgetedBytes::new(self.budget.as_ref())?,
            append,
            written: false,
            failed: false,
        });
        self.since.get_or_insert_with(Instant::now);
        Ok(self.files.len() - 1)
    }

    pub(crate) fn push(&mut self, file: usize, data: &[u8]) -> Result<()> {
        let file = &mut self.files[file];
        if !file.failed && !data.is_empty() {
            file.held.try_extend_from_slice(data)?;
            self.since.get_or_insert_with(Instant::now);
        }
        Ok(())
    }

    /// Write what is held.
    pub(crate) async fn flush(&mut self) -> Result<()> {
        self.flush_and(&[]).await
    }

    /// Write `data`, the whole input, to every file without holding a copy.
    /// Nothing was pushed before.
    pub(crate) async fn write_whole(&mut self, data: &[u8]) -> Result<()> {
        debug_assert!(self.files.iter().all(|f| f.held.is_empty()));
        self.flush_and(data).await
    }

    async fn flush_and(&mut self, whole: &[u8]) -> Result<()> {
        for file in &mut self.files {
            if file.failed || (file.written && file.held.is_empty() && whole.is_empty()) {
                continue;
            }
            let data = if whole.is_empty() {
                &file.held[..]
            } else {
                whole
            };
            let result = if file.written || file.append {
                self.fs.append_file(&file.path, data).await
            } else {
                self.fs.write_file(&file.path, data).await
            };
            file.held = BudgetedBytes::new(self.budget.as_ref())?;
            file.written = true;
            if let Err(e) = result {
                file.failed = true;
                self.errors.push((file.name.clone(), e));
            }
        }
        self.since = None;
        Ok(())
    }

    /// The filter's next piece of input, see [`InputChunks::next`]. What is
    /// held is written while it waits.
    pub(crate) async fn next(
        &mut self,
        input: &mut InputChunks<'_>,
        cut: impl Fn(&[u8]) -> usize,
    ) -> Result<Option<BudgetedBytes>> {
        while input.is_live()
            && let Some(since) = self.since
        {
            let left = FLUSH_AFTER.saturating_sub(since.elapsed());
            let held: usize = self.files.iter().map(|f| f.held.len()).sum();
            if !left.is_zero() && held < FLUSH_BYTES {
                let read = std::pin::pin!(input.next(&cut));
                let pause = std::pin::pin!(self.timer.sleep(left));
                if let futures_util::future::Either::Left((piece, _)) =
                    futures_util::future::select(read, pause).await
                {
                    return piece;
                }
            }
            self.flush().await?;
        }
        input.next(&cut).await
    }
}
