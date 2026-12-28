//! Job control: background jobs (`cmd &`) as concurrently polled futures.
//!
//! Decisions:
//! - A job runs on a forked interpreter (the same isolation as a subshell)
//!   as a boxed `'static` future. Jobs are not `tokio::spawn`ed: the
//!   interpreter's `execute()` polls them together with the foreground script
//!   on the same task ([`JobDriver`]), so no threads or reactor are needed,
//!   wasm keeps working, and a `Terminal`'s pull-driven session future drives
//!   its jobs too. Jobs make progress whenever the foreground awaits
//!   (`sleep`, `wait`, I/O), which is what `a & b & wait` needs.
//! - Spawning polls the job once right away. A job that never blocks (`echo
//!   hi &`) finishes inside that poll, so its output lands in order, as it
//!   did when jobs ran synchronously. Only jobs that block run concurrently.
//! - A job writes its output itself, to what fd 1 and 2 of its shell were
//!   when it started (`output.rs`). Output that goes back to the caller is
//!   delivered at the next `wait`, top-level command boundary, or the end of
//!   `exec()` (which waits for every job, like a pipe reader waiting for EOF).
//!   A job's result carries text only when it ended in an error.
//! - The command of `exec > >(cmd)` is an unlisted job (`substitutions`): not
//!   in `jobs`, but `$!`, `wait PID` and `kill PID` know it, and the job cap
//!   counts it.
//! - `kill` drops the job's future (immediate, even mid-`sleep`); the job
//!   reports 128 + signal (143 for TERM).
//! - THREAT[TM-DOS-122]: live jobs are capped by
//!   `ExecutionLimits::max_background_jobs`; past the cap `&` fails. Jobs share
//!   the request's execution budget, cancellation token and timeout.
//! - The table is shared with the subshells and child shells that run in
//!   place, but a job belongs to the shell that started it (`Job::owner`,
//!   `JobTable::shells`): only that shell can `wait` for it. As in bash, the
//!   list a `$( )`, a pipeline stage or a `<( )` starts with still shows its
//!   parent's jobs (`$(jobs | wc -l)`), a `( )` or a `bash -c` starts empty.
//!   A shell that ends leaves its running jobs to finish unlisted.
//! - Virtual PIDs start at [`FIRST_PID`] and never reuse; `$$` of the first
//!   shell is 1.
//!   The counter is shared by every table forked from a session (#3199): a
//!   pipeline stage or job has a job table of its own, but a `$BASHPID` two
//!   shells share is a wrong answer wherever ids tell shells apart (which one
//!   owns the EXIT trap, `$!` of a job against its own `$BASHPID`).

use crate::shared_sort::SharedSort as _;
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use futures_util::future::{AbortHandle, Abortable};
use futures_util::stream::{FuturesUnordered, StreamExt};

use crate::interpreter::ExecResult;

/// First virtual PID handed out (`$!` of the first job).
pub const FIRST_PID: u32 = 1001;

/// Boxed job future: the job's final result.
pub(crate) type JobFuture = Pin<Box<dyn Future<Output = ExecResult> + Send + 'static>>;

type Running = Pin<Box<dyn Future<Output = (usize, Option<ExecResult>)> + Send + 'static>>;

/// State of one job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    /// Still running.
    Running,
    /// Finished with this exit code.
    Done(i32),
}

struct Job {
    /// Job number (`%N`): one more than the highest running job's, like
    /// bash, so numbers are reused once jobs finish.
    number: usize,
    pid: u32,
    command: String,
    abort: Option<AbortHandle>,
    /// Final result, once finished and until reaped.
    result: Option<ExecResult>,
    /// Signal number the job was killed with, if any.
    killed: Option<i32>,
    /// Whether finished output has been handed to the parent.
    reported: bool,
    /// `$BASHPID` of the shell that started it.
    owner: u32,
    /// `disown`ed, or its shell has ended: in no list, but its status is
    /// kept for `wait PID`.
    unlisted: bool,
}

/// One of the nested shells that use a table, outermost first.
struct TableShell {
    pid: u32,
    /// Lists the jobs of the shell around it too.
    inherits_list: bool,
}

