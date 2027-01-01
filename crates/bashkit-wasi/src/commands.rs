//! Commands that the host implements, through the `bashkit_wasi.command` import (#3326).
//!
//! The guest has one thread, so an import that blocked until a command is done could neither
//! stream nor let the next stage of a pipeline run. The host runs the command on its own (Java on a
//! thread for each),
//! and the guest asks for its next event in a loop:
//!
//! - `stdout` or `stderr` with bytes, which go to the command's output. A full pipe suspends the
//!   loop, so the host's bounded buffer fills and the command waits.
//! - `stdin`, once per read: the command waits for input. It is read only then, and sent with
//!   `input`.
//! - `wait`: nothing yet. The loop pauses, so other stages, timers and the deadline run.
//! - `exit` with the code.
//!
//! `close` stops the command when this side goes first: its reader left, or the script was
//! stopped. `Running` sends it on drop, so it covers every way out.

use std::time::Duration;

use bashkit::{Command, CommandContext, CommandStatus, Error, Result};

use crate::host;
use crate::wire::{Reader, Writer};

/// Longest pause between two looks at a command that has nothing to say.
const MAX_PAUSE_MS: u64 = 8;

pub struct HostCommand;

enum Event {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Stdin,
    Wait,
    Exit(i32),
}

/// A command that the host has started and not reported as ended.
struct Running {
    id: u32,
    ended: bool,
}

fn malformed(e: String) -> Error {
    Error::Execution(format!("host command: {e}"))
}

fn request(op: &str, id: u32) -> Writer {
    let mut w = Writer::default();
    w.str(op).u32(id);
    w
}

impl Running {
    fn start(ctx: &CommandContext<'_>) -> Result<Self> {
        let mut w = Writer::default();
        w.str("start").str(ctx.name).u32(ctx.args.len() as u32);
        for arg in ctx.args {
            w.str(arg);
        }
        w.u32(ctx.env.len() as u32);
        for (name, value) in ctx.env {
            w.str(name).str(value);
        }
        w.str(&ctx.cwd.to_string_lossy());
        let reply = host::command(w);
        let mut r = Reader::new(&reply);
        if r.bool().map_err(malformed)? {
            let id = r.u32().map_err(malformed)?;
            Ok(Self { id, ended: false })
        } else {
            Err(malformed(r.str().map_err(malformed)?))
        }
    }

    fn next(&mut self, wait_ms: u32) -> Result<Event> {
        let mut w = request("next", self.id);
        w.u32(wait_ms);
        let reply = host::command(w);
        let mut r = Reader::new(&reply);
        let event = match r.str().map_err(malformed)?.as_str() {
            "stdout" => Event::Stdout(r.bytes().map_err(malformed)?),
            "stderr" => Event::Stderr(r.bytes().map_err(malformed)?),
            "stdin" => Event::Stdin,
            "wait" => Event::Wait,
            "exit" => {
                self.ended = true;
                Event::Exit(r.i32().map_err(malformed)?)
            }
            other => return Err(malformed(format!("unknown event {other}"))),
        };
        Ok(event)
    }

    /// No bytes: the end of the input.
    fn input(&self, bytes: &[u8]) {
        let mut w = request("input", self.id);
        w.bytes(bytes);
        host::command(w);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.ended {
            host::command(request("close", self.id));
        }
    }
}

#[async_trait::async_trait]
impl Command for HostCommand {
    async fn execute(&self, ctx: CommandContext<'_>) -> Result<CommandStatus> {
        let mut command = Running::start(&ctx)?;
        // A read goes on beside the output: a command with two threads can write, or end, while
        // one of them waits for input that may never come.
        let mut reading = None;
        // How often in a row there was nothing.
        let mut idle = 0;
        loop {
            // The first wait is in the host, which has the next output at once if it is on its way.
            let wait_ms = u32::from(idle == 1 && reading.is_none());
            idle = match command.next(wait_ms)? {
                Event::Stdout(bytes) => {
                    ctx.stdout.write_all(&bytes).await?;
                    0
                }
                Event::Stderr(bytes) => {
                    ctx.stderr.write_all(&bytes).await?;
                    0
                }
                Event::Stdin => {
                    reading = Some(Box::pin(ctx.stdin.read_chunk()));
                    0
                }
                Event::Wait => idle + 1,
                Event::Exit(code) => return Ok(CommandStatus::with_code(code)),
            };
            // Later waits are here, so that other stages, timers and the deadline run. Output
            // that nobody reads yet doesn't suspend, so this yields after an event too.
            let pause = async {
                match idle {
                    0 | 1 => tokio::task::yield_now().await,
                    _ => tokio::time::sleep(Duration::from_millis(idle.min(MAX_PAUSE_MS))).await,
                }
            };
            let Some(read) = reading.as_mut() else {
                pause.await;
                continue;
            };
            tokio::select! {
                biased;
                chunk = read => {
                    command.input(&chunk?.unwrap_or_default());
                    reading = None;
                    idle = 0;
                }
                () = pause => {}
            }
        }
    }
}
