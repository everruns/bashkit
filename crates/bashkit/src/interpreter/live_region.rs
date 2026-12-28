//! Redirected regions (`{ ...; } > f`, `./script > f`) somebody can look at
//! before they end.
//!
//! Decisions:
//! - A region's output is written when it ends: one write, which matters on a
//!   remote filesystem. That is invisible, except when `timeout` stops the
//!   region (what it wrote was lost) or it runs beside other commands
//!   (`./watch > log &`, then `cat log`). There, and only there, this module
//!   collects the output as it is printed.
//! - A file gets it after [`FLUSH_AFTER`] at the latest. A region shorter than
//!   that is still one write.
//! - Only stdout is written early. Stderr waits for the end, or the cut.
//! - `timeout` knows the regions below it through a [`LiveRegions`] list,
//!   innermost last, and writes what they still hold.

use super::output::{Boxed, OutputRegion, OutputScope, Stream, live_target};
use super::timed::{Collected, Counts, Replaced, append};
use super::*;
use std::future::Future;
use std::sync::Mutex as StdMutex;
use std::task::Poll;
use std::time::Duration;

/// How long output may wait in memory while its region goes on.
const FLUSH_AFTER: Duration = Duration::from_millis(100);
/// How much may wait.
const FLUSH_BYTES: usize = 64 * 1024;

/// The regions that run now below one `timeout`, or in one job.
#[derive(Default)]
pub(crate) struct LiveRegions(StdMutex<Vec<Entry>>);

enum Entry {
    Region(Arc<LiveRegion>),
    /// Below a nested `timeout`, or in another stage of a pipeline.
    Below(Arc<LiveRegions>),
}

impl LiveRegions {
    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A list for what runs below `outer`.
    pub(super) fn below(outer: Option<&Arc<Self>>) -> Arc<Self> {
        let list = Arc::new(Self::default());
        if let Some(outer) = outer {
            let mut entries = outer.entries();
            // Lists of loops that are long over.
            entries.retain(|e| !matches!(e, Entry::Below(b) if Arc::strong_count(b) == 1));
            entries.push(Entry::Below(Arc::clone(&list)));
        }
        list
    }

    fn remove(&self, region: &Arc<LiveRegion>) {
        self.entries()
            .retain(|e| !matches!(e, Entry::Region(r) if Arc::ptr_eq(r, region)));
    }

    /// Every region, innermost first.
    fn take_all(&self, into: &mut Vec<Arc<LiveRegion>>) {
        let entries = std::mem::take(&mut *self.entries());
        for entry in entries.into_iter().rev() {
            match entry {
                Entry::Region(region) => into.push(region),
                Entry::Below(list) => list.take_all(into),
            }
        }
    }
}

pub(super) struct LiveRegion {
    scope: Arc<OutputScope>,
    /// Where stdout and stderr go.
    targets: [FdTarget; 2],
    /// Printed and not written.
    held: Collected,
    pipe: Arc<pipe::Pipe>,
}

impl LiveRegion {
    fn held(&self) -> std::sync::MutexGuard<'_, ExecResult> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn file(&self) -> Option<PathBuf> {
        match live_target(&self.targets[0])? {
            FdTarget::WriteFile(path, _) | FdTarget::AppendFile(path, _) => Some(path),
            _ => None,
        }
    }
}

/// Runs the body of a region and collects what it prints.
pub(super) struct LiveWriter {
    region: Arc<LiveRegion>,
    list: Arc<LiveRegions>,
    replaced: Replaced,
    outer_cut: Option<Collected>,
    fs: Arc<dyn FileSystem>,
    timer: crate::time_compat::InstanceTimer,
    budget: crate::limits::ExecutionBudget,
}

impl LiveWriter {
    pub(super) async fn run(
        &self,
        body: impl Future<Output = Result<ExecResult>>,
    ) -> Result<ExecResult> {
        let run = async {
            let _end = pipe::WriteEnd(Arc::clone(&self.region.pipe));
            body.await
        };
        let (result, collected) = futures_util::future::join(run, self.collect()).await;
        collected.and(result)
    }