/// Snapshot of a job for `jobs`/`ps`.
#[derive(Debug, Clone)]
pub struct JobInfo {
    /// Job number (`%N`).
    pub number: usize,
    /// Virtual PID.
    pub pid: u32,
    /// Command text.
    pub command: String,
    /// Current state.
    pub state: JobState,
}

/// Job table plus the futures of running jobs. Jobs are keyed by PID.
pub struct JobTable {
    jobs: BTreeMap<usize, Job>,
    /// Shared with every table forked from this one.
    next_pid: Arc<AtomicU32>,
    running: FuturesUnordered<Running>,
    driver: Option<Waker>,
    /// Exit statuses of ended process substitutions and of jobs already
    /// waited for, oldest first. bash keeps them for `wait PID`, as often as
    /// it is asked, but they are not jobs: `jobs` and `wait -n` do not see
    /// them, and a plain `wait` drops them.
    ended: VecDeque<EndedJob>,
    /// Process substitutions still running (`exec > >(cmd)`), by PID, with
    /// the signal each was killed with. Not jobs either (see `ended`).
    substitutions: BTreeMap<usize, Substitution>,
    /// What was started last, as `$!` names it.
    last: usize,
    shells: Vec<TableShell>,
}

/// A process substitution that runs beside the shell.
struct Substitution {
    abort: AbortHandle,
    killed: Option<i32>,
    owner: u32,
}

/// A status kept for `wait PID`.
struct EndedJob {
    pid: u32,
    status: i32,
    owner: u32,
}

/// THREAT[TM-DOS-122]: statuses kept for `wait PID` after the process
/// ended (bash keeps as many as `ulimit -u` allows processes).
const MAX_ENDED: usize = 1024;

impl Default for JobTable {
    fn default() -> Self {
        Self::new()
    }
}

impl JobTable {
    /// Create an empty table.
    pub fn new() -> Self {
        Self::with_pids(Arc::new(AtomicU32::new(FIRST_PID)))
    }

    fn with_pids(next_pid: Arc<AtomicU32>) -> Self {
        Self {
            jobs: BTreeMap::new(),
            next_pid,
            running: FuturesUnordered::new(),
            driver: None,
            ended: VecDeque::new(),
            substitutions: BTreeMap::new(),
            last: 0,
            shells: Vec::new(),
        }
    }

    /// The shell with `pid` starts to use the table, in place of its parent.
    pub(crate) fn enter_shell(&mut self, pid: u32, inherits_list: bool) {
        self.shells.push(TableShell { pid, inherits_list });
    }

    /// Back in the shell with `pid`: those started inside it have ended, and
    /// what they left running is no shell's job any more.
    pub(crate) fn return_to_shell(&mut self, pid: u32) {
        while self.shells.last().is_some_and(|shell| shell.pid != pid) {
            let Some(left) = self.shells.pop() else { break };
            self.jobs.retain(|_, job| {
                if job.owner == left.pid {
                    job.unlisted = true;
                }
                job.owner != left.pid || job.result.as_ref().is_none_or(|_| !job.reported)
            });
            self.ended.retain(|ended| ended.owner != left.pid);
        }
    }

    /// `$BASHPID` of the shell using the table; 0 for the session's own.
    fn owner(&self) -> u32 {
        self.shells.last().map_or(0, |shell| shell.pid)
    }

    /// Whether the current shell started `job` and has not disowned it.
    fn is_own(&self, job: &Job) -> bool {
        !job.unlisted && job.owner == self.owner()
    }

    /// Whether `jobs` and `%N` of the current shell know `job`.
    fn is_listed(&self, job: &Job) -> bool {
        if job.unlisted {
            return false;
        }
        for shell in self.shells.iter().rev() {
            if shell.pid == job.owner {
                return true;
            }
            if !shell.inherits_list {
                return false;
            }
        }
        job.owner == 0
    }

