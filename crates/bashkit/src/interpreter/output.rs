//! Where output goes: scopes, redirected regions and saved descriptors.
//!
//! Decisions:
//! - A command returns its output (`ExecResult`) instead of writing it to a
//!   descriptor. Whoever takes the returned text (the caller of `exec()`,
//!   `$( )`, a pipeline stage, a compound with `> f`) is an [`OutputScope`],
//!   and text returned inside it is on its way there.
//! - `exec_fd_table` holds what differs from that: fd 1 or 2 after `exec`,
//!   and every open fd from 3 up. Output a command produces itself is routed
//!   through entries 1 and 2 once, when that command ends
//!   ([`Interpreter::route_own_output`]). What a function or a group returns
//!   has been routed by the commands inside it.
//! - A copy of fd 1 or 2 (`exec 3>&1`, `3>&1` on a group, the output of a
//!   background job) names the scope it was made in
//!   ([`FdTarget::Scope`]). A write to it from an inner scope waits in
//!   `OutputScope::late` until a command of the owner ends; from the owner
//!   itself, or from a region that passes the stream on, it is returned like
//!   any other output and keeps its place.
//! - Redirects of a command that runs other commands are opened before those
//!   run, once, left to right ([`Interpreter::enter_output_region`]). Its
//!   output is written when it ends.
//! - A scope that has ended passes late output on to where its text went, so
//!   `{ cmd & } > f` reaches `f`.
//! - THREAT[TM-DOS-103]: late output is leased from the live-bytes budget.
//!   Chains of ended scopes are shortened when a new one is made, so a loop
//!   that saves and restores descriptors holds a constant number of them.

use super::*;
use crate::error::io_error_reason;
use std::sync::Mutex as StdMutex;

/// Which of the two output streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    Out,
    Err,
}

impl Stream {
    fn of_fd(fd: i32) -> Option<Self> {
        match fd {
            1 => Some(Self::Out),
            2 => Some(Self::Err),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Late {
    streams: [crate::StreamData; 2],
    ended: bool,
}

/// See the module docs.
pub(crate) struct OutputScope {
    /// Where returned text goes when the scope passes it on: always for a
    /// redirected region, stderr only for `$( )` and a stage.
    forward: [Option<FdTarget>; 2],
    late: StdMutex<Late>,
    has_late: AtomicBool,
    /// Background jobs whose stdout is this scope: `$( )` waits for them.
    writers: Arc<()>,
}

impl std::fmt::Debug for OutputScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OutputScope")
    }
}

impl OutputScope {
    pub(super) fn new(forward: [Option<FdTarget>; 2]) -> Arc<Self> {
        Arc::new(Self {
            forward,
            late: StdMutex::default(),
            has_late: AtomicBool::new(false),
            writers: Arc::new(()),
        })
    }

    fn late(&self) -> std::sync::MutexGuard<'_, Late> {
        self.late.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn has_ended(&self) -> bool {
        self.late().ended
    }

    /// Keep `data` until a command of the scope ends. `false`: the scope is
    /// gone.
    pub(crate) fn push(
        &self,
        stream: Stream,
        data: &crate::StreamData,
        budget: &crate::limits::ExecutionBudget,
    ) -> Result<bool> {
        let mut late = self.late();
        if late.ended {
            return Ok(false);
        }
        if !data.is_empty() {
            late.streams[stream as usize].try_append(data, usize::MAX, budget)?;
            self.has_late.store(true, Ordering::Release);
        }
        Ok(true)
    }

    /// No command of this scope runs any more: end it and take what others
    /// wrote to it.
    pub(super) fn end_with_late(&self) -> [crate::StreamData; 2] {
        let mut late = self.late();
        late.ended = true;
        std::mem::take(&mut late.streams)
    }

    /// No command of this scope runs any more.
    fn end(&self) {
        self.late().ended = true;
    }
}

/// `target` without the scopes that have ended: where it leads now.
/// `None`: nowhere (a job outlived the `$( )` it wrote to).
pub(super) fn live_target(target: &FdTarget) -> Option<FdTarget> {
    let mut target = target.clone();
    loop {
        let next = match &target {
            FdTarget::Scope(scope, stream) if scope.has_ended() => {
                scope.forward[*stream as usize].clone()?
            }
            _ => return Some(target),
        };
        target = next;
    }
}

/// The open scope at the end of the chain that `scope` passes `stream` to.
fn owner(scope: &Arc<OutputScope>, stream: Stream) -> (Arc<OutputScope>, Stream) {
    let mut at = (Arc::clone(scope), stream);
    while let Some(FdTarget::Scope(next, stream)) = &at.0.forward[at.1 as usize] {
        at = (Arc::clone(next), *stream);
    }
    at
}

/// What `enter_output_region` changed, for `leave_output_region`.
#[derive(Default)]
pub(super) struct OutputRegion {
    callback: Option<OutputCallback>,
    merge: Option<bool>,
    opened: Option<Box<OpenedRegion>>,
}

impl OutputRegion {
    /// Where stdout and stderr of the region go. `None`: it changes neither.
    pub(super) fn targets(&self) -> Option<[FdTarget; 2]> {
        let opened = self.opened.as_ref()?;
        if opened.streams.iter().all(Option::is_none) {
            return None;
        }
        let target = |stream: Stream| match &opened.streams[stream as usize] {
            Some(target) => target.clone(),
            None => FdTarget::Scope(Arc::clone(&opened.outer), stream),
        };
        Some([target(Stream::Out), target(Stream::Err)])
    }

