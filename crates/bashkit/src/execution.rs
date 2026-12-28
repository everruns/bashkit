//! One execution builder, with explicit capture and async byte sinks. Engine
//! and output pumps run on the caller's executor; no threads are required.
//!
//! Decision: [`Execution::output_file`] tees combined stdout+stderr into a VFS
//! file with its own byte cap instead of the stdout/stderr delivery caps. It is
//! the host-side equivalent of `{ script; } > file 2>&1`: the bytes land in the
//! sandbox filesystem (bounded by `FsLimits` and the cap), not in host memory,
//! so the in-memory output caps that protect the host do not apply to it. It
//! runs in the current shell, so no wrapper script, `eval` or subshell is
//! needed and shell state carries over to the next call.

use crate::fs::FileSystem;
use crate::interpreter::pipe::{PIPE_CAPACITY, Pipe, ReadEnd, WriteEnd};
use crate::{Bash, ExecOptions, ExecResult, ExecutionBudget, ExecutionLimits, Result};
use std::future::{Future, IntoFuture};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncWrite, AsyncWriteExt};

pub(crate) struct ExecutionOutput {
    pub stdout: Arc<Pipe>,
    pub stderr: Arc<Pipe>,
    capture: Option<usize>,
    admitted: Mutex<Option<OutputAdmission>>,
}

struct OutputAdmission {
    stdout_output_limit: usize,
    stderr_output_limit: usize,
    stdout_limit: usize,
    stderr_limit: usize,
    budget: ExecutionBudget,
    _storage: crate::ExecutionBudgetLease,
    // The request ends after its final sink writes, not after engine polling.
    _completion: crate::limits::ExecutionBudgetCompletionGuard,
}

impl ExecutionOutput {
    fn new(capture: Option<usize>) -> Arc<Self> {
        let (stdout, stderr) = (Pipe::new(), Pipe::new());
        stdout.in_order(&stderr);
        Arc::new(Self {
            stdout,
            stderr,
            capture,
            admitted: Mutex::new(None),
        })
    }

    /// Every write goes to `write` at once, up to the output limits: no pump,
    /// no capture. The caller passes it as an execution extension, together
    /// with an output callback that marks where output reaches the caller.
    #[cfg(feature = "terminal")]
    pub(crate) fn direct(
        limits: &ExecutionLimits,
        write: impl Fn(&[u8]) + Clone + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            stdout: Pipe::direct(limits.max_stdout_bytes, write.clone()),
            stderr: Pipe::direct(limits.max_stderr_bytes, write),
            capture: None,
            admitted: Mutex::new(None),
        })
    }

    /// Output past a limit was dropped by a [`direct`](Self::direct) output.
    #[cfg(feature = "terminal")]
    pub(crate) fn is_cut(&self) -> bool {
        self.stdout.is_cut() || self.stderr.is_cut()
    }

    pub(crate) fn install(&self, budget: &ExecutionBudget, limits: &ExecutionLimits) -> Result<()> {
        let completion = budget.completion_guard();
        let out = self.capture.unwrap_or(0).min(limits.max_stdout_bytes);
        let err = self.capture.unwrap_or(0).min(limits.max_stderr_bytes);
        let bytes = out
            .checked_add(err)
            .and_then(|n| n.checked_add(2 * PIPE_CAPACITY))
            .ok_or_else(|| crate::Error::Execution("capture size overflow".into()))?;
        let lease = budget.lease_bytes(bytes)?;
        *self.admitted.lock().unwrap_or_else(|e| e.into_inner()) = Some(OutputAdmission {
            stdout_output_limit: limits.max_stdout_bytes,
            stderr_output_limit: limits.max_stderr_bytes,
            stdout_limit: out,
            stderr_limit: err,
            budget: budget.clone(),
            _storage: lease,
            _completion: completion,
        });
        Ok(())
    }

    fn capture_limit(&self, stderr: bool) -> usize {
        self.admitted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or(0, |a| {
                if stderr {
                    a.stderr_limit
                } else {
                    a.stdout_limit
                }
            })
    }

    fn output_limit(&self, stderr: bool) -> usize {
        self.admitted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or(0, |a| {
                if stderr {
                    a.stderr_output_limit
                } else {
                    a.stdout_output_limit
                }
            })
    }

    fn budget(&self) -> Option<ExecutionBudget> {
        self.admitted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|a| a.budget.clone())
    }
}

