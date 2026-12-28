//! The loop behind `mcpfs subscribe`: receive events, print them, remember
//! the position.
//!
//! Decisions:
//! - Delivery is at least once. A position is saved only after the events
//!   before it are written, and in a pipeline only after the reader took them:
//!   what `head -n 1` left in the pipe comes again on the next run. Where the
//!   shell holds output back until the command ends, so does the position.
//! - The line's `cursor` is the position to continue from after that line.
//!   Push gives one per event. Poll gives one per batch, so only the batch's
//!   last line has it and the others repeat the position before the batch.
//! - An error before the first answer ends the command: it is about the
//!   arguments, the server or the network, and the script should see it. Later
//!   ones are retried, because a stream that ran for hours should survive a
//!   dropped connection.
//! - Diagnostics go to stderr, so that stdout is always lines of JSON.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail, ensure};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::EventType;
use crate::command::CommandOutput;
use crate::error::{Error, Result};
use crate::fs::FileSystem;
use crate::mcpfs::client::{McpError, McpNotifications};
use crate::mcpfs::discovery::{Session, request_within};
use crate::time_compat::{InstanceTimer, Instant};

const POLL: &str = "events/poll";
const STREAM: &str = "events/stream";
const NOTIFICATION: &str = "notifications/events/";
const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

/// THREAT[TM-MCP-013]: a server cannot make the loop spin.
const MIN_WAIT: Duration = Duration::from_secs(1);
const MAX_WAIT: Duration = Duration::from_secs(3600);
/// Poll interval and heartbeat of a server that names none.
const DEFAULT_WAIT: Duration = Duration::from_secs(30);
/// `--once` over push: silence that means nothing more is waiting. The
/// protocol does not mark the end of a replay.
const QUIET: Duration = Duration::from_secs(2);
/// A connection that held this long was a good one.
const STEADY: Duration = Duration::from_secs(5);
/// Failures in a row before the command gives up.
const MAX_FAILURES: u32 = 8;
/// Event ids remembered to drop repeats after a reconnect.
const SEEN: usize = 4096;
/// A cursor is a token, not a document. THREAT[TM-MCP-013].
const MAX_CURSOR: usize = 64 * 1024;

/// Options of the command itself, before `--`.
#[derive(Default)]
pub(crate) struct Options {
    once: bool,
    cursor: Option<String>,
    cursor_file: Option<String>,
}

impl Options {
    /// Split `[--once] [--cursor VALUE] [--cursor-file PATH] -- ARGUMENTS`.
    pub(crate) fn parse(args: &[String]) -> anyhow::Result<(Self, &[String])> {
        let mut options = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let mut value = || {
                args.next()
                    .cloned()
                    .with_context(|| format!("{arg} needs a value"))
            };
            match arg.as_str() {
                "--" => return Ok((options, args.as_slice())),
                "--once" => options.once = true,
                "--cursor" => options.cursor = Some(value()?),
                "--cursor-file" => options.cursor_file = Some(value()?),
                _ => bail!("unknown option {arg}"),
            }
        }
        Ok((options, &[]))
    }

    /// `--cursor-file` as the script wrote it.
    pub(crate) fn cursor_file(&self) -> Option<&str> {
        self.cursor_file.as_deref()
    }
}

/// Why the loop stopped.
enum Stop {
    /// `--once` has printed everything.
    Done,
    /// The reader of our output is gone.
    ReaderGone,
    /// The server ended the subscription; the line is printed.
    Terminated,
    /// Reported on stderr.
    Failed(String),
    /// Cancellation, limits: not ours to report.
    Shell(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        match error {
            Error::Io(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Self::ReaderGone,
            error => Self::Shell(error),
        }
    }
}

type Step<T = ()> = std::result::Result<T, Stop>;

/// How one attempt ended without stopping the command.
enum Lost {
    /// The server closed the stream in the regular way.
    Closed,
    Error(McpError),
}

/// One running `subscribe`.
pub(crate) struct Follow<'a> {
    pub(crate) session: &'a Session,
    pub(crate) event: &'a EventType,
    pub(crate) arguments: Map<String, Value>,
    pub(crate) options: Options,
    /// `--cursor-file`, resolved.
    pub(crate) file: Option<PathBuf>,
    pub(crate) fs: Arc<dyn FileSystem>,
    pub(crate) stdout: &'a CommandOutput,
    pub(crate) stderr: &'a CommandOutput,
    pub(crate) timer: InstanceTimer,
    /// How long the server may take to answer a poll or to confirm a stream.
    pub(crate) request_timeout: Duration,
}

