---
type: Package Design
title: Java Package
description: Java binding that runs a wasm32-wasip1 build of bashkit as JVM bytecode, with HTTP, hooks and commands served by Java.
tags:
  - bashkit
  - java
  - wasm
  - wasi
---

# Java Package

## Status

Experimental. `crates/bashkit-java`, Maven `com.everruns:bashkit`, built from source.

## Decision

**WASI guest, not a native library.** `crates/bashkit-java` is a cdylib for
`wasm32-wasip1` (a WASI reactor). Endive translates it to JVM bytecode at build
time, so the jar is pure Java 11+ with no per-platform native artifacts, unlike
a JNI or C ABI binding. Endive's method splitting breaks functions too large
for the JIT into smaller methods. Every dependency is target-gated to
`target_os = "wasi"` and the crate is empty elsewhere, so workspace builds and
tests are unaffected.

**Narrow host interface.** The guest imports four functions from the
`bashkit_java` module, `http`, `resolve`, `hook` and `command`, all `(ptr, len) -> ptr << 32 | len`
over a small little-endian wire format (`wire.rs`, `Wire.java`). Enums cross it
by name, never by position, so reordering an enum on either side can't change
a profile, a grant or a hook point. It exports
`bashkit_init`, `bashkit_exec`, `bashkit_snapshot`, `bashkit_restore`,
`bashkit_builtins`, and the buffer functions. Java hands the whole policy to
`bashkit_init` once, with secrets already resolved.

**Filesystem is a WASI directory.** `wasi_fs.rs` implements `FsBackend` over
`std::fs` on the directory preopened at `/`, wrapped in `PosixFs`. On the Java
side that directory is any `java.nio.file.Path`, by default an in-memory ZeroFs,
so Java reads and writes the shell's files directly. WASI has no permission
bits or owners: modes and FIFOs are kept in the guest and travel with
snapshots, and every file belongs to the sandbox user. Bounded reads charge the
embedded runtimes' memory budget before allocating, like the other backends.

**The root enforces `FsLimits`.** `ZeroRoot` checks every mutation with
Bashkit's `FsLimits` helpers and `InMemoryFs`'s error messages: the profile's
limits on the default root, only the explicitly set ones on a caller-supplied
root (none set means no checks, as for any `fs()`). A full count of `/` costs a
host call per entry, so usage is walked once per exec, on first need, and kept
current by each change; Java can only change the files between execs, and its
writes count from the next one. Directory renames validate every moved path,
and a snapshot is checked whole before restore deletes anything (TM-DOS-160).
As in `InMemoryFs`, every path is validated, reads and sources included, and
one async lock spans each mutation's check and usage update, so concurrent jobs
cannot pass the same check. Symlinks are checked at the relative target WASI
stores, and writes through a symlink count the target file.

**HTTP is transport-only.** `http_client` builds on wasm without reqwest (see
[HTTP Transport](../security/http-transport.md)). The grants become Bashkit's
own allowlist, which runs before and after Java `beforeHttp` hooks; it has no
wildcards, so a `*` or `*.domain` grant makes it allow all, and it blocks
private IPs unless a grant allows them. The guest's `HttpTransport` then checks
the full grant (method, wildcard host, private IPs) on the final URL of every
hop and sends the request through Java. A denial is
`HttpTransportError::Denied`, so curl exits 7 with `access denied`. A grant's
credential is Bashkit's `credential(url, ...)`, so it matches by URL alone: any
method, whichever grant allows the request.

**Checks are in Rust, lookups in Java.** Java resolves host names (`resolve`) and
the guest decides about the addresses, for custom transports too. Bashkit's
private-IP switch is for the whole shell, so when one grant has
`withPrivateIps()` the guest checks the others per request. Only names that a grant
covers are looked up: a wildcard grant opens bashkit's own allowlist, and a lookup
alone can carry data out. The user name, the form of the grants, and the rule that a
credential needs an exact host are checked by the guest as well; Java repeats them
for exceptions at the call that is wrong.

**The JDK transport can't pin addresses.** It ignores JVM proxy
settings. `java.net.http` resolves the host again to connect and has no resolver
hook, so that window stays open (TM-NET-036); a transport that connects to
`Request.addresses()` closes it. Its connect timeout rounds down to one of
nine buckets, one client each, so a script can't start a selector thread per
`--connect-timeout` value (TM-DOS-161).

**Runtimes are opt-in by group.** `python`, `typescript` and `git` are
installed only when a command of the group is named. `builtin_filter` only
narrows Bashkit's own builtins, so naming `node` installs the whole TypeScript
extension.

**Hooks call back into Java.** Each of the eight hook points is registered only
when Java has a hook for it. A hook runs on the thread calling `exec`; calling
back into the same `Bash` throws.

**Commands of the host run on threads of their own.** The guest has one thread, so
an import that blocked until a command is done could neither stream nor let the
next pipeline stage run. `Commands.java` starts a daemon thread per run, and
`commands.rs`, a `bashkit::Command`, asks for its events in a loop: output, "wants
input", nothing yet, exit. Output waits in a 4 KiB buffer, so a full pipe holds
the command back. Input is read only when asked for, beside the output, so a
command can write or end while another of its threads reads. Except for one
millisecond, pauses are in the guest's timer, not in Java, so other stages and
the deadline run. Dropping the run closes it: writes fail and the thread is
interrupted. `Bash` also closes what a trap leaves. The operations share one
import, since they share the wire format; #3326 suggested four.

**Nothing from Java unwinds through the guest.** A hook that throws, returns
`null` or returns no event cancels; a transport that throws or returns `null`
fails the request, like an `IOException`. A hook's exception stays on the host:
the script gets the fixed reason `hook failed` and the exception goes to the
`com.everruns.bashkit.Hooks` `System.Logger`. A command's gives
`name: command failed`, status 1 and the logger `com.everruns.bashkit.Commands`. A hook request the host can't
decode, such as an unknown hook point, cancels that event. With no transport
configured, the host answers `denied` itself instead of relying on the guest's
policy check. Only the JVM's own errors
(`VirtualMachineError`) pass, as Java code lets them. Anything that still
unwinds through the guest, or a trap such as a panic or stack exhaustion, leaves
the instance mid-call, so `Bash` marks it aborted and every later call throws
`IllegalStateException` (TM-INT-014). Reads and writes of guest memory at
pointers the guest returned abort the same way, and `abort()` sets the flag
before reading the panic text, so an error while reading it can't leave the
instance usable. The guest
refuses calls after a trap by itself too (`exclusive` in `lib.rs`).

**One version source.** The poms carry `999-SNAPSHOT` and never repeat the
workspace version; a Maven release sets it from `Cargo.toml` with
`mvn versions:set`.

## Not included

SSH, SQLite, the fetchkit and markkit commands, CPython, bot auth, and Maven Central
publishing.

## Verification

`.github/workflows/java.yml` builds the guest once with clippy, then runs the
Maven tests on Java 11 and 25 against it: shell basics and limits, commands
narrowing, Python, TypeScript and git, the filesystem shared with Java,
snapshots, HTTP grants, credentials and placeholders, a local HTTP server,
each hook point, and commands of the host.

## See also

- [HTTP Transport](../security/http-transport.md), the transport-only wasm mode.
- [Browser Package](browser-package.md), the other WebAssembly build.
- [C API](c-api.md), the native embedding boundary.
