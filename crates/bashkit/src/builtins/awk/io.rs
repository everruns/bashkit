//! awk input and output: records, `getline`, redirections, pipes and
//! `system()`.
//!
//! Decisions:
//! - Main input follows `ARGV` at run time (so BEGIN can change it):
//!   `var=value` operands are assignments, `-` is stdin, a missing file is
//!   a gawk fatal error.
//! - Commands (`system()`, `print | cmd`, `cmd | getline`) run in the
//!   sandbox shell through the builtin's execution-plan driver: the
//!   evaluator posts a request on a shared slot and waits; the driver
//!   hands it to the interpreter and returns the result. Without a driver
//!   (direct `execute`), commands fail with a message.
//! - `print | cmd` and `cmd | getline` run the command beside awk
//!   ([`PipedCommand`]): it gets each `print` at once and its output is passed
//!   on whenever awk waits. A shell that runs no jobs (`concurrent_jobs(false)`,
//!   the job limit) runs it whole instead, at `close()` or exit, or at the
//!   first `getline`.
//! - A pipeline stage reads its stdin pipe as it fills. Before awk waits for
//!   more, or once [`STDOUT_FLUSH_BYTES`] are held, it hands on what it
//!   printed: to its stdout stream, or through the driver when it runs
//!   commands. Both hold stdout back as gawk's stdio does ([`Buffering`]).
//!   `fflush()` and every command awk starts let it go.
//! - File redirections are buffered in small chunks and flushed through the
//!   VFS, so sandbox quotas apply while awk runs.
//! - THREAT[TM-DOS-028]: output (stdout, stderr, files, pipes) is capped at
//!   `ExecutionLimits::max_awk_output_bytes` and distinct redirection targets at
//!   `AWK_MAX_OUTPUT_TARGETS`.
//! - THREAT[TM-DOS-116]: `getline` inputs are capped per file, in number
//!   and in retained bytes; every load is charged to the request budget,
//!   which `close()` cannot refund.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};

use super::ast::{Expr, GetlineSrc, Redirect, special};
use super::interp::{Cell, Elem, Interp, R, Unwind, next_char};
use super::regex::AwkRegex;
use super::value::Value;
use crate::builtins::limits::{
    AWK_MAX_GETLINE_CACHE_BYTES, AWK_MAX_GETLINE_CACHED_FILES, AWK_MAX_GETLINE_FILE_BYTES,
    AWK_MAX_OUTPUT_TARGETS,
};
use crate::builtins::{Buffering, Date, InputChunks, PipedCommand, PipedRole, StdoutStream};
use crate::fs::{FileSystem, vfs_join};
use crate::interpreter::ExecResult;

/// File redirections flush once this many bytes are buffered.
const FILE_FLUSH_BYTES: usize = 8 * 1024;

/// Printed text that a stage holds at most, as gawk does for a pipe.
const STDOUT_FLUSH_BYTES: usize = 4 * 1024;

/// An undecided record longer than this is not looked at again for every
/// piece of input, only after it grew by an eighth.
const RESCAN_FROM: usize = 64 * 1024;

/// Record separator mode.
#[derive(Clone)]
pub(super) enum RsMode {
    Newline,
    Char(char),
    /// `RS = ""`: records separated by blank lines.
    Paragraph,
    Regex(Arc<AwkRegex>),
}

/// An input source held in memory.
pub(super) struct Reader {
    data: String,
    pos: usize,
    /// Exit status of the command that produced it (`cmd | getline`).
    status: i32,
    /// More text may come from the stdin pipe.
    live: bool,
    /// The command it comes from, and the start of a character it wrote.
    child: Option<(Arc<PipedCommand>, Vec<u8>)>,
    /// Bytes after `pos` known not to hold this character (`RS`).
    scanned: Option<(char, usize)>,
    /// Undecided text is looked at again at this length.
    rescan_at: usize,
    _storage: Option<crate::limits::ExecutionBudgetLease>,
}

impl Reader {
    pub(super) fn new(data: String) -> Self {
        Reader {
            data,
            pos: 0,
            status: 0,
            live: false,
            child: None,
            scanned: None,
            rescan_at: 0,
            _storage: None,
        }
    }

    fn live() -> Self {
        Reader {
            live: true,
            ..Self::new(String::new())
        }
    }

    /// Whether [`Self::read`] gives the same record no matter what follows.
    fn decided(&mut self, rs: &RsMode) -> bool {
        if !self.live {
            return true;
        }
        let rest = &self.data[self.pos..];
        let single = match rs {
            RsMode::Newline => Some('\n'),
            RsMode::Char(c) => Some(*c),
            _ => None,
        };
        if let Some(sep) = single {
            let from = self.scanned.filter(|s| s.0 == sep).map_or(0, |s| s.1);
            let found = rest[from..].contains(sep);
            self.scanned = (!found).then_some((sep, rest.len()));
            return found;
        }
        self.scanned = None;
        if rest.len() < self.rescan_at && rest.len() > RESCAN_FROM {
            return false;
        }
        let decided = match rs {
            RsMode::Regex(re) => {
                // As in gawk, a match that ends before the text does is taken,
                // though with more text a longer one could start earlier.
                let mut from = self.pos;
                loop {
                    match re.find_at(&self.data, from) {
                        Some((s, e)) if s == e && s < self.data.len() => {
                            from = next_char(&self.data, s)
                        }
                        Some((_, e)) => break e < self.data.len(),
                        None => break false,
                    }
                }
            }
            // All the blank lines belong to `RT`.
            _ => {
                let body = rest.trim_start_matches('\n');
                body.find("\n\n")
                    .is_some_and(|end| !body[end..].trim_start_matches('\n').is_empty())
            }
        };
        self.rescan_at = if decided {
            0
        } else {
            rest.len() + rest.len() / 8
        };
        decided
    }

