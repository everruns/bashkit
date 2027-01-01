//! Streaming host commands. I/O is request-scoped and byte-native; completion
//! never carries output. Buffered shell utilities use the interpreter's adapter.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::interpreter::open_file::OpenFile;
use crate::interpreter::output::{OutputScope, Stream};
use crate::interpreter::pipe::{PIPE_CAPACITY, Pipe, ReadSize};
use crate::{
    Builtin, BuiltinContext, Error, ExecResult, ExecutionBudget, FileSystem, Result, StreamData,
};
use async_trait::async_trait;

/// The largest write to a file, see [`CommandOutput::chunk_bytes`].
const FILE_CHUNK_BYTES: usize = 64 * 1024;

/// Completion of a host command, separate from its output destinations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommandStatus {
    /// Shell exit status. Nonzero status is an ordinary command failure.
    pub exit_code: i32,
}

impl CommandStatus {
    /// Successful completion.
    pub const fn success() -> Self {
        Self { exit_code: 0 }
    }
    /// Complete with an explicit shell status.
    pub const fn with_code(exit_code: i32) -> Self {
        Self { exit_code }
    }
}

/// Implement a live command registered with [`crate::BashBuilder::command`].
#[async_trait]
pub trait Command: Send + Sync {
    /// Consume input and write output before returning completion.
    async fn execute(&self, ctx: CommandContext<'_>) -> Result<CommandStatus>;

    /// One line for a model on how to use the command, as
    /// [`Builtin::llm_hint`].
    fn llm_hint(&self) -> Option<&'static str> {
        None
    }

    /// Whether a call with these arguments may start other commands, such as
    /// `git commit` opening `$EDITOR`. If so, [`CommandContext::shell`] is
    /// there to start them with. Output then goes through the interpreter
    /// step by step, so say so only for calls that may need it.
    fn runs_commands(&self, _args: &[String]) -> bool {
        false
    }
}

/// Capabilities available for one command invocation.
pub struct CommandContext<'a> {
    /// Registered command name.
    pub name: &'a str,
    /// Expanded arguments, excluding the command name.
    pub args: &'a [String],
    /// Effective exported environment, including prefix assignments.
    pub env: &'a HashMap<String, String>,
    /// Current virtual working directory.
    pub cwd: &'a Path,
    /// Request-scoped virtual filesystem.
    pub fs: Arc<dyn FileSystem>,
    /// Incremental standard input. An empty stream is EOF, not absent input.
    pub stdin: CommandInput,
    /// Standard output after shell routing.
    pub stdout: CommandOutput,
    /// Standard error after shell routing.
    pub stderr: CommandOutput,
    /// The shell's HTTP client, with its allowlist and credentials. `None`
    /// without network access.
    #[cfg(feature = "http_client")]
    pub http_client: Option<Arc<crate::HttpClient>>,
    pub(crate) now: crate::time_compat::SystemTime,
    pub(crate) home: Option<String>,
    pub(crate) extensions: Arc<crate::ExecutionExtensions>,
    pub(crate) shell: Option<crate::CommandShell>,
}

impl CommandContext<'_> {
    /// The shell, to start other commands with. `None` unless
    /// [`Command::runs_commands`] said that this call needs it.
    pub fn shell(&self) -> Option<&crate::CommandShell> {
        self.shell.as_ref()
    }

    /// Remaining wall-clock budget of the current `exec*` call, if limited.
    pub fn remaining_deadline(&self) -> Option<std::time::Duration> {
        self.execution_extension::<crate::builtins::ExecutionDeadline>()?
            .try_with(crate::builtins::ExecutionDeadline::remaining)
            .ok()
    }

    /// The time the script sees, which a host can fix or shift
    /// (THREAT[TM-INF-018]). Never read the host clock for a time that a
    /// script can observe.
    pub fn now(&self) -> crate::time_compat::SystemTime {
        self.now
    }

    /// The user's home directory, `$HOME`. The shell sets it without exporting
    /// it, so [`env`](Self::env) has it only when the host or script does.
    pub fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    /// A revocable request-scoped host extension.
    pub fn execution_extension<T: Send + Sync + 'static>(
        &self,
    ) -> Option<crate::ExecutionCapability<T>> {
        self.extensions.get::<T>()
    }
}

