---
type: Subsystem Design
title: Git WebAssembly Runtime
description: Upstream git compiled to WASI as the git builtin, with its child processes as wasm instances and HTTPS remotes through the host HttpClient.
tags:
  - bashkit
  - git
  - runtime
  - sandbox
  - wasm
---

# Git WebAssembly Runtime

## Status
Implemented (`git-wasi` feature, off by default; `git-wasi-native` opt-in)

## Decision

With `git-wasi`, a `git` configured through `BashBuilder::git(GitConfig)` is
upstream git 2.55, compiled to `wasm32-wasip1` and run on Wasmtime over the
bashkit VFS. Without the feature, the simulated git of
[Git Support](../integrations/git-support.md) stays.

Why real git: agents expect git's behavior and output, and no library
provides git's commands. A reimplementation on gitoxide reached ~17.8k lines
of our own code and still covered a fraction of git; running git itself
costs ~1.7k lines (host, process table, HTTPS helper, C shim) and its output
is byte-identical to the host's git. The cost is a GPL-2.0-only module in
the companion crate `bashkit-git-wasm` (see its README).

### Shape

| Piece | Where |
|-------|-------|
| Guest build: git, zlib, our patch and C shim, wasi-sdk 25 | `crates/bashkit-git-wasm/guest/` |
| Committed module + `MANIFEST`, precompiled by `build.rs` | `crates/bashkit-git-wasm/artifacts/` |
| WASI host shared with CPython (pipes, `/dev/null`, fork snapshot) | `crates/bashkit/src/builtins/wasi_host.rs` |
| `git` command, process table, `bashkit_proc` imports | `crates/bashkit/src/builtins/git_wasi/mod.rs` |
| HTTPS remote helper | `crates/bashkit/src/builtins/git_wasi/remote.rs` |

### Guest

