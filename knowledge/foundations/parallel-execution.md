---
type: Subsystem Design
title: Parallel Execution
description: Threading model, shared ownership, and concurrency safety requirements.
tags:
  - bashkit
  - concurrency
  - performance
---

# Parallel Execution

## Status
Implemented

## Threading Model

- Single `Bash` instance: sequential (`&mut self`)
- Multiple `Bash` instances: parallel via `tokio::spawn`
- Filesystem: thread-safe via `Arc<dyn FileSystem>` + `RwLock`
- `Arc::clone(&fs)` shares one filesystem across instances; instances run in parallel sharing it

## Background Jobs

`cmd &` runs concurrently inside one `exec()`, on by default
(`BashBuilder::concurrent_jobs(false)` restores sequential execution).

- A job is a forked interpreter (`Interpreter::fork_for_job`): copied
  variables, functions, cwd and options; shared filesystem, execution budget,
  cancel token, hooks and extensions. Changes inside the job never reach the
  parent, like a forked subshell.
- Jobs are futures in a `FuturesUnordered` owned by `JobControl`
  (`interpreter/jobs.rs`), polled by `with_jobs` alongside the foreground
  future on the same task. No `tokio::spawn`: works on wasm and inside the
  in-process `Terminal`, and needs no `Send + 'static` runtime handle.
- At spawn the job is polled once. A job that never blocks finishes right
  there, so `echo a & echo b` keeps bash's usual order.