/// Standard streams of a command whose shell is in another binary
/// ([`crate::interop::command`]). Budgets and routing stay with that shell.
#[cfg(feature = "interop")]
#[async_trait]
pub(crate) trait RemoteIo: Send + Sync {
    /// The next chunk of stdin; empty at its end.
    async fn read(&self) -> Result<Vec<u8>>;
    async fn write(&self, stream: Stream, bytes: &[u8]) -> Result<()>;
}

struct InputState {
    buffered: StreamData,
    offset: usize,
    pipe: Option<Arc<Pipe>>,
    #[cfg(feature = "interop")]
    remote: Option<Arc<dyn RemoteIo>>,
    _storage: crate::ExecutionBudgetLease,
}

pub(crate) fn budget_of(ctx: &BuiltinContext<'_>) -> Result<ExecutionBudget> {
    ctx.execution_budget()
        .ok_or_else(|| Error::Internal("missing command budget".into()))?
        .try_with(Clone::clone)
        .map_err(|_| Error::Cancelled)
}

pub(crate) fn extensions_of(ctx: &BuiltinContext<'_>) -> Arc<crate::ExecutionExtensions> {
    ctx.shell
        .as_ref()
        .map(|s| s.execution_extensions.clone())
        .unwrap_or_else(|| Arc::new(crate::ExecutionExtensions::new()))
}

/// `$HOME`, exported or not.
pub(crate) fn home_of(ctx: &BuiltinContext<'_>) -> Option<String> {
    let home = ctx.env.get("HOME").or_else(|| ctx.variables.get("HOME"));
    home.cloned()
}

pub(crate) fn write_error_text(name: &str, error: std::io::Error) -> String {
    format!(
        "{name}: write error: {}\n",
        crate::error::io_error_reason(&Error::Io(error))
    )
}

/// Raw bytes collected by [`CommandInput::read_to_end`]. The allocation
/// counts against the request's live memory budget until this value drops.
pub struct CommandInputBytes(crate::limits::BudgetedBytes);

impl std::ops::Deref for CommandInputBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for CommandInputBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

/// A clone shares the input cursor; every operation checks its request budget.
#[derive(Clone)]
pub struct CommandInput {
    state: Arc<tokio::sync::Mutex<InputState>>,
    budget: ExecutionBudget,
}

impl CommandInput {
    #[cfg(feature = "interop")]
    fn remote(io: Arc<dyn RemoteIo>, budget: &ExecutionBudget) -> Result<Self> {
        Ok(Self {
            state: Arc::new(tokio::sync::Mutex::new(InputState {
                buffered: StreamData::default(),
                offset: 0,
                pipe: None,
                remote: Some(io),
                _storage: budget.lease_bytes(0)?,
            })),
            budget: budget.clone(),
        })
    }

    /// The input of a builtin. It outlives the context.
    pub(crate) fn of(ctx: &BuiltinContext<'_>) -> Result<Self> {
        let budget = budget_of(ctx)?;
        let storage = budget.lease_bytes(ctx.stdin.map_or(0, StreamData::len))?;
        Ok(Self {
            budget,
            state: Arc::new(tokio::sync::Mutex::new(InputState {
                buffered: ctx.stdin.cloned().unwrap_or_default(),
                offset: 0,
                pipe: ctx.shell.as_ref().and_then(|s| s.stdin_pipe.clone()),
                #[cfg(feature = "interop")]
                remote: None,
                _storage: storage,
            })),
        })
    }

    /// Collect the remaining input through EOF, preserving arbitrary bytes.
    ///
    /// Reads share the cursor with all clones, just like repeated
    /// [`read_chunk`](Self::read_chunk) calls. A read or budget failure
    /// returns an error and drops the partial buffer. Consumed input stays
    /// consumed. Prefer incremental reads when the command can stream.
    pub async fn read_to_end(&self) -> Result<CommandInputBytes> {
        let mut bytes = crate::limits::BudgetedBytes::new(Some(&self.budget))?;
        while let Some(chunk) = self.read_chunk().await? {
            bytes.try_extend_from_slice(&chunk)?;
        }
        Ok(CommandInputBytes(bytes))
    }

