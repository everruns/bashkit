//! Coprocesses: `coproc [NAME] command`.
//!
//! Important decisions:
//! - A coproc is a background job (see `jobs.rs`) whose stdin and stdout
//!   are two in-process [`pipe::Pipe`]s, the same bounded pipe concurrent
//!   pipeline stages use. The body runs on a forked shell (subshell
//!   isolation, nothing touches the host), polled together with the
//!   foreground on the same task, so it makes progress whenever the shell
//!   blocks: on a read of `${NAME[0]}`, on a full `${NAME[1]}`, in `wait`.
//!   A request/response loop (`echo q >&${C[1]}; read r <&${C[0]}`)
//!   therefore works line by line, and `tr`-style bodies that read to EOF
//!   finish once the write end is closed.
//! - Descriptors: `${NAME[1]}` is an `exec_fd_table` entry
//!   ([`FdTarget::Coproc`]), `${NAME[0]}` an [`InputFd`] in
//!   `input_fds`. Both hold the pipe end behind an `Arc`, so dups
//!   (`exec 5>&${C[1]}`) and subshell snapshots share it and the end closes
//!   (EOF for the coproc, SIGPIPE for its writes) when the last copy goes.
//!   The coproc's own fork never sees its write end, or another coproc's.
//! - fd numbers follow bash, which moves all four pipe ends to the highest
//!   free fds below 64 (parent read, child write, child read, parent
//!   write) and keeps the outer two: 63/60 for the first coproc, 62/58
//!   for a second one while the first is open.
//! - Cleanup is deterministic, not on SIGCHLD timing: once `wait` has
//!   reaped the coproc's job, the next command boundary unsets NAME and
//!   NAME_PID and closes its fds. Output it wrote before exiting stays
//!   readable until then (bash may lose it if it reaps first).
//! - Jobs are scoped to one `exec()` call, so are coprocs: at the end of
//!   `exec()` the shell's ends are closed (the coproc sees EOF) and NAME is
//!   unset before the remaining jobs are awaited.
//! - Sequential mode (`concurrent_jobs(false)`) runs the body to completion
//!   at `coproc` with stdin at end of input; its output stays readable.
//! - THREAT[TM-DOS-063]/[TM-DOS-122]: a coproc takes a background-job slot
//!   and two persistent descriptors; pipes buffer at most
//!   [`pipe::PIPE_CAPACITY`] plus one command's output before the writer
//!   waits.

use super::*;

/// Held while a coproc lives: its job slot and the room for its shell.
type CoprocSlot = (jobs::JobSlot, pipeline_admission::ForkedCode);

/// A readable descriptor (`exec 3<file`, `cmd 3<<E`, `3<&0`, a coproc's
/// output): an open file description. A copy (`4<&3`, a subshell, a job, a
/// pipeline stage) shares the source, so a line read through one is gone for
/// all.
#[derive(Clone)]
pub(super) struct InputFd {
    pub(super) source: super::stdin::ShellStdin,
    /// Holds a coproc's stdout pipe open for reading.
    end: Option<Arc<pipe::ReadEnd>>,
}

impl InputFd {
    pub(super) fn new(data: crate::StreamData) -> Self {
        Self {
            source: super::stdin::ShellStdin::new(Some(data), None),
            end: None,
        }
    }

    /// `N<&0`.
    pub(super) fn sharing(source: super::stdin::ShellStdin) -> Self {
        Self { source, end: None }
    }

    fn reading(pipe: Arc<pipe::Pipe>) -> Self {
        Self {
            source: super::stdin::ShellStdin::new(None, Some(Arc::clone(&pipe))),
            end: Some(Arc::new(pipe::ReadEnd(pipe))),
        }
    }

    pub(super) fn pipe(&self) -> Option<&Arc<pipe::Pipe>> {
        self.end.as_ref().map(|end| &end.0)
    }
}

/// Write end of a coproc's stdin pipe, as an fd-table target.
#[derive(Clone)]
pub(super) struct CoprocWriter(Arc<pipe::WriteEnd>);

