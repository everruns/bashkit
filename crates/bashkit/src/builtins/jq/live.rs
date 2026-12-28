//! A filter that asks for its input itself (`jq -n 'inputs | .a'`), or that
//! prints without end (`repeat(1)`), beside the commands it is piped to.
//!
//! Decision: the evaluator is synchronous, so it cannot wait for a pipe on the
//! task that also runs the writer of that pipe. It gets a thread, and the task
//! hands it one piece of input after the other. Stopping in the middle of an
//! evaluation needs a stack of its own; switching stacks on one thread would do
//! that too, but its thread-local meter and `Rc` values must not move between
//! threads. On wasm, which has no threads, such a filter runs once all input is
//! there.
//!
//! THREAT[TM-DOS-164]: at most [`MAX_THREADS`] per execution; more run as on
//! wasm. The thread keeps the limits and the deadline of its execution, and it
//! ends when the task is dropped: the next request for input fails, and the
//! meter's poll stops a filter that asks for none.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use super::{
    Carry, Context, Errors, ExecResult, Host, JqArgs, JqFilterCache, ParseOutcome, Pieces, Result,
    Setup, Sources, Val, args, evaluate, input, stream,
};

const MAX_THREADS: usize = 32;

/// The evaluator moves to a stack that fits it.
const THREAD_STACK: usize = 256 * 1024;

/// The task gets this much output even when the filter asks for no input.
pub(super) const PRINT_AT: usize = 4096;

/// A copy of more input than this is not worth an early first line.
const MAX_COPIED_INPUT: usize = 1024 * 1024;

/// Whether the filter may print without end, or for long, for one input.
fn may_go_on(filter: &str) -> bool {
    ["repeat", "range", "while", "until", "recurse", "..", "def "]
        .iter()
        .any(|word| filter.contains(word))
}

/// Whether to read the stdin pipe from the evaluator: the filter reads it
/// itself, or prints for long.
pub(super) fn reads_pipe(ctx: &Context<'_>, parsed: &JqArgs<'_>, filter: &str) -> bool {
    parsed.file_args.is_empty()
        && !parsed.slurp
        && match parsed.null_input {
            true => filter.contains("input"),
            false => may_go_on(filter) || !super::answers_per_value(ctx, parsed),
        }
        && ctx.stdin_stream().is_some()
        && ctx.stdout_stream().is_some()
}

