---
type: Subsystem Design
title: Streaming Handler Roadmap
description: How live command I/O works, what still collects whole output first, and the tests each next step needs.
tags:
  - bashkit
  - streaming
  - handlers
  - roadmap
---

# Streaming Handler Roadmap

## Status

Commands can read input and write output while a script runs, on the surfaces in the
[matrix](#runtime-verification-matrix). Some paths still collect everything first;
[what is left](#what-is-left) lists them. Native process spawning, a browser
process host, and jobs surviving `exec()` are not part of this and need designs of
their own.

Design direction: one coherent streaming-first API. Breaking API changes are
allowed, with the migration in the public guide. Buffered capture remains a useful
operation in the final API, not a legacy exception. Request isolation, resource
limits and shell semantics remain requirements.

## Implemented command boundary

Buffered `Bash::exec` returns no partial capture on a typed runtime error.
Consumers needing that output use host-owned async sinks or the legacy output
observer, retain the original error, and avoid duplicating successful buffered
results. The public [streaming guide](../../crates/bashkit/docs/streaming.md)
demonstrates finite sandbox delivery limits; `operation_failure_tests` and
`streaming_command_tests` cover failure recovery without weakening limits.

`Command::execute(CommandContext) -> Result<CommandStatus>` exposes shared-cursor
byte input and awaited byte output after descriptor routing. `Bash::execute`
selects async sinks, bounded capture, or discard. The existing `Builtin` value
contract remains for buffered utilities and synchronous hosts; it does not claim
live I/O. Root analysis `CommandContext` is renamed `CommandPlacement`.

The adapter preserves duplicate-fd write ordering, opens redirects before host
invocation, and streams file writes. Pipes strictly bound live writes at 4 KiB;
reader close wakes writers. The request budget and completion guard remain
active through final sink flush; retained handles are revoked on every exit.
Sink errors drop pending engine futures. Sandbox byte caps still bound delivery
independently of a smaller explicit capture cap (TM-INT-009). Deadlines/cancellation cover sinks on
native and JS/WASM executors. Live output cannot safely apply whole-output
transforming after hooks, so those combinations reject before running.

Pipeline futures have a separate heap boundary: their cancellation-guard state
must not enlarge every recursive simple-command poll frame. Both buffered and
live execution must preserve depth-32 substitution tests, including coverage
builds (TM-DOS-089); stack limits and substitution limits are not raised.

List/loop/pipeline accumulation drops bytes already delivered by explicit live
execution. Final streaming filters and registered live commands receive stdin
pipes independently of output destination. A hidden command-substitution scope
must not inherit the surrounding producer's stdout pipe. Accepted output drains
before ordinary engine failure; a failed sink drops the engine immediately. Pipeline scope guards restore child
state on dropped futures. Async output emission stays boxed to respect the
existing native debug-build stack budget. Live execution yields every 64
commands for fairness; buffered synchronous APIs retain their single-poll model.

A background job hands over its output after each of its commands. Jobs finishing after the
last top-level command drain into live stdout/stderr before execution writers
close, including scripts with no explicit `wait`. Job cleanup runs even if that
delivery fails; explicit live execution does not copy delivered job bytes into
its discarded final engine result.

Streaming utilities and host commands share `CommandIo` output destinations.
Their redirects open once; incremental writes, buffered option results and
diagnostics use those same destinations. Saved original stdout/stderr copies
(`exec 3>&1 >log; echo hi >&3`) reach the awaited output pumps, including caps
and sink failure. Top-level list elements flush saved-descriptor output before
the next element can emit, preserving per-destination order.

Rust handlers can collect remaining stdin with `CommandInput::read_to_end`.
It reuses `read_chunk` for shared cursor, cancellation and input accounting.
`CommandInputBytes` keeps the buffer capacity charged until drop without
building a text view. Across command interop, the shell charges reads and
the add-on budgets the collected buffer. `streaming_audit_tests` and
`command_interop` cover binary reads, budget rejection and session reuse.

Internal streaming readers charge each pipe read to aggregate input/work.
`InputChunks` uses capacity-owning byte buffers for records and returned pieces;
`cat` and `tr` whole-input paths keep capture leases while consuming data. A
long delimiter-free record can fail admission even with sink-only execution.
`streaming_audit_tests` pins input/live-byte rejection, session recovery, byte
substitution, saved-fd delivery and gated redirected filters. This does not
establish memory bounds for every buffered utility or tool/terminal queue.

Native Python and NAPI JS expose live commands and async byte sinks on Bash and
BashTool; JS/WASM uses the same core on its cooperative executor. C ABI exposes
output-only synchronous callbacks.

NAPI command I/O uses type-checked opaque `External` handles, matching the
filesystem boundary. Read/write entry points clone Rust capabilities on the JS
thread before spawning futures; pending I/O does not borrow generated JS class
instances. Forged and mismatched handles reject before execution. This removes
the generated class pointer-conversion paths flagged by CodeQL.

CLI oneshot/interactive output uses the new builder. The
[public support matrix](../../docs/streaming.md) distinguishes verified native
and JS/WASM APIs from the remaining tool/Terminal, Pyodide, WASI and Hyperlight
limitations and host-specific edge verification. Tests live in core `streaming_command_tests`, Python
`test_streaming_commands.py`, NAPI `streaming-commands.spec.ts`, WASM
`streaming.test.mjs`, and C ABI/compiled consumer suites.

## What is left

| Path | Today | Target |
| --- | --- | --- |
| Process substitution | `<(...)` runs to completion before its reader starts. `>(...)` stores its input and runs later. Only `exec > >(cmd)` runs `cmd` as a job on a pipe. | Scheduled tasks with shared descriptor endpoints in both directions, keeping subshell isolation, fd ownership, EOF, cancellation and byte fidelity. `$(...)` stays a separate, budgeted capture. |
| Commands that read all input | Utilities and options that call `Context::stdin_to_end`. Rust commands have the budgeted `CommandInput::read_to_end`; other command surfaces don't. | Read on demand where the command allows it. Commands that need the whole input ask for bounded capture or spill. |
| Tool, job and terminal queues | LLM tool streams and the in-process terminal use their own output queues. | The same awaited sinks, or a documented bound. |
| Memory | No test shows that retained memory stays flat end to end. | Audit list, loop and job accumulators and the queues of bindings in sink-only mode. Show a plateau with growing output, and report capture and peak memory separately. |

Tests for live process substitution cover descriptor duplication and last close,
nested substitutions, early consumer exit, arbitrary bytes and cancellation cleanup.

Every implementation step needs tests appropriate to its boundary:

- A gated long-lived ticker through a final filter delivers a matching line
  before producer completion. Assert the producing task is still active at
  observation; checking concatenated chunks after completion proves no latency
  property.
- More than 1 MiB, including NUL and invalid UTF-8, crosses builtin/handler,
  handler/builtin, handler/handler and builtin/builtin pipelines unchanged.
  Separate full-capture assertions from sink-only delivery assertions.
- Slow readers and output sinks bound memory and suspend producers; an
  always-ready background task cannot starve foreground progress. Account for
  oversized writes/records and utilities that intrinsically accumulate data.
- Early reader exit wakes blocked writers, releases endpoints/job slots/budget
  leases, and gives correct statuses, including a handler that handles EPIPE.
- Cancellation and deadline expiry during read, write, capture and host awaits
  leave no live work or late output; a subsequent request remains usable.
- Redirects, `2>&1`, substitutions, pipeline state isolation and `lastpipe`
  preserve GNU bash semantics. Compare stdout bytes, stderr where applicable,
  status and `PIPESTATUS` under identical oracle inputs.

Extend the existing [pipeline integration tests](../../crates/bashkit/tests/integration/pipeline_tests.rs)
and [byte-stream tests](../../crates/bashkit/tests/integration/byte_stream_tests.rs);
neither alone establishes all of these gates. New command tests add gated
native and single-threaded WASM proofs, including a real browser main thread and
worker. Process-host tests remain separate and must assert actual children,
interrupt delivery and bounded worker/terminal queues.

## Handler contract

Here, handler means a registered/resolved custom command, not `OutputCallback`,
a trap, or an embedded-language callback. New steps keep to these rules.

1. **Invocation.** Expanded command name/argv, effective exported environment
   including command-prefix assignments, cwd, and the request-scoped VFS view.
   Preserve current resolution precedence. Stream capability belongs to the
   resolved implementation, not a command-name allowlist. Do not expose mutable
   interpreter internals to external handlers; shell-state changes keep their
   existing controlled channels.
2. **I/O.** Async byte reader and separate stdout/stderr writers, backed by
   the same routing abstraction as builtins, redirects and pipes. Specify
   partial reads/writes, explicit EOF and close, and shared endpoint ownership:
   EOF follows the last writer close; broken pipe follows the last reader
   close. A full sink suspends the producer without blocking the executor.
   Redirection and descriptor duplication happen before handler execution;
   nonstandard descriptors must be bound explicitly if supported, otherwise
   rejected explicitly. Preserve byte order per stream; `2>&1` shares one
   ordered destination. No implicit UTF-8 decoding.
3. **Completion.** Streaming handlers return exit status and permitted side
   effects, without returning the emitted bytes a second time. Ordinary command
   failures remain statuses; request cancellation, deadline and budget failures
   remain execution errors. Broken-pipe policy must distinguish a producer
   terminated with 141 from a handler that handles the write error and returns
   its own status. Preserve `PIPESTATUS`, `pipefail`, `!` and `lastpipe` behavior.
4. **Lifecycle.** Reads, writes and host awaits share the originating request's
   cancellation/deadline and revocable capability lease. Closing a request
   wakes blocked operations, drops work and closes endpoints; late writes and
   retained capabilities cannot reach a later request. CPU-only handler work
   must cooperatively yield/check budgets. External host resources need an
   explicit cleanup acknowledgment before request teardown completes.
5. **Memory.** Admit buffer growth before allocation. Define limits for pipe
   storage, pending writes, handler workspaces, capture, and host/worker output
   queues. Bounded pipes alone are insufficient. A slow sink backpressures;
   whole-input operations spill through a quota-controlled facility or fail
   explicitly. Record output truncation separately from successful delivery;
   never silently drop a pipe write to satisfy a capture cap.
6. **Execution and capture.** Use one command I/O contract and a separate
   completion value. Make bounded capture and caller-supplied output sinks
   explicit execution policies; avoid separate legacy and streaming handler
   families. Sink-only execution must not retain a hidden full-output copy.
   Whole-input utilities use an explicit budgeted collection helper. Capturing
   execution can tee delivered bytes into bounded `StreamData` and return
   truncation/status metadata. A synchronous
   observer is not a backpressure adapter. Tool JSON text encoding and
   byte-oriented engine I/O remain distinct boundaries.

The [Request Execution Lifecycle](../security/request-lifecycle.md) and
[Tool Contract](../integrations/tool-contract.md) remain authoritative for
implemented behavior. An optional real-process adapter would additionally need
spawn/wait/kill/readiness, descriptor bindings, and verified teardown; none is
implicitly granted by adding streaming handler I/O.

## Runtime verification matrix

This table records engineering evidence and outstanding runtime checks. The
[public guide](../../docs/streaming.md#runtime-support) describes available APIs
and user-visible limitations without local-run or release-process language.

| Surface | Implemented contract | Evidence / remaining gate |
| --- | --- | --- |
| Rust async library | Live handlers, byte sinks, explicit bounded capture | `streaming_command_tests`: gated final filter, binary >1 MB, routing, broken pipe, deadline, cancellation, revoked handles and recovery. |
| Native Python | Async byte commands and sinks on `Bash`/`BashTool` | `test_streaming_commands.py`; existing output-observer regression tests. Native Linux tested; other wheel platforms use CI. |
| Native Node | Same live command contract on `Bash`/`BashTool` | `streaming-commands.spec.ts`; output observer regressions. Linux addon tested. |
| Bun / Deno native addon | Same NAPI command/sink contract | `runtime-compat/streaming-commands.test.mjs` passes on Bun 1.4.3 and Deno 2.9.6; CI runs the runtime-specific suites. |
| JS/WASM | Async commands/sinks, no threads or COOP/COEP | `streaming.test.mjs`; browser main-thread/worker smoke. Sync remains restricted. |
| NAPI package threaded WASI/browser fallback | Existing generated addon API | New public command/sink wrapper helpers are not exposed through its browser entry. Use `@everruns/bashkit-wasm`; parity needs a separate runtime gate. |
| Other JS / edge hosts | WASM package where required JS facilities exist | Host-specific runtime verification required. |
| CLI / interactive shell | New async byte output driver, without retaining a final output copy | CLI regression suites; stdin is still read within its existing host-input cap. Interactive interrupt and slow-terminal checks remain runtime gates. |
| In-process Terminal | Existing polling and terminal output contract | Terminal regression tests; new `commands` registration and async sink options are not a Terminal API. |
| Rust tools / scripted tools | Existing informational output stream and final tool result | Tool streams still use their existing queue/encoding contract; do not claim end-to-end bounded backpressure. Python/JS `BashTool.execute` byte sinks are supported separately. |
| Native C ABI | `bashkit_execute_streaming`, synchronous byte callbacks, optional capture | ABI tests cover bytes, capture, callback failure and reentry. C consumer/header checks. No custom-command registration. |
| Pyodide / JupyterLite | Existing reduced synchronous API | New async commands/sinks unavailable; actual wheel remains a separate runtime gate. |
| WASI library targets | Shared core source remains portable | Compilation prerequisite only; no published WASI streaming entry point or tested embedding. |
| Non-JS component / Hyperlight | Existing experimental contract | No new component streaming boundary; host and micro-VM tests required before support claims. |

## See also

- [Parallel Execution](parallel-execution.md), current scheduling and pipe semantics
- [Builtin Commands](builtins.md), command registration and side effects
- [Known Limitations](../operations/limitations.md), L-PIPE-001, L-PROC-002/003/005 and L-STREAM-001
- [Browser Package](../runtimes/browser-package.md), single-threaded WASM constraints
- [Testing Strategy](../operations/testing.md), differential and integration checks
- [Streaming design and migration](../../docs/streaming.md), public API direction and surface/test matrix
