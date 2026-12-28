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
//! - A region whose stdout is the stdout around it (`./watch 2>/dev/null |
//!   while read ...`) passes it on at once to a reader or a live caller
//!   ([`Onward`]), as every command without a redirect does.
//! - Only stdout is written early. Stderr waits for the end, or the cut.
//! - `timeout` knows the regions below it through a [`LiveRegions`] list,
//!   innermost last, and writes what they still hold.

use super::output::{Boxed, OutputRegion, OutputScope, Stream, live_target};
use super::timed::{Collected, Counts, Replaced, append};
use super::*;
use std::future::Future;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicUsize;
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

    fn file(&self) -> Option<open_file::OpenFile> {
        match live_target(&self.targets[0])? {
            FdTarget::File(file) if file.can_write_again() => Some(file),
            _ => None,
        }
    }
}

/// Where a region passes its stdout on to while it runs.
enum Onward {
    /// The next stage, or the caller of `Bash::execute`.
    Pipe(Arc<pipe::Pipe>),
    /// The caller of `Bash::exec_streaming`.
    Callback {
        callback: StdMutex<OutputCallback>,
        /// How much more it takes.
        room: AtomicUsize,
        /// The start of a character that is not complete.
        partial: StdMutex<Vec<u8>>,
    },
}

/// What a region has passed on.
struct Passed {
    to: Onward,
    bytes: AtomicUsize,
    /// A copy, for a caller that also gets it as a result.
    copy: Option<StdMutex<crate::StreamData>>,
}

impl Passed {
    /// `false`: nobody reads any more.
    async fn send(&self, data: &[u8], budget: &crate::limits::ExecutionBudget) -> Result<bool> {
        self.bytes.fetch_add(data.len(), Ordering::Relaxed);
        if let Some(copy) = &self.copy {
            let mut copy = copy.lock().unwrap_or_else(|e| e.into_inner());
            copy.try_append(&data.into(), usize::MAX, budget)?;
        }
        match &self.to {
            Onward::Pipe(pipe) => match budget.run(pipe.write_bounded(data)).await? {
                Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => return Err(e.into()),
                written => return Ok(written.is_ok()),
            },
            Onward::Callback {
                callback,
                room,
                partial,
            } => {
                let mut text =
                    std::mem::take(&mut *partial.lock().unwrap_or_else(|e| e.into_inner()));
                text.extend_from_slice(data);
                let whole = builtins::cut_utf8(&text);
                let rest = text.split_off(whole);
                *partial.lock().unwrap_or_else(|e| e.into_inner()) = rest;
                self.call(callback, room, text);
            }
        }
        Ok(true)
    }

    /// Not while [`Self::send`] waits.
    async fn reader_left(&self) {
        match &self.to {
            Onward::Pipe(pipe) => pipe.read_closed().await,
            Onward::Callback { .. } => std::future::pending().await,
        }
    }

    fn call(&self, callback: &StdMutex<OutputCallback>, room: &AtomicUsize, text: Vec<u8>) {
        let chunk = crate::StreamData::from(text).prefix(room.load(Ordering::Relaxed));
        if !chunk.is_empty() {
            room.fetch_sub(chunk.len(), Ordering::Relaxed);
            let mut callback = callback.lock().unwrap_or_else(|e| e.into_inner());
            callback(&chunk, &crate::StreamData::new());
        }
    }
}

/// What the shell still has to do with the output of a region that passed
/// some on.
#[must_use]
pub(super) struct PassedOn(Option<crate::StreamData>);