    /// Add what came; `None` when the input is over.
    fn refill(
        &mut self,
        text: Option<&str>,
        budget: Option<&crate::limits::ExecutionBudget>,
    ) -> Result<(), crate::limits::LimitExceeded> {
        let Some(text) = text else {
            self.live = false;
            return Ok(());
        };
        self.data.drain(..self.pos);
        self.pos = 0;
        self._storage = None;
        self._storage = budget
            .map(|b| b.lease_bytes(self.data.len() + text.len()))
            .transpose()?;
        self.data.push_str(text);
        Ok(())
    }

    /// Next record and its terminator (`RT`).
    pub(super) fn read(&mut self, rs: &RsMode) -> Option<(String, String)> {
        let d = &self.data;
        let p = self.pos;
        let len = d.len();
        match rs {
            RsMode::Newline | RsMode::Char(_) => {
                if p >= len {
                    return None;
                }
                let sep = match rs {
                    RsMode::Char(c) => *c,
                    _ => '\n',
                };
                match d[p..].find(sep) {
                    Some(i) => {
                        let rec = d[p..p + i].to_string();
                        self.pos = p + i + sep.len_utf8();
                        Some((rec, sep.to_string()))
                    }
                    None => {
                        let rec = d[p..].to_string();
                        self.pos = len;
                        Some((rec, String::new()))
                    }
                }
            }
            RsMode::Paragraph => {
                let mut s = p;
                while s < len && d.as_bytes()[s] == b'\n' {
                    s += 1;
                }
                if s >= len {
                    self.pos = len;
                    return None;
                }
                match d[s..].find("\n\n") {
                    Some(i) => {
                        let end = s + i;
                        let mut j = end;
                        while j < len && d.as_bytes()[j] == b'\n' {
                            j += 1;
                        }
                        let r = (d[s..end].to_string(), d[end..j].to_string());
                        self.pos = j;
                        Some(r)
                    }
                    None => {
                        let rest = &d[s..];
                        let trimmed = rest.trim_end_matches('\n');
                        let r = (trimmed.to_string(), rest[trimmed.len()..].to_string());
                        self.pos = len;
                        Some(r)
                    }
                }
            }
            RsMode::Regex(re) => {
                if p >= len {
                    return None;
                }
                let mut from = p;
                while from <= len {
                    match re.find_at(d, from) {
                        Some((s, e)) if s == e => from = next_char(d, s),
                        Some((s, e)) => {
                            let r = (d[p..s].to_string(), d[s..e].to_string());
                            self.pos = e;
                            return Some(r);
                        }
                        None => break,
                    }
                }
                let rec = d[p..].to_string();
                self.pos = len;
                Some((rec, String::new()))
            }
        }
    }
}

/// A command for the shell, posted by the evaluator to the plan driver.
pub(super) struct CmdRequest {
    /// Capture the output for awk (`cmd | getline`) instead of streaming it.
    pub(super) capture: bool,
    pub(super) command: String,
    pub(super) stdin: Option<String>,
    /// awk output to stream before the command runs (keeps order).
    pub(super) emit_stdout: Vec<u8>,
    pub(super) emit_stderr: Vec<u8>,
}

#[derive(Default)]
pub(super) struct BridgeState {
    pub(super) request: Option<CmdRequest>,
    pub(super) response: Option<ExecResult>,
    /// Output to stream while awk waits for input.
    pub(super) emit: Option<(Vec<u8>, Vec<u8>)>,
    /// A command to start beside awk.
    pub(super) spawn: Option<Arc<PipedCommand>>,
}

pub(super) type Bridge = Arc<Mutex<BridgeState>>;

/// Resolves when the driver has stored a response. The driver polls the
/// awk future again only after storing one, so no waker is needed.
struct WaitResponse(Bridge);

impl Future for WaitResponse {
    type Output = ExecResult;
    fn poll(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<ExecResult> {
        match self.0.lock().ok().and_then(|mut s| s.response.take()) {
            Some(r) => Poll::Ready(r),
            None => Poll::Pending,
        }
    }
}

/// Resolves when the driver has taken `emit`, which it does before it polls
/// the awk future again.
struct WaitEmitted(Bridge);

impl Future for WaitEmitted {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<()> {
        match self.0.lock().is_ok_and(|s| s.emit.is_some()) {
            true => Poll::Pending,
            false => Poll::Ready(()),
        }
    }
}

/// Resolves when the driver has passed `spawn` on to the shell.
struct WaitSpawned(Bridge);

impl Future for WaitSpawned {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<()> {
        match self.0.lock().is_ok_and(|s| s.spawn.is_some()) {
            true => Poll::Pending,
            false => Poll::Ready(()),
        }
    }
}

/// The commands that run beside awk. Dropping them closes awk's pipe ends.
#[derive(Default)]
struct Children(Vec<Arc<PipedCommand>>);

impl Children {
    /// What they printed, but for the stdout that `getline` reads.
    fn take_printed(&self, cx: &mut TaskContext<'_>) -> (Vec<u8>, Vec<u8>) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        for child in &self.0 {
            if child.role != PipedRole::Read
                && let Poll::Ready(piece) = child.output.poll_some(cx)
            {
                out.extend(piece);
            }
            if let Poll::Ready(piece) = child.errors.poll_some(cx) {
                err.extend(piece);
            }
        }
        (out, err)
    }

    fn remove(&mut self, child: &Arc<PipedCommand>) {
        self.0.retain(|c| !Arc::ptr_eq(c, child));
    }

    /// Nobody takes their output any more, so they end with SIGPIPE.
    fn abandon(&mut self) {
        for child in self.0.drain(..) {
            hang_up(&child);
            child.output.close_read();
            child.errors.close_read();
        }
    }
}

impl Drop for Children {
    fn drop(&mut self) {
        self.abandon();
    }
}