    /// Lend out the callback that waits for the end of the region.
    pub(super) fn callback(&mut self) -> &mut Option<OutputCallback> {
        &mut self.callback
    }
}

struct OpenedRegion {
    outer: Arc<OutputScope>,
    /// Where the region's stdout and stderr go. `None`: passed on as is.
    streams: [Option<FdTarget>; 2],
    /// Entries of `exec_fd_table` the region replaced.
    saved: Vec<(i32, Option<FdTarget>)>,
}

/// What `enter_capture` changed.
pub(super) struct CaptureScope {
    callback: Option<OutputCallback>,
    scope: Arc<OutputScope>,
    stdout: Option<FdTarget>,
}

/// What is left to do with the output of a region: write it.
#[derive(Default)]
#[must_use]
pub(super) struct RegionOutput(Option<[Option<FdTarget>; 2]>);

/// A file redirect that is not open yet: `cmd > f` opens `f` and writes to
/// it in one call to the filesystem, which may be a remote one.
struct Unopened {
    open: open_file::OpenFile,
    /// It keeps what the file holds.
    keep: bool,
    /// Where a failure is reported: later redirects do not apply to it.
    stderr: FdTarget,
}

/// A command's descriptors while its redirects are being opened.
struct OpenFds {
    streams: [FdTarget; 2],
    touched: [bool; 2],
    /// From 3 up; `None` is closed.
    high: Vec<(i32, Option<FdTarget>)>,
    unopened: Option<Unopened>,
}

impl OpenFds {
    fn new(shell: &Interpreter) -> Self {
        Self {
            streams: [
                shell.stream_target(Stream::Out),
                shell.stream_target(Stream::Err),
            ],
            touched: [false; 2],
            high: Vec::new(),
            unopened: None,
        }
    }

    fn set(&mut self, fd: i32, target: Option<FdTarget>) {
        match Stream::of_fd(fd) {
            Some(stream) => {
                self.streams[stream as usize] = target.unwrap_or(FdTarget::Closed);
                self.touched[stream as usize] = true;
            }
            None if fd >= 3 => {
                self.high.retain(|(n, _)| *n != fd);
                self.high.push((fd, target));
            }
            None => {}
        }
    }
}

pub(super) type Boxed<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
/// Where a `>(cmd)` in the redirects of a group or function collects text.
/// `cmd` runs once the command is done, unless a background job it started
/// may still write (`{ job & } > >(cmd)`): then `cmd` runs beside the shell
/// and reads the rest from a pipe.
pub(crate) struct SubstitutionSink {
    buffer: crate::fs::ProcSubBuffer,
    writer: std::sync::OnceLock<coproc::CoprocWriter>,
}

impl std::fmt::Debug for SubstitutionSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SubstitutionSink")
    }
}