/// Runs the body of a region and collects what it prints.
pub(super) struct LiveWriter {
    region: Arc<LiveRegion>,
    list: Option<Arc<LiveRegions>>,
    passed: Option<Passed>,
    outer_terminal: bool,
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
        let mut gone = false;
        loop {
            let chunk = {
                let mut read = std::pin::pin!(self.region.pipe.read_some());
                let mut left = std::pin::pin!(async {
                    match &self.passed {
                        Some(passed) => passed.reader_left().await,
                        None => std::future::pending().await,
                    }
                });
                std::future::poll_fn(|cx| {
                    if !gone && left.as_mut().poll(cx).is_ready() {
                        gone = true;
                        // The commands inside get SIGPIPE too.
                        self.region.pipe.close_read();
                    }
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
                if let Some(passed) = &self.passed {
                    if !gone && !passed.send(chunk, &self.budget).await? {
                        gone = true;
                        self.region.pipe.close_read();
                    }
                    continue;
                }
                append(&self.region.held, chunk, &self.budget)?;
                if file.is_some() && due.is_none() {
                    let timer = self.timer.clone();
                    due = Some(Box::pin(async move { timer.sleep(FLUSH_AFTER).await }));
                }
            }
            if let Some(open) = &file
                && (chunk.is_none() || self.region.held().stdout.len() >= FLUSH_BYTES)
            {
                due = None;
                let data = self.region.held().stdout.clone();
                if open
                    .write_once(&*self.fs, data.as_bytes(), &self.budget)
                    .await
                    .is_ok()
                {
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
    pub(super) fn begin_live_region(
        &mut self,
        region: &mut OutputRegion,
    ) -> Option<Box<LiveWriter>> {
        let targets = region.targets()?;
        let passes = region.callback().is_some() && self.region_keeps_stdout(region);
        let list = self.live_regions.clone();
        if !passes && list.is_none() {
            return None;
        }
        // Out of memory: the region runs as it does elsewhere.
        let pipe = pipe::Pipe::new_admitted(&self.execution_budget).ok()?;
        let held = Collected::default();
        let outer_terminal = self.region_on_terminal;
        self.region_on_terminal =
            passes && (outer_terminal || (self.pipe_out.is_none() && !self.collects_output));
        let passed = passes.then(|| self.pass_on(region)).flatten();
        let replaced = self.collect_output(&pipe, &held);
        let outer_cut = self.cut_stderr.replace(Arc::clone(&held));
        let region = Arc::new(LiveRegion {
            scope: Arc::clone(&self.scope),
            targets,
            held,
            pipe,
        });
        if let Some(list) = &list {
            list.entries().push(Entry::Region(Arc::clone(&region)));
        }
        Some(Box::new(LiveWriter {
            region,
            list,
            passed,
            outer_terminal,
            replaced,
            outer_cut,
            fs: Arc::clone(&self.fs),
            timer: self.timer.clone(),
            budget: self.execution_budget.clone(),
        }))
    }

    /// Where the region's stdout goes on to. Called before the shell's own
    /// output is replaced.
    fn pass_on(&self, region: &mut OutputRegion) -> Option<Passed> {
        let live = self.execution_output();
        let to = match (&self.pipe_out, live) {
            (Some(pipe), _) => Onward::Pipe(Arc::clone(pipe)),
            (None, Some(output)) => Onward::Pipe(output.stdout.clone()),
            (None, None) => Onward::Callback {
                callback: StdMutex::new(region.callback().take()?),
                room: AtomicUsize::new(
                    self.limits
                        .max_stdout_bytes
                        .saturating_sub(self.output_stream_stdout_bytes),
                ),
                partial: StdMutex::default(),
            },
        };
        // Only that caller also gets it as a result. Elsewhere it counts as
        // little as what `cat` streams.
        let keeps = matches!(to, Onward::Callback { .. });
        Some(Passed {
            to,
            bytes: AtomicUsize::new(0),
            copy: keeps.then(StdMutex::default),
        })
    }

    /// Leaves in `result` what is still to be written.
    pub(super) fn end_live_region(
        &mut self,
        writer: Option<Box<LiveWriter>>,
        region: &mut OutputRegion,
        result: &mut Result<ExecResult>,
    ) -> PassedOn {
        let Some(writer) = writer else {
            return PassedOn(None);
        };
        self.region_on_terminal = writer.outer_terminal;
        let sent = self.output_stream_stdout_bytes;
        self.cut_stderr = writer.outer_cut;
        self.put_back(writer.replaced);
        if let Some(list) = &writer.list {
            list.remove(&writer.region);
        }
        let passed_on = PassedOn(writer.passed.and_then(|passed| {
            let bytes = passed.bytes.into_inner();
            if let Onward::Callback {
                callback, partial, ..
            } = passed.to
            {
                *region.callback() = Some(callback.into_inner().unwrap_or_else(|e| e.into_inner()));
                // Bytes that are no text after all; the rest follows them.
                let partial = partial.into_inner().unwrap_or_else(|e| e.into_inner());
                if !partial.is_empty()
                    && let Some(callback) = region.callback()
                {
                    callback(&partial.into(), &crate::StreamData::new());
                }
            }
            if bytes == 0 {
                return None;
            }
            self.output_emit_count += 1;
            let copy = passed
                .copy
                .map(|copy| copy.into_inner().unwrap_or_else(|e| e.into_inner()))
                .unwrap_or_default();
            self.output_stream_stdout_bytes += copy.len();
            Some(copy)
        }));
        let Ok(done) = result else {
            return passed_on;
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
        passed_on
    }

    /// Send what came after the output a region passed on, and put the two
    /// together.
    pub(super) async fn end_passed_on(
        &mut self,
        passed_on: PassedOn,
        mut result: ExecResult,
    ) -> Result<ExecResult> {
        let Some(mut stdout) = passed_on.0 else {
            return Ok(result);
        };
        let emits = self.output_emit_count;
        self.maybe_emit_output(&result.stdout, &result.stderr, emits)
            .await?;
        stdout.try_absorb(&mut result.stdout, usize::MAX, &self.execution_budget)?;
        result.stdout = stdout;
        Ok(result)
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
