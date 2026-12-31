---
type: Package Design
title: Node Package
description: Native JavaScript bindings and embedded-runtime callback execution across Node, Bun and Deno.
tags:
  - bashkit
  - javascript
  - callbacks
---

# Node package host functions

`@everruns/bashkit` enables Python and TypeScript independently. Both `Bash`
and `BashTool` accept runtime names and dispatchers; all JS agent adapters
forward these options. LangChain awaits execution and forwards RunnableConfig's
AbortSignal. Python dispatch includes kwargs; TypeScript uses positional values.

Foreign runtime values use the shared core `runtime_value` JSON codec: depth 64,
finite numbers, signed 64-bit integers, string-key dictionaries, arrays and scalars.
The JavaScript boundary additionally rejects integers outside the safe range.
Unsupported values fail instead of stringifying. Undefined maps to null.
Native Rust callbacks retain the language-specific value APIs.

Each async execution binds an AsyncResource before entering the bounded JS queue.
This preserves caller AsyncLocalStorage across NAPI and queued requests. Its
revocable execution extension owns a weak NAPI threadsafe dispatcher. Completion,
timeout or cancellation drops native waits and aborts the JS session's signal.
Host I/O must observe that signal; arbitrary application side effects cannot be
rolled back. Request context and callbacks are never snapshot data.
Live byte sinks and explicit capture install the same execution-local host-function
lease as buffered calls. Both paths use the async/sync admission guard; queued
Python/TypeScript callbacks preserve caller context and revoke their signals when
the execution and sinks finish.
Live sink callbacks bind an AsyncResource before crossing NAPI, preserving the
same caller context before and after awaiting downstream work.

An AsyncLocalStorage owner marker rejects same-instance callback reentry,
including live filesystem handles, while independent async requests queue. Native
async-execution and sync-entry counters close the race where synchronous access
blocks the loop just as a handler or streaming output callback starts. Blocking
access fails during asynchronous execution; asynchronous entry waits for any
earlier synchronous entry to finish. Sync host calls fail explicitly;
ordinary synchronous commands remain available. Separate worker-thread environments
own separate dispatchers; weak references do not keep Node alive at shutdown.
If worker termination drops the last private-runtime owner inside an async task,
the owner uses Tokio's nonblocking shutdown instead of Runtime::drop (which
panics in that context). Ordinary thread teardown keeps graceful runtime drop.
A subprocess regression captures native stderr while terminating workers during
pending and CPU-bound Python/TypeScript host callbacks; completed ScriptedTool
worker teardown is covered too. ScriptedTool retains its synchronous callback
ABI; force-interrupting V8 inside such a native callback frame is outside this
async host-function shutdown contract.

`runtime-functions.spec.ts` exercises real HTTP request contexts, aborts, timeout,
queued calls, worker threads, adapters, reentry, bad values and snapshot/reset.
`runtime-compat/runtime-functions.test.mjs` runs in Node, Bun and Deno. Dedicated
macOS and Windows CI runs the callback suite as well as Linux's runtime matrix,
including the shipped x86_64-apple-darwin binding translated under Rosetta 2 on
the arm64 macOS runner. That is the slowest lane shipped; until v0.20.1 only
`publish-js.yml` ran it, so a timing regression there first surfaced at release
and blocked `release-js`, and with it both npm packages.

Cross-linking that target on the arm64 runner intermittently dies with
`clang: error: unable to execute command: Segmentation fault: 11` while linking
a build script -- a host-side binary, so no repo flag is involved. Observed on
`libc` and on `getrandom`, roughly two runs in five. The build step retries up
to three times; cargo keeps what already compiled, so a retry resumes. A real
compile error fails every attempt and still fails the job.

Cases that cancel a hanging host callback must budget an execution timeout
covering interpreter start-up and scheduling latency before the callback is
dispatched, not just the hang itself. Too small a budget expires first, the run
is cancelled before the callback is invoked, and no abort listener is ever
registered, so the case reports a missing abort instead of a slow start. On the
Rosetta lane a first embedded-runtime call alone cost 3.7s, well past the 2s
budget that failed there; `HOST_TIMEOUT_MS` is kept far clear of it.

## Published files

The package holds native addons only. Up to 0.25.0 its `browser` entry named a
WASI build whose publish job was switched off, so bundlers resolved the package
to a file it did not contain. Browser and edge users take the
[Browser Package](browser-package.md). `package-entries.spec.ts` checks that
every entry point is built and listed in `files`.

## One package per platform