/// As [`reads_pipe`], for input that is there already.
pub(super) fn prints_early(
    ctx: &Context<'_>,
    filter: &str,
    sources: &[(Option<&str>, Cow<'_, str>)],
) -> bool {
    may_go_on(filter)
        && ctx.stdout_stream().is_some()
        && sources.iter().map(|(_, text)| text.len()).sum::<usize>() <= MAX_COPIED_INPUT
}

/// What the thread gets.
pub(super) struct Job {
    pub(super) setup: Setup,
    /// `None`: the stdin pipe.
    texts: Option<Vec<(Option<String>, String)>>,
    stderr: String,
    input_failed: bool,
}

impl Job {
    pub(super) fn on_pipe(setup: Setup) -> Self {
        Self {
            setup,
            texts: None,
            stderr: String::new(),
            input_failed: false,
        }
    }

    pub(super) fn on_texts(
        setup: Setup,
        texts: &[(Option<&str>, Cow<'_, str>)],
        stderr: &str,
        input_failed: bool,
    ) -> Self {
        let texts = texts
            .iter()
            .map(|(name, text)| (name.map(str::to_owned), text.to_string()));
        Self {
            setup,
            texts: Some(texts.collect()),
            stderr: stderr.to_owned(),
            input_failed,
        }
    }
}

enum Event {
    /// Print this, then give more input if `wants_input`.
    Turn {
        stdout: String,
        stderr: String,
        wants_input: bool,
    },
    Done(std::thread::Result<Result<ExecResult>>),
}

/// Input, or `None` at its end and after a plain print.
type Reply = Option<(String, usize)>;

/// The evaluator's side.
pub(super) struct Link {
    events: tokio::sync::mpsc::UnboundedSender<Event>,
    replies: mpsc::Receiver<Reply>,
    given_up: Arc<AtomicBool>,
}

impl Link {
    /// Set once nobody waits for the result any more.
    pub(super) fn given_up(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.given_up)
    }

    /// Blocks until the task has printed. An error when it is gone.
    fn turn(
        &self,
        stdout: &RefCell<String>,
        stderr: &RefCell<String>,
        wants_input: bool,
    ) -> std::result::Result<Reply, ()> {
        let event = Event::Turn {
            stdout: stdout.take(),
            stderr: stderr.take() + &super::messages::take(),
            wants_input,
        };
        let sent = self.events.send(event).map_err(|_| ());
        let reply = sent.and_then(|()| self.replies.recv().map_err(|_| ()));
        if reply.is_err() {
            self.given_up.store(true, Ordering::Relaxed);
        }
        reply
    }

    /// Print what is held, once it is at least `least` bytes.
    pub(super) fn print(&self, stdout: &RefCell<String>, stderr: &RefCell<String>, least: usize) {
        if stdout.borrow().len() >= least {
            // Gone: the meter's poll ends the evaluation.
            let _ = self.turn(stdout, stderr, false);
        }
    }
}

/// The values of a live stdin, each with its line.
pub(super) struct Values<'a> {
    link: &'a Link,
    host: &'a Host,
    parsed: &'a JqArgs<'a>,
    stdout: &'a RefCell<String>,
    stderr: &'a RefCell<String>,
    ready: VecDeque<std::result::Result<(Val, usize), input::NormalizeError>>,
    lines: usize,
    over: bool,
}

impl<'a> Values<'a> {
    pub(super) fn new(
        link: &'a Link,
        host: &'a Host,
        parsed: &'a JqArgs<'a>,
        stdout: &'a RefCell<String>,
        stderr: &'a RefCell<String>,
    ) -> Self {
        Self {
            link,
            host,
            parsed,
            stdout,
            stderr,
            ready: VecDeque::new(),
            lines: 0,
            over: false,
        }
    }

    /// Up to the first error. Few values: a piece is what one read gave, or one
    /// value.
    fn parse(&mut self, text: &str) {
        let before = self.lines;
        let mut keep = |value: std::result::Result<(Val, usize), input::NormalizeError>| {
            let go_on = value.is_ok();
            self.ready
                .push_back(value.map(|(value, line)| (value, line + before)));
            go_on
        };
        if self.parsed.raw_input {
            for (i, line) in text.lines().enumerate() {
                let checked = self
                    .host
                    .consume_budget_work(1 + line.len() as u64)
                    .and_then(|()| stream::check(line.len()));
                let value = match checked {
                    Ok(()) => Ok((Val::from(line.to_owned()), i + 1)),
                    Err(e) => Err(e.into()),
                };
                if !keep(value) {
                    return;
                }
            }
        } else if self.parsed.stream {
            stream::Parser::new(text, self.host).all(keep);
        } else {
            input::values(text, self.host).all(keep);
        }
    }
}

impl Iterator for Values<'_> {
    type Item = std::result::Result<(Val, usize), input::NormalizeError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(value) = self.ready.pop_front() {
                return Some(value);
            }
            if self.over {
                return None;
            }
            match self.link.turn(self.stdout, self.stderr, true) {
                Ok(Some((mut text, lines))) => {
                    if self.parsed.seq && !self.parsed.raw_input {
                        text = text.replace('\x1e', " ");
                    }
                    self.parse(&text);
                    self.lines += lines;
                }
                Ok(None) => self.over = true,
                Err(()) => {
                    self.over = true;
                    return Some(Err(input::NormalizeError::Resource(
                        crate::Error::Cancelled,
                    )));
                }
            }
        }
    }
}

pub(super) enum Outcome {
    Ran(ExecResult),
    /// It has to run without a thread.
    NoThread(Job),
}

