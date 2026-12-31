//! Commands that start other commands of the shell: `git commit` runs
//! `$EDITOR` and hooks.
//!
//! Decision: a command is one future that may ask for a command and wait for
//! its result ([`CommandShell::run`]). The interpreter owns the shell's state,
//! so it cannot be called from inside that future. A [`Driver`] polls the
//! future and hands every request, and everything written on the way, to the
//! interpreter as the steps of an [`ExecutionPlan`]. What is started this way
//! has the limits, files and functions of the script like any other command.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;

use async_trait::async_trait;
use futures_util::FutureExt;
use tokio::sync::{mpsc, oneshot};

use crate::command::{Command, CommandContext, CommandInput, CommandOutput, CommandStatus};
use crate::interpreter::output::Stream;
use crate::limits::BudgetedVec;
use crate::{
    BuiltinContext, Error, ExecResult, ExecutionBudget, ExecutionPlan, PlanDriver, PlanStep,
    Result, SubCommand,
};

/// Starts commands of the shell from a [`Command`].
///
/// [`CommandContext::shell`] has it when [`Command::runs_commands`] said so
/// for the arguments.
#[derive(Clone)]
pub struct CommandShell(Way);

#[derive(Clone)]
enum Way {
    Here(Asks),
    /// The shell is in another binary.
    #[cfg(feature = "interop")]
    Remote(Arc<dyn RemoteShell>),
}

#[cfg(feature = "interop")]
#[async_trait]
pub(crate) trait RemoteShell: Send + Sync {
    async fn run(
        &self,
        command: SubCommand,
        cwd: Option<PathBuf>,
        capture: bool,
    ) -> Result<ExecResult>;
}

impl CommandShell {
    /// Run a command, whose output goes where this one's goes. The result may
    /// lack that output. `cwd` is its directory if it is not the script's.
    ///
    /// # Errors
    ///
    /// When a limit of the script ends it. A command that fails or does not
    /// exist is a result with that exit code.
    pub async fn run(&self, command: SubCommand, cwd: Option<PathBuf>) -> Result<ExecResult> {
        self.start(command, cwd, false).await
    }

    /// Run a command and only return its output.
    ///
    /// # Errors
    ///
    /// As [`run`](Self::run).
    pub async fn capture(&self, command: SubCommand, cwd: Option<PathBuf>) -> Result<ExecResult> {
        self.start(command, cwd, true).await
    }

    pub(crate) async fn start(
        &self,
        command: SubCommand,
        cwd: Option<PathBuf>,
        capture: bool,
    ) -> Result<ExecResult> {
        match &self.0 {
            Way::Here(asks) => {
                let step = match capture {
                    true => PlanStep::Capture { command, cwd },
                    false => PlanStep::Run { command, cwd },
                };
                let (reply, result) = oneshot::channel();
                asks.ask(Ask::Run(step, reply))?;
                result.await.map_err(|_| Error::Cancelled)
            }
            #[cfg(feature = "interop")]
            Way::Remote(shell) => shell.run(command, cwd, capture).await,
        }
    }

    #[cfg(feature = "interop")]
    pub(crate) fn remote(shell: Arc<dyn RemoteShell>) -> Self {
        Self(Way::Remote(shell))
    }
}

/// What the command wants from the driver. Dropping the sender of the reply
/// ends the command's wait with `Cancelled`.
enum Ask {
    Run(PlanStep, oneshot::Sender<ExecResult>),
    Write(Stream, Vec<u8>, oneshot::Sender<()>),
}

#[derive(Clone)]
pub(crate) struct Asks(mpsc::UnboundedSender<Ask>);

impl Asks {
    fn ask(&self, ask: Ask) -> Result<()> {
        self.0.send(ask).map_err(|_| Error::Cancelled)
    }

    /// Returns once the interpreter passed the bytes on.
    pub(crate) async fn write(&self, stream: Stream, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let (reply, written) = oneshot::channel();
        self.ask(Ask::Write(stream, bytes.to_vec(), reply))?;
        written.await.map_err(|_| Error::Cancelled)
    }
}

enum Waiting {
    Nobody,
    ForResult(oneshot::Sender<ExecResult>, bool),
    ForWrite(oneshot::Sender<()>),
}

struct Driver {
    name: String,
    run: Pin<Box<dyn Future<Output = Result<CommandStatus>> + Send>>,
    asks: mpsc::UnboundedReceiver<Ask>,
    waiting: Waiting,
    /// All that was shown, for callers that capture instead of stream.
    out: BudgetedVec<u8>,
    err: BudgetedVec<u8>,
    /// The exit code, while the last output is on its way.
    ended: Option<i32>,
    budget: ExecutionBudget,
}

/// What a command's context needs that a plan's context lends only.
struct Owned {
    name: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    cwd: PathBuf,
}