    /// A process substitution or a job waited for by `pid` ended with
    /// `status`.
    pub(crate) fn record_status(&mut self, pid: u32, status: i32) {
        // Recorded by a substitution that ends: its parent may ask for it.
        let owner = match self.shells.as_slice() {
            [.., around, last] if last.pid == pid => around.pid,
            [last] if last.pid == pid => 0,
            _ => self.owner(),
        };
        self.push_status(pid, status, owner);
    }

    fn push_status(&mut self, pid: u32, status: i32, owner: u32) {
        if self.ended.len() == MAX_ENDED {
            self.ended.pop_front();
        }
        self.ended.push_back(EndedJob { pid, status, owner });
    }

    pub(crate) fn forget_statuses(&mut self) {
        let owner = self.owner();
        self.ended.retain(|ended| ended.owner != owner);
    }

    /// The status `wait PID` returns for one of those.
    pub(crate) fn ended_status(&self, pid: &str) -> Option<i32> {
        let pid: u32 = pid.parse().ok()?;
        let owner = self.owner();
        self.ended
            .iter()
            .rev()
            .find(|ended| ended.pid == pid && ended.owner == owner)
            .map(|ended| ended.status)
    }

    /// Allocate a virtual PID. Every shell, job and coprocess of a session
    /// draws from the one sequence, whichever table it asks.
    pub fn alloc_pid(&mut self) -> u32 {
        self.next_pid.fetch_add(1, AtomicOrdering::Relaxed)
    }

    fn insert(&mut self, pid: u32, command: String) -> (usize, u32) {
        let number = self
            .jobs
            .values()
            .filter(|j| j.result.is_none() && self.is_listed(j))
            .map(|j| j.number)
            .max()
            .unwrap_or(0)
            + 1;
        let id = pid as usize;
        self.last = id;
        let owner = self.owner();
        self.jobs.insert(
            id,
            Job {
                number,
                pid,
                command,
                abort: None,
                result: None,
                killed: None,
                reported: false,
                owner,
                unlisted: false,
            },
        );
        (id, pid)
    }

    /// Register a job that already finished (sequential mode, or a job that
    /// completed during its first poll). Its output counts as reported.
    /// `pid` is the `$BASHPID` the job ran with.
    pub fn spawn_finished(
        &mut self,
        pid: u32,
        command: String,
        result: ExecResult,
    ) -> (usize, u32) {
        let (id, pid) = self.insert(pid, command);
        let exit = result.exit_code;
        if let Some(job) = self.jobs.get_mut(&id) {
            job.result = Some(ExecResult::with_code(String::new(), exit));
            job.reported = true;
        }
        (id, pid)
    }

    /// Register a running job under its own `$BASHPID`.
    pub(crate) fn spawn_running(
        &mut self,
        pid: u32,
        command: String,
        fut: JobFuture,
    ) -> (usize, u32) {
        let (id, pid) = self.insert(pid, command);
        let (handle, reg) = AbortHandle::new_pair();
        if let Some(job) = self.jobs.get_mut(&id) {
            job.abort = Some(handle);
        }
        let fut = Abortable::new(fut, reg);
        self.running
            .push(Box::pin(async move { (id, fut.await.ok()) }));
        if let Some(w) = self.driver.take() {
            w.wake();
        }
        (id, pid)
    }

    /// Run a process substitution beside the shell. Its status ends up in
    /// `ended`.
    pub(crate) fn spawn_substitution(&mut self, pid: u32, fut: JobFuture) {
        self.spawn_beside(pid, fut);
        self.last = pid as usize;
    }

    /// As [`Self::spawn_substitution`], without a claim on `$!`.
    pub(crate) fn spawn_beside(&mut self, pid: u32, fut: JobFuture) {
        let id = pid as usize;
        let (handle, reg) = AbortHandle::new_pair();
        let owner = self.owner();
        self.substitutions.insert(
            id,
            Substitution {
                abort: handle,
                killed: None,
                owner,
            },
        );
        let fut = Abortable::new(fut, reg);
        self.running
            .push(Box::pin(async move { (id, fut.await.ok()) }));
        if let Some(w) = self.driver.take() {
            w.wake();
        }
    }

