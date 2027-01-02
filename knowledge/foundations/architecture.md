---
type: Architecture
title: Bashkit Architecture
description: Core interpreter architecture, module boundaries, execution flow, and design principles.
tags:
  - bashkit
  - architecture
  - interpreter
---

# Architecture

## Status
Implemented

## Decision

**Official name:** "Bashkit" (not "BashKit"). Crate/package identifiers use lowercase `bashkit`.

Bashkit uses a Cargo workspace with multiple crates:

| Crate | Purpose |
|-------|---------|
| `crates/bashkit/` | Core library (parser, interpreter, VFS, builtins, tool contract) |
| `crates/bashkit-scripted-tool/` | `ScriptedTool`, `ToolDef`, `ToolRegistry` (published, lockstep with core) |
| `crates/bashkit-cli/` | CLI binary |
| `crates/bashkit-python/` | Python bindings (PyO3) |
| `crates/bashkit-js/` | JavaScript bindings (NAPI-RS) |
| `crates/bashkit-capi/` | Versioned native C ABI |
| `crates/bashkit-wasi/` | WebAssembly module for WASI runtimes, `bashkit_wasi.wasm` |
| `crates/bashkit-java/` | Java binding on top of `bashkit-wasi` (Maven, no crate) |
| `crates/bashkit-eval/` | LLM eval study (mira framework) |
| `contrib/git/` | The `git` command and its Python and Node packages, members of this workspace |
| `contrib/{markkit,fetchkit,llm}/` | Optional commands, each a workspace of its own |

Core library modules: `parser/`, `interpreter/`, `fs/`, `builtins/`,
`network/`, `ssh/`. `ScriptedTool` / `ToolDef` / `ToolRegistry` live in
the separate `crates/bashkit-scripted-tool/` crate. See source, structure evolves.

### Public API

Main entry points: `Bash` (library) and `BashTool` (LLM tool contract).
See `crates/bashkit/src/lib.rs` for the full public API surface.

### Per-invocation exec state

`ExecOptions` carries everything scoped to a single `exec_with_options`
call: streaming callback, builtin extensions, `arg0`, `positional`,
`stdin`, and `timeout`. All of it is per-call by construction, not session
state.

- `timeout` only tightens `ExecutionLimits::timeout`: the call runs under
  the smaller of the two, enforced by the same host-backed wrapper and
  reported as the same `LimitExceeded::Timeout`, so a caller-chosen value
  (an LLM tool argument) can never extend the sandbox budget. The
  `ExecutionDeadline` extension handed to builtins carries the effective
  value.

- Positional parameters exist only inside a call frame, so the host
  boundary pushes a synthetic top-level frame before
  `Interpreter::execute` and truncates the call stack back to its
  baseline afterwards, including on error paths, so `$#` is 0 again on
  the next exec. `$0` defaults to `bash` when no `arg0` is supplied;
  `set --` at top level uses the same synthetic frame and must not
  change `$0`.
- `stdin` seeds `pipeline_stdin`, which `reset_transient_state` clears at
  the start of every exec, so it is installed *after* that reset and
  immediately before execution. A pipe or redirect inside the script
  still wins for the command it applies to.

### Conditional regex searches

`[[ value =~ pattern ]]` caches immutable compiled programs per execution,
including rejected patterns, with the existing 64-entry and 1 MB pattern-text
bounds. Cache storage is boxed and allocated only on first use, keeping it out
of the interpreter's inline execution frames. Searches borrow these programs
instead of cloning a `regex::Regex`,
whose clone starts with an empty search pool. One explicit `regex-automata`
scratch cache preserves lazy-DFA state for consecutive uses of the same pattern.
It is created only when searching, replaced before another pattern's search,
and cleared before a compilation miss or the next execution. No process-global
or thread-local cache is added. Only scratch reporting at most 64 KiB of engine
heap is retained between searches, plus fixed cache metadata; larger searches
release it after use. Compilation and
transient search budgets retain the existing 1 MB engine limits.

Capture spans index the current UTF-8 haystack and are copied into `BASH_REMATCH`;
scratch never retains captured shell values. Compatibility and cache-lifecycle
coverage are described in [Security Testing](../security/security-testing.md).