/// One of the threads of an execution.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn claim(ctx: &Context<'_>) -> Option<Self> {
        let count = ctx
            .execution_extension::<JqFilterCache>()?
            .try_with(|cache| Arc::clone(&cache.1))
            .ok()?;
        count
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_THREADS).then_some(n + 1)
            })
            .ok()?;
        Some(Self(count))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Tells the thread when the task is dropped.
struct GiveUp(Arc<AtomicBool>);

impl Drop for GiveUp {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(super) async fn run(ctx: &Context<'_>, parsed: &JqArgs<'_>, job: Job) -> Result<Outcome> {
    let (Some(output), Some(slot)) = (ctx.stdout_stream(), Slot::claim(ctx)) else {
        return Ok(Outcome::NoThread(job));
    };
    let mut input = match job.texts {
        Some(_) => None,
        None => match ctx.stdin_stream() {
            Some(pipe) => Some((pipe, Pieces::new(ctx, parsed.raw_input)?)),
            None => return Ok(Outcome::NoThread(job)),
        },
    };
    let output = output.unbuffered(parsed.unbuffered);
    let (events, mut turns) = tokio::sync::mpsc::unbounded_channel();
    let (reply, replies) = mpsc::channel::<Reply>();
    let _give_up = GiveUp(Arc::new(AtomicBool::new(false)));
    let link = Link {
        events,
        replies,
        given_up: Arc::clone(&_give_up.0),
    };
    let host = Host::of(ctx);
    let args = ctx.args.to_vec();
    // Handed over by a channel: a thread that does not start gives it back.
    let (hand_over, take_over) = mpsc::channel::<Job>();
    let thread = std::thread::Builder::new()
        .name("bashkit-jq".into())
        .stack_size(THREAD_STACK)
        .spawn(move || {
            let _slot = slot;
            let Ok(job) = take_over.recv() else {
                return;
            };
            let texts = job.texts.as_ref().map(|texts| {
                let texts = texts.iter();
                let texts = texts.map(|(name, text)| (name.as_deref(), Cow::from(text)));
                texts.collect::<Vec<_>>()
            });
            let mut carry = Carry {
                input_failed: job.input_failed,
                ..Carry::default()
            };
            let run = std::panic::AssertUnwindSafe(|| match args::parse(&args) {
                ParseOutcome::Args(parsed) => evaluate(
                    &host,
                    &parsed,
                    &job.setup,
                    Sources::Linked(&link, texts),
                    job.stderr.clone(),
                    &mut carry,
                ),
                ParseOutcome::Done(result) => Ok(result),
            });
            let result = std::panic::catch_unwind(run);
            let _ = link.events.send(Event::Done(result));
        });
    if thread.is_err() {
        return Ok(Outcome::NoThread(job));
    }
    let _ = hand_over.send(job);

    let mut errors = Errors::new(ctx);
    let mut printed = 0;
    while let Some(event) = turns.recv().await {
        let (stdout, stderr, wants_input) = match event {
            Event::Turn {
                stdout,
                stderr,
                wants_input,
            } => (stdout, stderr, wants_input),
            Event::Done(result) => {
                let mut result = match result {
                    Ok(result) => result?,
                    Err(panic) => std::panic::resume_unwind(panic),
                };
                result.stderr = (errors.held + &result.stderr.text_lossy()).into();
                return Ok(Outcome::Ran(result));
            }
        };
        // Endless output for one input ends here, as it does without a thread.
        printed += stdout.len();
        if !errors.pass_on(&stderr).await? || printed > ctx.render_limit() {
            return Ok(Outcome::Ran(Errors::exceeded()));
        }
        if !stdout.is_empty() && !output.write(stdout.as_bytes()).await? {
            let mut result = ExecResult::with_code(String::new(), 141);
            result.stderr = errors.held.into();
            return Ok(Outcome::Ran(result));
        }
        let next = match &mut input {
            Some((pipe, pieces)) if wants_input => {
                printed = 0;
                pieces.next(pipe).await?
            }
            _ => None,
        };
        // It waits for this.
        let _ = reply.send(next);
    }
    Err(crate::Error::Internal("jq: the evaluator is gone".into()))
}