    /// Whether `pid` is a process substitution that has not ended.
    pub(crate) fn substitution_runs(&self, pid: &str) -> bool {
        pid.parse()
            .is_ok_and(|id| self.substitutions.contains_key(&id))
    }

    pub(crate) fn last_substitution_runs(&self) -> bool {
        self.substitutions.contains_key(&self.last)
    }

    /// Number of jobs still running.
    pub fn running_count(&self) -> usize {
        self.jobs.values().filter(|j| j.result.is_none()).count()
    }

    /// Whether a job the current shell started still runs.
    pub(crate) fn own_running(&self) -> bool {
        self.jobs
            .values()
            .any(|j| j.result.is_none() && self.is_own(j))
    }

    /// Keys of the jobs still running.
    pub fn running_ids(&self) -> Vec<usize> {
        self.jobs
            .iter()
            .filter(|(_, j)| j.result.is_none())
            .map(|(id, _)| *id)
            .collect()
    }

    /// Running jobs as `(number, key)`, oldest first.
    fn running_by_number(&self) -> Vec<(usize, usize)> {
        let mut v: Vec<(usize, usize)> = self
            .jobs
            .iter()
            .filter(|(_, j)| j.result.is_none() && self.is_listed(j))
            .map(|(id, j)| (j.number, *id))
            .collect();
        v.shared_sort();
        v
    }

    /// Key for a `wait`/`kill` operand: `%N`, `%%`/`%+`, `%-` (running
    /// jobs), or a PID (any job not yet reaped).
    pub fn resolve(&self, spec: &str) -> Option<usize> {
        if let Some(rest) = spec.strip_prefix('%') {
            let running = self.running_by_number();
            return match rest {
                "" | "%" | "+" => running.last().map(|(_, id)| *id),
                "-" => running.iter().rev().nth(1).map(|(_, id)| *id),
                n => {
                    let n: usize = n.parse().ok()?;
                    running.iter().find(|(num, _)| *num == n).map(|(_, id)| *id)
                }
            };
        }
        let pid: u32 = spec.parse().ok()?;
        self.jobs
            .iter()
            .find(|(_, j)| j.pid == pid)
            .map(|(id, _)| *id)
            .or_else(|| self.substitution_runs(spec).then_some(pid as usize))
    }

    /// Key for a `wait` operand: like [`Self::resolve`], but only what the
    /// current shell started. A `disown`ed job still counts, by its PID.
    pub(crate) fn resolve_child(&self, spec: &str) -> Option<usize> {
        let id = self.resolve(spec)?;
        match self.jobs.get(&id) {
            Some(job) => (job.owner == self.owner()).then_some(id),
            None => Some(id),
        }
    }

    /// Kill a running job with `signal`. Returns false if it already ended.
    pub fn kill(&mut self, id: usize, signal: i32) -> bool {
        if let Some(substitution) = self.substitutions.get_mut(&id) {
            if !matches!(signal, 0 | 17..=23 | 28) {
                substitution.abort.abort();
                substitution.killed = Some(signal);
            }
            return true;
        }
        let Some(job) = self.jobs.get_mut(&id) else {
            return false;
        };
        if job.result.is_some() {
            return false;
        }
        // Default-ignored signals (CHLD, URG, WINCH) and stop/continue
        // (STOP, TSTP, TTIN, TTOU, CONT) leave the job running: jobs can't
        // be suspended (L-PROC-002).
        if matches!(signal, 0 | 17..=23 | 28) {
            return true;
        }
        if let Some(handle) = job.abort.take() {
            handle.abort();
        }
        job.killed = Some(signal);
        true
    }

    /// Take a finished job's result, removing it from the table.
    pub fn reap(&mut self, id: usize) -> Option<ExecResult> {
        let job = self.jobs.get(&id)?;
        job.result.as_ref()?;
        let job = self.jobs.remove(&id)?;
        let mut result = job.result?;
        if job.reported {
            result.stdout = crate::StreamData::new();
            result.stderr = crate::StreamData::new();
        }
        Some(result)
    }

