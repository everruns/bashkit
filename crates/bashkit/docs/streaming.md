# Streaming commands

Read command input and deliver output while a script runs. Register a `Command`
with `BashBuilder::command`; the handler writes bytes and returns its exit status
separately.

**See also:**

- [Custom builtins](custom_builtins.md), buffered handlers and shell extensions.
- [Streaming guide](https://bashkit.sh/docs/streaming/), Python/JS examples, runtime support and migration.
- [Execution API](https://docs.rs/bashkit/latest/bashkit/struct.Execution.html), all builder options.

## Register a live command

```rust
use bashkit::{async_trait, Bash, Command, CommandContext, CommandStatus};

struct Copy;

#[async_trait]
impl Command for Copy {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        while let Some(bytes) = ctx.stdin.read_chunk().await? {
            ctx.stdout.write_all(&bytes).await?;
        }
        Ok(CommandStatus::success())
    }
}

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder().command("copy", Copy).build();
let mut delivered = Vec::new();
let result = bash.execute("printf hello | copy")
    .stdout(&mut delivered)
    .capture(1024)
    .await?;

assert_eq!(delivered, b"hello");
assert_eq!(result.stdout.as_bytes(), b"hello");
assert_eq!(result.exit_code, 0);
# Ok(())
# }
```

`.stdout(&mut writer)` and `.stderr(&mut writer)` accept Tokio async byte
writers. The example uses a `Vec<u8>` to collect delivered bytes in the host;
replace it with your destination's async writer to forward output. For async
callbacks, use `.stdout_fn(callback)` and `.stderr_fn(callback)`, which await
callbacks returning `Result<()>`.

`.capture(n)` retains at most `n` bytes per stream in the final `ExecResult`.
Without capture, the result's output fields are empty. Output without a sink or
capture is drained and discarded. Use `as_bytes()` on captured `StreamData` for
exact bytes.

Pass stdin, invocation arguments or request-scoped extensions through
`.options(ExecOptions)`. See the [Rust API reference](https://docs.rs/bashkit/latest/bashkit/struct.Execution.html)
for the full builder API.

## Commands that start other commands

A command can run functions, scripts and other commands of the shell, as `git
commit` runs `$EDITOR`. Say for which arguments in `runs_commands`, and `ctx.shell()`
has the shell. What it starts has the script's functions, files and limits:

```rust
use bashkit::{async_trait, Bash, Command, CommandContext, CommandStatus, SubCommand};

struct Twice;

#[async_trait]
impl Command for Twice {
    fn runs_commands(&self, _args: &[String]) -> bool {
        true
    }

    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        let (Some(shell), Some((name, args))) = (ctx.shell(), ctx.args.split_first()) else {
            return Ok(CommandStatus::with_code(2));
        };
        let command = SubCommand {
            name: name.clone(),
            args: args.to_vec(),
            stdin: None,
            assignments: Vec::new(),
        };
        // Its output goes where ours goes. `capture` returns it instead.
        shell.run(command.clone(), None).await?;
        let last = shell.run(command, None).await?;
        Ok(CommandStatus::with_code(last.exit_code))
    }
}

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder().command("twice", Twice).build();
let result = bash.exec("hi() { echo \"hi $1\"; }; twice hi you").await?;
assert_eq!(result.stdout, "hi you\nhi you\n");
# Ok(())
# }
```

## Errors and cancellation

`Bash::exec` returns a typed error without partial captured output on runtime
failure. To retain diagnostics, collect stdout and stderr through host-owned
sinks and keep the original error. Delivery still obeys the sandbox output
limits. Choose finite limits appropriate for your host's memory budget:

```rust
use bashkit::{Bash, Error, ExecutionLimits};

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut limits = ExecutionLimits::new().max_commands(2);
limits.max_stdout_bytes = 4096;
limits.max_stderr_bytes = 4096;
let mut bash = Bash::builder().limits(limits).build();
let mut stdout = Vec::new();
let mut stderr = Vec::new();
let result = bash.execute("echo before; echo next; echo last")
    .stdout(&mut stdout).stderr(&mut stderr).await;
assert!(matches!(result, Err(Error::ResourceLimit(_))));
assert!(stdout.starts_with(b"before\n"));
// Return stdout, stderr, and the typed failure together to your caller.
# Ok(())
# }
```

`ExecOptions::streaming(callback)` also delivers output preceding a failure.
It retains output in a successful `ExecResult` as well: use one copy, rather
than concatenating the callback bytes and final result. Reset host collectors
between invocations. A syntax error reported as a nonzero shell result keeps
its output; errors rejected before execution cannot have preceding output.
The function-depth ceiling of 100 (16 on wasm) protects the host stack even
when a higher limit is configured. The default is 16.

Nonzero `exit_code` is an ordinary shell result. Sink failure, cancellation and
resource exhaustion return `Err`. A failed sink stops the engine, including
pending handlers. `stdout_truncated` and `stderr_truncated` report capture or
sandbox delivery truncation.

`.cancel_with(token)` accepts an external atomic cancellation flag. The session's
`cancellation_token()` also remains active; reset a session cancellation flag
before the next execution. Deadlines cover pending sinks as well as engine work.
Command I/O and filesystem handles expire when the execution ends.

Streaming builtin readers share the aggregate input budget. Record buffers
and whole-input collectors reserve intermediate memory before growth; even a
sink-only execution can reject an oversized record. Streaming `cat`, `grep`
and `tr` output follows descriptor routing without disabling live delivery.
Process substitutions preserve raw bytes but remain buffered; `$(...)` is
still a text boundary.

Use buffered execution when `after_tool` or `after_exec` must inspect or replace
whole output. Live execution rejects those hooks and `ExecOptions` output
observers; use async byte sinks for live delivery.

See the [public guide](https://bashkit.sh/docs/streaming/#capture-limits-and-flow-control)
for capture limits, memory ownership, routing and operations that still buffer.