### Byte-native streams

`StreamData` is the canonical stdin/stdout/stderr transport value. Its byte
buffer is authoritative through `ExecOptions`, interpreter pipeline state,
redirections, `BuiltinContext`, `ExecResult`, and streaming callbacks. Output
limits truncate by bytes, including in live callbacks. Byte-oriented builtins
and bindings use `as_bytes()`/`into_bytes()`; text-oriented consumers cross an
explicit UTF-8 boundary with `text()` or `text_lossy()`.
Line-oriented consumers locate delimiters and split the authoritative byte buffer
before lossy decoding; offsets into the cached lossy view are never byte offsets.

A stream's buffer is shared: clones are O(1) and `consume_front` advances a
cursor, compacting once the consumed prefix outweighs the rest. The shell's
stdin is handed to every command of a loop body and advanced one record per
`read`, so copying it per command or per record made `while read ...; done <
file` quadratic (#3144). A mutation of a shared or advanced buffer copies the
live part first.

### Array storage

Arrays are copy-on-write (`interpreter/arrays.rs`): a snapshot for a subshell,
a call frame or a `local` binding is a reference, and indexed arrays are
ordered, so the next free index and `${a[-1]}` are lookups. Compound assignment
writes into the live array element by element. `a+=(x)` used to rebuild the
whole array, which made the ordinary collect-in-a-loop script quadratic (#3202).

### Limits are loud

A limit never shortens data and carries on (#3201). Code that cannot return an
error where it meets a limit (word expansion, element writes, pattern matching)
records it with `refuse`, and the interpreter fails the execution before the
next command runs. `limit_sweep_tests.rs` runs every construct under every limit
and accepts two outcomes only: the unlimited result, or an error.
An EXIT handler also propagates resource-limit and cancellation errors through
the shell boundary, including subshells and command substitutions (#3398).
Ordinary handler errors retain the shell's EXIT-trap status behavior.
Parser fuel and nesting failures are typed resource-limit errors. Runtime
reparses, including trap bodies, arithmetic substitutions, parameter operands,
and PS4, pass these errors to the execution boundary. The analyzer marks a
command dynamic if it cannot safely reparse a fragment.

### Shell stdin ownership

The shell's stdin is one source (`interpreter/stdin.rs`, `ShellStdin`): bytes
already buffered, then the rest of a streaming pipe from a concurrent stage.
Whoever holds the handle shares that source, as processes share an open file.
Decisions (#3141-#3145, #3200):

- A body with an input of its own (a compound's `< file`, here-doc or
  here-string, `exec <`, a later stage of a pipeline, `>(cmd)`, a builtin
  plan's sub-command input) gets a source of its own for as long as it runs
  (`enter_given_stdin`), so it never reads on into the enclosing pipe once its
  own input ends.
- Every other body shares the caller's source: a function, `eval`, `source`,
  `bash -c`, a script by path, `timeout`/`env`/`xargs` sub-commands, a subshell,
  a substitution, and the *first stage of a pipeline*. What any of them reads is
  gone for the next reader. A forked shell gets the same handle, not a copy of
  the bytes: a copy cannot tell the parent what was read (#3200).
- A command dispatched with inherited stdin receives a view marked with the
  source it came from (`StreamData::origin`), so nested dispatch recognizes it
  as inherited rather than as an input of its own.
- A command that reads the streaming pipe itself (a host command, `cat`,
  `grep`, `tr`) gets a clone of the pipe, never takes it, and only when it
  has no input of its own; what it does not read stays for the next reader.
- After a simple command read inherited stdin, what it read is dropped from the
  source: the count a host command reports through `CommandInput`, all
  of it for builtins known to read all of stdin with no file operand (`cat`,
  `wc`, `sort`, `tr`, `tee`, `grep` without file, ...), `N` lines/bytes for
  `head`, and nothing for any other command (a command that does not read must
  not eat a loop's input; see L-PROC-006).
- `builtin read`/`command read` resolve to `read` (`stdin_reader`) for every
  stdin decision.
- Builtins are charged (TM-DOS-096) for their own stdin on entry and for the
  part of inherited stdin they consume afterwards, not for the whole rest of
  the shell's stdin on every command.

The same handle serves every other place where shells share an input:

- A numbered input fd (`3< f`, `3<&0`, `{fd}<`, a coproc's output) is an
  `InputFd` around such a source. A copy (`4<&3`, a job, a stage, a child
  shell) shares the read position. A command's own `3< f` opens it for the
  whole command (`open_input_fds`), a compound included, and gives back what
  it shadowed.
- A background job reads its shell's stdin only when something around it gave
  the shell an input (`JobStdin`, bash's `stdin_redir`); otherwise it reads
  nothing (#3217).
- A script on stdin (`curl ... | bash`) is parsed whole, but before each line
  runs, that line is taken off the source (`StdinScript`). What a command reads
  from there is data: running goes on after it, on a later command of the same
  parse when the data ends where one starts, else with a new parse of the
  rest. Data must never run as commands (`shared_shell_state_tests.rs`).

`bash FILE`, `bash -c`, a script on stdin and a script run by path are one
code path (`execute_shell_unredirected`). A new piece of shell state that a
child shell must not see is reset there, once.

### Output ownership

A command returns its output as a value. `interpreter/output.rs` decides where
that text goes; nothing else applies fd 1 or 2.

- Whoever takes returned text (the caller of `exec()`, `$( )`, a stage, a
  group with `> f`) is an `OutputScope`.
- `exec_fd_table` holds only what differs: fd 1 or 2 after `exec`, and fds from
  3 up. A command's own output is routed through it once, when that command
  ends. Text a function or group returns was routed by the commands inside.
- A copy of fd 1 or 2 (`exec 3>&1`, a job's output) is `FdTarget::Scope`: it
  names the scope it was made in. A write from further in waits there, on the
  live-bytes budget, until a command of that scope ends.
- Redirects of anything that runs commands open once, before those run
  (`in_output_region`).

A new construct that runs commands and takes their output needs
`begin_capture`/`end_capture`; one that redirects them needs
`in_output_region`. Applying a redirect to the text afterwards is the bug class
of #3250. The matrices `exec-output`, `saved-output`, `late-jobs` and
`exec-substitution` cover every place that holds commands.

Output a command writes is collected without `max_stdout_bytes` while it is
on its way to a redirect, a variable or the caller (host-command capture,
nested `eval`/`bash -c`/`source`/script bodies); the live-intermediate budget
bounds it, with an error when exceeded. Only the outermost body's result is
cut at `max_stdout_bytes`/`max_stderr_bytes`, and the cut is reported in
`stdout_truncated`/`stderr_truncated` (#3143).

Collecting that output moves it: a group, loop, function or substitution hands
its stream to the enclosing one with its budget lease (`StreamData::try_absorb`),
so output is resident and charged once however deeply it is nested (#3203).
A buffer is trimmed before it is charged, since doubling growth can leave it
half empty, and `cat` shares the stdin that starts its output instead of
copying it (#3215). `sed`, `tr`, `expand`, `fmt`, `dd` and `iconv` hold as much
output as input, so they take the shell's stdin (`Context::take_stdin`), free it
in pieces as they read it (`builtins/input_pieces.rs`) and give back what they
leave (#3257). A line that `sed` changes still needs room for both copies.

A file opened by a redirect is an `OpenFile` (`interpreter/open_file.rs`) with
its own write position, which copies of the descriptor share; `N<>f` shares it
with the reads. The `FileSystem` trait has no open files, so a write at the end
is an append and any other one rewrites the file, charged at its full size.

Appending valid text extends both owned representations directly. Stream joins
only inspect split UTF-8 decoding when the appended bytes begin with a
continuation byte. Appending an individual byte extends the existing buffers
and refreshes the text view when it completes a split sequence. These paths
avoid temporary stream values and keep byte transport and lossy decoding
consistent without adding cache state.

`Execution::output_file(path, max_bytes)` tees combined stdout+stderr, in
arrival order, into a VFS file created/truncated before the script runs. The
file is bounded by its own `max_bytes` and `FsLimits`, not by
`max_stdout_bytes`/`max_stderr_bytes`: the bytes stay in the sandbox like a
`{ script; } > file 2>&1` redirect, while `capture` and sinks keep the
in-memory caps. A filesystem error stops the tee without failing the call. It
runs in the current shell, so hosts get full output for later `grep` with no
wrapper script, `eval`, or subshell, and shell state carries over.

Shell words and variables remain text. Command substitution therefore removes
NUL bytes, as Bash does because variables cannot contain NUL, then decodes the
remaining bytes for expansion and strips trailing newlines. JSON tool results
are also text-only; native Rust, C, Python, Node, and browser results expose raw
stdout/stderr bytes alongside their display strings.

Both are installed late (just before `execute`) so the size, hook, and
parse checks that can return early cannot leave state behind.

### Process-local execution suspension

Event-backed host calls reuse the async-first execution model: an
`ExecutionHandle` starts the live execution future, yields an owned request to
the host, then resolves a one-shot response when the host resumes it. The
first `next_event` hands the future to a task spawner where the target has one
(any async runtime on native, `spawn_local` on JS-backed wasm) so the
interpreter timeout keeps running while the host is parked; a non-JS wasm
embedder has no executor, so there the handle keeps polling the future itself
and the deadline is enforced on the next poll. A timeout drops the session on
every target. On normal completion, `into_bash` returns the reusable session;
dropping a suspended handle aborts the driver and drops the session. This is
process-local scheduling, not a serializable continuation; snapshots still
capture state only between executions. See [Builtin Commands](builtins.md) and
[Snapshot History](snapshot-history.md).

### Arithmetic expansion budget

Arithmetic's synchronous evaluator owns one depth/fuel budget per top-level
expression. Dollar expansion checks and charges original text before
recursing into array subscripts or nested `$((...))`. Read-only child
evaluators borrow that budget while discarding writes; siblings cannot
restart fuel. Nameref and associative-key lookups stay in the same budget.
Recursive bare-variable evaluation and syntax parsing share the depth
counter. Expansion errors propagate to the arithmetic boundary; later host
executions receive fresh state. Regression and Bash differential coverage:
`crates/bashkit/tests/integration/arithmetic_resource_tests.rs` (TM-DOS-026).
### Trap nesting

Self-sent signals run handlers inline. Every handler entered through
`run_trap_command` charges the existing function-depth counter, also used by
functions, source, and child shells; it defaults to 16 and a host can raise it
to at most 100 (16 on wasm). A dedicated
trap-nesting cap of 3 trips first on small stacks: exactly three nested
handler executions are admitted, and the fourth entry is skipped with a
diagnostic on the handler stderr. This preserves finite nested signal
delivery while bounding direct, mutual, and mixed cycles without relying on
command fuel or per-handler AST depth. The first trip is surfaced as a
resource-limit error at the `exec` boundary; unparsable or failing handlers
still never disturb the interrupted command (TM-DOS-030). The signal path
boxes the handler future to keep each native frame small. Trap state and depth are restored on every path. DEBUG,
ERR, and RETURN retain their reentrancy suppression and existing error
handling.
See [Threat Model](../security/threat-model.md), TM-DOS-020, and
`signal_trap_depth_tests` plus CLI small-stack regression coverage.

### Shared execution budget

Each `exec_with_options` creates exactly one `ExecutionBudget` before hooks or
parsing. Its `Arc`-backed counters are cloned, not recreated, by nested parsers,
command/process substitutions, pipelines, builtin execution plans, embedded
Python/TypeScript/SQLite, traversal/search, archive/compression work, and host
callbacks. It meters three distinct resources: monotonic work units, monotonic
aggregate consumer input bytes, and RAII live/intermediate byte leases.

Exhaustion, the request deadline, or cancellation poisons the shared budget;
later descendants see the first failure and cannot resume with fresh counters.
This aggregate layer complements rather than replaces parser fuel, command and
loop counters, output caps, VFS quotas, and runtime-specific ceilings. The
budget is request-scoped: the next host exec receives a fresh budget, while
session limits continue to protect repeated host calls.

Runtime admission is deliberately conservative where a VM does not expose a
portable completed-instruction count: Python reserves work from its configured
memory allowance and TypeScript from its allocation allowance before entry.
Python additionally meters Monty allocation/statement checkpoints. The
reservation is not refunded, because refunding would recreate the reset path
this layer exists to remove.

Heap buffers grown from untrusted sizes use the budget-aware owning builders in
`limits.rs`. `BudgetedVec` (including byte buffers) and `BudgetedString` acquire
or grow the live-byte lease before reserving capacity, roll the charge back when
the allocator or producer fails, and release it with the buffer. Archive and
compression paths use these builders because their expansion ratios and nested
buffers make post-hoc leasing unsafe. Atomic compare/exchange admission keeps
concurrent descendants from wrapping or temporarily exceeding the shared cap.

Command-local input redirections admit canonical VFS metadata/device read
ceilings before loading bytes, including before the empty open for `<>`.
Backend capacity beyond its reported size is charged before decoding. Cached
lossy text and fd copies use the existing owning builders; byte/text leases
travel with both the numbered-fd slot and surviving stdin. Reopening a numbered
fd replaces its old storage, without refunding aggregate input consumption.
An input not needed for stdin moves into the fd table instead of being copied.
Budget and cancellation errors abort the request; ordinary backend I/O errors
remain shell command failures. A custom VFS must report reliable read sizes;
the legacy `read_file` trait cannot prevent allocations inside a backend that
underreports or concurrently changes those sizes. Persistent/coprocess fd
storage remains a separate ownership boundary.

Shell diagnostic names are truncated to 1,024 UTF-8 bytes before copying,
without changing positional `$0`. Builtin diagnostic prefix rewriting uses
`BudgetedBytes` and fallible `StreamData` text construction under the same
request budget. Both storage leases survive through redirection and hooks;
input scanning and every emitted line charge work and check the shared
cancellation/deadline. Capture caps remain downstream of a command's own
redirections, so command-local redirected diagnostics retain full content.
A child shell captures uncaught stderr before an outer redirect on the
`bash -c` invocation sees it; that outer redirect receives the child's capped
capture. Put the redirect on the child command to bypass capture.
Tilde expansion uses the same owning string builder before each append; it
borrows `HOME`/`PWD`/`OLDPWD` instead of cloning the directory on each prefix.
Scan and copy work polls the shared deadline and cancellation flag. Assignment
preprocessing retains leases for expanded literal buffers and their word copies
through consumption; mixed-word segments retain leases through field splitting.
The synchronous operand pipeline records a refused reservation in the existing
sticky resource-error slot, checked before the completed word is returned.
Retained-variable admission remains a separate check after expansion.

### `set -e` contexts

`errexit_active()` is `set -e` plus `condition_sequence_depth == 0`. The
depth counts the contexts where bash ignores errexit: an `if`/`while`/`until`
condition, a non-final `&&`/`||` element, and a `!` pipeline. It is a counter
on the interpreter, not a flag on results, so it also covers function bodies
and subshells run from those contexts (`if f; then`, `( false; x ) || y`).
Forked pipeline stages copy it. A command substitution clears `-e` unless
`shopt -s inherit_errexit` is set; with that option it stops at the first
failure, as bash does.

### Design Principles

1. **Async-first**: All filesystem and execution is async (tokio)
2. **Virtual**: No real filesystem access by default
3. **Multi-tenant safe**: Isolated state per Bash instance
4. **Trait-based**: FileSystem and Builtin traits for extensibility

## Alternatives Considered

- Single crate: rejected, CLI bloats library; Python/JS packages need separate crates.
- Sync filesystem: rejected, network ops need async; tokio already a dep.

## See also

- [Parser](parser.md), script text to AST, ahead of the interpreter
- [Virtual Filesystem](vfs.md), filesystem abstraction the interpreter executes against
- [Builtin Commands](builtins.md), command layer the interpreter dispatches into
- [Parallel Execution](parallel-execution.md), threading model and shared-ownership rules
- [Threat Model](../security/threat-model.md), trust boundaries these module boundaries enforce
- [Known Limitations](../operations/limitations.md), what this architecture intentionally does not do
- [Public Capability Parity](../status/capability-parity.md), generated wrapper support and explicit exclusions