/// A single execution. With no capture or writer, output is drained and discarded.
/// Use [`capture`](Self::capture) for a bounded final value, writers for live
/// delivery, or both. Awaiting the builder runs it exactly once.
#[must_use = "an execution does nothing until awaited"]
pub struct Execution<'a> {
    bash: &'a mut Bash,
    script: &'a str,
    capture: Option<usize>,
    stdout: Option<Sink<'a>>,
    stderr: Option<Sink<'a>>,
    options: ExecOptions,
    cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    output_file: Option<(PathBuf, usize)>,
}

/// Combined-output tee into a VFS file (see [`Execution::output_file`]).
struct OutputFile {
    fs: Arc<dyn FileSystem>,
    path: PathBuf,
    max_bytes: usize,
    written: AtomicUsize,
    failed: AtomicBool,
}

impl OutputFile {
    /// Append the part of `chunk` that still fits under the cap. A filesystem
    /// error (for example `FsLimits`) stops the tee; it never fails the
    /// execution, matching how a full disk truncates a redirected file.
    async fn append(&self, chunk: &[u8]) {
        if chunk.is_empty() || self.failed.load(Ordering::Relaxed) {
            return;
        }
        let Ok(start) = self
            .written
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |w| {
                (w < self.max_bytes).then(|| w + chunk.len().min(self.max_bytes - w))
            })
        else {
            return;
        };
        let n = chunk.len().min(self.max_bytes - start);
        if self.fs.append_file(&self.path, &chunk[..n]).await.is_err() {
            self.failed.store(true, Ordering::Relaxed);
        }
    }
}

impl<'a> Execution<'a> {
    pub(crate) fn new(bash: &'a mut Bash, script: &'a str) -> Self {
        Self {
            bash,
            script,
            capture: None,
            stdout: None,
            stderr: None,
            options: ExecOptions::new(),
            cancel: None,
            output_file: None,
        }
    }
    /// Capture at most this many bytes per stream, within sandbox output limits.
    pub fn capture(mut self, max_bytes: usize) -> Self {
        self.capture = Some(max_bytes);
        self
    }
    /// Deliver stdout through an async byte writer; awaiting writes backpressures.
    pub fn stdout(mut self, writer: &'a mut (dyn AsyncWrite + Unpin + Send)) -> Self {
        self.stdout = Some(Sink::Writer(writer));
        self
    }
    /// Deliver stderr through an async byte writer.
    pub fn stderr(mut self, writer: &'a mut (dyn AsyncWrite + Unpin + Send)) -> Self {
        self.stderr = Some(Sink::Writer(writer));
        self
    }
    /// Deliver stdout to an async callback. Chunks are bounded owned bytes.
    pub fn stdout_fn<F, Fut>(mut self, mut callback: F) -> Self
    where
        F: FnMut(Vec<u8>) -> Fut + Send + 'a,
        Fut: Future<Output = Result<()>> + Send + 'a,
    {
        self.stdout = Some(Sink::Callback(Box::new(move |bytes| {
            Box::pin(callback(bytes))
        })));
        self
    }
    /// Deliver stderr to an async callback.
    pub fn stderr_fn<F, Fut>(mut self, mut callback: F) -> Self
    where
        F: FnMut(Vec<u8>) -> Fut + Send + 'a,
        Fut: Future<Output = Result<()>> + Send + 'a,
    {
        self.stderr = Some(Sink::Callback(Box::new(move |bytes| {
            Box::pin(callback(bytes))
        })));
        self
    }
    /// Cancel when an external atomic flag is set. Existing session cancellation
    /// remains available through `Bash::cancellation_token`.
    pub fn cancel_with(mut self, token: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.cancel = Some(token);
        self
    }