    /// Read at most one pipe-sized chunk. `None` means EOF.
    pub async fn read_chunk(&self) -> Result<Option<Vec<u8>>> {
        self.budget.check()?;
        // File readers and remote shells already charge input and work.
        let mut counted = false;
        let bytes = self
            .budget
            .run(async {
                let mut state = self.state.lock().await;
                #[cfg(feature = "interop")]
                if let Some(remote) = &state.remote {
                    counted = true;
                    return remote.read().await;
                }
                if state.offset < state.buffered.len() {
                    let end = (state.offset + PIPE_CAPACITY).min(state.buffered.len());
                    let bytes = state.buffered.as_bytes()[state.offset..end].to_vec();
                    state.offset = end;
                    Ok(bytes)
                } else if let Some(pipe) = &state.pipe {
                    let bytes = pipe.read_chunk(ReadSize::UpTo(PIPE_CAPACITY)).await;
                    counted = pipe.is_file();
                    match pipe.take_error().filter(|_| bytes.is_empty()) {
                        Some(e) => Err(e),
                        None => Ok(bytes),
                    }
                } else {
                    Ok(Vec::new())
                }
            })
            .await??;
        if counted {
            return Ok((!bytes.is_empty()).then_some(bytes));
        }
        self.budget.consume_input(bytes.len())?;
        self.budget
            .consume_work(1 + bytes.len().div_ceil(1024) as u64)?;
        Ok((!bytes.is_empty()).then_some(bytes))
    }
}

struct Capture {
    bytes: crate::limits::BudgetedVec<u8>,
    truncated: bool,
    limit: usize,
}

impl Capture {
    fn new(budget: &ExecutionBudget, limit: usize) -> Result<Arc<Mutex<Self>>> {
        Ok(Arc::new(Mutex::new(Self {
            bytes: crate::limits::BudgetedVec::new(Some(budget))?,
            truncated: false,
            limit,
        })))
    }
}

pub(crate) struct FileDestination {
    fs: Arc<dyn FileSystem>,
    file: OpenFile,
    lock: tokio::sync::Mutex<()>,
    _storage: crate::ExecutionBudgetLease,
}

#[derive(Clone)]
pub(crate) enum CommandRoute {
    Stdout,
    Stderr,
    File(Arc<FileDestination>),
    Pipe(Arc<Pipe>),
    Discard,
    Closed,
    /// A saved copy of an outer fd 1 or 2 (`exec 3>&1; x=$(cmd >&3)`).
    Scope(Arc<OutputScope>, Stream),
}

impl CommandRoute {
    pub(crate) fn file(
        fs: Arc<dyn FileSystem>,
        file: OpenFile,
        budget: &ExecutionBudget,
    ) -> Result<Self> {
        let storage =
            budget.lease_bytes(file.storage_len() + std::mem::size_of::<FileDestination>())?;
        Ok(Self::File(Arc::new(FileDestination {
            fs,
            file,
            lock: tokio::sync::Mutex::new(()),
            _storage: storage,
        })))
    }
}

#[derive(Clone)]
enum Destination {
    File(Arc<FileDestination>),
    Discard,
    Closed,
    Pipe(Arc<Pipe>),
    Capture(Arc<Mutex<Capture>>),
    Scope(Arc<OutputScope>, Stream),
    /// Through the driver of a command that can start others.
    Asks(crate::command_shell::Asks, Stream),
    #[cfg(feature = "interop")]
    Remote(Arc<dyn RemoteIo>, Stream),
}

/// An async output destination. Clones share ordering and request lifetime.
#[derive(Clone)]
pub struct CommandOutput {
    destination: Destination,
    budget: ExecutionBudget,
}

impl CommandOutput {
    pub(crate) fn asking(
        asks: crate::command_shell::Asks,
        stream: Stream,
        budget: &ExecutionBudget,
    ) -> Self {
        Self {
            destination: Destination::Asks(asks, stream),
            budget: budget.clone(),
        }
    }

    pub(crate) fn budget(&self) -> &ExecutionBudget {
        &self.budget
    }

    /// How much a tool passes on in one write. To a pipe it is one pipe's
    /// capacity, so that a producer does not run ahead of its reader. Nobody
    /// ends a file early, and each write to one opens it anew, which takes a
    /// round trip or more on a filesystem that is not in memory.
    pub(crate) fn chunk_bytes(&self) -> usize {
        match &self.destination {
            Destination::File(_) => FILE_CHUNK_BYTES,
            _ => PIPE_CAPACITY,
        }
    }