    async fn collect(&self) -> Result<()> {
        // Once a write fails the rest waits for the end, which reports it.
        let mut file = self.region.file();
        let mut due: Option<Boxed<'_, ()>> = None;
        loop {
            let chunk = {
                let mut read = std::pin::pin!(self.region.pipe.read_some());
                std::future::poll_fn(|cx| {
                    if let Poll::Ready(chunk) = read.as_mut().poll(cx) {
                        return Poll::Ready(Some(chunk));
                    }
                    match &mut due {
                        Some(due) => due.as_mut().poll(cx).map(|()| None),
                        None => Poll::Pending,
                    }
                })
                .await
            };
            if let Some(chunk) = &chunk {
                if chunk.is_empty() {
                    return Ok(());
                }
                append(&self.region.held, chunk, &self.budget)?;
                if file.is_some() && due.is_none() {
                    let timer = self.timer.clone();
                    due = Some(Box::pin(async move { timer.sleep(FLUSH_AFTER).await }));
                }
            }
            if let Some(path) = &file
                && (chunk.is_none() || self.region.held().stdout.len() >= FLUSH_BYTES)
            {
                due = None;
                let data = self.region.held().stdout.clone();
                if self.fs.append_file(path, data.as_bytes()).await.is_ok() {
                    // Only now: a write that is cut off is done again.
                    self.region.held().stdout = crate::StreamData::new();
                } else {
                    file = None;
                }
            }
        }
    }
}

impl Interpreter {
    /// `None`: nobody can see the output before the region ends.
    pub(super) fn begin_live_region(&mut self, region: &OutputRegion) -> Option<Box<LiveWriter>> {
        let list = Arc::clone(self.live_regions.as_ref()?);
        let targets = region.targets()?;
        // Out of memory: the region runs as it does elsewhere.
        let pipe = pipe::Pipe::new_admitted(&self.execution_budget).ok()?;
        let held = Collected::default();
        let replaced = self.collect_output(&pipe, &held);
        let outer_cut = self.cut_stderr.replace(Arc::clone(&held));
        let region = Arc::new(LiveRegion {
            scope: Arc::clone(&self.scope),
            targets,
            held,
            pipe,
        });
        list.entries().push(Entry::Region(Arc::clone(&region)));
        Some(Box::new(LiveWriter {
            region,
            list,
            replaced,
            outer_cut,
            fs: Arc::clone(&self.fs),
            timer: self.timer.clone(),
            budget: self.execution_budget.clone(),
        }))
    }

    /// Leaves in `result` what is still to be written.
    pub(super) fn end_live_region(
        &mut self,
        writer: Option<Box<LiveWriter>>,
        result: &mut Result<ExecResult>,
    ) {
        let Some(writer) = writer else {
            return;
        };
        let sent = self.output_stream_stdout_bytes;
        self.cut_stderr = writer.outer_cut;
        self.put_back(writer.replaced);
        writer.list.remove(&writer.region);
        let Ok(done) = result else {
            return;
        };
        let mut rest = std::mem::take(&mut writer.region.held().stdout);
        let mut add =
            |data: &[u8]| rest.try_append(&data.into(), usize::MAX, &self.execution_budget);
        let added = add(&writer.region.pipe.take_all()).and_then(|_| {
            match done.stdout.as_bytes().get(sent..) {
                Some(unsent) => add(unsent),
                None => Ok(Default::default()),
            }
        });
        match added {
            Ok(_) => done.stdout = rest,
            Err(e) => *result = Err(e.into()),
        }
    }

    /// `timeout` dropped the commands below `list`: write what their regions
    /// still hold. Returns what goes to this shell's own output.
    pub(super) async fn finish_cut_regions(&mut self, list: &LiveRegions) -> Result<ExecResult> {
        let mut regions = Vec::new();
        list.take_all(&mut regions);
        let mut returned = ExecResult::default();
        for region in regions {
            let mut held = std::mem::take(&mut *region.held());
            let rest = region.pipe.take_all();
            held.stdout
                .try_append(&rest.into(), usize::MAX, &self.execution_budget)?;
            let mut late = region.scope.end_with_late();
            for (stream, data) in [
                (Stream::Out, &mut held.stdout),
                (Stream::Err, &mut held.stderr),
            ] {
                data.try_append(&late[stream as usize], usize::MAX, &self.execution_budget)?;
                late[stream as usize] = crate::StreamData::new();
                self.write_reported(&region.targets[stream as usize], data, &mut returned)
                    .await?;
            }
        }
        Ok(returned)
    }

    pub(super) fn counts(&self) -> Counts {
        Counts {
            emits: self.output_emit_count,
            stdout: self.output_stream_stdout_bytes,
            stderr: self.output_stream_stderr_bytes,
        }
    }

    pub(super) fn set_counts(&mut self, counts: Counts) {
        self.output_emit_count = counts.emits;
        self.output_stream_stdout_bytes = counts.stdout;
        self.output_stream_stderr_bytes = counts.stderr;
    }
}