/// What the loop knows about its place in the event stream.
#[derive(Default)]
struct Position {
    cursor: Option<String>,
    saved: Option<String>,
    /// The server confirmed the subscription at least once.
    confirmed: bool,
    /// It confirmed the current attempt.
    connected: bool,
    /// Lost since: without a cursor, events may be missing.
    interrupted: bool,
    warned: bool,
    failures: u32,
    seen: Seen,
}

#[derive(Default)]
struct Seen {
    order: VecDeque<[u8; 16]>,
    ids: HashSet<[u8; 16]>,
}

impl Seen {
    /// `false` for an id that was here before.
    fn add(&mut self, id: &str) -> bool {
        let mut key = [0; 16];
        key.copy_from_slice(&Sha256::digest(id.as_bytes())[..16]);
        if !self.ids.insert(key) {
            return false;
        }
        self.order.push_back(key);
        if self.order.len() > SEEN
            && let Some(old) = self.order.pop_front()
        {
            self.ids.remove(&old);
        }
        true
    }
}

impl Follow<'_> {
    /// Run until the end; the exit status.
    pub(crate) async fn run(self) -> Result<i32> {
        let mut at = Position::default();
        let stop = match self.start(&mut at).await {
            Ok(push) => self.follow(push, &mut at).await,
            Err(stop) => stop,
        };
        let stop = match stop {
            Stop::Done | Stop::Terminated | Stop::Failed(_) => {
                self.store(&mut at).await.err().unwrap_or(stop)
            }
            stop => stop,
        };
        match stop {
            Stop::Done => Ok(0),
            // As a command killed by SIGPIPE.
            Stop::ReaderGone => Ok(141),
            Stop::Terminated => Ok(1),
            Stop::Failed(message) => {
                self.note(&message).await?;
                Ok(1)
            }
            Stop::Shell(error) => Err(error),
        }
    }

    /// Choose the delivery mode and the starting point.
    async fn start(&self, at: &mut Position) -> Step<bool> {
        let can_push = self.event.push && self.session.client.supports_streaming();
        if !can_push && !self.event.poll {
            return Err(Stop::Failed(if self.event.push {
                "the server only pushes this event, and this mount's connection cannot stream"
                    .into()
            } else {
                "the server delivers this event only by webhook, which a mount cannot receive"
                    .into()
            }));
        }
        at.cursor = match (&self.options.cursor, &self.file) {
            (Some(cursor), _) => Some(cursor.clone()),
            (None, Some(_)) => self
                .load()
                .await
                .map_err(|e| Stop::Failed(format!("{e:#}")))?,
            (None, None) => None,
        }
        .filter(|cursor| !cursor.is_empty());
        if self.options.cursor.is_none() {
            at.saved.clone_from(&at.cursor);
        }
        // Poll says when nothing more is waiting; push does not.
        Ok(can_push && !(self.options.once && self.event.poll))
    }

    async fn follow(&self, mut push: bool, at: &mut Position) -> Stop {
        loop {
            let started = Instant::now();
            at.connected = false;
            let lost = if push {
                self.stream(at).await
            } else {
                self.poll(at).await
            };
            let lost = match lost {
                Ok(lost) => lost,
                Err(stop) => return stop,
            };
            if let Lost::Error(error) = &lost {
                let refused = refused(error);
                if refused && at.confirmed {
                    let line = json!({"type": "terminated", "error": error_object(error)});
                    return match self.print(&line).await {
                        Ok(()) => Stop::Terminated,
                        Err(stop) => stop,
                    };
                }
                if push && self.event.poll && !refused && !at.confirmed {
                    // Such as a proxy that holds back event streams.
                    if let Err(e) = self.note(&format!("{error}; polling instead")).await {
                        return e.into();
                    }
                    push = false;
                    continue;
                }
                if refused || !at.confirmed || self.options.once {
                    return Stop::Failed(error.to_string());
                }
            } else if self.options.once {
                return if at.confirmed {
                    Stop::Done
                } else {
                    Stop::Failed("the server ended the stream without confirming it".into())
                };
            }
            if at.connected && started.elapsed() >= STEADY {
                at.failures = 0;
            }
            at.failures += 1;
            if at.failures > MAX_FAILURES {
                return Stop::Failed(match lost {
                    Lost::Error(error) => format!("{error}; giving up"),
                    Lost::Closed => "the server keeps ending the stream; giving up".into(),
                });
            }
            if let (Lost::Error(error), 1) = (&lost, at.failures)
                && let Err(e) = self.note(&format!("{error}; reconnecting")).await
            {
                return e.into();
            }
            at.interrupted = true;
            if let Err(stop) = self.pause(backoff(at.failures)).await {
                return stop;
            }
        }
    }

    fn params(&self, at: &Position) -> Value {
        json!({
            "name": self.event.name,
            "arguments": self.arguments,
            "cursor": at.cursor,
        })
    }

    async fn poll(&self, at: &mut Position) -> Step<Lost> {
        loop {
            let request = request_within(self.session, POLL, self.params(at), self.request_timeout);
            let mut reply = match self.unless_reader_gone(request).await? {
                Ok(reply) => reply,
                Err(error) => return Ok(Lost::Error(error)),
            };
            let next = match cursor_of(&reply) {
                Ok(next) => next,
                Err(error) => return Ok(Lost::Error(error)),
            };
            let Value::Array(events) = reply["events"].take() else {
                return Ok(Lost::Error(McpError::Transport(format!(
                    "{POLL} omitted events"
                ))));
            };
            let before = at.cursor.clone();
            // The batch may have events after the gap, so its cursor does not
            // belong on this line.
            let truncated = reply["truncated"] == true;
            self.confirm(at, truncated, next.is_some(), before.as_deref())
                .await?;
            let moved = next != before;
            let last = events.len().saturating_sub(1);
            for (index, event) in events.into_iter().enumerate() {
                let cursor = if index == last { &next } else { &before };
                self.occurrence(at, event, cursor.as_deref()).await?;
            }
            at.cursor = next;
            self.save(at).await?;
            // A server that has more but does not move would loop forever.
            if reply["hasMore"] == true && moved {
                self.breathe().await?;
                continue;
            }
            if self.options.once {
                return Err(Stop::Done);
            }
            self.pause(wait_of(&reply["nextPollMs"])).await?;
        }
    }

    async fn stream(&self, at: &mut Position) -> Step<Lost> {
        let from_now = at.cursor.is_none();
        let mut params = self.params(at);
        if self.options.once {
            // A heartbeat says that the replay is over.
            params["heartbeatMs"] = json!(MIN_WAIT.as_millis() as u64);
        }
        let (sender, mut notifications) = McpNotifications::channel();
        let request = self
            .session
            .client
            .request_streaming(STREAM, params, sender);
        tokio::pin!(request);
        let mut active = false;
        let mut patience = self.request_timeout;
        let mut reply = None;
        loop {
            self.breathe().await?;
            let message = tokio::select! {
                biased;
                message = notifications.recv() => message,
                result = &mut request, if reply.is_none() => {
                    // What it sent before the end is still in the channel.
                    reply = Some(result);
                    notifications.close();
                    continue;
                }
                () = self.stdout.closed() => return Err(Stop::ReaderGone),
                () = self.timer.sleep(patience) => {
                    return match (active, self.options.once) {
                        (true, true) => Err(Stop::Done),
                        _ => Ok(Lost::Error(McpError::Transport(if active {
                            "the server went silent".into()
                        } else {
                            "the server did not confirm the stream in time".into()
                        }))),
                    };
                }
            };
            let Some((method, params)) = message else {
                // The client dropped the sender before it returned.
                let result = match reply {
                    Some(result) => result,
                    None => request.await,
                };
                return Ok(match result {
                    Ok(_) => Lost::Closed,
                    Err(error) => Lost::Error(error),
                });
            };
            let Some(kind) = method.strip_prefix(NOTIFICATION) else {
                continue;
            };
            let cursor = match cursor_of(&params) {
                Ok(cursor) => cursor,
                Err(error) => return Ok(Lost::Error(error)),
            };
            match kind {
                "active" => {
                    let truncated = params["truncated"] == true;
                    self.confirm(at, truncated, cursor.is_some(), cursor.as_deref())
                        .await?;
                    active = true;
                    patience = if self.options.once {
                        QUIET
                    } else {
                        wait_of(&params["heartbeatMs"]) * 3
                    };
                    // While it replays from our position, that one stays right
                    // whichever end of the replay the server names here.
                    if truncated || at.cursor.is_none() || cursor.is_none() {
                        at.cursor = cursor;
                    }
                    self.save(at).await?;
                    if self.options.once && from_now {
                        return Err(Stop::Done);
                    }
                }
                "event" => {
                    self.occurrence(at, params, cursor.as_deref()).await?;
                    at.cursor = cursor;
                    self.save(at).await?;
                }
                "heartbeat" => {
                    at.cursor = cursor;
                    self.save(at).await?;
                    if self.options.once && active {
                        return Err(Stop::Done);
                    }
                }
                "error" => {
                    let message = params["error"]["message"].as_str().unwrap_or("no details");
                    self.note(&format!("the server reports: {message}")).await?;
                }
                "terminated" => {
                    self.print(&json!({"type": "terminated", "error": params["error"]}))
                        .await?;
                    return Err(Stop::Terminated);
                }
                _ => {}
            }
        }
    }

    /// The server accepted the subscription: report what may be missing.
    async fn confirm(
        &self,
        at: &mut Position,
        truncated: bool,
        replays: bool,
        cursor: Option<&str>,
    ) -> Step {
        // Without replay, what happened while we were away is lost. With it,
        // the server says so itself.
        if (truncated && at.cursor.is_some()) || (at.interrupted && !replays) {
            self.print(&json!({"type": "gap", "cursor": cursor}))
                .await?;
        }
        at.confirmed = true;
        at.interrupted = false;
        at.connected = true;
        if !replays && !at.warned && (self.options.once || self.file.is_some()) {
            at.warned = true;
            self.note(
                "the server keeps no history of this event: what happens between runs is lost",
            )
            .await?;
        }
        Ok(())
    }

    async fn occurrence(&self, at: &mut Position, mut event: Value, cursor: Option<&str>) -> Step {
        let Value::Object(fields) = &mut event else {
            return Ok(());
        };
        if let Some(id) = fields.get("eventId").and_then(Value::as_str)
            && !at.seen.add(id)
        {
            return Ok(());
        }
        if let Some(Value::Object(meta)) = fields.get_mut("_meta") {
            meta.remove(SUBSCRIPTION_ID);
            if meta.is_empty() {
                fields.remove("_meta");
            }
        }
        // Only control lines have a type: an event cannot pass for one.
        // THREAT[TM-MCP-012].
        fields.remove("type");
        fields.insert("cursor".into(), json!(cursor));
        self.print(&event).await
    }

    async fn print(&self, line: &Value) -> Step {
        let mut line = serde_json::to_vec(line).map_err(|e| Stop::Failed(e.to_string()))?;
        line.push(b'\n');
        match self.stdout.write_all(&line).await {
            Err(Error::Io(e)) if e.kind() != std::io::ErrorKind::BrokenPipe => {
                Err(Stop::Failed(format!("write error: {e}")))
            }
            result => Ok(result?),
        }
    }

    async fn note(&self, message: &str) -> Result<()> {
        let line = format!("mcpfs: {}: {message}\n", self.event.name);
        match self.stderr.write_all(line.as_bytes()).await {
            // A closed stderr must not end the subscription.
            Err(Error::Io(_)) => Ok(()),
            result => result,
        }
    }

    /// An in-process client may never wait on anything: let the deadline and
    /// `timeout` run, and count the round. THREAT[TM-MCP-013].
    async fn breathe(&self) -> Step {
        tokio::task::yield_now().await;
        Ok(self.stdout.count_work()?)
    }

    /// Wait, or stop as soon as nobody reads the output any more.
    async fn pause(&self, duration: Duration) -> Step {
        self.unless_reader_gone(self.timer.sleep(duration)).await
    }

    async fn unless_reader_gone<T>(&self, work: impl Future<Output = T>) -> Step<T> {
        tokio::select! {
            biased;
            result = work => Ok(result),
            () = self.stdout.closed() => Err(Stop::ReaderGone),
        }
    }

    async fn load(&self) -> anyhow::Result<Option<String>> {
        let Some(path) = &self.file else {
            return Ok(None);
        };
        let failed =
            |e: Error| anyhow::anyhow!("{}: {}", path.display(), crate::error::io_error_reason(&e));
        match self.fs.read_file(path).await {
            Ok(bytes) => {
                ensure!(
                    bytes.len() <= MAX_CURSOR,
                    "{}: not a cursor",
                    path.display()
                );
                let text = String::from_utf8(bytes)
                    .map_err(|_| anyhow::anyhow!("{}: not a cursor", path.display()))?;
                Ok(Some(text.strip_suffix('\n').unwrap_or(&text).to_owned()))
            }
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                // Find out now that the position cannot be saved, not after
                // the first events are printed.
                self.fs.write_file(path, b"").await.map_err(failed)?;
                Ok(None)
            }
            Err(e) => Err(failed(e)),
        }
    }

    /// Save the position once everything before it has been read.
    async fn save(&self, at: &mut Position) -> Step {
        if self.stdout.held() {
            return Ok(());
        }
        self.store(at).await
    }

    async fn store(&self, at: &mut Position) -> Step {
        let (Some(path), Some(cursor)) = (&self.file, &at.cursor) else {
            return Ok(());
        };
        if at.saved.as_ref() == Some(cursor) {
            return Ok(());
        }
        if !self.stdout.taken().await {
            return Err(Stop::ReaderGone);
        }
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".new");
        let new = path.parent().map_or_else(
            || name.clone().into(),
            |dir| crate::fs::vfs_join(dir, &name),
        );
        let write = async {
            self.fs
                .write_file(&new, format!("{cursor}\n").as_bytes())
                .await?;
            // A command stopped halfway leaves the old position, not a part of
            // the new one.
            self.fs.rename(&new, path).await
        };
        match write.await {
            Ok(()) => {
                at.saved = Some(cursor.clone());
                Ok(())
            }
            Err(e @ Error::Io(_)) => Err(Stop::Failed(format!(
                "{}: {}",
                path.display(),
                crate::error::io_error_reason(&e)
            ))),
            Err(e) => Err(Stop::Shell(e)),
        }
    }
}