/// Close awk's ends of the pipes.
fn hang_up(child: &PipedCommand) {
    if let Some(input) = &child.input {
        input.close_write();
    }
    if child.role == PipedRole::Read {
        child.output.close_read();
    }
}

/// What awk needs from the shell around it.
pub(super) struct Host {
    pub(super) fs: Arc<dyn FileSystem>,
    pub(super) cwd: PathBuf,
    pub(super) env: Vec<(String, String)>,
    pub(super) stdin: Option<String>,
    /// All of stdin instead, for a pipeline stage: read as it comes.
    pub(super) input: Option<InputChunks<'static>>,
    /// Where a stage's output goes while it runs; `None` returns it whole.
    pub(super) out: Option<StdoutStream>,
    pub(super) err: Option<StdoutStream>,
    /// How the driver, which has no `out`, passes stdout on.
    pub(super) buffering: Buffering,
    /// `stdin` lost bytes when it was decoded.
    pub(super) stdin_lossy: bool,
    pub(super) stdin_usage: Option<(Arc<std::sync::atomic::AtomicUsize>, usize)>,
    pub(super) budget: Option<crate::limits::ExecutionBudget>,
    pub(super) clock: Date,
    pub(super) bridge: Option<Bridge>,
}

enum OutKind {
    File {
        path: PathBuf,
        append: bool,
        written: bool,
    },
    /// Fed as awk prints.
    Child(Arc<PipedCommand>),
    /// Runs with all its input at `close()`.
    Pipe { command: String },
}

struct Output {
    kind: OutKind,
    buf: String,
}

#[derive(Default)]
struct MainInput {
    /// Next `ARGV` index to look at.
    argi: usize,
    cur: Option<Reader>,
    /// Some file operand (or stdin) has been opened.
    used: bool,
}

pub(super) struct Io {
    pub(super) host: Host,
    /// Printed, but not sent on yet.
    pub(super) stdout: String,
    pub(super) stderr: String,
    /// Stdout and stderr that the driver streamed, commands' output included.
    /// Kept for callers that collect the whole result.
    pub(super) passed: (Vec<u8>, Vec<u8>),
    children: Children,
    /// Bytes sent to `host.out` and `host.err`, no longer held here.
    sent: usize,
    /// Nobody reads `host.out` any more.
    pub(super) broken: bool,
    /// `stderr` holds a message of awk's own, which gets the shell's prefix
    /// at the end.
    pub(super) diagnosed: bool,
    /// Bytes sent to files and pipes (output cap accounting).
    redirected: usize,
    outputs: HashMap<String, Output>,
    out_order: Vec<String>,
    readers: HashMap<String, Reader>,
    reader_bytes: usize,
    main: MainInput,
    stdin_taken: bool,
    /// The non-UTF-8 input warning was printed.
    warned_replaced: bool,
    warned_no_commands: bool,
}

impl Io {
    pub(super) fn new(host: Host) -> Self {
        Io {
            host,
            stdout: String::new(),
            stderr: String::new(),
            passed: Default::default(),
            children: Children::default(),
            sent: 0,
            broken: false,
            diagnosed: false,
            redirected: 0,
            outputs: HashMap::new(),
            out_order: Vec::new(),
            readers: HashMap::new(),
            reader_bytes: 0,
            main: MainInput::default(),
            stdin_taken: false,
            warned_replaced: false,
            warned_no_commands: false,
        }
    }

    fn take_stdin(&mut self) -> String {
        if self.stdin_taken {
            return String::new();
        }
        self.stdin_taken = true;
        // Report the original byte length, even after lossy text decoding.
        if let Some((slot, bytes)) = self.host.stdin_usage.take() {
            slot.store(bytes, std::sync::atomic::Ordering::Release);
        }
        self.host.stdin.take().unwrap_or_default()
    }

    fn resolve(&self, name: &str) -> PathBuf {
        if name.starts_with('/') {
            PathBuf::from(name)
        } else {
            vfs_join(&self.host.cwd, name)
        }
    }

    fn total_out(&self) -> usize {
        let passed = self.passed.0.len() + self.passed.1.len();
        self.stdout.len() + self.stderr.len() + passed + self.redirected + self.sent
    }
}

/// `name=value` command-line assignment operand.
pub(super) fn cmdline_assignment(arg: &str) -> Option<(&str, &str)> {
    let (name, value) = arg.split_once('=')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some((name, value))
}

impl Interp {
    // ----- main input -----

    pub(super) async fn next_main_record(&mut self) -> R<Option<String>> {
        loop {
            if self.io.main.cur.is_some() {
                if let Some((rec, rt)) = self.read_record(None).await? {
                    if let Some(b) = &self.io.host.budget
                        && let Err(e) = b.consume_work(1)
                    {
                        return Err(self.budget_exhausted(e));
                    }
                    self.nr += 1.0;
                    self.fnr += 1.0;
                    self.globals[special::NR as usize] = Cell::Val(Value::Num(self.nr));
                    self.globals[special::FNR as usize] = Cell::Val(Value::Num(self.fnr));
                    self.globals[special::RT as usize] = Cell::Val(Value::Str(rt));
                    return Ok(Some(rec));
                }
                self.end_main_file().await?;
            }
            if !self.open_next_main().await? {
                return Ok(None);
            }
        }
    }

    /// The next record of the main input, or of an open `getline` source.
    async fn read_record(&mut self, source: Option<&str>) -> R<Option<(String, String)>> {
        let rs = self.rs.clone();
        loop {
            let reader = match source {
                Some(name) => self.io.readers.get_mut(name),
                None => self.io.main.cur.as_mut(),
            };
            let Some(reader) = reader else {
                return Ok(None);
            };
            if reader.decided(&rs) {
                return Ok(reader.read(&rs));
            }
            let child = reader.child.as_ref().map(|(child, _)| Arc::clone(child));
            let text = match child {
                Some(child) => {
                    self.next_from_command(source.unwrap_or_default(), &child)
                        .await?
                }
                None => self.next_input().await?,
            };
            let reader = match source {
                Some(name) => self.io.readers.get_mut(name),
                None => self.io.main.cur.as_mut(),
            };
            if let Some(reader) = reader
                && let Err(e) = reader.refill(text.as_deref(), self.io.host.budget.as_ref())
            {
                return Err(self.budget_exhausted(e));
            }
        }
    }