    /// Write all bytes, suspending while a pipe is full. A reader that exits
    /// causes `Error::Io` with `BrokenPipe`; handlers may handle that error.
    pub async fn write_all(&self, bytes: &[u8]) -> Result<()> {
        self.budget.check()?;
        self.budget
            .consume_work(1 + bytes.len().div_ceil(1024) as u64)?;
        match &self.destination {
            Destination::File(file) => {
                self.budget
                    .run(async {
                        let _lock = file.lock.lock().await;
                        for chunk in bytes.chunks(FILE_CHUNK_BYTES) {
                            file.file.write(&*file.fs, chunk, &self.budget).await?;
                        }
                        Ok::<_, Error>(())
                    })
                    .await??;
            }
            Destination::Discard => {}
            Destination::Asks(asks, stream) => {
                self.budget.run(asks.write(*stream, bytes)).await??
            }
            #[cfg(feature = "interop")]
            Destination::Remote(remote, stream) => {
                self.budget.run(remote.write(*stream, bytes)).await??
            }
            Destination::Scope(scope, stream) => {
                scope.push(*stream, &StreamData::from(bytes), &self.budget)?;
            }
            // Fixed text, not `from_raw_os_error(9)`: errno 9 is EBADF only on
            // unix (Windows renders a host message), and bash prints no errno.
            Destination::Closed => return Err(std::io::Error::other("Bad file descriptor").into()),
            Destination::Pipe(pipe) => self.budget.run(pipe.write_bounded(bytes)).await??,
            Destination::Capture(capture) => {
                let mut capture = capture.lock().unwrap_or_else(|e| e.into_inner());
                let n = bytes
                    .len()
                    .min(capture.limit.saturating_sub(capture.bytes.len()));
                let limit = capture.limit;
                capture
                    .bytes
                    .try_extend_from_slice_with_limit(&bytes[..n], limit)?;
                capture.truncated |= n < bytes.len();
            }
        }
        self.budget.check()?;
        Ok(())
    }
}

/// For a command that waits between writes (`mcpfs subscribe`).
#[cfg(feature = "mcpfs")]
impl CommandOutput {
    /// Wait until nobody reads this output any more, as when `head` has its
    /// lines. Never ends for output that is not a pipe. Not while a write is
    /// pending: both wait in the same place.
    pub(crate) async fn closed(&self) {
        match &self.destination {
            Destination::Pipe(pipe) => pipe.read_closed().await,
            _ => std::future::pending().await,
        }
    }

    /// Wait until the reader took everything written so far; `false` when it
    /// left without. Output that is not a pipe is taken at once.
    pub(crate) async fn taken(&self) -> bool {
        match &self.destination {
            Destination::Pipe(pipe) => pipe.taken().await,
            _ => true,
        }
    }

    /// Whether the output reaches its file or reader only when the command
    /// ends, and is lost if the command is stopped before that.
    pub(crate) fn held(&self) -> bool {
        matches!(
            self.destination,
            Destination::Capture(_) | Destination::Scope(..)
        )
    }

    /// Charge one step of a loop that may write nothing.
    pub(crate) fn count_work(&self) -> Result<()> {
        self.budget.check()?;
        Ok(self.budget.consume_work(1)?)
    }
}

/// What [`crate::interop::command`] rebuilds a context from, beside its fields.
#[cfg(feature = "interop")]
pub(crate) struct RemoteCall<'a> {
    pub name: &'a str,
    pub args: &'a [String],
    pub env: &'a HashMap<String, String>,
    pub cwd: &'a Path,
    pub fs: Arc<dyn FileSystem>,
    pub io: Arc<dyn RemoteIo>,
    #[cfg(feature = "http_client")]
    pub http_client: Option<Arc<crate::HttpClient>>,
    pub now: crate::time_compat::SystemTime,
    pub home: Option<String>,
    pub deadline: Option<std::time::Duration>,
    /// What the command itself may use.
    pub budget: ExecutionBudget,
    pub shell: Option<crate::CommandShell>,
}

#[cfg(feature = "interop")]
impl<'a> RemoteCall<'a> {
    /// The context of a command whose shell is in another binary. The shell
    /// charges each read, write and request itself, so nothing is counted for
    /// them here.
    pub(crate) fn context(self) -> Result<CommandContext<'a>> {
        let budget = ExecutionBudget::left(None, Arc::default());
        let mut extensions = crate::ExecutionExtensions::new().with(self.budget.clone());
        if let Some(deadline) = self.deadline {
            let _ = extensions.insert(crate::builtins::ExecutionDeadline::new(
                crate::time_compat::RunTime::start(),
                deadline,
            ));
        }
        extensions.bind(crate::execution_capability::ExecutionScope::new());
        let output = |stream| CommandOutput {
            destination: Destination::Remote(self.io.clone(), stream),
            budget: budget.clone(),
        };
        Ok(CommandContext {
            name: self.name,
            args: self.args,
            env: self.env,
            cwd: self.cwd,
            fs: self.fs,
            // The shell charges reads, but the add-on owns any collected bytes.
            stdin: CommandInput::remote(self.io.clone(), &self.budget)?,
            stdout: output(Stream::Out),
            stderr: output(Stream::Err),
            #[cfg(feature = "http_client")]
            http_client: self.http_client,
            now: self.now,
            home: self.home,
            extensions: Arc::new(extensions),
            shell: self.shell,
        })
    }
}