/// Absent means `null`: the event type has no replay.
fn cursor_of(message: &Value) -> std::result::Result<Option<String>, McpError> {
    let cursor = message["cursor"].as_str().map(str::to_owned);
    if cursor.as_ref().is_some_and(|c| c.len() > MAX_CURSOR) {
        return Err(McpError::Transport(
            "the server sent an oversized cursor".into(),
        ));
    }
    Ok(cursor)
}

fn wait_of(milliseconds: &Value) -> Duration {
    milliseconds
        .as_u64()
        .map_or(DEFAULT_WAIT, Duration::from_millis)
        .clamp(MIN_WAIT, MAX_WAIT)
}

/// 1 s, 2 s, 4 s ... 30 s, plus up to half of it, so that a server restart
/// does not bring every subscriber back at once.
fn backoff(failures: u32) -> Duration {
    let base = MIN_WAIT * (1 << failures.saturating_sub(1).min(5));
    let mut random = [0];
    // Without entropy there is no jitter.
    let _ = getrandom::fill(&mut random);
    base.min(DEFAULT_WAIT) + base.min(DEFAULT_WAIT) * u32::from(random[0]) / 512
}

/// Trying the same request again cannot help.
fn refused(error: &McpError) -> bool {
    matches!(
        error,
        McpError::Rpc {
            // Invalid request, method and parameters; header mismatch,
            // capability and version; not found, forbidden, unsupported.
            code: -32602..=-32600 | -32024..=-32020 | -32026,
            ..
        }
    )
}

fn error_object(error: &McpError) -> Value {
    match error {
        McpError::Rpc {
            code,
            message,
            data,
        } => {
            let mut object = json!({"code": code, "message": message});
            if let Some(data) = data {
                object["data"] = data.clone();
            }
            object
        }
        error => json!({"message": error.to_string()}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_are_found_and_old_ids_forgotten() {
        let mut seen = Seen::default();
        assert!(seen.add("a"));
        assert!(!seen.add("a"));
        for id in 0..SEEN {
            assert!(seen.add(&id.to_string()));
        }
        assert_eq!(seen.ids.len(), SEEN);
        assert!(seen.add("a"));
    }

    #[test]
    fn a_server_cannot_choose_extreme_intervals() {
        assert_eq!(wait_of(&json!(0)), MIN_WAIT);
        assert_eq!(wait_of(&json!(u64::MAX)), MAX_WAIT);
        assert_eq!(wait_of(&json!(null)), DEFAULT_WAIT);
        for failures in 1..=MAX_FAILURES {
            let wait = backoff(failures);
            assert!((MIN_WAIT..=DEFAULT_WAIT * 3 / 2).contains(&wait));
        }
    }
}