    /// Also write combined stdout+stderr, in arrival order, to the VFS file at
    /// absolute `path`, keeping at most `max_bytes`.
    ///
    /// The file is created (or truncated) before the script runs; its parent
    /// directory must exist. Unlike [`capture`](Self::capture) and the sinks,
    /// the file is bounded by `max_bytes` and the filesystem's `FsLimits`, not
    /// by `ExecutionLimits::max_stdout_bytes`/`max_stderr_bytes`, because the
    /// bytes stay inside the sandbox like a `> file 2>&1` redirect. A file
    /// whose size equals `max_bytes` may have been cut short. Typical use: keep
    /// large tool output on disk for later `grep` while returning a preview.
    ///
    /// ```no_run
    /// # async fn run() -> bashkit::Result<()> {
    /// let mut bash = bashkit::Bash::new();
    /// let result = bash
    ///     .execute("seq 1 100000; echo done >&2")
    ///     .output_file("/tmp/out.log", 10 * 1024 * 1024)
    ///     .await?;
    /// assert_eq!(result.exit_code, 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn output_file(mut self, path: impl Into<PathBuf>, max_bytes: usize) -> Self {
        self.output_file = Some((path.into(), max_bytes));
        self
    }

    /// Invocation parameters, input and request-scoped extensions.
    pub fn options(mut self, options: ExecOptions) -> Self {
        self.options = options;
        self
    }

    async fn run(self) -> Result<ExecResult> {
        if !self.bash.interpreter.hooks().after_tool.is_empty()
            || !self.bash.interpreter.hooks().after_exec.is_empty()
        {
            return Err(crate::Error::Execution("live execution cannot apply whole-output after_tool/after_exec interceptors; use buffered execution".into()));
        }
        if self.options.output_callback.is_some() {
            return Err(crate::Error::Execution(
                "use stdout/stderr byte sinks instead of an ExecOptions output observer".into(),
            ));
        }
        let timeout = self.bash.interpreter.limits().timeout;
        let timer = self.bash.timer().clone();
        let session_cancel = self.bash.cancellation_token();
        let output_file = match self.output_file {
            Some((path, max_bytes)) => {
                // `has_root`, not `is_absolute`: a VFS path like `/tmp/out.log`
                // has no drive prefix, so `is_absolute` is false on Windows.
                if !path.has_root() {
                    return Err(crate::Error::Execution(format!(
                        "output file must be an absolute path: {}",
                        path.display()
                    )));
                }
                let fs = self.bash.fs();
                fs.write_file(Path::new(&path), b"").await?;
                Some(Arc::new(OutputFile {
                    fs,
                    path,
                    max_bytes,
                    written: AtomicUsize::new(0),
                    failed: AtomicBool::new(false),
                }))
            }
            None => None,
        };
        let output = ExecutionOutput::new(self.capture);
        let mut options = self.options;
        // The observer acts as the routing-scope marker already honored by
        // substitutions, redirects and upstream pipeline stages.
        options.output_callback = Some(Box::new(|_, _| {}));
        options.stream_output = Some(output.clone());
        let _ = options.extensions.insert(output.clone());
        // Keep driver combinators small on the stack. The interpreter's
        // recursive poll path is tested on a two-MiB native thread stack.
        let engine = Box::pin(async {
            let _stdout = WriteEnd(output.stdout.clone());
            let _stderr = WriteEnd(output.stderr.clone());
            // A shell failure still closes producer ends and drains accepted
            // output. A sink failure, by contrast, immediately drops the engine.
            Ok::<_, crate::Error>(Box::pin(self.bash.exec_with_options(self.script, options)).await)
        });
        let driven = Box::pin(async {
            tokio::try_join!(
                engine,
                Box::pin(pump(
                    output.clone(),
                    false,
                    self.stdout,
                    output_file.clone()
                )),
                Box::pin(pump(output.clone(), true, self.stderr, output_file.clone())),
            )
        });
        // With no timer, a sleep inside blocks the thread; let it stop early
        // once a cancel token is set so the cancel branches below see it.
        let cancel_tokens = if timer.has_timer() {
            Vec::new()
        } else {
            self.cancel
                .iter()
                .cloned()
                .chain(std::iter::once(Arc::clone(&session_cancel)))
                .collect()
        };
        let driven = Box::pin(crate::time_compat::observe_cancel(cancel_tokens, driven));
        let completed = async {
            let externally_driven = async {
                if let Some(cancel) = self.cancel {
                    tokio::select! {
                        result = driven => result,
                        () = wait_for_cancel(cancel, &timer) => Err(crate::Error::Cancelled),
                    }
                } else {
                    driven.await
                }
            };
            tokio::select! {
                result = externally_driven => result,
                () = wait_for_cancel(session_cancel, &timer) => Err(crate::Error::Cancelled),
            }
        };
        let (result, (stdout, stdout_truncated), (stderr, stderr_truncated)) = timer
            .timeout(timeout, completed)
            .await
            .map_err(|_| crate::Error::ResourceLimit(crate::LimitExceeded::Timeout(timeout)))??;
        let mut result = result?;
        result.stdout = stdout.into();
        result.stderr = stderr.into();
        result.stdout_truncated |= stdout_truncated;
        result.stderr_truncated |= stderr_truncated;
        Ok(result)
    }
}