- git's Makefile build with `uname_S=WASI`, `NO_PTHREADS`, `NO_MMAP`,
  `NO_CURL`, `NO_PERL`/`NO_PYTHON`/`NO_TCLTK` and the other flags in
  `build.sh` (they follow rivet-dev/agentos's WASI build of git), linked with
  an 8 MiB stack (`recv_sideband` overflows the default 64 KiB silently) and
  exporting `__stack_pointer` and the function table.
- `patches/0001-wasi-spawn-and-async.patch` (33 lines of `run-command.c`) is
  the only change to git:
  - `start_command()` takes git's existing Windows spawn path: the child
    gets a path, argv, environment changes, a directory and three fds. That
    is the host's process model, so nothing else in git changes.
  - `start_async()` (no threads) asks the host to copy the process and call
    one function in the copy, which is what `fork()` does there. Every
    `start_async()` caller works: sideband demultiplexers in fetch and push,
    receive-pack's muxers, filters.
- `compat/` supplies what wasi-libc lacks: stub headers, signals as no-ops,
  a passwd entry from `USER`/`HOME`/`__BASHKIT_GECOS`, sockets and
  `getaddrinfo` failing, `chmod` as a no-op, and the process calls below.

### Host interface (`bashkit_proc`)

The contract another host must implement to run this module (an Endive
host in Java passed the same differential tests). All calls return a WASI
errno; strings are NUL-terminated entries back to back.

| Import | Meaning |
|--------|---------|
| `pipe(rd*, wr*)` | A bounded pipe; end of file once every writer is closed, `EPIPE` once every reader is |
| `dup(fd, new*)`, `dup2(from, to)` | Duplicate a pipe, stdio or file description |
| `spawn(path, argv, envp, fd0, fd1, fd2, cwd, pid*)` | Start a process from the full environment, three fds and a directory; `__BASHKIT_CWD` carries the directory, read by a guest constructor |
| `fork_call(fn, arg, pid*)` | New instance, parent's linear memory and `__stack_pointer` copied in, fds copied (files read-only), then `table[fn](arg)`; ends with `proc_exit` |
| `waitpid(pid, options, status*, ret_pid*)` | Linux wait status; `WNOHANG` supported |

Name resolution: `git` and the transport services git starts in dashed form
(`git-upload-pack`, `git-receive-pack`, `git-upload-archive`) start the git
module. Any other `git-<cmd>` is `ENOENT`: git looks for an external command
before expanding an alias, and resolving it to git again would recurse until
the process cap. `sh -c` with a plain git command (git's local transport) is
split with single-quote rules;
`git remote-http(s)` starts the HTTPS helper; anything else is `ENOENT`.

### Builtin decisions

- **Forced settings** (`GIT_CONFIG_COUNT`, so repository config cannot undo
  them): `core.hooksPath=/dev/null`, `core.pager=cat`,
  `maintenance.auto=false`, `gc.auto=0`, `core.fsmonitor=false`; plus
  `GIT_CONFIG_NOSYSTEM=1`, no templates, `GIT_EDITOR=:`.
- **Identity**: `GitConfig`'s author through git's lowest-priority sources
  (passwd entry, `EMAIL`), so repository config and `GIT_*` variables win.
- **Limits per command**: 64 processes, 120 s or the shell's remaining
  deadline, 256 MB memory per process, 16 MB output. Every process is
  charged to the request budget (1024 work units plus one per 1024 guest
  instructions) and checks the deadline and budget at every fuel yield.
  When the command ends or is cancelled, all its processes are aborted.
- **Exit mapping**: `proc_exit` code; trap `git: fatal error: ...` (Display
  only) and 128; timeout 124; a child that traps reports a SIGABRT status.

### HTTPS remote helper

git starts `git remote-https <remote> <url>`; the host answers on the same
pipes. It offers only `connect`, so git runs its own fetch and push code and
the helper turns each request into a smart-HTTP POST through `HttpClient`
(network allowlist, credential injection, hooks, transport, response cap),
after `GitConfig`'s remote allowlist (HTTPS only). Fetch uses protocol v2;
push is one receive-pack request (commands, then the pack).

### WASI host decisions (shared with CPython)

- Pipes are bounded (64 KiB) and async; `poll_oneoff` waits on the pipes'
  notifications and the clock, and wakes at least every 250 ms to re-check
  the deadline.
- `/dev/null` is a host device; `fd_renumber` and flags on pipes are
  accepted.
- Files stay whole in-memory buffers written back on close (CPython's
  rule); a forked copy gets read-only snapshots so only the parent writes.

### Native code (opt-in, `git-wasi-native`)

Same trade as `cpython-native`: machine code compiled at build time for the
target's baseline ISA, several times faster, needs executable memory.

## Testing

| Layer | Location |
|-------|----------|
| Unit | `git_wasi/mod.rs` (resolution, process cap), `remote.rs` (helper on malformed input), `bashkit-git-wasm` lib tests |
| Differential against the host's git (local commands, child processes) | `tests/integration/git_wasi_tests.rs`: transcripts byte-identical, host `git fsck --strict` on the result |
| HTTPS | same file: clone, shallow clone, fetch, pull, push, branch delete, `ls-remote` against `git http-backend`; network and `GitConfig` allowlists |
| Security | `tests/integration/git_wasi_security_tests.rs` |
| Fuzz | `fuzz_targets/git_fuzz.rs`, `git_remote_fuzz.rs` (`--features git-wasi`) |
| Bench | `benches/git.rs` (Criterion), `just bench-git` (Pulley and native, saved) |

CI: the Test job runs `cargo test -p bashkit --features git-wasi,http_client
--lib --test integration -- git_wasi`, the same with `git-wasi-native`, and
the companion crate's lib tests; fuzz-check builds both targets.

## Rebuilding the guest

`crates/bashkit-git-wasm/guest/build.sh [WORK_DIR]` downloads pinned sources
(git, wasi-sdk, zlib; checksums in the script), applies `patches/`, builds,
runs `wasm-opt` and rewrites `artifacts/git.wasm.xz` and `MANIFEST`. Commit
both. `BASHKIT_GIT_WASM=/path/git.wasm` builds from another module.

## Known gaps

- Local clone and gc are 3-9x slower than host git even with native code.
  A 292 ms local clone executes only ~25M guest instructions: the time is in
  host calls (the VFS on many small files), not in git. TODO: profile the
  VFS path with an unstripped release build.
- See [Limitations](../operations/limitations.md) `L-GITW-*` and
  [Threat Model](../security/threat-model.md) `TM-GIT-016` onwards.

## See also

- [Git Support](../integrations/git-support.md), the simulated git
- [CPython WebAssembly Runtime](cpython-wasm.md), the other WASI guest and the host it shares
- [Threat Model](../security/threat-model.md)
- [HTTP Transport](../security/http-transport.md) and [Credential Injection](../security/credential-injection.md), what every git request goes through
