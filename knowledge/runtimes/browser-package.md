---
type: Package Design
title: Browser Package
description: Slim single-threaded WebAssembly package design for browsers and JavaScript runtimes.
tags:
  - bashkit
  - wasm
  - packaging
  - npm
---

# WebAssembly Package (`@everruns/bashkit-wasm`)

> Naming: the crate is `bashkit-wasm` and the npm package is
> `@everruns/bashkit-wasm`, the `wasm` stem is deliberate. This is a
> `wasm-bindgen` module that runs in **any JavaScript host**, not just the
> browser (edge/serverless workers, Node, Deno, Bun), so the earlier `-web`
> name under-described its reach. It does **not** run in a non-JS/WASI wasm
> runtime (`wasmtime`, `wasmer`), which is why `-wasm` is scoped as "JS-host
> wasm", not "any wasm runtime". The spec filename stays `browser-package.md`
> for continuity; the browser is still the primary target.

## Bindgen CLI compatibility

The CLI schema version must exactly match `wasm-bindgen` in `Cargo.lock`.
`scripts/install-wasm-bindgen.sh` reads that version, reuses a matching installed
binary, forcibly replaces an older cached CLI, and checks the executable on
`PATH` after installation. CI and npm publication invoke this same installer;
there is no separate workflow version pin to drift. It requires Python 3.11+
(`tomllib`), available on the Ubuntu runners. Missing/ambiguous lock entries or
a shadowing mismatched executable fail before bundle generation. Regression
coverage: `scripts/tests/test_wasm_bindgen_version.py`.

## Status

Implemented (reduced feature set). Local build + headless smoke test green.
npm publish wired via `publish-wasm.yml`.

## Abstract

Bashkit ships a slim, **single-threaded** WebAssembly package built with
`wasm-bindgen` for `wasm32-unknown-unknown`. The browser is the primary target,
but because it's a plain wasm-bindgen module it also runs in other JavaScript
runtimes, edge/serverless workers (Cloudflare Workers, Vercel Edge, Deno
Deploy), Node, Deno, and Bun. Unlike the WASI-threads example
(`examples/browser`, napi + `wasm32-wasip1-threads`), it needs **no
`SharedArrayBuffer` and no cross-origin isolation** (`COOP`/`COEP`) headers, so
it drops into any web app, including embedded and third-party iframe contexts
where those headers cannot be set, and into the constrained edge runtimes that
can't use threads either. This is the distribution answer to issue \#2172.

## Why a separate package (not the napi `bashkit-js`)

The napi `@everruns/bashkit` package is Node/Bun/Deno-first. Its browser story is
`wasm32-wasip1-threads`, which:

- requires `SharedArrayBuffer` → requires `COOP: same-origin` +
  `COEP: require-corp` on the hosting document (viral, blocks many embeds), and
- was never actually published (the wasm matrix entry in `publish-js.yml` is
  disabled because the native binding pulls tokio `full` features).

`@everruns/bashkit-wasm` is a distinct, pure-wasm artifact with a distinct
consumer contract (browsers plus any other JS runtime). Keeping it separate
avoids dragging the five native `.node` binaries and the threads/headers
requirement into browser and edge bundles.

## Feature surface

Mirrors the `wasm` CI job: `jq` on top of the default
interpreter (that job also checks `bashkit-scripted-tool` for wasm). Present: full bash syntax, the text-tool builtins (`grep`, `sed`,
`awk`, `find`, `jq`, …), a binary-safe virtual filesystem, resource limits, JS
custom builtins (sync + async), streaming output, cancellation, static script
analysis, and content-addressed commit/checkout persistence.

Also present: the `Terminal` class (cargo feature `terminal` on
`bashkit-wasm`, wrapping `bashkit::terminal`). The crate feature is off by
default like the core one, but `scripts/build.sh` enables it for the npm
package (`BASHKIT_WASM_FEATURES`, default `terminal`; `""` drops it). Decision:
it adds ~157 KB raw / ~60 KB gzipped (about 2% of the bundle) and does nothing
until a page constructs `Terminal`, so one package serves both plain `Bash`
users and xterm.js terminals such as the bashkit.sh `/playground`. The JS entry
re-exports it as `glue.Terminal`, so a build without the feature exports
`undefined` instead of failing to import.