    /// Wait for more of the stdin pipe, with everything printed so far sent.
    async fn next_input(&mut self) -> R<Option<String>> {
        self.send_output().await?;
        let Some(mut input) = self.io.host.input.take() else {
            return Ok(None);
        };
        let piece = self.beside(input.next(crate::builtins::cut_utf8)).await;
        self.io.host.input = Some(input);
        match piece? {
            Ok(Some(piece)) => Ok(Some(self.decode_input(&piece))),
            Ok(None) => Ok(None),
            Err(e) => Err(self.request_failed(e)),
        }
    }

    /// Send what a pipeline stage printed.
    async fn send_output(&mut self) -> R<()> {
        if let Some(bridge) = self.io.host.bridge.clone() {
            if self.io.host.input.is_none() && self.io.children.0.is_empty() {
                return Ok(());
            }
            let end = self.due_stdout();
            self.emit(bridge, end).await;
            return Ok(());
        }
        // stderr first: a message about a line comes no later than the line.
        if !self.io.diagnosed
            && !self.io.stderr.is_empty()
            && let Some(err) = self.io.host.err.clone()
        {
            let text = std::mem::take(&mut self.io.stderr);
            self.io.sent += text.len();
            if let Err(e) = err.write(text.as_bytes()).await {
                return Err(self.request_failed(e));
            }
        }
        if !self.io.stdout.is_empty()
            && let Some(out) = self.io.host.out.clone()
        {
            let text = std::mem::take(&mut self.io.stdout);
            self.io.sent += text.len();
            match out.write(text.as_bytes()).await {
                Ok(true) => {}
                Ok(false) => {
                    self.io.broken = true;
                    self.fatal = true;
                    return Err(Unwind::Fatal);
                }
                Err(e) => return Err(self.request_failed(e)),
            }
        }
        Ok(())
    }

    /// `fflush()`: send all that was printed.
    pub(super) async fn flush_stdout(&mut self) -> R<()> {
        if let Some(bridge) = self.io.host.bridge.clone() {
            self.emit(bridge, self.io.stdout.len()).await;
            return Ok(());
        }
        self.send_output().await?;
        let Some(out) = self.io.host.out.clone() else {
            return Ok(());
        };
        match out.flush().await {
            Ok(true) => Ok(()),
            Ok(false) => {
                self.io.broken = true;
                self.fatal = true;
                Err(Unwind::Fatal)
            }
            Err(e) => Err(self.request_failed(e)),
        }
    }

    /// Have the driver stream stderr, and stdout up to `end`.
    async fn emit(&mut self, bridge: Bridge, end: usize) {
        let (out, err) = self.take_unemitted(end);
        if out.is_empty() && err.is_empty() {
            return;
        }
        if let Ok(mut s) = bridge.lock() {
            s.emit = Some((out, err));
        }
        WaitEmitted(bridge).await;
    }

    /// What the driver has not streamed yet, stdout up to `end`.
    fn take_unemitted(&mut self, end: usize) -> (Vec<u8>, Vec<u8>) {
        let out: String = self.io.stdout.drain(..end).collect();
        let err = std::mem::take(&mut self.io.stderr);
        self.io.passed.0.extend_from_slice(out.as_bytes());
        self.io.passed.1.extend_from_slice(err.as_bytes());
        (out.into_bytes(), err.into_bytes())
    }

    /// How much of the held stdout goes out now.
    fn due_stdout(&self) -> usize {
        let due = self.io.host.buffering.ready(self.io.stdout.as_bytes());
        self.io.stdout.floor_char_boundary(due)
    }

    /// Wait for `fut` and pass on what awk's commands print meanwhile.
    async fn beside<T>(&mut self, fut: impl Future<Output = T>) -> R<T> {
        if self.io.children.0.is_empty() {
            return Ok(fut.await);
        }
        let mut fut = std::pin::pin!(fut);
        loop {
            let children = &self.io.children;
            let next = std::future::poll_fn(|cx| {
                if let Poll::Ready(value) = fut.as_mut().poll(cx) {
                    return Poll::Ready(Ok(value));
                }
                let printed = children.take_printed(cx);
                match printed.0.is_empty() && printed.1.is_empty() {
                    true => Poll::Pending,
                    false => Poll::Ready(Err(printed)),
                }
            })
            .await;
            match next {
                Ok(value) => return Ok(value),
                Err(printed) => self.pass_on(printed).await?,
            }
        }
    }

    /// Give the commands time to take their input, as before a wait that
    /// stops awk itself. One that is busy with something else keeps running.
    async fn let_commands_settle(&mut self) -> R<()> {
        for _ in 0..256 {
            if self.io.children.0.iter().all(|child| child.is_idle()) {
                break;
            }
            self.let_commands_run().await?;
        }
        self.let_commands_run().await
    }

    /// Let the commands go on, and pass on what they printed.
    async fn let_commands_run(&mut self) -> R<()> {
        if self.io.children.0.is_empty() {
            return Ok(());
        }
        self.beside(crate::execution::yield_once()).await?;
        self.pass_on_printed().await
    }

    async fn pass_on_printed(&mut self) -> R<()> {
        let children = &self.io.children;
        let printed = std::future::poll_fn(|cx| Poll::Ready(children.take_printed(cx))).await;
        self.pass_on(printed).await
    }