- A job writes its output to what fd 1 and 2 of its shell were when it
  started, after each of its commands: `{ cmd & } > f` reaches `f`, and `$( )`
  waits for jobs that hold its stdout. Output that goes to the caller is
  delivered at `wait`, at each top-level command boundary, and at the end of
  `exec()`. See [output ownership](architecture.md#output-ownership).
- The command of `exec > >(cmd)` runs as an unlisted job on a pipe. The shell's
  end closes with the shell (or with `exec()`), and the job is waited for.
- `exec()` waits for every job (`finish_all`) before returning; nothing
  outlives the call. Within an interactive session this means a job started
  at one prompt finishes before the next prompt.
- Jobs get virtual PIDs from 1001. `$$` is 1. `ps`, `pgrep`, `pkill`, `kill`
  and `jobs` read the same table. `kill` aborts the job's future; its status
  becomes 128+signal.
- Limit: `max_background_jobs` (TM-DOS-122).
- Memory: what a job adds counts against the instance's `MemoryLimits`, together
  with every other live shell. Data it inherits has a separate allowance for
  copies, because any builtin call copies the variable map. `$@`, the call stack
  and other owned state are leased from `max_live_intermediate_bytes`. Function
  definitions are shared (TM-DOS-166, `interpreter/shell_memory.rs`). Parsed code
  of a job, and what its commands build from their input, count against two
  pools that all jobs share (TM-DOS-167).

## Concurrent pipeline admission

Non-final streaming producers atomically claim slots from the same
`max_background_jobs` counter as background jobs and descendants before any
fork or producer-vector allocation. A pipeline retains its entire group claim
until all producer owners drop; the final stage uses the caller's shell and
needs no extra slot. Refused admission returns `MaxConcurrentJobs` rather than
falling back to sequential execution. Sequential mode needs no producer slots.

`pipeline_admission.rs` inventories the owned fields copied by `fork_for_job`:
local frames/arrays/positional values, builtin names/table capacity, source-frame
names, paths, descriptors, completion/bindings and substitution-fd metadata.
The first producer also admits both representations of copied stdin.
Its shared-budget checkpoints charge construction work and check cancellation
and deadlines; a storage lease is acquired before copying. Environment/scoped
state and immutable Git configuration remain Arc-shared. Stage commands borrow
the existing AST. Producer vectors and status slots use `BudgetedVec`; each
future's actual layout is leased before boxing. Pipe metadata owns its own
lease; cancelled-request reconciliation and the next host reset release the
caller's transient pipe references. Leases survive until producer
owners drop on completion, partial admission failure, error or cancellation.
Keep the inventory aligned with fork ownership changes. Two-stage fixtures in
`pipeline_admission_tests` cover Bash parity, export isolation, sequential mode
and lastpipe; unit fixtures cover shared admission and lease/slot cleanup.

## Coprocesses

`$!` names the last `&`, `<( )`, `>( )` or coproc. `JobTable::ended` keeps the
status of ended substitutions and of jobs already waited for, so `wait PID`
answers as often as it is asked; a plain `wait` drops them, as bash does
(#3216).

`coproc [NAME] cmd` is a background job whose stdin and stdout are two
bounded in-process pipes (`interpreter/coproc.rs`, the same `pipe::Pipe` as
pipeline stages).

- `${NAME[1]}` is an `exec_fd_table` entry (`FdTarget::Coproc`), `${NAME[0]}`
  a pipe read end in the readable-fd table. Both are `Arc`-shared ends, so
  dups and subshell snapshots share them; the last copy closing is EOF for
  the coproc (or SIGPIPE for its writes). The coproc's own fork drops every
  coproc write end it would inherit (bash leaks other coprocs' fds there).
- The body is polled with the foreground, so it runs whenever the shell
  blocks: reading `${NAME[0]}` (each command pulls what it needs: `read` one
  record, `cat` to end of input), writing past the pipe's 4 KiB (the writer waits), `wait`.
  Request/response loops work line by line. A lone `cat`/`tr`/`grep` body
  streams like a pipeline stage; other bodies see each command's output at
  its end.
- `interpreter/stdin_demand.rs` says from the name and arguments what a command
  reads: nothing, a line, a record, a count, or everything. A command whose
  operands name its input does not wait for stdin (#3243). Doubt means "wait
  for everything": a wrong "nothing" would lose input in silence. A host
  command and `python3`/`node` cannot be told apart by arguments, so they wait
  (L-PROC-005).
- fds: bash's numbering, 63/60 for the first coproc, 62/58 for a second
  while the first is open. A second coproc while one runs prints bash's
  `warning: execute_coproc: coproc [PID:NAME] still exists` and starts.
- Cleanup is deterministic: after `wait` reaps the job, the next command
  boundary unsets NAME/NAME_PID and closes the fds. bash does this on
  SIGCHLD, so whether a finished coproc's output can still be read there
  depends on timing; here it can, until `wait`.
- End of `exec()`: the shell's ends close and NAME is unset before
  `finish_all`, so `coproc cat` without a close does not hang the call.
- `concurrent_jobs(false)`: the body runs to completion at `coproc` with
  stdin at end of input.
- Limits: a job slot (TM-DOS-122), two persistent fds (TM-DOS-063). Gaps:
  L-PROC-005.

## Pipelines

- Every stage of a multi-command pipeline runs in a subshell: variables,
  cwd, options and fds changed in a stage are rolled back after it, and
  `exit`/`return` end only that stage. `shopt -s lastpipe` keeps the last
  stage in the current shell (bash does this when job control is off, which
  is always the case here). So `echo x | read v` leaves `v` unset, as in bash.
- Leading stages that are one builtin call (`echo`, `grep`, `seq` ...) run
  first, one after another, on the cheap subshell snapshot
  (`enter_pipeline_stage`/`exit_pipeline_stage`): a builtin produces its
  output as one value anyway, and this keeps `echo x | grep x` fork-free.
- A builtin that can wait starts the concurrent part, or the stages after it
  would wait with it (`sleep 9 | echo x`): `sleep`, the network commands,
  commands of the host, a stage with a `$( )`, and a first stage that reads
  input which is still being written (`stage_waits`). A host `Builtin` still
  gets its input as one value, so it starts when the stage before it ends; a
  `Command` streams. In the browser only `sleep` counts, since `executeSync`
  polls an execution once.
- The generators `yes` and `seq` (unredirected, not shadowed by a
  function) also start the concurrent part: as a producer stage they write
  4 KiB chunks straight into the pipe through `Context::stdout_stream`
  (the interpreter hands the pipe only to the stage's own simple command,
  matched by address, never to a command run from its arguments), so
  `seq 1000000 | head -1` stops after one chunk with `PIPESTATUS` `141 0`.
  Their output caps still apply when the reader takes everything.
- Plain `cat` (no display flags) streams the same way and is also a
  streaming filter: the interpreter hands it its input pipe through
  `Context::stdin_stream` instead of collecting stdin up front, so
  `while :; do echo; done | cat | head -1` stops with SIGPIPE. `cat` with
  flags drains the input pipe and runs buffered.
- `grep` and `tr` are streaming filters too. They pull input through
  `InputChunks` (builtins/mod.rs): the data buffered before the stage
  started, then the stdin pipe, cut into pieces of about 4 KiB that end on
  a record (`grep`, `\n` or `\0` with `-z`) or a UTF-8 character (`tr`).
  `grep` prints matches per piece and stops at `-m`; `tr` translates per
  piece. Options that need the whole input stay buffered and drain the pipe
  with `Context::stdin_to_end`: `grep -c/-l/-L/-q/-A/-B/-C/-b/-r`.
  `tr -s` carries the last character from one piece to the next.
- From the first stage that runs shell code (loop, group, function, `eval`,
  nested shell), the rest run concurrently (`execute_streaming_stages`, on
  with `concurrent_jobs`). Each non-last stage is a forked interpreter like a
  background job; the last stays in this shell so its output streams to the
  caller. All stage futures are polled on the caller's task, readers first.
- Stages talk through `interpreter/pipe.rs`: a 4 KiB shared buffer. A writer
  appends at command boundaries (through the streaming output hook, so
  command substitutions and redirects stay out of the pipe) and waits at its
  next command while the buffer is full. Before a command in a reading stage
  takes stdin, `fill_stdin_from_pipe` pulls what it needs: one line for
  `read`, N lines/bytes for `head` (then closes the read end), nothing for
  commands that never read stdin, all of it otherwise.
- When the reader is gone (stage finished, or `head` done), the writer's next
  append fails and its next command ends the stage with 141, like SIGPIPE:
  `while :; do echo x; done | head -n 2` prints two lines and `PIPESTATUS`
  is `141 0`.
- Concurrent nesting costs native stack (each level polls the next from its
  own poll), so a pipeline nested more than 4 subshells deep runs its stages
  in sequence (TM-DOS-124). `concurrent_jobs(false)` runs every stage in
  sequence. Gaps: L-PIPE-001.

## Benchmark

Run `cargo bench --bench parallel_execution` when changes touch:
- `Arc`, `RwLock`, shared state
- `Interpreter`, `Bash`, `FileSystem`
- Async paths (`tokio::spawn`, `.await`)
- Builtins (grep, awk, sed, etc.)

### Key Metrics

| Benchmark | What it measures |
|-----------|------------------|
| `workload_types/*` | Parallel vs sequential speedup |
| `parallel_scaling/*` | Scaling with session count (10–1000 sessions) |
| `single_*` | Individual operation overhead |

### Correctness at Scale

Throughput numbers are meaningless if sessions silently error out. The
`parallel_sessions_tests` integration suite asserts that a 1000-session
fan-out (each its own `Bash`, sharing one `Arc<dyn FileSystem>`) actually
produces correct per-session output, and that concurrent sessions sharing a
filesystem don't cross-contaminate. Run via `just test` (no extra features).

### Expected Results

- Light workload: ~2x parallel speedup
- Medium workload: ~4x parallel speedup
- Heavy workload: ~7x parallel speedup

Must not degrade. Compare before/after.

## See also

- [Bashkit Architecture](architecture.md), shared-ownership decisions this builds on
- [Builtin Commands](builtins.md), builtin execution under concurrency
- [Performance Results](../operations/performance-results.md), where benchmark results are kept
- [Testing Strategy](../operations/testing.md), concurrency test expectations
