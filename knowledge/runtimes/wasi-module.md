---
type: Package Design
title: WASI Module
description: bashkit_wasi.wasm, the published wasm32-wasip1 build of bashkit for hosts without a JavaScript engine, its interface version and its checks.
tags:
  - bashkit
  - wasm
  - wasi
---

# WASI Module

## Status

Experimental. `crates/bashkit-wasi`, published as `bashkit_wasi.wasm` with a SHA-256
file on each GitHub release (`wasi-binaries.yml`). The
[README](../../crates/bashkit-wasi/README.md) is the description of the interface
for authors of hosts. The [Java package](java-package.md) is its first user.

## Decision

**One module for every host that is not JavaScript.** It began as a private part of
the Java binding, under the import name `bashkit_java`. #3362 asked to publish it for
Python, and it got a neutral name before it was published, since a rename breaks every
host. `bashkit-wasm` stays separate: it needs a JavaScript engine for its callbacks,
which are async, while WASI imports block, and browsers have no WASI.

**GitHub releases only.** No language owns the file, so it is in no package registry.
A container registry can follow when somebody needs one. A package per language is not
planned; Python, Node and C have native ones.

**One interface version.** `INTERFACE_VERSION` in `lib.rs` covers exports, imports and
encodings. The encodings are positional, so an added field breaks a host as much as a
removed one, and each change raises the number. The host sends its version as the
first byte of the configuration, so a mismatch is a clear error instead of a misread
one. While the module is experimental, no old version is kept working. A raise needs
the README, both hosts (Java and `examples/python`) and an entry under Breaking
Changes.

**Policy is here, connectivity in the host.** A check that only one host has is
missing for all others. Until #3362 that was so for the user name, for names that
resolve to private IPs, and for calls after a trap. What the module cannot do is in
the README as a duty of the host.

**The crate is empty on other targets.** Every dependency is gated to
`target_os = "wasi"`, so workspace builds and tests are unaffected. The directory
`crates/bashkit-java` holds no crate, and the workspace excludes it.

**Narrow host interface.** Four imports, `http`, `resolve`, `hook` and `command`, all
`(ptr, len) -> ptr << 32 | len` over a small little-endian format (`wire.rs`). Enums
cross it by name, never by position, so reordering an enum on either side can't change
a profile, a grant or a hook point. The host hands the whole policy to `bashkit_init`
once, with secrets already resolved.

**Output is bytes.** `bashkit_exec` gives stdout and stderr as they are; a host that
wants text decodes them. Hook events have text, as in the other bindings.

**Filesystem is a WASI directory.** `wasi_fs.rs` implements `FsBackend` over
`std::fs` on the directory preopened at `/`, wrapped in `PosixFs`. The host reads
and writes the same files directly. WASI has no permission
bits or owners: modes and FIFOs are kept in the guest and travel with
snapshots, and every file belongs to the sandbox user. Bounded reads charge the
embedded runtimes' memory budget before allocating, like the other backends.

**The root enforces `FsLimits`.** `ZeroRoot` checks every mutation with
Bashkit's `FsLimits` helpers and `InMemoryFs`'s error messages: the profile's
limits on the default root, only the explicitly set ones on a caller-supplied
root (none set means no checks, as for any `fs()`). A full count of `/` costs a
host call per entry, so usage is walked once per exec, on first need, and kept
current by each change; the host can only change the files between execs, and its
writes count from the next one. Directory renames validate every moved path,
and a snapshot is checked whole before restore deletes anything (TM-DOS-160).
As in `InMemoryFs`, every path is validated, reads and sources included, and
one async lock spans each mutation's check and usage update, so concurrent jobs
cannot pass the same check. Symlinks are checked at the relative target WASI
stores, and writes through a symlink count the target file.

**HTTP is transport-only.** `http_client` builds on wasm without reqwest (see
[HTTP Transport](../security/http-transport.md)). The grants become Bashkit's
own allowlist, which runs before and after the host's `before_http` hooks; it has no
wildcards, so a `*` or `*.domain` grant makes it allow all, and it blocks
private IPs unless a grant allows them. The guest's `HttpTransport` then checks
the full grant (method, wildcard host, private IPs) on the final URL of every
hop and sends the request through the host. A denial is
`HttpTransportError::Denied`, so curl exits 7 with `access denied`. A grant's
credential is Bashkit's `credential(url, ...)`, so it matches by URL alone: any
method, whichever grant allows the request.

**Checks are in the module, lookups in the host.** The host resolves names (`resolve`) and
the guest decides about the addresses. Bashkit's
private-IP switch is for the whole shell, so when one grant allows
private IPs the guest checks the others per request. Only names that a grant
covers are looked up: a wildcard grant opens bashkit's own allowlist, and a lookup
alone can carry data out. The user name, the form of the grants, and the rule that a
credential needs an exact host are checked here as well, whatever the host does.

**Runtimes are opt-in by group.** `python`, `typescript` and `git` are
installed only when a command of the group is named. `builtin_filter` only
narrows Bashkit's own builtins, so naming `node` installs the whole TypeScript
extension.

## Not included

SSH, SQLite, the fetchkit, markkit and llm commands, CPython, bot auth, streaming of
the output of `bashkit_exec`, and a component (WIT) interface.

## Verification

`examples/python/test_host.py` runs the module on wasmtime in CI and before each
upload to a release: state, files below the root, snapshots, limits, refused
configurations and versions, HTTP with checked addresses, commands, hooks, and calls
after a trap. The Java tests cover the rest. The two hosts share no code, so a check
that moves out of the module fails here.

## See also

- [Java Package](java-package.md)
- [HTTP Transport](../security/http-transport.md), the transport-only wasm mode.
- [Browser Package](browser-package.md), the build for JavaScript.
- [Non-JS WebAssembly Embedding](non-js-wasm.md), a component without WASI.