// Failure to report an ordinary I/O error through a closed stderr must not
// abort the shell. Request-budget failures remain fatal during diagnostics.
async fn write_diagnostic(output: &CommandOutput, bytes: &[u8]) -> Result<()> {
    match output.write_all(bytes).await {
        Err(Error::Io(_)) => Ok(()),
        result => result,
    }
}

pub(crate) struct CommandAdapter {
    pub name: String,
    pub command: Arc<dyn Command>,
}

/// Shared routed byte destinations for host commands and streaming utilities.
pub(crate) struct CommandIo {
    pub stdout: CommandOutput,
    pub stderr: CommandOutput,
    out_capture: Arc<Mutex<Capture>>,
    err_capture: Arc<Mutex<Capture>>,
    cut_stderr: Option<crate::interpreter::timed::Collected>,
}

impl CommandIo {
    pub(crate) fn new(ctx: &BuiltinContext<'_>) -> Result<Self> {
        let budget = budget_of(ctx)?;
        // Collected output is on its way to a redirect, a variable or the
        // caller's accumulator, not yet the final result: it is bounded by the
        // request's live-memory budget (an error when exceeded), as a
        // builtin's output is. `max_stdout_bytes` applies only to what
        // `execute()` returns, where truncation is reported (#3143).
        let out_capture = Capture::new(
            &budget,
            if ctx.shell.as_ref().is_some_and(|s| s.stdout_pipe.is_some()) {
                0
            } else {
                usize::MAX
            },
        )?;
        let err_capture = Capture::new(&budget, usize::MAX)?;
        let stdout = ctx
            .shell
            .as_ref()
            .and_then(|s| s.stdout_pipe.clone())
            .map(Destination::Pipe)
            .unwrap_or_else(|| Destination::Capture(out_capture.clone()));
        let stderr = ctx
            .shell
            .as_ref()
            .and_then(|s| s.stderr_pipe.clone())
            .map(Destination::Pipe)
            .unwrap_or_else(|| Destination::Capture(err_capture.clone()));
        let resolve = |route: &CommandRoute| match route {
            CommandRoute::Stdout => stdout.clone(),
            CommandRoute::Stderr => stderr.clone(),
            CommandRoute::File(file) => Destination::File(file.clone()),
            CommandRoute::Pipe(pipe) => Destination::Pipe(pipe.clone()),
            CommandRoute::Discard => Destination::Discard,
            CommandRoute::Closed => Destination::Closed,
            CommandRoute::Scope(scope, stream) => Destination::Scope(scope.clone(), *stream),
        };
        let (stdout, stderr) = match ctx.shell.as_ref().and_then(|s| s.command_routes.as_ref()) {
            Some([out, err]) => (resolve(out), resolve(err)),
            None => (stdout, stderr),
        };
        Ok(Self {
            stdout: CommandOutput {
                destination: stdout,
                budget: budget.clone(),
            },
            stderr: CommandOutput {
                destination: stderr,
                budget,
            },
            out_capture,
            err_capture,
            cut_stderr: ctx.shell.as_ref().and_then(|s| s.cut_stderr.clone()),
        })
    }

    pub(crate) fn collect(&self, mut result: ExecResult) -> Result<ExecResult> {
        let mut out = self.out_capture.lock().unwrap_or_else(|e| e.into_inner());
        let mut err = self.err_capture.lock().unwrap_or_else(|e| e.into_inner());
        result.stdout = std::mem::replace(&mut out.bytes, crate::limits::BudgetedVec::new(None)?)
            .into_parts()
            .0
            .into();
        result.stderr = std::mem::replace(&mut err.bytes, crate::limits::BudgetedVec::new(None)?)
            .into_parts()
            .0
            .into();
        result.stdout_truncated |= out.truncated;
        result.stderr_truncated |= err.truncated;
        Ok(result)
    }