impl SubstitutionSink {
    pub(super) fn take_collected(&self) -> Vec<u8> {
        std::mem::take(&mut *self.buffer.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The pipe `cmd` reads, once it runs.
    pub(super) fn pipe(&self) -> Option<&Arc<pipe::Pipe>> {
        self.writer.get().map(coproc::CoprocWriter::pipe)
    }

    pub(super) fn connect(&self, writer: coproc::CoprocWriter) {
        let _ = self.writer.set(writer);
    }
}

impl DeferredProcSub {
    fn sink(&mut self) -> Arc<SubstitutionSink> {
        Arc::clone(self.sink.get_or_insert_with(|| {
            Arc::new(SubstitutionSink {
                buffer: Arc::clone(&self.input),
                writer: std::sync::OnceLock::new(),
            })
        }))
    }

    /// Whether something else than the command that ended can write to it.
    pub(super) fn is_held(&self) -> bool {
        self.sink
            .as_ref()
            .is_some_and(|sink| Arc::strong_count(sink) > 1)
    }
}

impl Interpreter {
    /// Where fd 1 or 2 points now.
    pub(super) fn stream_target(&self, stream: Stream) -> FdTarget {
        self.exec_fd_table
            .get(&(stream as i32 + 1))
            .cloned()
            .unwrap_or_else(|| FdTarget::Scope(Arc::clone(&self.scope), stream))
    }

    /// The stream of this scope's returned text that `target` amounts to.
    pub(super) fn returned_stream(&self, target: &FdTarget) -> Option<Stream> {
        let FdTarget::Scope(scope, stream) = live_target(target)? else {
            return None;
        };
        let (scope, stream) = owner(&scope, stream);
        [Stream::Out, Stream::Err].into_iter().find(|&own| {
            let (own_scope, own_stream) = owner(&self.scope, own);
            own_stream == stream && Arc::ptr_eq(&own_scope, &scope)
        })
    }

    /// Whether the stdout of `region`, just entered, is the stdout around it
    /// (`{ ...; } 2>/dev/null`) and nothing else writes there meanwhile.
    pub(super) fn region_keeps_stdout(&self, region: &OutputRegion) -> bool {
        let Some(opened) = &region.opened else {
            return false;
        };
        let (outer, stream) = owner(&opened.outer, Stream::Out);
        let is_outer = |target: &FdTarget| {
            matches!(live_target(target), Some(FdTarget::Scope(scope, of))
                if { let (scope, of) = owner(&scope, of); of == stream && Arc::ptr_eq(&scope, &outer) })
        };
        let exec_moved_it = opened
            .saved
            .iter()
            .any(|(fd, target)| *fd == 1 && target.is_some())
            || (opened.streams[Stream::Out as usize].is_none()
                && self.exec_fd_table.contains_key(&1));
        !exec_moved_it
            && region.targets().is_some_and(|[out, _]| is_outer(&out))
            // `{ echo a; echo b >&3; } 3>&1`: the order must hold.
            && !self
                .exec_fd_table
                .iter()
                .any(|(fd, target)| *fd > 2 && is_outer(target))
    }

    /// Add `data` to `to`. Text that only moves is no second copy and takes
    /// no lease of its own.
    fn move_output(&self, data: &mut crate::StreamData, to: &mut crate::StreamData) -> Result<()> {
        if to.is_empty() && !to.was_truncated() {
            *to = std::mem::take(data);
        } else {
            to.try_absorb(data, usize::MAX, &self.execution_budget)?;
        }
        Ok(())
    }

    /// Whether output a command produces needs [`Self::route_own_output`].
    pub(super) fn routes_own_output(&self) -> bool {
        !self.exec_fd_table.is_empty()
            && (self.exec_fd_table.contains_key(&1) || self.exec_fd_table.contains_key(&2))
    }

    /// Write `data` to `target`. Text for a stream of this scope is added to
    /// `returned`. `false`: the descriptor is closed.
    async fn write_target(
        &mut self,
        target: &FdTarget,
        data: &mut crate::StreamData,
        returned: &mut ExecResult,
    ) -> Result<bool> {
        if matches!(target, FdTarget::Closed) {
            return Ok(data.is_empty());
        }
        if data.is_empty() {
            return Ok(true);
        }
        if let Some(stream) = self.returned_stream(target) {
            let to = match stream {
                Stream::Out => &mut returned.stdout,
                Stream::Err => &mut returned.stderr,
            };
            self.move_output(data, to)?;
            return Ok(true);
        }
        match live_target(target) {
            Some(FdTarget::Scope(scope, stream)) => {
                scope.push(stream, data, &self.execution_budget)?;
            }
            Some(FdTarget::File(file)) => {
                file.write(&*self.fs, data.as_bytes(), &self.execution_budget)
                    .await?;
            }
            Some(FdTarget::Coproc(w)) => {
                w.write(data.as_bytes());
                coproc::coproc_backpressure(&w).await;
            }
            Some(FdTarget::Substitution(sink)) => match sink.writer.get() {
                Some(w) => {
                    w.write(data.as_bytes());
                    coproc::coproc_backpressure(w).await;
                }
                // The filesystem holds the buffer to its limits.
                None => {
                    let fd = self
                        .deferred_proc_subs
                        .iter()
                        .find(|s| Arc::ptr_eq(&s.input, &sink.buffer))
                        .map(|s| s.fd);
                    if let Some(fd) = fd {
                        let path = PathBuf::from(format!("/dev/fd/{fd}"));
                        self.fs.append_file(&path, data.as_bytes()).await?;
                    }
                }
            },
            Some(FdTarget::Closed) => return Ok(false),
            Some(FdTarget::DevNull) | None => {}
        }
        *data = crate::StreamData::new();
        Ok(true)
    }

    /// Send the output a command produced itself where `exec` pointed fd 1
    /// and 2, after what others wrote to this scope: the substitutions in
    /// its words ran first.
    pub(super) fn route_own_output<'a>(
        &'a mut self,
        result: &'a mut ExecResult,
        command_name: Option<&'a str>,
    ) -> Boxed<'a, Result<()>> {
        Box::pin(async move {
            if !self.own_stderr.is_empty() {
                let mut stderr = std::mem::take(&mut self.own_stderr);
                stderr.append(&result.stderr);
                result.stderr = stderr;
            }
            let targets = [
                self.exec_fd_table.get(&1).cloned(),
                self.exec_fd_table.get(&2).cloned(),
            ];
            let mut own = [
                std::mem::take(&mut result.stdout),
                std::mem::take(&mut result.stderr),
            ];
            self.take_late_output(result)?;
            let mut write_failed = false;
            for (stream, target) in [Stream::Out, Stream::Err].into_iter().zip(&targets) {
                let data = &mut own[stream as usize];
                match target {
                    Some(target) => {
                        write_failed |= !self.write_reported(target, data, result).await?;
                    }
                    None => {
                        let to = match stream {
                            Stream::Out => &mut result.stdout,
                            Stream::Err => &mut result.stderr,
                        };
                        self.move_output(data, to)?;
                    }
                }
            }
            if write_failed && !own[0].is_empty() {
                // bash: the write fails and the command reports it.
                let mut msg = self
                    .write_error_report(command_name, "Bad file descriptor")
                    .into();
                match &targets[1] {
                    Some(target) => {
                        self.write_target(target, &mut msg, result).await?;
                    }
                    None => result.stderr.append(&msg),
                }
                result.exit_code = 1;
                self.last_exit_code = 1;
            }
            Ok(())
        })
    }