    /// Output of commands goes past the stdout that awk still holds.
    async fn pass_on(&mut self, (out, err): (Vec<u8>, Vec<u8>)) -> R<()> {
        let Some(bridge) = self.io.host.bridge.clone() else {
            return Ok(());
        };
        if out.is_empty() && err.is_empty() {
            return Ok(());
        }
        if out.len() + err.len() > self.limits.max_output.saturating_sub(self.io.total_out()) {
            // Closing the command must not end up here again.
            self.io.children.abandon();
            return Err(self.output_limit_exceeded());
        }
        self.emit(bridge.clone(), self.due_stdout()).await;
        self.io.passed.0.extend_from_slice(&out);
        self.io.passed.1.extend_from_slice(&err);
        if let Ok(mut s) = bridge.lock() {
            s.emit = Some((out, err));
        }
        WaitEmitted(bridge).await;
        Ok(())
    }

    /// Start `command` beside awk; `None` when the shell cannot.
    async fn start_command(
        &mut self,
        command: &str,
        role: PipedRole,
    ) -> R<Option<Arc<PipedCommand>>> {
        let Some(bridge) = self.io.host.bridge.clone() else {
            return Ok(None);
        };
        // It sees what awk wrote so far (gawk flushes).
        self.flush_all().await?;
        self.flush_stdout().await?;
        let child = PipedCommand::new(
            command.to_string(),
            role,
            self.io.host.buffering == Buffering::Line,
        );
        if let Ok(mut s) = bridge.lock() {
            s.spawn = Some(Arc::clone(&child));
        }
        WaitSpawned(bridge).await;
        if child.is_refused() {
            return Ok(None);
        }
        self.io.children.0.push(Arc::clone(&child));
        Ok(Some(child))
    }

    /// The next piece of what `child` prints for `getline`.
    async fn next_from_command(
        &mut self,
        name: &str,
        child: &Arc<PipedCommand>,
    ) -> R<Option<String>> {
        self.send_output().await?;
        loop {
            let piece = self.beside(child.output.read_some()).await?;
            let Some((_, held)) = self.io.readers.get_mut(name).and_then(|r| r.child.as_mut())
            else {
                return Ok(None);
            };
            if let Some(b) = &self.io.host.budget
                && let Err(e) = b
                    .consume_input(piece.len())
                    .and_then(|()| b.consume_work(piece.len() as u64))
            {
                return Err(self.budget_exhausted(e));
            }
            held.extend_from_slice(&piece);
            let end = match piece.is_empty() {
                true => held.len(),
                false => crate::builtins::cut_utf8(held),
            };
            let text: Vec<u8> = held.drain(..end).collect();
            match (text.is_empty(), piece.is_empty()) {
                (false, _) => return Ok(Some(self.decode_input(&text))),
                (true, true) => return Ok(None),
                (true, false) => {}
            }
        }
    }

    /// Close awk's end of the pipe and wait for the command's status.
    async fn finish_command(&mut self, child: &Arc<PipedCommand>) -> R<i32> {
        self.send_output().await?;
        hang_up(child);
        let ended = {
            let child = Arc::clone(child);
            std::future::poll_fn(move |cx| child.poll_ended(cx))
        };
        let ended = self.beside(ended).await;
        let printed = self.pass_on_printed().await;
        self.io.children.remove(child);
        printed?;
        ended?.map_err(|e| self.request_failed(e))
    }

    async fn end_main_file(&mut self) -> R<()> {
        if self.io.main.cur.take().is_some() {
            let prog = self.prog.clone();
            self.run_blocks(&prog.endfile).await?;
        }
        Ok(())
    }

    fn take_stdin(&mut self) -> String {
        if self.io.host.stdin_lossy && !self.io.stdin_taken {
            self.warn_replaced();
        }
        self.io.take_stdin()
    }

    /// Stdin as a record source; empty when it was opened before.
    fn stdin_reader(&mut self) -> Reader {
        let first = !self.io.stdin_taken;
        let data = self.take_stdin();
        if first && self.io.host.input.is_some() {
            return Reader::live();
        }
        Reader::new(data)
    }

    fn decode_input(&mut self, bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        if text.as_bytes() != bytes {
            self.warn_replaced();
        }
        text.into_owned()
    }

    /// Say once per run that awk could not keep the input's bytes: awk values
    /// are text (L-STREAM-001), and a silent change looks like good output.
    fn warn_replaced(&mut self) {
        if !std::mem::replace(&mut self.io.warned_replaced, true) {
            self.err_line(&super::super::replaced_input_warning("awk"));
        }
    }

    /// `nextfile`: stop reading the current file.
    pub(super) async fn skip_file(&mut self) -> R<()> {
        self.end_main_file().await
    }

    fn argv_elem(&self, i: usize) -> Option<String> {
        let Cell::Arr(id) = self.globals[special::ARGV as usize] else {
            return None;
        };
        match self.array(id)?.get(&i.to_string())? {
            Elem::Val(v) => Some(self.to_str(v)),
            Elem::Arr(_) => None,
        }
    }