    /// Output of finished, not yet reported jobs (in job order). The jobs
    /// stay in the table so `wait $pid` still returns their status.
    pub fn take_finished_output(
        &mut self,
        budget: &crate::ExecutionBudget,
    ) -> crate::Result<(crate::StreamData, crate::StreamData)> {
        let mut out = crate::StreamData::new();
        let mut err = crate::StreamData::new();
        for job in self.jobs.values_mut() {
            if job.reported {
                continue;
            }
            if let Some(result) = &mut job.result {
                out.try_absorb(&mut result.stdout, usize::MAX, budget)?;
                err.try_absorb(&mut result.stderr, usize::MAX, budget)?;
                job.reported = true;
            }
        }
        Ok((out, err))
    }

    /// Finished jobs of the current shell, in job order.
    pub fn finished_ids(&self) -> Vec<usize> {
        self.jobs
            .iter()
            .filter(|(_, j)| j.result.is_some() && self.is_own(j))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Keys of the jobs of the current shell, in order.
    pub fn ids(&self) -> Vec<usize> {
        self.jobs
            .iter()
            .filter(|(_, j)| self.is_own(j))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Whether the table still holds job `id`, whoever started it.
    pub(crate) fn contains(&self, id: usize) -> bool {
        self.jobs.contains_key(&id)
    }

    /// Snapshot of the jobs the current shell lists.
    pub fn list(&self) -> Vec<JobInfo> {
        self.snapshot(|j| self.is_listed(j))
    }

    /// Snapshot of every job of every shell (`ps`).
    pub(crate) fn list_all(&self) -> Vec<JobInfo> {
        self.snapshot(|_| true)
    }

    fn snapshot(&self, wanted: impl Fn(&Job) -> bool) -> Vec<JobInfo> {
        self.jobs
            .values()
            .filter(|j| wanted(j))
            .map(|j| JobInfo {
                number: j.number,
                pid: j.pid,
                command: j.command.clone(),
                state: match &j.result {
                    Some(r) => JobState::Done(r.exit_code),
                    None => JobState::Running,
                },
            })
            .collect()
    }

    /// Take a job off the list (`disown`). It runs on, and `wait PID` still
    /// tells its status.
    pub fn disown(&mut self, id: usize) -> bool {
        let Some(job) = self.jobs.get_mut(&id) else {
            return false;
        };
        job.unlisted = true;
        true
    }

    /// Drop every job (running ones are aborted).
    pub fn clear(&mut self) {
        for job in self.jobs.values_mut() {
            if let Some(handle) = job.abort.take() {
                handle.abort();
            }
        }
        for substitution in self.substitutions.values() {
            substitution.abort.abort();
        }
        self.jobs.clear();
        self.substitutions.clear();
        self.ended.clear();
        self.shells.clear();
        self.running = FuturesUnordered::new();
    }

    fn finish(&mut self, id: usize, result: Option<ExecResult>) {
        if let Some(ended) = self.substitutions.remove(&id) {
            let status = match (result, ended.killed) {
                (Some(r), None) => r.exit_code,
                (_, signal) => 128 + signal.unwrap_or(15),
            };
            self.push_status(id as u32, status, ended.owner);
            return;
        }
        // Its shell has ended: nobody can ask for the status.
        let owner_is_gone =
            |job: &Job| job.owner != 0 && !self.shells.iter().any(|shell| shell.pid == job.owner);
        if self.jobs.get(&id).is_some_and(owner_is_gone) {
            self.jobs.remove(&id);
            return;
        }
        if let Some(job) = self.jobs.get_mut(&id) {
            job.abort = None;
            job.result = Some(match (result, job.killed) {
                (Some(r), None) => r,
                (_, Some(sig)) => ExecResult::with_code(String::new(), 128 + sig),
                (None, None) => ExecResult::with_code(String::new(), 143),
            });
        }
    }

    /// Poll running jobs; returns true when at least one finished.
    fn poll_running(&mut self, cx: &mut Context<'_>) -> bool {
        let mut progressed = false;
        while let Poll::Ready(Some((id, result))) = self.running.poll_next_unpin(cx) {
            self.finish(id, result);
            progressed = true;
        }
        self.driver = Some(cx.waker().clone());
        progressed
    }
}

/// Shared job table plus a wakeup for waiters.
pub struct JobControl {
    table: StdMutex<JobTable>,
    changed: tokio::sync::Notify,
    /// Live jobs across the whole session: this shell and every job forked
    /// from it (nested `&` inside a job counts too).
    live: Arc<AtomicUsize>,
}

/// A claim on the session-wide job cap; released on drop (finish or abort).
/// Pipelines retain a group claim until every producer owner is dropped.
pub struct JobSlot(Arc<AtomicUsize>, usize);

impl Drop for JobSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, AtomicOrdering::AcqRel);
    }
}