The [playground](https://bashkit.sh/playground/) (`site/src/playground/`) adds
`agent`, `llm`, `markkit` and `fetchkit` as custom builtins, small stand-ins
until this package ships the real add-ons. The visitor brings an OpenRouter key;
it stays in the page's `sessionStorage`, and no builtin hands it to a script.
The agent types into the visible session and finds the prompt by OSC 133 marks in
`PS1`. Heredocs do not continue on a `PS2` prompt in 0.26, so it runs scripts
from a file with `source`.

`Terminal.runUntilIdle()` polls the core `run_until_idle` future once per wake
and drops it, releasing the `RefCell` borrow between polls. The core call is
cancellation-safe (the session future lives inside the terminal), so this
matches awaiting it, and `send`/`takeOutput`/`resize` stay callable while a
command such as `sleep` is in flight.

Absent (need sockets, threads, or a host FS the browser sandbox lacks):
`ssh`, `sqlite`, `realfs` mounts, and native `interop`. `http_client`
(`curl`/`wget`) builds in transport-only mode, but the package wires no
transport: reach the network from a custom builtin that calls the app's own
`fetch` instead.

Absent for size rather than capability: `tzdata` and `iconv_charsets` (the
`iconv` code page tables; `iconv` then supports UTF-8, ASCII, Latin-1 and
UTF-16 only and refuses other charsets with exit 1). `tzdata` compiles the
whole IANA database in, so this package omits it. `date` then **fails loudly** on a
named `TZ=` zone — a diagnostic on stderr and exit 1 — instead of formatting in
UTC and handing back a wrong time that looks right. `TZ=UTC`, unset, and empty
are unaffected. Embedders who need named zones should build their own wasm
target with the `tzdata` feature on. See
[Dependency Policy](../operations/dependencies.md).

## Git

`@everruns/bashkit-wasm/git` is a third binary, the slim one with `bashkit-git`:
`BASHKIT_WASM_VARIANT=git BASHKIT_WASM_FEATURES=terminal,git`. `new Bash({ git })`
turns the command on, with `true` or `{ author, maxObjectBytes }`; the other bundles
refuse the option and name the import. It is 4.9 MB compressed against 3.0 MB. There
is no network client, so remotes are repositories of the virtual filesystem. The
tests run every recorded script of `contrib/git/tests/corpus` on it.

## Optional embedded runtimes

The default import stays slim. `@everruns/bashkit-wasm/runtimes` loads a separate
single-threaded binary with Python/Monty and TypeScript/ZapCode. Both runtimes
remain explicit constructor opt-ins. Cargo features `python` and `typescript`
can also be selected independently. Build the slim bundle first, then use
`BASHKIT_WASM_VARIANT=runtimes BASHKIT_WASM_FEATURES=terminal,python,typescript`
with `scripts/build.sh`; CI and publication include both in one npm archive.

Python and TypeScript can read files and list directories through the same
`HostFileSystem` as Bash. The host owns storage for the JavaScript values it
returns. The bridge reserves the runtime budget before copying bytes into
WebAssembly or growing a directory listing. Hosts should still bound their
own I/O and allocations before returning results. The guest sees the first 256
UTF-16 units of the host's error text, and `error.code` selects the Python
exception (`ENOENT` is `FileNotFoundError`, `EACCES` is `PermissionError`).

Bash accepts the native JS SDK's function-name/dispatcher options. Dispatchers
receive JSON-subset values (depth 64, finite/safe JS numbers, string-key objects),
Python kwargs, and an execution-local AbortSignal. Host code grants service
access explicitly and owns its authorization and I/O limits. Per-execution
capabilities revoke pending dispatch on completion, timeout or cancellation;
JS sessions abort host I/O and never serialize callbacks into persisted state.
A per-execution promise mailbox receives calls in the original caller's async
context before launching them concurrently. This avoids context leakage through
wasm-bindgen's shared task wakeup queue, without importing Node APIs. A real WASM
regression verifies independent AsyncLocalStorage contexts when hosted in Node.

One execution runs per browser instance. Concurrent/reentrant execution rejects
promptly; reset rejects active work without replacing its cancellation token.
Calls needing host functions use `execute`; synchronous host calls fail clearly.
Live filesystem handles access the VFS directly without the interpreter lock.
The interactive Terminal accepts pure runtimes but rejects external function
names: it does not expose Bash's execution-local callback session.

Python external waits use the portable core timer, not Tokio's native timer.
Monty-types already uses web-time; its getrandom 0.3 backend needs an explicit
wasm_js selection. ZapCode 1.5.1 has unsupported std clocks, so browser-only
source is vendored with clock reads redirected through Bashkit's platform shim.
Native builds retain the registry crate and its public value types. See
[ZapCode Runtime](zapcode-runtime.md) for the recorded-source drift check.

Verification includes real wasm under Node, CPU and pending-I/O deadlines,
cancellation/reuse, JSON failures, VFS/reset/checkout, independent worker
instances, npm archive contents and actual Chromium fetch/module workers served
without COOP/COEP. The existing slim package semantics and size gates still run.

### Runtime callbacks with live I/O

Buffered and live executions install the same runtime session through `ExecOptions`. Live byte sinks, bounded capture and commands retain the execution-local host dispatcher. AbortSignal cancellation revokes host work and clears its cancellation token for reuse; manual cancellation remains sticky. Combined runtime tests cover sink completion/deadlines, cancellation/reuse, reset-preserved commands and caller context. Legacy text observers reject mixed live options before execution.

## Host-backed filesystem (`new Bash({ fs })`)

Embedders can replace the in-memory VFS with their own store by passing `fs`.
The bridge (`crates/bashkit-wasm/src/hostfs.rs`) implements `FsBackend` over a JS
object and wraps it in `PosixFs`, so hosts supply raw storage and inherit POSIX
semantics (parent checks, type checks, symlink resolution) for free.

Decisions:

- **Live, not copied.** Every read/write during a run is a call into the host
  object. No seeding pass and no write-back diff, so there is no workspace-size
  ceiling beyond the host's own and no lost-update window between runs.
- **`FsBackend`, not `FileSystem`.** Fourteen raw operations instead of the full
  POSIX surface; seven are required (`read`, `write`, `mkdir`, `remove`, `stat`,
  `readDir`, `exists`) and validated at construction so a missing method fails
  loudly rather than mid-script. `append`, `copy`, `rename` are synthesized from
  the required set when omitted; `chmod` is accepted and ignored (so `chmod +x`
  works against hosts with no permission model); `symlink` / `readLink` report
  `Unsupported` because they cannot be faked.
- **Async only.** Host methods may return a `Promise`, so filesystem access
  suspends the interpreter. `executeSync` and the synchronous `bash.readFile(...)`
  helpers report the suspension instead of blocking, a host filesystem implies
  `execute()`.
- **`files` + `fs` is rejected.** Seeding writes through `now_or_never`, which a
  promise-returning host can never satisfy. Rejecting at construction beats
  silently dropping the seed.
- **Errors map by `code`.** A thrown/rejected `Error` with `code` (`ENOENT`,
  `EEXIST`, `EACCES`, `EPERM`, `EISDIR`, `ENOTDIR`, `ENOTEMPTY`, `EXDEV`,
  `ENOSYS`) becomes the matching `io::ErrorKind`, so builtins that branch on kind
  (`ls`, `test -f`) behave as they do over the built-in VFS. Uncoded errors carry
  the host's message through as a generic I/O error.
- **No implicit `/dev/null`.** With a host filesystem there is no in-memory VFS
  underneath; hosts that expect redirects to `/dev/null` provide the entry.
- **`Send` bridging.** Same `SendWrapper` treatment as `JsBuiltin`: `!Send`
  `js_sys` values live only inside a synchronous scope, and the await crosses a
  `SendWrapper<JsFuture>`.

Covered by `__test__/host-fs.test.mjs`, whose fake host resolves every method on
a later microtask so the suspend/resume path is the one under test.

## Execution model

Custom builtins return a stdout string or a `BuiltinResult` object with optional
`stdout`, `stderr`, and `exitCode` fields (empty streams and status 0 by default),
directly or via a Promise. Explicit nonzero status reaches `$?`, conditionals,
AND/OR lists and errexit without throwing or generating a diagnostic. Throwing
still produces stderr and status 1. Extra host properties on result objects
are ignored. Invalid result shapes fail with a plain
diagnostic rather than silently succeeding. Live `commands` continue to accept
numeric statuses and `{ exitCode }`.

Host `stat` and directory metadata accept optional integer `uid`/`gid` in the
unsigned 32-bit range. Omitted values default to sandbox ID 1000; malformed
values reject the metadata instead of truncating or implying ownership.
The async host-filesystem suite covers independent owner/group comparisons,
missing entries and omitted/invalid IDs.

`wasm32-unknown-unknown` is single-threaded; the whole future chain runs on the
browser's one event loop. Two entry points:

- **`executeSync(cmd)`** polls `Bash::exec` for as long as its own parts wake it.
  Correct for scripts that wait for nothing outside of them; pipelines, background
  jobs and `git` are fine. If a script does
  suspend (e.g. an async JS custom builtin) it throws, directing the caller to
  `execute()`. While a sync call is in flight an `AtomicBool` is set so async
  custom builtins fail fast with a clear message instead of returning `Pending`
  forever.
- **`execute(cmd)`** returns a `Promise<ExecResult>` via
  `wasm-bindgen-futures::future_to_promise`. This is the path that can `await`
  async JS custom builtins (e.g. a GraphQL binary issuing a `fetch`/Relay
  request).
- **`executeWithOutput(cmd, callback)`** uses core streaming execution and
  invokes the callback with incremental stdout/stderr chunks.

Wall-clock futures use the JavaScript host's `setTimeout` through
`gloo-timers`. This supports `sleep`, builtin `timeout`, configured execution
deadlines, and tool-level `timeoutMs` without a tokio reactor or wasm threads.

### `Send` bridging

`bashkit::Builtin` is `Send + Sync` (via `#[async_trait]`), but `js_sys::Function`
and `JsFuture` are `!Send`. On single-threaded wasm we wrap both in
`send_wrapper::SendWrapper`, which only ever dereferences on its origin thread,
sound because there is exactly one thread. The `now_or_never` sync path and the
`future_to_promise` async path both avoid tokio's timer/thread-pool, which the
core already gates off under `cfg(target_family = "wasm")` (see
`crates/bashkit/src/lib.rs`).

## Package layout

`crates/bashkit-wasm/`:

- `src/lib.rs`, wasm-bindgen bindings (`Bash`, `ExecResult`, `JsBuiltin`).
- `js/index.js`, `js/index.d.ts`, hand-authored ESM wrapper + TS types. The
  wrapper resolves the `.wasm` relative to itself (`import.meta.url`), so it
  loads from a CDN, a bundler, or a plain `<script type="module">`.
- `package.json`, the published `@everruns/bashkit-wasm` manifest (copied into
  `pkg/` at build time).
- `scripts/build.sh`, `cargo build --profile wasm-release` → `wasm-bindgen --target web` → optional
  `wasm-opt -Oz` with functions ordered by name, emitting `pkg/`.
- `src/hostfs.rs`, the `FsBackend` bridge behind the `fs` option.
- `__test__/host-fs.test.mjs`, host-filesystem suite (async fake host).
- `__test__/bashkit-wasm.test.mjs`, headless Node integration suite
  (`node --test`) that feeds the `.wasm` bytes to init (no fetch, no headers),
  proving the no-configuration contract and covering sync/async execution, the
  VFS, custom builtins, and `ctx.fs`.
- `example/`, self-contained browser demos served by any static file server.

## Build

```bash
rustup target add wasm32-unknown-unknown
bash scripts/install-wasm-bindgen.sh
sudo ./scripts/install-binaryen.sh                       # optional, -Oz pass
bash crates/bashkit-wasm/scripts/build.sh                          # -> pkg/
node --test "crates/bashkit-wasm/__test__/*.test.mjs"                # verify
```

`wasm-opt` is optional locally — `build.sh` skips the `-Oz` pass when it is not
on PATH — but both CI (`ci.yml` wasm-web) and the release (`publish-wasm.yml`
build-wasm) install it through `scripts/install-binaryen.sh`, which pins the
binaryen version and the archive's SHA-256.

Important decision: that script replaced `apt-get install -y binaryen`. `apt`
stalled indefinitely on two separate `main` runs and, with no step timeout,
each burned the 6-hour job ceiling and took the whole run down as `cancelled` —
`main` went red twice for a mirror problem unrelated to any diff. Both jobs now
carry `timeout-minutes: 30`, so a future stall fails fast and re-runnable.
Pinning the version also keeps the `-Oz` output reproducible rather than
tracking whatever binaryen the runner image's Ubuntu carries, which matters
because that artifact is what ships to npm. Bump the version and checksum
together in `scripts/install-binaryen.sh`.

### Transfer-size profile and release identity

The build script maps `release` to Cargo's `wasm-release` profile: `opt-level =
"s"`, fat LTO, inheriting the native release panic/safety policy. This changes
code generation only; no builtin, `jq`, `Terminal`, or runtime limit is removed.
The native `release` profile remains throughput-oriented. `-Oz` alone did not
solve transfer size; size-oriented LLVM code generation is the larger lever.
The more aggressive `opt-level = "z"` was rejected because representative
arithmetic slowed about 50%, despite a larger download saving.

The opt-in execution-plan build keeps the same optimization passes and has a
compiler budget profile selected from its build metadata: first 3.300 MB gzip and
2.350 MB Brotli, after combining mixed plans with compound-output metering and
shell stdin ownership (#3146 added 3.2 KB Brotli to the compiler bundle; the
default package stayed under its cap). The #3157-#3159 fixes (subshell EXIT
traps, per-operand error reporting in about 40 builtins, endless devices)
added about 13 KB gzip to every package, so both profiles' gzip and Brotli
caps rose by 15-20 KB. The measured compiler package is
3,144,949 bytes gzip and 2,235,418 bytes Brotli in total.
The #3162-#3168 fixes (single-copy UTF-8 stream buffers, running VFS totals,
shared process-substitution input, GNU tar option table) pushed the default
package to 3,143,160 bytes gzip and the compiler package to 8,011,242 bytes
raw / 3,172,332 gzip / 2,252,781 Brotli, so caps rose by 10-20 KB and the raw
cap to 8.05 MB.
The #3190-#3192 fixes (exact `bc` decimals, byte-based line tools) added
13.6 KB gzip and pushed the default package to 3,157,005 bytes gzip and
2,245,103 bytes Brotli, so its caps rose by 15 KB and 10 KB.
The compiler package then had 558 bytes of gzip room, too little for the next
fix: #3198 measured 8,045,710 raw / 3,188,482 gzip / 2,264,675 Brotli. This
opt-in profile now has its own raw cap (8.3 MB) and 3-4% room in all
three, so ordinary fixes do not need a cap change; the default caps stayed then.
The same thing then happened to the default package: #3225, #3222 and #3223
each fitted alone, and together measured 8,051,179 raw / 3,185,927 gzip /
2,265,271 Brotli, a few KB over all three caps. Normal packages now have
8.25 MB raw / 3.260 MB gzip / 2.320 MB Brotli caps, about 2.4% room, so
ordinary fixes no longer turn main red.
The array, stdin and pattern work for #3199-#3203 measured
8,007,892 raw / 3,169,790 gzip / 2,250,078 Brotli, 4.8 KB over the previous
3.165 MB gzip cap. The fixes for #3213, #3242, #3243, #3246, #3251, #3253 and
#3257 used up that room: the last five measured 8,259,505 raw / 3,279,250 gzip /
2,330,075 Brotli (compiler profile 8,322,556 / 3,306,336 / 2,348,490), 31 KB of
gzip more than before them. Caps are now 8.40 MB / 3.340 MB / 2.370 MB, and
8.45 MB / 3.370 MB / 2.390 MB for the compiler profile, about 1.7% room. Both profiles keep all runtime resource limits.

Shared code and function order then took the default package to 8,049,313 raw /
3,066,147 gzip / 2,272,798 Brotli, with the caps unchanged:

- **Function order.** `wasm-opt --reorder-functions-by-name` puts copies of one
  generic and code of one module next to each other, where gzip and Brotli find
  the repeats. It is worth about 150 KB gzip and changes no code. It needs symbol
  names, so `build.sh` builds with `strip=debuginfo` and lets `wasm-opt` drop them
  last. `--reorder-functions` (by use count) saves less, and without names it cost
  26 KB on one build and saved 79 KB on another.
- **Shared sort.** `slice::sort*` compiles a whole sort for each element type and
  comparator, 5% of the code. `shared_sort.rs` sorts positions with one copy. Use
  it for short lists of names. Arrays, globs, `sort`, `ls`, `find` and jq keep the
  standard sort: listing 900 array keys took 25% longer with the shared one.

Building jaq-std without its time zone and regex features (see
[jq](../foundations/jq.md#time-and-time-zone)) took it to 7,730,370 raw / 2,950,285
gzip / 2,188,654 Brotli.

Compare builds with the same function order: layout alone moves gzip by tens of KB.
A second Binaryen flatten/rereloop/convergence pass was rejected: it saved about
10 KB but jq timings regressed in fixed-CPU probes. Execution speed takes
precedence over that small transfer saving. Tests enforce explicit feature
selection and every limit in both profiles.

CI and publication run the same bounded GNU Bash regression sample and raw /
gzip / Brotli size budgets under `crates/bashkit-wasm/bench/`, in addition to
all package integration tests. The default package gzip ceiling is 3,370,000
bytes, including compound-output memory accounting; the optional compiler
profile uses the separately enforced allowances above.
VFS read admission callbacks compile into builds with embedded Python or
TypeScript. The browser bundle without those runtimes omits the callbacks.
Browser wall-clock results are recorded, not
gated, because host load, browser caches, and network emulation make them noisy.
See the [benchmark methodology](../../crates/bashkit-wasm/bench/README.md) and
[measured report](../../crates/bashkit-wasm/bench/results/wasm-startup-2026-10-15.md).

`build-info.json` is included in the npm archive and records source revision,
dirty state, compiler/bindgen/Binaryen versions, profile/features, and the final
WASM SHA-256. Source archives without Git identity record null fields. Release
checkouts must have verifiable Git identity; the package tests check it and the
archive's required runtime files. Version equality alone is not source parity:
0.18.2's npm `gitHead` is the September 22 release commit, while brush-web's
source comparison uses `491c3281`, 269 commits newer. Both distributions use the
same build path; the reported compatibility gap is unreleased interpreter work,
not evidence of a divergent published feature selection.

`--target web` output is a bundler-agnostic ES module; the consumer calls
`initBashkit()` once before constructing `Bash`.

## Versioning & publish

Version tracks the workspace `Cargo.toml` (currently synced by the release
prepare step, same as the other packages). `publish-wasm.yml` triggers on release
published, builds `pkg/`, runs the smoke test, and `npm publish`es
`@everruns/bashkit-wasm` via npm trusted publishing (GitHub OIDC, `id-token: write`), same
pattern as `publish-js.yml`. Browser example smoke testing writes a file under
`/home/user`, reloads the page, and verifies `browserLocal` restores it from
`localStorage`. The text-only example adapter commits only a complete traversal;
unreadable files, non-UTF-8 bytes, or directory errors return `false` and leave
the previous snapshot intact. A root confirmed absent through `exists()` saves
an empty snapshot, so deleting the root still clears persisted files.

## Limitations (see [Known Limitations](../operations/limitations.md))

- Cancellation and host deadlines are cooperative. Pending async work and
  wall-clock sleeps yield and can be timed out; synchronous CPU work cannot let
  the event loop deliver `cancel()` or a timer until it yields. Parser fuel,
  `maxCommands`, `maxLoopIterations`, and memory limits remain the hard bound
  for that work.
- Single-threaded: no OS threads (`std::thread::spawn` is unsupported) and no
  `tokio::spawn` reactor. Paths that hop to a thread or a background task on
  native run **inline** on wasm instead, background jobs (`cmd &`) execute
  synchronously (they already did for output ordering), and `awk` file
  redirects (`print > f`, `getline < f`) drive the VFS future to completion with
  `now_or_never` rather than a writer thread. Correct because the browser build
  only ever runs over the in-memory VFS, which never suspends.
- `executeSync` cannot await JS callbacks; use `execute()` for async builtins or
  any host filesystem.
- Custom-builtin `ctx` exposes `{ name, argv, stdin, env, cwd, fs }`, where `fs`
  is a live handle to the same VFS the script sees (mirrors the napi bindings).

## Non-JS wasm: WASI targets (`wasm32-wasip1`, `wasm32-wasip2`)

The `bashkit-wasm` crate is JS-host-only (wasm-bindgen glue). The **library**
itself, however, compiles for the WASI targets with the same reduced feature
surface (`jq`, plus the `bashkit-scripted-tool` crate), which is what a WASI runtime (`wasmtime`,
`wasmer`) needs. CI's `wasm` job checks `wasm32-wasip2` alongside
`wasm32-unknown-unknown`.

For a wasm host with **no** WASI and no JS (including the Hyperlight micro-VM
guest), see [Non-JS WebAssembly Embedding](non-js-wasm.md): that route is
`wasm32-unknown-unknown` plus the component model, not WASI.

Decisions and constraints:

- **Check-only, no general entry point.** There is no WASI crate exporting a
  `exec(script) -> {stdout, stderr, code}` interface (WIT component or `_start`
  binary) yet. The CI job exists to keep the library from regressing off the
  target, not to ship an artifact. The Java binding builds its own
  `wasm32-wasip1` reactor, whose exports serve that binding only; see
  [Java Package](java-package.md).
- **`OsStr` bytes.** `builtins/generated/format_support.rs` uses
  `OsStrExt::as_bytes` on unix and stable `as_encoded_bytes()` on
  `target_os = "wasi"`. `std::os::wasi::ffi::OsStrExt` must not be used: it does
  not exist on `wasm32-wasip1` and is unstable on `wasm32-wasip2`.
- **No getrandom cfg.** Unlike `wasm32-unknown-unknown`, WASI targets have a
  native `getrandom` backend, so `--cfg getrandom_backend="wasm_js"` must not be
  set there.
- **Feature surface matches the browser package**, and for the same reasons:
  no sockets (`ssh`) and no host FS (`realfs`). `http_client` builds in
  transport-only mode and needs an embedder `HttpTransport`; see
  [HTTP Transport](../security/http-transport.md).
  `sqlite` additionally fails to build on WASI (tokio feature selection), so it
  stays out until that is resolved.
- **Single-threaded**, same inline-execution consequences as the browser build.
- **No tokio runtime required.** A WASI embedder may drive `exec` with an
  executor of its own, outside any tokio runtime, where tokio's timers panic
  ("there is no reactor running"). So `time_compat` picks the timer when it
  sleeps or starts a timeout:
  - the instance's, if its builder was given one (`BashBuilder::timer`). An
    executor with a timer of its own (a component whose host has an event
    loop) gives it: a blocking sleep would stall the executor's other tasks,
    and a timeout fires on time even on a future that never wakes. The timer
    is per instance, not per process, since one process may run many
    tenants.
  - tokio's, when a tokio runtime is running (`Handle::try_current`, as
    `host_call` decides whether to spawn). Embedders that run bashkit in
    tokio keep the timers they had. Native targets choose the same way, so
    a native embedder without a runtime falls back instead of panicking.
    tokio exposes no check for a runtime built without `enable_time`; such
    a runtime still panics, and the docs require time to be enabled.
  - none otherwise. bashkit then uses the non-JS timers
    ([Non-JS WebAssembly Embedding](non-js-wasm.md)), except that `sleep`
    blocks with `std::thread::sleep` instead of spinning. Such a sleep stops
    at the nearest timeout, so a script cannot outlast one by sleeping. The
    timeout is checked only when bashkit is polled, so a custom builtin or
    filesystem that returns `Pending` must wake its task: one that is never
    woken never times out. `Execution` checks its cancel token at each poll,
    as a 10 ms sleep between checks would block the script beside it. While
    it polls the script, its cancel tokens are active (thread-local, like the
    deadline), and a blocking sleep checks them every 10 ms, so a cancel set
    from another thread is not held back until the sleep ends. The deadline
    and tokens are set only inside one synchronous poll, so an executor that
    moves the task between threads still sees them. With no timer, a result
    that comes back past the deadline is a timeout (with a timer the future
    wins the tie): one poll can run arbitrarily long here.