/// The plan of `command`, which may start others.
pub(crate) fn plan(
    name: &str,
    command: Arc<dyn Command>,
    ctx: &BuiltinContext<'_>,
) -> Result<ExecutionPlan> {
    let budget: ExecutionBudget = crate::command::budget_of(ctx)?;
    let (sender, asks) = mpsc::unbounded_channel();
    let sender = Asks(sender);
    let owned = Owned {
        name: name.to_string(),
        args: ctx.args.to_vec(),
        env: ctx.env.clone(),
        cwd: ctx.cwd.clone(),
    };
    let output = |stream| CommandOutput::asking(sender.clone(), stream, &budget);
    let (stdout, stderr) = (output(Stream::Out), output(Stream::Err));
    let stdin = CommandInput::of(ctx)?;
    let fs = ctx.fs.clone();
    #[cfg(feature = "http_client")]
    let http_client = ctx.http_client.cloned();
    let now = ctx.now();
    let home = crate::command::home_of(ctx);
    let extensions = crate::command::extensions_of(ctx);
    let run = async move {
        let ctx = CommandContext {
            name: &owned.name,
            args: &owned.args,
            env: &owned.env,
            cwd: &owned.cwd,
            fs,
            stdin,
            stdout,
            stderr,
            #[cfg(feature = "http_client")]
            http_client,
            now,
            home,
            extensions,
            shell: Some(CommandShell(Way::Here(sender))),
        };
        command.execute(ctx).await
    };
    Ok(ExecutionPlan::Driver(Box::new(Driver {
        name: name.to_string(),
        run: Box::pin(run),
        asks,
        waiting: Waiting::Nobody,
        out: BudgetedVec::new(Some(&budget))?,
        err: BudgetedVec::new(Some(&budget))?,
        ended: None,
        budget,
    })))
}

enum Event {
    Ask(Ask),
    Ended(std::thread::Result<Result<CommandStatus>>),
}

impl Driver {
    async fn event(&mut self) -> Event {
        let mut run = std::panic::AssertUnwindSafe(&mut self.run).catch_unwind();
        std::future::poll_fn(|cx| {
            let ended = run.poll_unpin(cx);
            // First what it asked for before it ended.
            if let Poll::Ready(Some(ask)) = self.asks.poll_recv(cx) {
                return Poll::Ready(Event::Ask(ask));
            }
            ended.map(Event::Ended)
        })
        .await
    }

    fn done(&mut self, exit_code: i32) -> Result<PlanStep> {
        let take = |bytes: &mut BudgetedVec<u8>| -> Result<Vec<u8>> {
            Ok(std::mem::replace(bytes, BudgetedVec::new(None)?)
                .into_parts()
                .0)
        };
        let mut result = ExecResult::with_code("", exit_code);
        result.stdout = take(&mut self.out)?.into();
        result.stderr = take(&mut self.err)?.into();
        Ok(PlanStep::Done(result))
    }

    /// Say why it ended, then end.
    fn message(&mut self, text: String, exit_code: i32) -> Result<PlanStep> {
        self.err.try_extend_from_slice(text.as_bytes())?;
        self.ended = Some(exit_code);
        Ok(PlanStep::Emit {
            stdout: Default::default(),
            stderr: text.into(),
        })
    }
}

#[async_trait]
impl PlanDriver for Driver {
    async fn next(&mut self, last: Option<ExecResult>) -> Result<PlanStep> {
        if let Some(exit_code) = self.ended {
            return self.done(exit_code);
        }
        match (std::mem::replace(&mut self.waiting, Waiting::Nobody), last) {
            (Waiting::ForResult(reply, shown), Some(result)) => {
                if shown {
                    self.out.try_extend_from_slice(result.stdout.as_bytes())?;
                    self.err.try_extend_from_slice(result.stderr.as_bytes())?;
                }
                let _ = reply.send(result);
            }
            (Waiting::ForWrite(reply), _) => {
                let _ = reply.send(());
            }
            _ => {}
        }
        let budget = self.budget.clone();
        match budget.run(self.event()).await? {
            Event::Ask(Ask::Run(step, reply)) => {
                self.waiting = Waiting::ForResult(reply, matches!(step, PlanStep::Run { .. }));
                Ok(step)
            }
            Event::Ask(Ask::Write(stream, bytes, reply)) => {
                self.waiting = Waiting::ForWrite(reply);
                let (mut stdout, mut stderr) = Default::default();
                match stream {
                    Stream::Out => {
                        self.out.try_extend_from_slice(&bytes)?;
                        stdout = bytes.into();
                    }
                    Stream::Err => {
                        self.err.try_extend_from_slice(&bytes)?;
                        stderr = bytes.into();
                    }
                }
                Ok(PlanStep::Emit { stdout, stderr })
            }
            Event::Ended(Ok(Ok(status))) => self.done(status.exit_code),
            Event::Ended(Ok(Err(Error::Io(e)))) => match e.kind() {
                std::io::ErrorKind::BrokenPipe => self.done(141),
                _ => {
                    let text = crate::command::write_error_text(&self.name, e);
                    self.message(text, 1)
                }
            },
            Event::Ended(Ok(Err(e))) => Err(e),
            Event::Ended(Err(_panic)) => self.message("command failed unexpectedly\n".into(), 1),
        }
    }
}