impl JobControl {
    fn new() -> Self {
        Self::with_table(JobTable::new(), Arc::new(AtomicUsize::new(0)))
    }

    fn with_table(table: JobTable, live: Arc<AtomicUsize>) -> Self {
        Self {
            table: StdMutex::new(table),
            changed: tokio::sync::Notify::new(),
            live,
        }
    }

    /// Empty table for a forked shell that shares this session's job cap and
    /// PID sequence. Whatever that shell's own PID is, the outermost shell
    /// of a table counts as 0.
    pub fn fork(&self) -> SharedJobTable {
        let pids = Arc::clone(&self.lock().next_pid);
        Arc::new(Self::with_table(
            JobTable::with_pids(pids),
            Arc::clone(&self.live),
        ))
    }

    /// Claim a slot under `max` live jobs session-wide (TM-DOS-122).
    pub fn try_claim(&self, max: usize) -> Option<JobSlot> {
        self.try_claim_many(max, 1)
    }

    /// Admit every producer before constructing a concurrent pipeline.
    /// One drop-owned claim keeps its retained forks counted until completion
    /// or cancellation; nested pipelines and background jobs share this cap.
    pub(crate) fn try_claim_many(&self, max: usize, count: usize) -> Option<JobSlot> {
        self.live
            .try_update(AtomicOrdering::AcqRel, AtomicOrdering::Acquire, |n| {
                n.checked_add(count).filter(|next| *next <= max)
            })
            .ok()
            .map(|_| JobSlot(Arc::clone(&self.live), count))
    }

    /// Lock the table. Never held across an `.await`.
    pub fn lock(&self) -> MutexGuard<'_, JobTable> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait until `ready` returns `Some`, re-checking after every job
    /// completion. Jobs are driven by the [`JobDriver`] polled alongside.
    pub async fn wait_until<T>(&self, mut ready: impl FnMut(&mut JobTable) -> Option<T>) -> T {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(v) = ready(&mut self.lock()) {
                return v;
            }
            notified.await;
        }
    }

    /// Future that drives running jobs; never completes on its own.
    pub fn driver(self: &Arc<Self>) -> JobDriver {
        JobDriver {
            control: Arc::clone(self),
        }
    }

    /// Drive every running job to completion (end of `exec()`).
    pub async fn finish_all(self: &Arc<Self>) {
        let driver = self.driver();
        let all_done = self
            .wait_until(|t| (t.running_count() == 0 && t.substitutions.is_empty()).then_some(()));
        tokio::pin!(all_done);
        tokio::pin!(driver);
        std::future::poll_fn(|cx| {
            let _ = driver.as_mut().poll(cx);
            all_done.as_mut().poll(cx)
        })
        .await;
    }
}

/// Polls the running jobs of one [`JobControl`].
pub struct JobDriver {
    control: Arc<JobControl>,
}

impl Future for JobDriver {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let progressed = self.control.lock().poll_running(cx);
        if progressed {
            self.control.changed.notify_waiters();
        }
        Poll::Pending
    }
}

/// Run `fut` while driving the jobs of `control` on the same task.
pub(crate) async fn with_jobs<F: Future>(control: &Arc<JobControl>, fut: F) -> F::Output {
    let driver = control.driver();
    tokio::pin!(fut);
    tokio::pin!(driver);
    std::future::poll_fn(|cx| {
        if let Poll::Ready(v) = fut.as_mut().poll(cx) {
            return Poll::Ready(v);
        }
        let _ = driver.as_mut().poll(cx);
        // A job may have finished and woken a waiter inside `fut`.
        fut.as_mut().poll(cx)
    })
    .await
}