    /// At the end of any command: route what nothing inside it has, which is
    /// all of `result` when it is an error's report (`unrouted`), else only
    /// messages of the shell.
    pub(super) fn route_rest<'a>(
        &'a mut self,
        result: &'a mut ExecResult,
        unrouted: bool,
    ) -> Boxed<'a, Result<()>> {
        Box::pin(async move {
            if unrouted {
                return self.route_own_output(result, None).await;
            }
            let mut rest = ExecResult::default();
            self.route_own_output(&mut rest, None).await?;
            self.move_output(&mut rest.stdout, &mut result.stdout)?;
            self.move_output(&mut rest.stderr, &mut result.stderr)
        })
    }

    /// Before `exec` moves fd 2: what its trace line and the substitutions in
    /// its words wrote goes where fd 2 points now.
    pub(super) fn write_queued_stderr(&mut self) -> Boxed<'_, Result<()>> {
        Box::pin(async move {
            // Dispatch has set aside what was queued (`hold_subst_stderr`).
            let mut queued = match self.subst_stderr_held.last_mut() {
                Some(held) => std::mem::take(held),
                None => Default::default(),
            };
            queued.append(&std::mem::take(&mut self.subst_stderr));
            self.scope
                .push(Stream::Err, &queued, &self.execution_budget)?;
            let mut own = std::mem::take(&mut self.own_stderr);
            let mut returned = ExecResult::default();
            let target = self.stream_target(Stream::Err);
            self.write_target(&target, &mut own, &mut returned).await?;
            self.scope
                .push(Stream::Out, &returned.stdout, &self.execution_budget)?;
            self.scope
                .push(Stream::Err, &returned.stderr, &self.execution_budget)?;
            Ok(())
        })
    }

    /// After a command that does not run others: route its output. A command
    /// that ran a function or a script has said that it is done.
    pub(super) async fn settle_own_output(
        &mut self,
        result: &mut Result<ExecResult>,
        command_name: Option<&str>,
    ) {
        let routed = std::mem::take(&mut self.output_routed);
        let Ok(r) = result else {
            return;
        };
        let done = if !routed && self.routes_own_output() {
            self.route_own_output(r, command_name).await
        } else if routed {
            self.take_late_output(r)
        } else {
            self.put_late_output_first(r)
        };
        if let Err(e) = done {
            *result = Err(e);
        }
    }

    /// Add what jobs and inner scopes wrote to this scope.
    pub(super) fn take_late_output(&self, result: &mut ExecResult) -> Result<()> {
        if !self.scope.has_late.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        let [mut out, mut err] = std::mem::take(&mut self.scope.late().streams);
        self.append_output(
            &mut result.stdout,
            &mut result.stderr,
            &mut out,
            &mut err,
            false,
        )
    }

    /// The same for a command that writes its output while it runs.
    pub(super) fn stream_late_output<'a>(
        &'a mut self,
        out: &'a Arc<pipe::Pipe>,
    ) -> Boxed<'a, Result<()>> {
        Box::pin(async move {
            let mut late = ExecResult::default();
            self.take_late_output(&mut late)?;
            self.queue_subst_stderr(&late.stderr);
            let budget = self.execution_budget.clone();
            // When the reader is gone, the command finds out itself.
            let _ = budget
                .run(out.write_bounded(late.stdout.as_bytes()))
                .await?;
            Ok(())
        })
    }

    pub(super) fn has_late_output(&self) -> bool {
        self.scope.has_late.load(Ordering::Acquire)
    }

    fn put_late_output_first(&self, result: &mut ExecResult) -> Result<()> {
        if !self.scope.has_late.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut out = std::mem::take(&mut result.stdout);
        let mut err = std::mem::take(&mut result.stderr);
        self.take_late_output(result)?;
        self.append_output(
            &mut result.stdout,
            &mut result.stderr,
            &mut out,
            &mut err,
            false,
        )
    }

    /// Enter the body of a command with `redirects`: open them, make fd 3
    /// and up available to the body, and give it a scope when fd 1 or 2 go
    /// elsewhere. Its output must not stream before it is written there (the
    /// callback is held), and when fd 1 and fd 2 lead to one place stderr
    /// merges in order (see `merge_stderr`). Undo with
    /// `leave_output_region`. The inner error is a redirect that failed: the
    /// command does not run.
    pub(super) fn enter_output_region<'a>(
        &'a mut self,
        redirects: &'a [Redirect],
    ) -> Boxed<'a, Result<std::result::Result<OutputRegion, ExecResult>>> {
        Box::pin(async move {
            if !Self::has_output_redirect(redirects) {
                return Ok(Ok(OutputRegion::default()));
            }
            let mut fds = OpenFds::new(self);
            for redirect in redirects {
                let mut failure = self.open_output(redirect, &mut fds).await?;
                if failure.is_none()
                    && let Some(file) = fds.unopened.take()
                {
                    failure = self.open_file(&file, b"").await?;
                }
                if let Some((message, stderr)) = failure {
                    return Ok(Err(self.failed_redirect(message, &stderr).await?));
                }
            }
            Ok(Ok(self.begin_region(
                fds,
                redirection::stdout_stderr_joined(redirects),
            )))
        })
    }

    /// A region for a command whose own output mixes with that of the
    /// commands it runs (`find -print -exec`): both are collected in order
    /// and routed together.
    pub(super) fn enter_mixed_region<'a>(
        &'a mut self,
        redirects: &'a [Redirect],
    ) -> Boxed<'a, Result<std::result::Result<OutputRegion, ExecResult>>> {
        if Self::has_output_redirect(redirects) || !self.routes_own_output() {
            return self.enter_output_region(redirects);
        }
        Box::pin(async move {
            let mut fds = OpenFds::new(self);
            fds.touched = [true; 2];
            Ok(Ok(self.begin_region(fds, None)))
        })
    }

    fn begin_region(&mut self, mut fds: OpenFds, joined: Option<bool>) -> OutputRegion {
        if joined == Some(true) {
            // `f 2>&1`: the merged text is written where fd 1 leads.
            fds.touched = [true; 2];
        }
        let mut saved = Vec::with_capacity(fds.high.len() + 2);
        for (fd, target) in fds.high {
            let old = match target {
                Some(target) => self.exec_fd_table.insert(fd, target),
                None => self.exec_fd_table.remove(&fd),
            };
            saved.push((fd, old));
        }
        let outer = Arc::clone(&self.scope);
        let mut streams = [None, None];
        if fds.touched.contains(&true) {
            let mut forward = [None, None];
            for stream in [Stream::Out, Stream::Err] {
                let i = stream as usize;
                if fds.touched[i] {
                    let fd = stream as i32 + 1;
                    saved.push((fd, self.exec_fd_table.remove(&fd)));
                    let mut target = live_target(&fds.streams[i]).unwrap_or(FdTarget::DevNull);
                    if let FdTarget::File(file) = &target
                        && let Some(fd) = crate::fs::proc_sub_fd(&file.path)
                        && let Some(substitution) =
                            self.deferred_proc_subs.iter_mut().rfind(|s| s.fd == fd)
                    {
                        target = FdTarget::Substitution(substitution.sink());
                    }
                    if matches!(target, FdTarget::Closed) {
                        // Each command that writes to it reports that.
                        self.exec_fd_table.insert(fd, FdTarget::Closed);
                    }
                    forward[i] = Some(target.clone());
                    streams[i] = Some(target);
                } else {
                    forward[i] = Some(FdTarget::Scope(Arc::clone(&outer), stream));
                }
            }
            self.scope = OutputScope::new(forward);
        }
        OutputRegion {
            callback: self.output_callback.take(),
            merge: joined.map(|joined| std::mem::replace(&mut self.merge_stderr, joined)),
            opened: Some(Box::new(OpenedRegion {
                outer,
                streams,
                saved,
            })),
        }
    }

    pub(super) fn leave_output_region(
        &mut self,
        region: OutputRegion,
        result: &mut Result<ExecResult>,
    ) -> RegionOutput {
        if let Some(cb) = region.callback {
            self.output_callback = Some(cb);
        }
        if let Some(merge) = region.merge {
            self.merge_stderr = merge;
        }
        let Some(opened) = region.opened else {
            return RegionOutput(None);
        };
        if !Arc::ptr_eq(&self.scope, &opened.outer) {
            if let Ok(r) = result
                && let Err(e) = self.take_late_output(r)
            {
                *result = Err(e);
            }
            self.scope.end();
            self.scope = opened.outer;
        }
        for (fd, target) in opened.saved.into_iter().rev() {
            match target {
                Some(target) => self.exec_fd_table.insert(fd, target),
                None => self.exec_fd_table.remove(&fd),
            };
        }
        RegionOutput(Some(opened.streams))
    }

    /// Write a region's output. Its commands have routed theirs, so what
    /// comes back is on its way to the caller.
    pub(super) fn write_region_output<'a>(
        &'a mut self,
        mut result: ExecResult,
        output: RegionOutput,
    ) -> Boxed<'a, Result<ExecResult>> {
        Box::pin(async move {
            if let Some(streams) = output.0 {
                let mut own = [
                    std::mem::take(&mut result.stdout),
                    std::mem::take(&mut result.stderr),
                ];
                self.take_late_output(&mut result)?;
                for (data, target) in own.iter_mut().zip([Stream::Out, Stream::Err]) {
                    let target = match &streams[target as usize] {
                        Some(target) => target.clone(),
                        None => FdTarget::Scope(Arc::clone(&self.scope), target),
                    };
                    self.write_reported(&target, data, &mut result).await?;
                }
            }
            self.output_routed = true;
            Ok(result)
        })
    }

    /// The result of a command that does not run because a redirect failed.
    async fn failed_redirect(&mut self, message: String, stderr: &FdTarget) -> Result<ExecResult> {
        let mut failed = ExecResult::with_code(String::new(), 1);
        self.write_target(stderr, &mut message.into(), &mut failed)
            .await?;
        self.output_routed = true;
        Ok(failed)
    }

    /// Write the output of a command that has run where its `redirects` and
    /// `exec` send it.
    // WTF: the redirects are opened after the command ran, so a builtin with
    // a side effect has it even when a redirect fails.
    pub(super) async fn apply_redirections(
        &mut self,
        mut result: ExecResult,
        redirects: &[Redirect],
    ) -> Result<ExecResult> {
        if !Self::has_output_redirect(redirects) {
            return Ok(result);
        }
        let mut fds = OpenFds::new(self);
        for redirect in redirects {
            let before = fds.unopened.take();
            let failure = self.open_output(redirect, &mut fds).await?;
            if let Some(before) = before {
                if failure.is_none() && fds.unopened.is_none() {
                    fds.unopened = Some(before);
                } else if let Some((message, stderr)) = self.open_file(&before, b"").await? {
                    return self.failed_redirect(message, &stderr).await;
                }
            }
            if let Some((message, stderr)) = failure {
                return self.failed_redirect(message, &stderr).await;
            }
        }
        let mut own = [
            std::mem::take(&mut result.stdout),
            std::mem::take(&mut result.stderr),
        ];
        if let Some(file) = fds.unopened.take() {
            let mut content = crate::StreamData::new();
            for (data, target) in own.iter_mut().zip(&fds.streams) {
                if let FdTarget::File(open) = target
                    && open.is_same(&file.open)
                {
                    self.move_output(data, &mut content)?;
                }
            }
            if let Some((message, stderr)) = self.open_file(&file, content.as_bytes()).await? {
                return self.failed_redirect(message, &stderr).await;
            }
        }
        for (data, target) in own.iter_mut().zip(&fds.streams) {
            // Nobody sees what goes to a closed fd 2.
            if !self.write_reported(target, data, &mut result).await?
                && std::ptr::eq(target, &fds.streams[0])
            {
                let mut report = self.write_error_report(None, "Bad file descriptor").into();
                self.write_target(&fds.streams[1], &mut report, &mut result)
                    .await?;
                result.exit_code = 1;
            }
        }
        self.output_routed = true;
        Ok(result)
    }

    /// [`Self::write_target`], with the failure of a file in `result`.
    pub(super) async fn write_reported(
        &mut self,
        target: &FdTarget,
        data: &mut crate::StreamData,
        result: &mut ExecResult,
    ) -> Result<bool> {
        if !data.is_empty() && live_target(target).is_some_and(|t| t.reader_has_ended()) {
            // Decision: as in a bash that ignores SIGPIPE, the write fails
            // and the shell goes on. By default bash is killed here, without
            // a message; a host would see its script just stop.
            *data = crate::StreamData::new();
            let report = self.write_error_report(None, "Broken pipe");
            result.stderr.push_str(&report);
            result.exit_code = 1;
            return Ok(true);
        }
        match self.write_target(target, data, result).await {
            Err(e) if !matches!(e, crate::Error::ResourceLimit(_) | crate::Error::Cancelled) => {
                let name = match live_target(target) {
                    Some(FdTarget::File(file)) => file.word,
                    _ => String::new(),
                };
                *data = crate::StreamData::new();
                let report = self.redirect_error(&name, &io_error_reason(&e));
                result.stderr.push_str(&report);
                result.exit_code = 1;
                Ok(true)
            }
            written => written,
        }
    }

    /// `echo: write error: Bad file descriptor`, as bash names the command.
    fn write_error_report(&self, command_name: Option<&str>, reason: &str) -> String {
        let who = command_name.unwrap_or(&self.last_command_name);
        let who = if who.is_empty() {
            String::new()
        } else {
            format!("{who}: ")
        };
        self.diag(format!("{who}write error: {reason}\n"))
    }

    /// Open (create, truncate) a file with `content`.
    async fn open_file(
        &mut self,
        file: &Unopened,
        content: &[u8],
    ) -> Result<Option<(String, FdTarget)>> {
        let opened = if file.keep && !file.open.appends() {
            // `N<>f`: made if it is not there, then written at the start.
            match self.fs.append_file(&file.open.path, b"").await {
                Ok(()) => {
                    file.open
                        .write(&*self.fs, content, &self.execution_budget)
                        .await
                }
                failed => failed,
            }
        } else if file.keep {
            self.fs.append_file(&file.open.path, content).await
        } else {
            file.open.advance(content.len());
            self.fs.write_file(&file.open.path, content).await
        };
        Ok(match opened {
            Ok(()) => None,
            Err(e @ (crate::Error::ResourceLimit(_) | crate::Error::Cancelled)) => return Err(e),
            Err(e) => Some((
                self.redirect_error(&file.open.word, &io_error_reason(&e)),
                file.stderr.clone(),
            )),
        })
    }

    /// Open one redirect, except that a file is left in `fds.unopened`.
    /// `Some`: the message of one that failed and where it goes.
    async fn open_output(
        &mut self,
        redirect: &Redirect,
        fds: &mut OpenFds,
    ) -> Result<Option<(String, FdTarget)>> {
        let stderr = fds.streams[Stream::Err as usize].clone();
        if let Some(message) = self.disabled_redirect_error(std::slice::from_ref(redirect)) {
            return Ok(Some((message, stderr)));
        }
        let append = match redirect.kind {
            RedirectKind::Append => true,
            // `<>` on stdin is input only (see process_input_redirections).
            RedirectKind::ReadWrite if !matches!(redirect.fd, None | Some(0)) => true,
            RedirectKind::Output
            | RedirectKind::Clobber
            | RedirectKind::OutputBoth
            | RedirectKind::DupOutput => false,
            _ => return Ok(None),
        };
        let word = self.expand_redirect_word(&redirect.target).await?;
        let fd = redirect.fd.unwrap_or(1);
        let mut both = redirect.kind == RedirectKind::OutputBoth;
        if redirect.kind == RedirectKind::DupOutput {
            match redirection::DupTarget::parse(&word) {
                redirection::DupTarget::Fd(from) => {
                    let Some(target) = self.copy_fd(from, fds) else {
                        return Ok(Some((
                            self.redirect_error(&word, "Bad file descriptor"),
                            stderr,
                        )));
                    };
                    fds.set(fd, target);
                    return Ok(None);
                }
                redirection::DupTarget::Close => {
                    fds.set(fd, None);
                    return Ok(None);
                }
                // `>&file`: both streams to the file, like `&>file`.
                redirection::DupTarget::File if fd == 1 => both = true,
                redirection::DupTarget::File => {
                    return Ok(Some((
                        self.redirect_error(&word, "ambiguous redirect"),
                        stderr,
                    )));
                }
            }
        }
        if word.is_empty() {
            return Ok(Some((
                self.redirect_error("", "No such file or directory"),
                stderr,
            )));
        }
        let mut refused = ExecResult::default();
        if self.rejects_directory_target(&word, &mut refused) {
            return Ok(Some((refused.stderr.text_lossy().into_owned(), stderr)));
        }
        let path = self.resolve_path(&word);
        let target = if let Some(from) = self.fd_alias(&path) {
            let Some(target) = self.copy_fd(from, fds) else {
                return Ok(Some((
                    self.redirect_error(&word, "No such file or directory"),
                    stderr,
                )));
            };
            target
        } else if is_dev_null(&path) {
            Some(FdTarget::DevNull)
        } else {
            if !append
                && redirect.kind != RedirectKind::Clobber
                && self.clobber_refused(&path).await
            {
                return Ok(Some((
                    self.redirect_error(&word, "cannot overwrite existing file"),
                    stderr,
                )));
            }
            let open = if redirect.kind == RedirectKind::ReadWrite {
                self.read_write_file(fd, path, word)
            } else {
                open_file::OpenFile::new(path, word, append)
            };
            fds.unopened = Some(Unopened {
                open: open.clone(),
                keep: append,
                stderr,
            });
            Some(FdTarget::File(open))
        };
        if both {
            fds.set(1, target.clone());
            fds.set(2, target);
        } else {
            fds.set(fd, target);
        }
        Ok(None)
    }

    /// `fd<>path`: written where the same descriptor reads.
    pub(super) fn read_write_file(
        &self,
        fd: i32,
        path: PathBuf,
        word: String,
    ) -> open_file::OpenFile {
        match self.input_fds.get(&fd) {
            Some(input) => open_file::OpenFile::reading(path, word, input.source.clone()),
            None => open_file::OpenFile::new(path, word, false),
        }
    }

    /// What `>&fd` copies. The outer `None`: not open; the inner one: open
    /// for reading only, nothing to write to.
    fn copy_fd(&self, fd: i32, fds: &OpenFds) -> Option<Option<FdTarget>> {
        if let Some(stream) = Stream::of_fd(fd) {
            return Some(Some(fds.streams[stream as usize].clone()));
        }
        if let Some((_, target)) = fds.high.iter().find(|(n, _)| *n == fd) {
            return target.clone().map(Some);
        }
        match self.exec_fd_table.get(&fd) {
            Some(FdTarget::Closed) => None,
            Some(target) => Some(Some(target.clone())),
            None => self.fd_is_open(fd).then_some(None),
        }
    }

    /// Start a scope that collects stdout (`$( )`, a stage). Stderr goes on
    /// to the scope around it. The caller restores `scope` and
    /// `exec_fd_table`, which a subshell snapshot holds.
    pub(super) fn begin_capture(&mut self) {
        let err = FdTarget::Scope(Arc::clone(&self.scope), Stream::Err);
        self.scope = OutputScope::new([None, Some(err)]);
        self.exec_fd_table.remove(&1);
    }

    /// End such a scope: wait for the jobs that still write to it, as the
    /// reader of a pipe waits for its end, and add what they wrote. The shell
    /// inside is done, so its descriptors close.
    pub(super) fn end_capture<'a>(
        &'a mut self,
        result: &'a mut ExecResult,
    ) -> Boxed<'a, Result<()>> {
        self.close_shell_fds();
        self.wait_for_writers(result)
    }

    fn wait_for_writers<'a>(&'a mut self, result: &'a mut ExecResult) -> Boxed<'a, Result<()>> {
        Box::pin(async move {
            if Arc::strong_count(&self.scope.writers) > 1 {
                let writers = Arc::clone(&self.scope.writers);
                let budget = self.execution_budget.clone();
                let jobs = Arc::clone(&self.jobs);
                let done = jobs.wait_until(|_| (Arc::strong_count(&writers) <= 2).then_some(()));
                budget.run(done).await?;
            }
            self.take_late_output(result)?;
            self.scope.end();
            Ok(())
        })
    }

    /// Run a command that runs others (a function, `eval`, a child shell)
    /// inside its redirects. The command says in `output_routed` that it got
    /// as far as running them; else what it returns is its own report.
    pub(super) fn in_output_region<'a, F>(
        &'a mut self,
        redirects: &'a [Redirect],
        run: F,
    ) -> Boxed<'a, Result<ExecResult>>
    where
        // The unused argument says that `'a` outlives `'s`, so that `run` may
        // borrow what the caller borrowed.
        F: for<'s> FnOnce(&'s mut Self, [&'s &'a (); 0]) -> Boxed<'s, Result<ExecResult>>
            + Send
            + 'a,
    {
        Box::pin(async move {
            let mut region = match self.enter_output_region(redirects).await? {
                Ok(region) => region,
                Err(failed) => return Ok(failed),
            };
            self.output_routed = false;
            let live = self.begin_live_region(&mut region);
            let mut result = match &live {
                Some(live) => {
                    let body = run(self, []);
                    Box::pin(live.run(body)).await
                }
                None => run(self, []).await,
            };
            let passed_on = self.end_live_region(live, &mut region, &mut result);
            self.settle_own_output(&mut result, None).await;
            let output = self.leave_output_region(region, &mut result);
            let result = self.write_region_output(result?, output).await?;
            self.end_passed_on(passed_on, result).await
        })
    }

    /// Collect the stdout of a command this shell runs for itself, without a
    /// subshell around it (`compgen -C`).
    pub(super) fn enter_capture(&mut self) -> CaptureScope {
        let saved = CaptureScope {
            callback: self.output_callback.take(),
            scope: Arc::clone(&self.scope),
            stdout: self.exec_fd_table.get(&1).cloned(),
        };
        self.begin_capture();
        saved
    }

    pub(super) async fn leave_capture(
        &mut self,
        saved: CaptureScope,
        result: &mut Result<ExecResult>,
    ) {
        if let Ok(r) = result
            && let Err(e) = self.wait_for_writers(r).await
        {
            *result = Err(e);
        }
        self.scope.end();
        self.scope = saved.scope;
        self.output_callback = saved.callback;
        if let Some(target) = saved.stdout {
            self.exec_fd_table.insert(1, target);
        }
    }

    /// Point a forked job's output at this shell's fd 1 and 2: it writes
    /// there itself, whenever it does. Returns what keeps `$( )` waiting for
    /// it. `stdout_elsewhere`: the job's own redirects send its stdout away.
    pub(super) fn connect_job_output(
        &self,
        child: &mut Interpreter,
        stdout_elsewhere: bool,
    ) -> Option<Arc<()>> {
        let out = self.stream_target(Stream::Out);
        let writer = match live_target(&out) {
            Some(FdTarget::Scope(scope, stream)) if !stdout_elsewhere => {
                Some(Arc::clone(&owner(&scope, stream).0.writers))
            }
            _ => None,
        };
        child.exec_fd_table.insert(1, out);
        child
            .exec_fd_table
            .insert(2, self.stream_target(Stream::Err));
        child.scope = OutputScope::new([None, None]);
        writer
    }

    /// A shell ends: its descriptors close, so that what reads from them
    /// (`exec > >(cmd)`) sees the end.
    pub(super) fn close_shell_fds(&mut self) {
        self.exec_fd_table.clear();
    }

    /// End of a job: what its shell still returns goes the same way.
    pub(super) async fn finish_job_output(&mut self, result: &mut ExecResult) -> Result<()> {
        self.route_own_output(result, None).await?;
        self.scope.end();
        Ok(())
    }

    /// Whether `redirects` send stdout somewhere else than fd 1.
    pub(super) fn redirects_stdout(redirects: &[Redirect]) -> bool {
        redirects.iter().any(|r| {
            r.fd_var.is_none()
                && match r.kind {
                    RedirectKind::OutputBoth => true,
                    RedirectKind::Output | RedirectKind::Clobber | RedirectKind::Append => {
                        matches!(r.fd, None | Some(1))
                    }
                    RedirectKind::ReadWrite => r.fd == Some(1),
                    RedirectKind::DupOutput => {
                        matches!(r.fd, None | Some(1))
                            && !matches!(r.target.parts.as_slice(), [WordPart::Literal(t)] if t == "1")
                    }
                    _ => false,
                }
        })
    }
}