    async fn open_next_main(&mut self) -> R<bool> {
        // ARGV[0] is the program name.
        self.io.main.argi = self.io.main.argi.max(1);
        loop {
            let argc = match &self.globals[special::ARGC as usize] {
                Cell::Val(v) => v.to_num(),
                Cell::Arr(_) => 0.0,
            };
            let argc = if argc.is_finite() && argc > 0.0 {
                argc as usize
            } else {
                0
            };
            if self.io.main.argi >= argc {
                break;
            }
            let i = self.io.main.argi;
            self.io.main.argi += 1;
            let Some(arg) = self.argv_elem(i) else {
                continue;
            };
            if arg.is_empty() {
                continue;
            }
            if let Some((name, value)) = cmdline_assignment(&arg) {
                let value = super::lexer::unescape(value);
                self.assign_by_name(name, Value::from_input(value))?;
                continue;
            }
            self.io.main.used = true;
            let data = if arg == "-" || arg == "/dev/stdin" {
                let reader = self.stdin_reader();
                self.start_main_file(arg, reader).await?;
                return Ok(true);
            } else {
                let path = self.io.resolve(&arg);
                if let Ok(meta) = self.io.host.fs.stat(&path).await
                    && meta.file_type.is_dir()
                {
                    let msg = format!(
                        "awk: warning: command line argument `{arg}' is a directory: skipped"
                    );
                    self.err_line(&msg);
                    continue;
                }
                match self.io.host.fs.read_file(&path).await {
                    Ok(bytes) => {
                        if let Some(b) = &self.io.host.budget
                            && let Err(e) = b.consume_input(bytes.len())
                        {
                            return Err(self.budget_exhausted(e));
                        }
                        self.decode_input(&bytes)
                    }
                    Err(e) => {
                        let reason = crate::error::io_error_reason(&e);
                        return Err(self
                            .fatal_at(&format!("cannot open file `{arg}' for reading: {reason}")));
                    }
                }
            };
            self.start_main_file(arg, Reader::new(data)).await?;
            return Ok(true);
        }
        if !self.io.main.used {
            self.io.main.used = true;
            let reader = self.stdin_reader();
            self.start_main_file(String::new(), reader).await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn start_main_file(&mut self, name: String, reader: Reader) -> R<()> {
        self.set_var(
            super::ast::VarRef::Global(special::FILENAME),
            Value::Str(name),
        )?;
        self.fnr = 0.0;
        self.globals[special::FNR as usize] = Cell::Val(Value::Num(0.0));
        self.io.main.cur = Some(reader);
        let prog = self.prog.clone();
        self.run_blocks(&prog.beginfile).await
    }

    pub(super) fn assign_by_name(&mut self, name: &str, v: Value) -> R<()> {
        if let Some(i) = self.prog.globals.iter().position(|g| g == name) {
            self.set_var(super::ast::VarRef::Global(i as u32), v)?;
        }
        Ok(())
    }

    // ----- getline -----

    pub(super) async fn getline(&mut self, src: &GetlineSrc, var: Option<&Expr>) -> R<Value> {
        match src {
            GetlineSrc::Main => match self.next_main_record().await? {
                Some(rec) => {
                    self.getline_store(var, rec).await?;
                    Ok(Value::Num(1.0))
                }
                None => Ok(Value::Num(0.0)),
            },
            GetlineSrc::File(f) => {
                let name = self.eval(f).await?;
                let name = self.to_str(&name);
                if !self.io.readers.contains_key(&name) && !self.open_file_reader(&name).await? {
                    return Ok(Value::Num(-1.0));
                }
                let rec = self.read_record(Some(&name)).await?;
                match rec {
                    Some((rec, rt)) => {
                        self.globals[special::RT as usize] = Cell::Val(Value::Str(rt));
                        self.getline_store(var, rec).await?;
                        Ok(Value::Num(1.0))
                    }
                    None => Ok(Value::Num(0.0)),
                }
            }
            GetlineSrc::Cmd(c) => {
                let cmd = self.eval(c).await?;
                let cmd = self.to_str(&cmd);
                if !self.io.readers.contains_key(&cmd) {
                    self.check_reader_slots()?;
                    if let Some(child) = self.start_command(&cmd, PipedRole::Read).await? {
                        let mut reader = Reader::live();
                        reader.child = Some((child, Vec::new()));
                        self.io.readers.insert(cmd.clone(), reader);
                    }
                }
                if !self.io.readers.contains_key(&cmd) {
                    let r = self.run_command(true, &cmd, None).await?;
                    let data = self.decode_input(r.stdout.as_bytes());
                    self.charge_reader(data.len())?;
                    let mut reader = Reader::new(data);
                    reader.status = r.exit_code;
                    self.io.readers.insert(cmd.clone(), reader);
                }
                let rec = self.read_record(Some(&cmd)).await?;
                match rec {
                    // Like gawk, redirected getline leaves NR and FNR alone.
                    Some((rec, rt)) => {
                        self.globals[special::RT as usize] = Cell::Val(Value::Str(rt));
                        self.getline_store(var, rec).await?;
                        Ok(Value::Num(1.0))
                    }
                    None => Ok(Value::Num(0.0)),
                }
            }
        }
    }

    async fn getline_store(&mut self, var: Option<&Expr>, rec: String) -> R<()> {
        match var {
            Some(v) => self.assign(v, Value::from_input(rec)).await,
            None => {
                self.set_record(rec);
                Ok(())
            }
        }
    }

    fn check_reader_slots(&mut self) -> R<()> {
        if self.io.readers.len() >= AWK_MAX_GETLINE_CACHED_FILES {
            return Err(self.fatal(&format!(
                "getline open file limit ({AWK_MAX_GETLINE_CACHED_FILES}) exceeded"
            )));
        }
        Ok(())
    }

    /// Charge a loaded input to the request budget and the retained cap.
    fn charge_reader(&mut self, len: usize) -> R<()> {
        if let Some(b) = &self.io.host.budget
            && let Err(e) = b
                .consume_input(len)
                .and_then(|()| b.consume_work(len as u64))
        {
            return Err(self.budget_exhausted(e));
        }
        let total = self.io.reader_bytes.saturating_add(len);
        if total > AWK_MAX_GETLINE_CACHE_BYTES {
            return Err(self.fatal(&format!(
                "getline total input limit ({AWK_MAX_GETLINE_CACHE_BYTES} bytes) exceeded"
            )));
        }
        self.io.reader_bytes = total;
        Ok(())
    }

    /// Open `name` for `getline <`; `false` when it cannot be read.
    /// gawk's `ERRNO`: why the last `getline` or `close` failed.
    fn set_errno(&mut self, reason: &str) {
        let reason = super::interp::truncate(reason, 200).to_string();
        self.globals[special::ERRNO as usize] = Cell::Val(Value::Str(reason));
    }

    async fn open_file_reader(&mut self, name: &str) -> R<bool> {
        self.check_reader_slots()?;
        let data = if name == "-" || name == "/dev/stdin" {
            let reader = self.stdin_reader();
            self.charge_reader(reader.data.len())?;
            self.io.readers.insert(name.to_string(), reader);
            return Ok(true);
        } else {
            let path = self.io.resolve(name);
            let fs = self.io.host.fs.clone();
            match fs.stat(&path).await {
                Ok(meta) if meta.file_type.is_dir() => {
                    self.set_errno("Is a directory");
                    return Ok(false);
                }
                Ok(meta) if meta.size > AWK_MAX_GETLINE_FILE_BYTES as u64 => {
                    return Err(self.fatal(&format!(
                        "getline input file size limit ({AWK_MAX_GETLINE_FILE_BYTES} bytes) exceeded"
                    )));
                }
                Ok(_) => {}
                Err(e) => {
                    self.set_errno(&crate::error::io_error_reason(&e));
                    return Ok(false);
                }
            }
            match fs.read_file(&path).await {
                Ok(bytes) if bytes.len() > AWK_MAX_GETLINE_FILE_BYTES => {
                    return Err(self.fatal(&format!(
                        "getline input file size limit ({AWK_MAX_GETLINE_FILE_BYTES} bytes) exceeded"
                    )));
                }
                Ok(bytes) => self.decode_input(&bytes),
                Err(e) => {
                    self.set_errno(&crate::error::io_error_reason(&e));
                    return Ok(false);
                }
            }
        };
        self.charge_reader(data.len())?;
        self.io.readers.insert(name.to_string(), Reader::new(data));
        Ok(true)
    }

    // ----- output -----

    fn output_limit_exceeded(&mut self) -> super::interp::Unwind {
        let max = self.limits.max_output;
        self.fatal_plain(&format!("output limit exceeded (max {max} bytes)"))
    }

    /// `verb`: `print` or `printf`, for messages.
    pub(super) async fn write_out(
        &mut self,
        verb: &str,
        dest: Option<&Redirect>,
        text: String,
    ) -> R<()> {
        if text.len() > self.limits.max_output.saturating_sub(self.io.total_out()) {
            return Err(self.output_limit_exceeded());
        }
        let Some(dest) = dest else {
            self.io.stdout.push_str(&text);
            if self.io.stdout.len() < STDOUT_FLUSH_BYTES {
                return Ok(());
            }
            if let Some(bridge) = self.io.host.bridge.clone() {
                self.emit(bridge, self.due_stdout()).await;
                return Ok(());
            }
            return match self.io.host.out {
                Some(_) => self.send_output().await,
                None => Ok(()),
            };
        };
        let (target, append, pipe) = match dest {
            Redirect::File(e) => (e, false, false),
            Redirect::Append(e) => (e, true, false),
            Redirect::Pipe(e) => (e, false, true),
        };
        let name = self.eval(target).await?;
        let name = self.to_str(&name);
        if !pipe {
            match name.as_str() {
                "/dev/stdout" | "/dev/fd/1" => {
                    self.io.stdout.push_str(&text);
                    return Ok(());
                }
                "/dev/stderr" | "/dev/fd/2" => {
                    self.io.stderr.push_str(&text);
                    return Ok(());
                }
                "/dev/null" => return Ok(()),
                _ => {}
            }
        }
        let opens_pipe = pipe && !self.io.outputs.contains_key(&name);
        if !self.io.outputs.contains_key(&name) {
            if self.io.outputs.len() >= AWK_MAX_OUTPUT_TARGETS {
                return Err(self.fatal_plain("too many output redirection targets"));
            }
            let kind = if pipe {
                match self.start_command(&name, PipedRole::Fed).await? {
                    Some(child) => OutKind::Child(child),
                    None => OutKind::Pipe {
                        command: name.clone(),
                    },
                }
            } else {
                OutKind::File {
                    path: self.io.resolve(&name),
                    append,
                    written: false,
                }
            };
            self.io.outputs.insert(
                name.clone(),
                Output {
                    kind,
                    buf: String::new(),
                },
            );
            self.io.out_order.push(name.clone());
        }
        if opens_pipe {
            self.flush_stdout().await?;
        }
        self.io.redirected += text.len();
        if let Some(Output {
            kind: OutKind::Child(child),
            ..
        }) = self.io.outputs.get(&name)
        {
            let child = Arc::clone(child);
            return self.feed(verb, &name, &child, &text).await;
        }
        let flush = {
            let out = self.io.outputs.get_mut(&name).ok_or(Unwind::Fatal)?;
            out.buf.push_str(&text);
            matches!(out.kind, OutKind::File { .. }) && out.buf.len() >= FILE_FLUSH_BYTES
        };
        if flush {
            self.flush_output(&name).await?;
        }
        Ok(())
    }

    async fn feed(
        &mut self,
        verb: &str,
        name: &str,
        child: &Arc<PipedCommand>,
        text: &str,
    ) -> R<()> {
        let Some(input) = child.input.clone() else {
            return Ok(());
        };
        if self
            .beside(input.write_bounded(text.as_bytes()))
            .await?
            .is_err()
        {
            let name = super::interp::truncate(name, 200);
            return Err(self.fatal_at(&format!("{verb} to \"{name}\" failed: Broken pipe")));
        }
        self.let_commands_run().await
    }

    /// Write a file redirection's buffer through the VFS.
    async fn flush_output(&mut self, name: &str) -> R<()> {
        let fs = self.io.host.fs.clone();
        let Some(out) = self.io.outputs.get_mut(name) else {
            return Ok(());
        };
        let OutKind::File {
            path,
            append,
            written,
        } = &mut out.kind
        else {
            return Ok(());
        };
        if *written && out.buf.is_empty() {
            return Ok(());
        }
        let bytes = std::mem::take(&mut out.buf);
        let mut truncate = !(*append || *written);
        *written = true;
        let path = path.clone();
        let write = |truncate: bool, data: &str| {
            let fs = fs.clone();
            let path = path.clone();
            let data = data.as_bytes().to_vec();
            async move {
                if truncate {
                    fs.write_file(&path, &data).await
                } else {
                    fs.append_file(&path, &data).await
                }
            }
        };
        let mut res = write(truncate, &bytes).await;
        if res.is_err() && bytes.trim_end_matches('\n').contains('\n') {
            // A quota rejected the chunk: keep the lines that fit, as if
            // each print had been written on its own.
            for line in bytes.split_inclusive('\n') {
                res = write(truncate, line).await;
                if res.is_err() {
                    break;
                }
                truncate = false;
            }
        }
        if let Err(e) = res {
            let reason = crate::error::io_error_reason(&e);
            return Err(self.fatal_plain(&format!("cannot write {name}: {reason}")));
        }
        Ok(())
    }

    /// `fflush(name)`: 0, or -1 if `name` is not open for output.
    pub(super) async fn flush_named(&mut self, name: &str) -> R<f64> {
        match name {
            "" => {
                self.flush_all().await?;
                self.flush_stdout().await?;
            }
            "/dev/stdout" | "/dev/fd/1" => self.flush_stdout().await?,
            "/dev/stderr" | "/dev/fd/2" => {}
            _ if self.io.outputs.contains_key(name) => self.flush_output(name).await?,
            _ => {
                self.err_line(&format!(
                    "awk: warning: fflush: `{name}' is not an open file, pipe or co-process"
                ));
                return Ok(-1.0);
            }
        }
        Ok(0.0)
    }

    /// Write what was printed to files.
    async fn flush_all(&mut self) -> R<()> {
        let names: Vec<String> = self.io.out_order.clone();
        for n in names {
            self.flush_output(&n).await?;
        }
        Ok(())
    }

    /// Whether `name` is open and runs beside awk.
    pub(super) fn is_command(&self, name: &str) -> bool {
        self.io
            .outputs
            .get(name)
            .is_some_and(|out| matches!(out.kind, OutKind::Child(_)))
            || self
                .io
                .readers
                .get(name)
                .is_some_and(|reader| reader.child.is_some())
    }

    /// `close(name)`: the command's exit status, 0 for files, -1 if not
    /// open.
    pub(super) async fn close_stream(&mut self, name: &str) -> R<f64> {
        if self.io.outputs.contains_key(name) {
            let r = self.flush_output(name).await;
            let out = self.io.outputs.remove(name);
            self.io.out_order.retain(|n| n != name);
            r?;
            if let Some(Output {
                kind: OutKind::Child(child),
                ..
            }) = &out
            {
                return Ok(self.finish_command(child).await? as f64);
            }
            if let Some(Output {
                kind: OutKind::Pipe { command },
                buf,
            }) = out
            {
                let res = self.run_command(false, &command, Some(buf)).await?;
                return Ok(res.exit_code as f64);
            }
            return Ok(0.0);
        }
        if let Some(r) = self.io.readers.remove(name) {
            if let Some((child, _)) = &r.child {
                return Ok(self.finish_command(child).await? as f64);
            }
            // Retained bytes are freed; the request budget is not refunded.
            self.io.reader_bytes = self.io.reader_bytes.saturating_sub(r.data.len());
            return Ok(r.status as f64);
        }
        Ok(-1.0)
    }

    /// Flush files and run pending output pipes at exit.
    pub(super) async fn close_all(&mut self) {
        let mut names: Vec<String> = self.io.out_order.clone();
        let commands = self.io.readers.iter().filter(|(_, r)| r.child.is_some());
        names.extend(commands.map(|(name, _)| name.clone()));
        for n in names {
            if let Err(Unwind::Fatal) = Box::pin(self.close_stream(&n)).await
                && self.fatal
            {
                // Keep closing the rest; the first error is reported.
                continue;
            }
        }
    }

    // ----- commands -----

    /// Run `command` with `sh -c` through the plan driver.
    pub(super) async fn run_command(
        &mut self,
        capture: bool,
        command: &str,
        stdin: Option<String>,
    ) -> R<ExecResult> {
        let Some(bridge) = self.io.host.bridge.clone() else {
            if !self.io.warned_no_commands {
                self.io.warned_no_commands = true;
                self.err_line("awk: running commands is not supported in this context");
            }
            return Ok(ExecResult::with_code(String::new(), 127));
        };
        // Commands see redirected output written so far (gawk flushes).
        self.flush_all().await?;
        self.let_commands_settle().await?;
        // While the shell runs a request nothing else of awk goes on, and the
        // output of the other commands would wait for its end.
        if !capture
            && stdin.is_none()
            && !self.io.children.0.is_empty()
            && let Some(child) = self.start_command(command, PipedRole::Awaited).await?
        {
            let status = self.finish_command(&child).await?;
            return Ok(ExecResult::with_code(String::new(), status));
        }
        let (emit_stdout, emit_stderr) = self.take_unemitted(self.io.stdout.len());
        if let Ok(mut s) = bridge.lock() {
            s.request = Some(CmdRequest {
                capture,
                command: command.to_string(),
                stdin,
                emit_stdout,
                emit_stderr,
            });
        }
        let res = WaitResponse(bridge).await;
        if !capture {
            // The shell streamed this output already; keep it in ours for
            // callers that capture the whole result.
            let (out, err) = (res.stdout.as_bytes(), res.stderr.as_bytes());
            if out.len() + err.len() > self.limits.max_output.saturating_sub(self.io.total_out()) {
                return Err(self.output_limit_exceeded());
            }
            self.io.passed.0.extend_from_slice(out);
            self.io.passed.1.extend_from_slice(err);
        } else {
            let err = res.stderr.text_lossy().into_owned();
            self.io.stderr.push_str(&err);
        }
        Ok(res)
    }
}