/// Thread-safe job control handle.
pub type SharedJobTable = Arc<JobControl>;

/// Create a new shared job table.
pub fn new_shared_job_table() -> SharedJobTable {
    Arc::new(JobControl::new())
}

#[cfg(test)]
mod tests {
    #[test]
    fn pipeline_admission_claims_atomically_across_forks_and_refunds_on_drop() {
        let jobs = super::new_shared_job_table();
        let child = jobs.fork();
        let occupied = jobs.try_claim(2).unwrap();
        assert!(child.try_claim_many(2, 2).is_none());
        let remaining = child.try_claim(2).unwrap();
        assert!(jobs.try_claim(2).is_none());
        drop(occupied);
        drop(remaining);
        let group = child.try_claim_many(2, 2).unwrap();
        assert!(jobs.try_claim(2).is_none());
        drop(group);
        assert!(jobs.try_claim_many(2, 2).is_some());
    }

    use super::*;
    use std::time::Duration;

    fn sleeper(ms: u64, out: &'static str) -> JobFuture {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            ExecResult::ok(out.to_string())
        })
    }

    #[tokio::test]
    async fn jobs_run_concurrently_with_the_foreground() {
        let jobs = new_shared_job_table();
        let start = tokio::time::Instant::now();
        let (a, pa) = jobs
            .lock()
            .spawn_running(1001, "a".into(), sleeper(100, "a\n"));
        let (b, _) = jobs
            .lock()
            .spawn_running(1002, "b".into(), sleeper(100, "b\n"));
        assert_eq!(pa, 1001);
        with_jobs(&jobs, async {
            jobs.wait_until(|t| (t.running_count() == 0).then_some(()))
                .await;
        })
        .await;
        assert!(start.elapsed() < Duration::from_millis(190));
        assert_eq!(jobs.lock().reap(a).unwrap().stdout.to_string(), "a\n");
        assert_eq!(jobs.lock().reap(b).unwrap().exit_code, 0);
    }

    #[test]
    fn forked_tables_never_hand_out_the_same_pid() {
        let jobs = new_shared_job_table();
        let child = jobs.fork();
        let grandchild = child.fork();
        let pids: std::collections::BTreeSet<u32> = [&jobs, &child, &grandchild, &jobs, &child]
            .iter()
            .map(|t| t.lock().alloc_pid())
            .collect();
        assert_eq!(pids.len(), 5);
        assert_eq!(pids.first(), Some(&FIRST_PID));
    }

    #[tokio::test]
    async fn kill_aborts_and_reports_signal() {
        let jobs = new_shared_job_table();
        let (id, _) = jobs
            .lock()
            .spawn_running(1001, "s".into(), sleeper(10_000, ""));
        assert!(jobs.lock().kill(id, 15));
        jobs.finish_all().await;
        assert_eq!(jobs.lock().reap(id).unwrap().exit_code, 143);
    }

    #[tokio::test]
    async fn resolve_specs() {
        let jobs = new_shared_job_table();
        let mut t = jobs.lock();
        let (a, pa) = t.spawn_finished(1001, "a".into(), ExecResult::ok(String::new()));
        let (b, _) = t.spawn_finished(1002, "b".into(), ExecResult::ok(String::new()));
        // Finished jobs keep their PID for `wait` but leave the job list.
        assert_eq!(t.resolve("%1"), None);
        assert_eq!(t.resolve(&pa.to_string()), Some(a));
        assert_eq!(t.resolve("999"), None);
        drop(t);
        let (c, _) = jobs
            .lock()
            .spawn_running(1003, "c".into(), sleeper(10_000, ""));
        let (d, _) = jobs
            .lock()
            .spawn_running(1004, "d".into(), sleeper(10_000, ""));
        let t = jobs.lock();
        assert_eq!(t.resolve("%1"), Some(c));
        assert_eq!(t.resolve("%%"), Some(d));
        assert_eq!(t.resolve("%-"), Some(c));
        assert_ne!(b, c);
    }
}