Up to 0.25.0 the package held the bindings of all five platforms: a 99 MB
download and 240 MB on disk, of which a user needs one binding of 42 to 57 MB.
Since then each binding is in a package of its own
(`@everruns/bashkit-linux-x64-gnu` and so on) with `os`, `cpu` and `libc`, and
`@everruns/bashkit` lists them as optional dependencies at the same version.
Package managers install the one that matches. Yarn 1 downloads all of them and
installs one.

`scripts/platform-packages.mjs` stages the packages under `npm/`. The optional
dependencies are only in the staged manifest: in `package.json` they would name
versions that npm does not have until the release, and the frozen lockfile could
not resolve them. napi names the packages and generates the loader (`index.cjs`),
which tries a binding next to it first, so a local build needs no package.

An install without optional dependencies, or `node_modules` from another system,
has no binding. `internal.ts` then names the missing package and the ways out.
`scripts/test-install.mjs` installs the staged packages with npm, pnpm, Bun
and Deno from a local registry, checks that only the matching binding is downloaded, and
checks that message. Publishing order and new names:
[Release Process](../operations/release-process.md#publish-jsyml).

## Host runtime security

Build/release jobs use Node 24.22.1 and general CI uses 22.23.4, the patched
October 2026 releases. The runtime matrix explicitly tests both versions.
Node 20 remains an EOL compatibility-only lane; its green result does not imply
security support. The npm `engines >=18` field is the native ABI compatibility
floor, not a security-supported runtime list. Consumers supply Node themselves
and must use a currently patched supported runtime. No Node executable is bundled.

## Custom builtin cancellation

Custom builtins (`customBuiltins`, `addBuiltin`) receive the same
execution-scoped cancellation as host functions: `BuiltinContext.signal`
aborts on `bash.cancel()`, on caller-`signal` abort, and on the instance
execution timeout. Helpers: `throwIfCancelled()`, `onCancel()`, and a
signal-combining `ctx.fetch()`. `ctx.http.fetch()` is the shell's own client, and
`commands` takes commands from other native packages: see
[Add-on Packages](../integrations/add-on-packages.md).

`timeoutMs` also sets the embedded Python, TypeScript and SQLite run limit, as
in the [Python Package](python-package.md#embedded-tool-runtimes); the C API's
`limits.timeout_ms` and the CLI's `--timeout` do the same.

The timeout is enforced twice over the same duration — the native deadline
and a JS `setTimeout` mirror that aborts the signal — so either side can
observe it first, and both orders must end the same way. Whichever wins,
the result is exit 124 and `ctx.signal` is aborted:

- Mirror first: a builtin that still returned gracefully would report exit
  0, so the result is coerced to 124 (`applyTimeoutMirror`).
- Native first: `withBuiltinCancellation`'s cleanup would otherwise clear
  the mirror timer unfired, stranding a builtin that outlived the deadline
  with a signal that never aborts and a `ctx.fetch()` still hanging on. The
  cleanup therefore fires the mirror itself when the deadline has already
  elapsed. It keys off elapsed time rather than the exit code, so a script
  that merely exits 124 on its own does not abort the signal.

A request of `ctx.http` or `ctx.fetch` that the mirror aborts must not beat the
native deadline, or its error would become the result (exit 1). The mirror fires
50 ms late for that reason (`TIMEOUT_MIRROR_SLACK_MS`).

Both directions are covered in `__test__/custom-builtin-cancel.spec.ts`;
the native-first test blocks the event loop past the deadline from inside
the builtin to force that order.

On the Rust side the TSFN dispatch and promise await run under
`ExecutionBudget`, so cancel/timeout aborts the wait instead of hanging.
Result codes are standardized at the binding boundary: native
`Cancelled` (programmatic Ctrl+C) reports exit 130, matching the
interactive SIGINT contract; `Timeout`, wherever enforced (adapter-level
budget or outer exec enforcement), reports exit 124. A callback that
fails *because* of interruption reports the interruption, not exit 1;
genuine callback failures stay exit 1. When a custom
builtin consumed the cancellation, the wrapper clears the native cancelled
flag so the next command runs normally; executions without custom builtins
stay sticky until `clearCancel()` (tested contract in `basic.spec.ts`).
Shell and VFS state is never discarded by cancellation. Sync
`executeSync` does not wire a live signal yet (falls back to a
never-aborted signal); use async `execute` for cancellable builtins.

## See also

- [Python Package](python-package.md)
- [Browser Package](browser-package.md)
- [Capability Parity](../status/capability-parity.md)
- [Threat Model](../security/threat-model.md)