impl std::fmt::Debug for CoprocWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CoprocWriter")
    }
}

impl CoprocWriter {
    pub(super) fn pipe(&self) -> &Arc<pipe::Pipe> {
        &self.0.0
    }

    /// Append `data`. A write after the coproc exited is dropped.
    // WTF: bash gets SIGPIPE (the shell dies) writing to a coproc that
    // exited but was not reaped yet; a sandboxed shell should not.
    pub(super) fn write(&self, data: &[u8]) {
        let _ = self.pipe().write(data);
    }
}

/// Wait while the coproc's stdin pipe holds a full buffer (it drains as
/// the coproc reads, or the coproc exits).
pub(super) async fn coproc_backpressure(w: &CoprocWriter) {
    Box::pin(w.pipe().writable()).await;
}

/// The simple command a coproc body consists of (`cat`, `{ cat; }`).
fn lone_simple_command(body: &Command) -> Option<&SimpleCommand> {
    match body {
        Command::Simple(simple) => Some(simple),
        Command::Compound(CompoundCommand::BraceGroup(cmds), redirects) if redirects.is_empty() => {
            match cmds.as_slice() {
                [Command::Simple(simple)] => Some(simple),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A live coproc of this shell.
pub(super) struct CoprocEntry {
    name: String,
    /// Job-table key.
    job: usize,
    pid: u32,
    read_fd: i32,
    write_fd: i32,
    /// The coproc's stdout pipe (read by `${NAME[0]}`).
    output: Arc<pipe::Pipe>,
    /// The coproc's stdin pipe (written by `${NAME[1]}`).
    input: Arc<pipe::Pipe>,
}

/// Tells who waits for a [`crate::builtins::PipedCommand`] that it is gone,
/// also when it was killed.
struct PipedEnd(Arc<crate::builtins::PipedCommand>);

impl Drop for PipedEnd {
    fn drop(&mut self) {
        self.0.end(Ok(143));
    }
}

impl Interpreter {
    /// `coproc [NAME] command`. Boxed: this is one arm of the compound
    /// dispatch, so its state stays off that future.
    pub(super) fn execute_coproc<'a>(
        &'a mut self,
        coproc: &'a CoprocCommand,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExecResult>> + Send + 'a>> {
        Box::pin(async move {
            let mut stderr = String::new();
            if let Some(warning) = self.coproc_still_exists_warning() {
                stderr.push_str(&warning);
            }
            let (read_fd, write_fd) = self.allocate_coproc_fds()?;

            let input = pipe::Pipe::new();
            let output = pipe::Pipe::new();
            let code = std::slice::from_ref(&*coproc.body);
            let Some((mut child, slot)) = self.fork_for_coproc(code, &mut stderr) else {
                self.last_exit_code = 1;
                return Ok(ExecResult::err(stderr, 1));
            };
            child
                .exec_fd_table
                .retain(|_, t| !matches!(t, FdTarget::Coproc(_)));
            // Its stderr is this shell's fd 2; its stdout is the pipe.
            self.connect_job_output(&mut child, true);
            child.begin_capture();
            child.job_stdin = super::stdin::JobStdin::Given;
            if self.concurrent_jobs {
                child.stdin = super::stdin::ShellStdin::new(None, Some(Arc::clone(&input)));
                child.pipe_out = Some(Arc::clone(&output));
                let sink = Arc::clone(&output);
                child.output_callback = Some(Box::new(move |out, _err| {
                    sink.write(out.as_bytes());
                }));
            } else {
                // Nobody can write before the body has run: stdin is at EOF.
                input.close_write();
                child.stdin = super::stdin::ShellStdin::new(Some(crate::StreamData::new()), None);
            }
            let child_pid = child.bashpid;
            let body = coproc.body.clone();
            let streaming = self.concurrent_jobs;
            let job_diag = self.diag_prefix();
            let read_end = pipe::ReadEnd(Arc::clone(&input));
            let write_end = pipe::WriteEnd(Arc::clone(&output));
            let mut fut: jobs::JobFuture = Box::pin(async move {
                let _slot = slot;
                let _read_end = read_end;
                // A lone `cat`/`tr`/`grep` (`coproc cat`, `coproc { tr a-z
                // A-Z; }`) streams like a pipeline stage: each line written
                // in comes out before end of input.
                if streaming
                    && let Some(simple) = lone_simple_command(&body)
                    && Self::streams_stdout(simple)
                {
                    child.stream_stdout_command = Some(simple as *const SimpleCommand as usize);
                }
                let jobs = Arc::clone(&child.jobs);
                let mut result = jobs::with_jobs(&jobs, child.execute_command(&body)).await;
                if let Err(e) = child
                    .run_subshell_exit_trap(&mut result, None, super::command_redirects(&body))
                    .await
                {
                    result = Err(e);
                }
                child.close_shell_fds();
                jobs.finish_all().await;
                if let Ok(r) = &mut result
                    && let Err(e) = child.end_capture(r).await
                {
                    result = Err(e);
                }
                let result = result.and_then(|mut r| {
                    r.stderr.admit_storage(&child.execution_budget)?;
                    Ok(r)
                });
                let mut r = match result {
                    Ok(r) => r,
                    Err(e) => return ExecResult::err(format!("{job_diag}{e}\n"), 1),
                };
                // Output not yet sent at a command boundary goes now.
                let sent = child.output_stream_stdout_bytes.min(r.stdout.len());
                write_end.0.write(&r.stdout.as_bytes()[sent..]);
                r.stdout = crate::StreamData::new();
                if write_end.0.is_broken() {
                    r.exit_code = 141;
                } else if let ControlFlow::Exit(code) | ControlFlow::Return(code) = r.control_flow {
                    r.exit_code = code;
                }
                r.control_flow = ControlFlow::None;
                r
            });

            let text = format!("coproc {} {}", coproc.name, describe_command(&coproc.body));
            // Poll once (sequential mode: to completion). A body that never
            // blocks finishes here; its stderr is this command's.
            let finished = if self.concurrent_jobs {
                match std::future::poll_fn(|cx| std::task::Poll::Ready(fut.as_mut().poll(cx))).await
                {
                    std::task::Poll::Ready(r) => Some(r),
                    std::task::Poll::Pending => None,
                }
            } else {
                Some(fut.as_mut().await)
            };
            let mut stderr = crate::StreamData::from(stderr);
            let (job, pid) = match finished {
                Some(mut result) => {
                    if stderr.is_empty() {
                        stderr = std::mem::take(&mut result.stderr);
                    } else {
                        stderr.try_absorb(
                            &mut result.stderr,
                            usize::MAX,
                            &self.execution_budget,
                        )?;
                    }
                    self.jobs.lock().spawn_finished(child_pid, text, result)
                }
                None => self.jobs.lock().spawn_running(child_pid, text, fut),
            };

            self.input_fds
                .insert(read_fd, InputFd::reading(Arc::clone(&output)));
            self.exec_fd_table.insert(
                write_fd,
                FdTarget::Coproc(CoprocWriter(Arc::new(pipe::WriteEnd(Arc::clone(&input))))),
            );
            let name = coproc.name.clone();
            let mut arr = HashMap::new();
            arr.insert(0, read_fd.to_string());
            arr.insert(1, write_fd.to_string());
            // THREAT[TM-INJ-019]: a readonly name keeps its value. The coproc
            // runs all the same.
            let pid_name = format!("{name}_PID");
            let mut refused = ExecResult::default();
            if self.is_var_readonly(&name) {
                self.fail_readonly(&mut refused, &name, 0);
            } else {
                self.arrays_mut().insert(name.clone(), arr.into());
                if self.is_var_readonly(&pid_name) {
                    self.fail_readonly(&mut refused, &pid_name, 0);
                } else {
                    self.vars_mut().insert(pid_name, pid.to_string());
                }
            }
            stderr.append(&refused.stderr);
            self.last_bg_pid = Some(pid.to_string());
            self.coprocs.push(CoprocEntry {
                name,
                job,
                pid,
                read_fd,
                write_fd,
                output,
                input,
            });
            self.last_exit_code = refused.exit_code;
            Ok(ExecResult { stderr, ..refused })
        })
    }

    /// bash keeps one coproc at a time and warns when a new one starts
    /// while it runs (the new one still starts).
    fn coproc_still_exists_warning(&self) -> Option<String> {
        let jobs = self.jobs.lock();
        let running: Vec<usize> = jobs.running_ids();
        let live = self
            .coprocs
            .iter()
            .rev()
            .find(|c| running.contains(&c.job))?;
        Some(self.diag(format!(
            "warning: execute_coproc: coproc [{}:{}] still exists\n",
            live.pid, live.name
        )))
    }

    /// The fd pair for a new coproc (see the module docs).
    fn allocate_coproc_fds(&self) -> Result<(i32, i32)> {
        let mut free = Vec::with_capacity(4);
        let mut fd = redirection::COPROC_FIRST_FD;
        while free.len() < 4 && fd >= 3 {
            if !self.fd_is_open(fd) {
                free.push(fd);
            }
            fd -= 1;
        }
        let max = self.limits.max_file_descriptors;
        if free.len() < 4 || self.persistent_fd_count() + 2 > max {
            return Err(crate::limits::LimitExceeded::MaxFileDescriptors(max).into());
        }
        Ok((free[0], free[3]))
    }

    /// Fork the shell for a coproc body and claim its job slot. On failure
    /// the fork error is appended to `stderr`.
    fn fork_for_coproc(
        &mut self,
        code: &[Command],
        stderr: &mut String,
    ) -> Option<(Interpreter, CoprocSlot)> {
        // THREAT[TM-DOS-122]: a coproc is a background job.
        let slot = self.jobs.try_claim(self.limits.max_background_jobs);
        let storage = self.fork_storage_for(code).ok();
        let no_memory = storage.is_none();
        let mut child = self.fork_for_job();
        child.live_regions = Some(Default::default());
        child.ending.expansion_status = 1;
        let depth_ok = child.counters.push_subshell(&child.limits).is_ok();
        match slot.filter(|_| depth_ok).zip(storage) {
            Some(slot) => Some((child, slot)),
            None => {
                stderr.push_str(&self.fork_refused(no_memory));
                None
            }
        }
    }

    /// At a command boundary: forget coprocs whose job `wait` reaped,
    /// unsetting NAME / NAME_PID and closing their fds like bash does.
    #[inline(never)]
    pub(super) fn reap_coprocs(&mut self) {
        if self.coprocs.is_empty() {
            return;
        }
        let ids = self.jobs.lock().ids();
        let (gone, live): (Vec<_>, Vec<_>) = std::mem::take(&mut self.coprocs)
            .into_iter()
            .partition(|c| !ids.contains(&c.job));
        self.coprocs = live;
        for c in gone {
            self.drop_coproc(c);
        }
    }

    /// End of `exec()`: close every coproc's fds (it sees EOF) and unset
    /// its variables before the remaining jobs are awaited.
    pub(super) fn close_coprocs(&mut self) {
        for c in std::mem::take(&mut self.coprocs) {
            self.drop_coproc(c);
        }
    }

    fn drop_coproc(&mut self, c: CoprocEntry) {
        if self
            .input_fds
            .get(&c.read_fd)
            .and_then(InputFd::pipe)
            .is_some_and(|p| Arc::ptr_eq(p, &c.output))
        {
            self.input_fds.remove(&c.read_fd);
        }
        if matches!(self.exec_fd_table.get(&c.write_fd),
            Some(FdTarget::Coproc(w)) if Arc::ptr_eq(w.pipe(), &c.input))
        {
            self.exec_fd_table.remove(&c.write_fd);
        }
        if self.is_var_readonly(&c.name) {
            let message = format!("{}: cannot unset: readonly variable\n", c.name);
            self.queue_shell_stderr(&self.diag(message).into());
            return;
        }
        self.arrays_mut().remove(&c.name);
        let pid_name = format!("{}_PID", c.name);
        if !self.is_var_readonly(&pid_name) {
            self.vars_mut().remove(&pid_name);
        }
    }

    /// The `>(cmd)` that `/dev/fd/N` names in the redirects of `exec`.
    pub(super) fn take_deferred_proc_sub(&mut self, fd: i32) -> Option<DeferredProcSub> {
        let at = self.deferred_proc_subs.iter().rposition(|s| s.fd == fd)?;
        Some(self.deferred_proc_subs.remove(at))
    }

    /// A command is done, but a job it started still writes to its `>(cmd)`:
    /// `cmd` goes on beside the shell.
    pub(super) fn leave_substitution_running<'a>(
        &'a mut self,
        mut substitution: DeferredProcSub,
        result: &'a mut Result<ExecResult>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let Some(sink) = substitution.sink.take() else {
                return Ok(());
            };
            match self.start_output_substitution(substitution).await {
                Ok(writer) => {
                    writer.write(&sink.take_collected());
                    sink.connect(writer);
                }
                Err(message) => {
                    if let Ok(r) = result {
                        r.stderr.push_str(&message);
                    }
                }
            }
            Ok(())
        })
    }

    /// Run a command of awk beside the builtin plan that asked for it.
    #[inline(never)]
    pub(super) fn start_piped_command(&mut self, piped: Arc<crate::builtins::PipedCommand>) {
        if !self.concurrent_jobs {
            return piped.refuse();
        }
        // The driver runs it another way, so nothing is reported.
        let Some((mut child, slot)) = self.fork_for_coproc(&[], &mut String::new()) else {
            return piped.refuse();
        };
        child
            .exec_fd_table
            .retain(|_, t| !matches!(t, FdTarget::Coproc(_)));
        self.connect_job_output(&mut child, true);
        child.begin_capture();
        child.pipe_out = Some(Arc::clone(&piped.output));
        child.region_on_terminal = piped.terminal;
        let sink = Arc::clone(&piped.output);
        child.output_callback = Some(Box::new(move |out, _err| {
            sink.write(out.as_bytes());
        }));
        let errors = pipe::WriteEnd(Arc::clone(&piped.errors));
        child
            .exec_fd_table
            .insert(2, FdTarget::Coproc(CoprocWriter(Arc::new(errors))));
        child.stdin = match &piped.input {
            Some(input) => {
                child.job_stdin = super::stdin::JobStdin::Given;
                super::stdin::ShellStdin::new(None, Some(Arc::clone(input)))
            }
            None => self.stdin.clone(),
        };
        let command = super::subcommand_to_command(&crate::builtins::SubCommand {
            name: "sh".to_string(),
            args: vec!["-c".to_string(), piped.command.clone()],
            stdin: None,
            assignments: Vec::new(),
        });
        let pid = child.bashpid;
        let ended = PipedEnd(Arc::clone(&piped));
        let fut: jobs::JobFuture = Box::pin(async move {
            let _slot = slot;
            let ended = ended;
            let _read_end = ended.0.input.clone().map(pipe::ReadEnd);
            let write_end = pipe::WriteEnd(Arc::clone(&ended.0.output));
            let jobs = Arc::clone(&child.jobs);
            let mut result = jobs::with_jobs(&jobs, child.execute_command(&command)).await;
            child.close_shell_fds();
            jobs.finish_all().await;
            if let Ok(r) = &mut result
                && let Err(e) = child.end_capture(r).await
            {
                result = Err(e);
            }
            let status = result.map(|r| {
                // Output not yet sent at a command boundary goes now.
                let sent = child.output_stream_stdout_bytes.min(r.stdout.len());
                write_end.0.write(&r.stdout.as_bytes()[sent..]);
                ended.0.errors.write(r.stderr.as_bytes());
                match r.control_flow {
                    _ if write_end.0.is_broken() => 141,
                    ControlFlow::Exit(code) | ControlFlow::Return(code) => code,
                    _ => r.exit_code,
                }
            });
            let code = status.as_ref().copied().unwrap_or(1);
            ended.0.end(status);
            ExecResult::with_code(String::new(), code)
        });
        self.jobs.lock().spawn_beside(pid, fut);
    }

    /// Run the `cmd` of `exec > >(cmd)` beside this shell, reading what is
    /// written to the returned descriptor. It writes where fd 1 and 2 point
    /// now, each command when it ends, and a lone `cat` or `tee` at once
    /// ([`Self::unbuffered_filter`]). The error is what an `exec` that fails reports.
    pub(super) async fn start_output_substitution(
        &mut self,
        substitution: DeferredProcSub,
    ) -> std::result::Result<CoprocWriter, String> {
        let DeferredProcSub { pid, commands, .. } = substitution;
        if !self.concurrent_jobs {
            // It would have to run after commands that are not known yet.
            return Err(self.diag("exec: >(command) needs concurrent jobs, which are off\n"));
        }
        let mut stderr = String::new();
        let Some((mut child, slot)) = self.fork_for_coproc(&commands, &mut stderr) else {
            return Err(stderr);
        };
        // bash leaves the write ends of earlier substitutions open in this
        // one, so that closing them does not end those. Not copied.
        child
            .exec_fd_table
            .retain(|_, t| !matches!(t, FdTarget::Coproc(_)));
        let writer = self.connect_job_output(&mut child, false);
        child.bashpid = pid;
        child.ending = ShellEnding::SUBSTITUTION;
        child.xtrace_depth += 1;
        let input = pipe::Pipe::new();
        child.job_stdin = super::stdin::JobStdin::Given;
        child.stdin = super::stdin::ShellStdin::new(None, Some(Arc::clone(&input)));
        let read_end = pipe::ReadEnd(Arc::clone(&input));
        let write_end = pipe::WriteEnd(Arc::clone(&input));
        let job_diag = self.diag_prefix();
        let fut: jobs::JobFuture = Box::pin(async move {
            let _slot = slot;
            let _writer = writer;
            let _read_end = read_end;
            let jobs = Arc::clone(&child.jobs);
            let run = async {
                match child.unbuffered_filter(&commands).await? {
                    Some(filter) => child.run_unbuffered_filter(filter, &input).await,
                    None => child.run_substitution_list(&commands).await,
                }
            };
            let mut result = jobs::with_jobs(&jobs, run).await;
            if let Err(e) = child.run_subshell_exit_trap(&mut result, None, &[]).await {
                result = Err(e);
            }
            let mut r = match result {
                Ok(r) => r,
                Err(e) => ExecResult::err(format!("{job_diag}{e}\n"), 1),
            };
            let status = match r.control_flow {
                ControlFlow::Exit(code) | ControlFlow::Return(code) => code,
                _ => r.exit_code,
            };
            let _ = child.finish_job_output(&mut r).await;
            child.close_shell_fds();
            jobs.finish_all().await;
            ExecResult::with_code(String::new(), status)
        });
        self.jobs.lock().spawn_substitution(pid, fut);
        Ok(CoprocWriter(Arc::new(write_end)))
    }

    /// The lone `cat` or `tee` of a `>( )`, which passes on what it reads at
    /// once. Its words are expanded here, one time. `None`: run the list as it
    /// stands.
    async fn unbuffered_filter(&mut self, commands: &[Command]) -> Result<Option<SimpleCommand>> {
        let [command] = commands else {
            return Ok(None);
        };
        let Some(simple) = lone_simple_command(command) else {
            return Ok(None);
        };
        let [WordPart::Literal(name)] = simple.name.parts.as_slice() else {
            return Ok(None);
        };
        // A file it redirects to would be opened anew for each piece.
        let same_outputs = simple.redirects.iter().all(|r| match r.kind {
            RedirectKind::DupOutput => true,
            RedirectKind::Output | RedirectKind::Append => {
                matches!(r.target.parts.as_slice(), [WordPart::Literal(t)] if t == "/dev/null")
            }
            _ => false,
        });
        if !matches!(name.as_str(), "cat" | "tee")
            || !same_outputs
            || !simple.assignments.is_empty()
            || !self.is_bundled(name)
            || self.scoped.functions.contains_key(name)
            || self.scoped.aliases.contains_key(name)
            || (name == "cat" && !simple.args.is_empty())
        {
            return Ok(None);
        }
        let mut filter = simple.clone();
        filter.args.clear();
        for word in &simple.args {
            for field in self.expand_word_to_fields(word).await? {
                filter.args.push(Word::quoted_literal(field));
            }
        }
        Ok(Some(filter))
    }

    /// Run `filter` on each piece of input as it arrives. The first `tee`
    /// opens its files, the next ones append.
    async fn run_unbuffered_filter(
        &mut self,
        mut filter: SimpleCommand,
        input: &pipe::Pipe,
    ) -> Result<ExecResult> {
        let is_tee = !filter.args.is_empty()
            || matches!(filter.name.parts.as_slice(), [WordPart::Literal(n)] if n == "tee");
        let mut all = ExecResult::default();
        let mut first = true;
        // It is one command, however many pieces it reads.
        let commands = self.counters.commands;
        loop {
            let piece = input.read_some().await;
            let ended = piece.is_empty();
            if ended && !first {
                return Ok(all);
            }
            self.counters.commands = commands;
            self.stdin = super::stdin::ShellStdin::new(Some(piece.into()), None);
            let mut done = self
                .execute_command(&Command::Simple(filter.clone()))
                .await?;
            self.append_output(
                &mut all.stdout,
                &mut all.stderr,
                &mut done.stdout,
                &mut done.stderr,
                false,
            )?;
            all.exit_code = all.exit_code.max(done.exit_code);
            if ended {
                return Ok(all);
            }
            if first && is_tee {
                // A file that would not open has been reported.
                let mut open = Vec::with_capacity(filter.args.len() + 1);
                open.push(Word::quoted_literal("-a"));
                for word in std::mem::take(&mut filter.args) {
                    let name = word.to_string();
                    let path = self.resolve_path(&name);
                    if name.starts_with('-') || self.fs.exists(&path).await.unwrap_or(true) {
                        open.push(word);
                    }
                }
                filter.args = open;
            }
            first = false;
        }
    }

    /// The list of a `>( )`, up to where it ends.
    async fn run_substitution_list(&mut self, commands: &[Command]) -> Result<ExecResult> {
        let mut all = ExecResult::default();
        for cmd in commands {
            let mut done = self.execute_command(cmd).await?;
            self.append_output(
                &mut all.stdout,
                &mut all.stderr,
                &mut done.stdout,
                &mut done.stderr,
                false,
            )?;
            all.exit_code = done.exit_code;
            if self.proc_sub_list_ends(&done) {
                all.control_flow = done.control_flow;
                break;
            }
        }
        Ok(all)
    }

    /// End of `exec()`: what `exec > >(cmd)` started sees the end of its
    /// input. Like jobs, it is scoped to the call, so the descriptor goes.
    pub(super) fn close_substitution_fds(&mut self) {
        self.exec_fd_table
            .retain(|_, t| !matches!(t, FdTarget::Coproc(_)));
    }

    /// The readable fds a forked shell inherits: all but the read ends
    /// `coproc` itself opened, which bash closes in its children.
    pub(super) fn inherited_input_fds(&self) -> HashMap<i32, InputFd> {
        let mut fds = self.input_fds.clone();
        for coproc in &self.coprocs {
            if fds
                .get(&coproc.read_fd)
                .and_then(InputFd::pipe)
                .is_some_and(|pipe| Arc::ptr_eq(pipe, &coproc.output))
            {
                fds.remove(&coproc.read_fd);
            }
        }
        fds
    }

    /// `read -u N` / `mapfile -u N` with N >= 3: that number.
    pub(super) fn u_option_fd(reader: &str, args: &[String]) -> Option<i32> {
        if !matches!(reader, "read" | "mapfile" | "readarray") {
            return None;
        }
        let mut iter = args.iter();
        let fd = loop {
            let arg = iter.next()?;
            if arg == "-u" {
                break iter.next()?.parse::<i32>().ok()?;
            }
            if let Some(rest) = arg.strip_prefix("-u")
                && let Ok(fd) = rest.parse::<i32>()
            {
                break fd;
            }
        };
        (fd > 2).then_some(fd)
    }

    /// `cat /dev/fd/3`: what is left of the open fd 3 is that file while the
    /// command runs (it closes with its process substitutions).
    pub(super) fn open_fd_operands(&mut self, args: &[String]) {
        if self.input_fds.is_empty() {
            return;
        }
        for arg in args.iter().filter(|arg| arg.starts_with("/dev/fd/")) {
            if let Some(n) = self.fd_alias(Path::new(arg))
                && let Some(view) = self.input_fds.get(&n).and_then(|fd| fd.source.view())
            {
                self.proc_subs
                    .open(n, crate::fs::ProcSubData::Input(Arc::new(view)));
            }
        }
    }

    /// `ShellStdin::fill`, ended by the `-t` of a `read`: what came before the
    /// time ran out stays for it, and `read_wait_status` tells its status.
    pub(super) async fn fill_input(
        &self,
        source: &super::stdin::ShellStdin,
        demand: StdinDemand,
        read_args: Option<&[String]>,
    ) {
        let timeout = read_args.and_then(|args| builtins::record_spec(args).1);
        let status = match timeout {
            Some(0.0) => i32::from(!source.is_ready()),
            Some(secs) if secs > 0.0 => {
                let wait = std::time::Duration::from_secs_f64(secs.min(86_400.0));
                let fill = source.fill(demand);
                match self.timer().timeout(wait, fill).await {
                    Ok(()) => 0,
                    // 128 + SIGALRM
                    Err(_) => 142,
                }
            }
            _ => {
                source.fill(demand).await;
                0
            }
        };
        if read_args.is_some() {
            self.read_wait_status
                .store(status, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// What a command takes from a readable fd: as much as it reads (`read`
    /// one record, `head -n 2` two lines, `cat` the rest, `true` nothing).
    pub(super) async fn take_input(
        &self,
        source: &super::stdin::ShellStdin,
        demand: StdinDemand,
        read_args: Option<&[String]>,
    ) -> Result<Option<crate::StreamData>> {
        self.fill_input(source, demand, read_args).await;
        if let Some(e) = source.take_error() {
            return Err(self.read_error(None, e));
        }
        Ok(source.take(|bytes| match (read_args, demand) {
            (_, StdinDemand::Nothing) => 0,
            (Some(args), _) => builtins::read_consumed_len(bytes, args),
            (None, StdinDemand::All) => bytes.len(),
            (None, StdinDemand::Bytes(n)) => n.min(bytes.len()),
            (None, StdinDemand::Line) => lines_len(bytes, 1),
            (None, StdinDemand::Record(spec)) => builtins::RecordScan::new(spec)
                .end(bytes)
                .unwrap_or(bytes.len()),
            (None, StdinDemand::Lines(n)) => lines_len(bytes, n),
        }))
    }

    /// A file opened by a redirect could not be read to its end, or not
    /// under the limits.
    pub(super) fn read_error(&self, command: Option<&str>, error: crate::Error) -> crate::Error {
        if matches!(
            error,
            crate::Error::ResourceLimit(_) | crate::Error::Cancelled
        ) {
            return error;
        }
        let reason = crate::error::io_error_reason(&error);
        let command = command.map(|c| format!("{c}: ")).unwrap_or_default();
        crate::Error::CommandFailure(self.diag(format!("{command}read error: {reason}\n")))
    }
}