    pub(crate) async fn write_error(&self, name: &str, error: std::io::Error) -> Result<i32> {
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            return Ok(141);
        }
        let message = write_error_text(name, error);
        write_diagnostic(&self.stderr, message.as_bytes()).await?;
        Ok(1)
    }

    /// End a utility that printed through `printed`, which may still hold some.
    pub(crate) async fn finish(
        &self,
        name: &str,
        printed: &crate::builtins::StdoutStream,
        mut result: ExecResult,
    ) -> Result<ExecResult> {
        match printed.flush().await {
            Ok(true) => {}
            Ok(false) => result.exit_code = 141,
            Err(Error::Io(error)) => result.exit_code = self.write_error(name, error).await?,
            Err(error) => return Err(error),
        }
        self.complete(name, result).await
    }

    /// Buffered options and diagnostics use the same already-open destinations;
    /// applying redirects again would truncate files and lose streamed bytes.
    pub(crate) async fn complete(&self, name: &str, mut result: ExecResult) -> Result<ExecResult> {
        for (output, bytes) in [
            (&self.stdout, std::mem::take(&mut result.stdout)),
            (&self.stderr, std::mem::take(&mut result.stderr)),
        ] {
            if bytes.is_empty() {
                continue;
            }
            match output.write_all(bytes.as_bytes()).await {
                Ok(()) => {}
                Err(Error::Io(error)) => {
                    result.exit_code = self.write_error(name, error).await?;
                }
                Err(error) => return Err(error),
            }
        }
        self.collect(result)
    }
}

/// `timeout 5 cmd` drops `cmd` before it returns what it wrote to stderr. The
/// process it stands for would have written it already.
impl Drop for CommandIo {
    fn drop(&mut self) {
        let Some(cut) = &self.cut_stderr else {
            return;
        };
        // Empty after `collect`.
        let err = self.err_capture.lock().unwrap_or_else(|e| e.into_inner());
        if !err.bytes.is_empty() {
            let mut cut = cut.lock().unwrap_or_else(|e| e.into_inner());
            // Over the memory limit the text is lost; the timeout is reported.
            let _ = cut.stderr.try_append(
                &StreamData::from(&err.bytes[..]),
                usize::MAX,
                &self.stderr.budget,
            );
        }
    }
}

#[async_trait]
impl Builtin for CommandAdapter {
    fn streams_io(&self) -> bool {
        true
    }

    fn llm_hint(&self) -> Option<&'static str> {
        self.command.llm_hint()
    }

    async fn execution_plan(
        &self,
        ctx: &BuiltinContext<'_>,
    ) -> Result<Option<crate::ExecutionPlan>> {
        if !self.command.runs_commands(ctx.args) {
            return Ok(None);
        }
        crate::command_shell::plan(&self.name, self.command.clone(), ctx).map(Some)
    }

    async fn execute(&self, ctx: BuiltinContext<'_>) -> Result<ExecResult> {
        let io = CommandIo::new(&ctx)?;
        let budget = io.stdout.budget.clone();
        let consumed_slot = ctx.shell.as_ref().and_then(|s| s.stdin_consumed.clone());
        let input = CommandInput::of(&ctx)?;
        // The shell keeps what the command did not read for the next reader
        // (`seq 3 | while read n; do cmd; done`).
        let input_state = Arc::clone(&input.state);
        let result = self.command.execute(CommandContext {
            name: &self.name,
            args: ctx.args,
            env: ctx.env,
            cwd: ctx.cwd,
            fs: ctx.fs.clone(),
            stdin: input,
            stdout: io.stdout.clone(),
            stderr: io.stderr.clone(),
            #[cfg(feature = "http_client")]
            http_client: ctx.http_client.cloned(),
            now: ctx.now(),
            home: home_of(&ctx),
            shell: None,
            extensions: extensions_of(&ctx),
        });
        use futures_util::FutureExt;
        let status = match budget
            .run(std::panic::AssertUnwindSafe(result).catch_unwind())
            .await?
        {
            Ok(Ok(status)) => status,
            Ok(Err(Error::Io(e))) => CommandStatus::with_code(io.write_error(&self.name, e).await?),
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                write_diagnostic(&io.stderr, b"command failed unexpectedly\n").await?;
                CommandStatus::with_code(1)
            }
        };
        if let Some(slot) = consumed_slot {
            let offset = input_state.lock().await.offset;
            slot.store(offset, std::sync::atomic::Ordering::Release);
        }
        io.collect(ExecResult {
            exit_code: status.exit_code,
            ..Default::default()
        })
    }
}