impl<'a> IntoFuture for Execution<'a> {
    type Output = Result<ExecResult>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send + 'a>>;
    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.run())
    }
}

type SinkFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;
enum Sink<'a> {
    Writer(&'a mut (dyn AsyncWrite + Unpin + Send)),
    Callback(Box<dyn FnMut(Vec<u8>) -> SinkFuture<'a> + Send + 'a>),
}

async fn pump(
    output: Arc<ExecutionOutput>,
    stderr: bool,
    mut sink: Option<Sink<'_>>,
    output_file: Option<Arc<OutputFile>>,
) -> Result<(Vec<u8>, bool)> {
    let pipe = if stderr {
        output.stderr.clone()
    } else {
        output.stdout.clone()
    };
    let _reader = ReadEnd(pipe.clone());
    let mut captured = Vec::new();
    let mut truncated = false;
    let mut delivered = 0usize;
    loop {
        let mut chunk = pipe.read_some().await;
        if chunk.is_empty() {
            break;
        }
        if let Some(file) = &output_file {
            file.append(&chunk).await;
        }
        // Sandbox output caps apply to byte delivery as well as capture. A
        // smaller explicit capture limit never limits the sink itself.
        let accepted = chunk
            .len()
            .min(output.output_limit(stderr).saturating_sub(delivered));
        truncated |= accepted < chunk.len();
        chunk.truncate(accepted);
        delivered += accepted;
        let limit = output.capture_limit(stderr);
        if captured.capacity() == 0 && limit > 0 {
            captured = Vec::with_capacity(limit);
        }
        let n = chunk.len().min(limit.saturating_sub(captured.len()));
        captured.extend_from_slice(&chunk[..n]);
        truncated |= output.capture.is_some() && n < chunk.len();
        if !chunk.is_empty()
            && let Some(sink) = &mut sink
        {
            let budget = output.budget().ok_or(crate::Error::Cancelled)?;
            match sink {
                Sink::Writer(writer) => budget.run(writer.write_all(&chunk)).await??,
                Sink::Callback(callback) => budget.run(callback(chunk)).await??,
            }
        }
    }
    if let Some(Sink::Writer(writer)) = &mut sink
        && let Some(budget) = output.budget()
    {
        budget.run(writer.flush()).await??;
    }
    Ok((captured, truncated))
}

async fn wait_for_cancel(
    token: Arc<std::sync::atomic::AtomicBool>,
    timer: &crate::time_compat::InstanceTimer,
) {
    if !timer.has_timer() {
        return cancelled_at_poll(&token).await;
    }
    loop {
        if token.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        yield_once().await;
        timer.sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Completes once `token` is set, checked each time the task is polled. With
/// no timer, the 10 ms sleep between checks would block the thread, and the
/// execution sharing the task with it. It never wakes the task itself, which
/// would spin the executor: the execution wakes it as it makes progress.
async fn cancelled_at_poll(token: &AtomicBool) {
    std::future::poll_fn(|_| {
        if token.load(Ordering::Relaxed) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await
}

pub(crate) async fn yield_once() {
    let mut yielded = false;
    std::future::poll_fn(move |cx| {
        if yielded {
            std::task::Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Wake, Waker};

    // Without a timer, `execute` checks its cancel token at each poll. A
    // sleep between checks blocked the thread on WASI, so a script ran
    // 10-45 times slower than with `exec`.
    #[test]
    fn cancel_wait_without_a_timer_checks_at_each_poll_and_never_wakes_itself() {
        struct Wakes(AtomicUsize);
        impl Wake for Wakes {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let wakes = Arc::new(Wakes(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wakes));
        let mut cx = Context::from_waker(&waker);
        let token = AtomicBool::new(false);
        let mut wait = std::pin::pin!(cancelled_at_poll(&token));

        assert!(wait.as_mut().poll(&mut cx).is_pending());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        assert_eq!(wakes.0.load(Ordering::Relaxed), 0, "it woke its own task");

        token.store(true, Ordering::Relaxed);
        assert!(wait.as_mut().poll(&mut cx).is_ready());
    }
}
