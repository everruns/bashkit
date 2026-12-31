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

**WASI guest, not a native library.** The library runs `bashkit_wasi.wasm`, see
[WASI Module](wasi-module.md) for the interface, the file system, the HTTP checks
and the runtimes, which are the same for every host. This page has what is special
about Java. Endive translates it to JVM bytecode at build
time, so the jar is pure Java 11+ with no per-platform native artifacts, unlike
a JNI or C ABI binding. Endive's method splitting breaks functions too large
for the JIT into smaller methods.

**The root is a `java.nio.file.Path`**, by default an in-memory ZeroFs, so Java
reads and writes the shell's files directly.

**Java repeats some checks of the module**, for exceptions at the call that is
wrong: the user name, the form of the grants, and exact hosts for credentials.

**The JDK transport can't pin addresses.** It ignores JVM proxy
settings. `java.net.http` resolves the host again to connect and has no resolver
hook, so that window stays open (TM-NET-036); a transport that connects to
`Request.addresses()` closes it. Its connect timeout rounds down to one of
nine buckets, one client each, so a script can't start a selector thread per
`--connect-timeout` value (TM-DOS-161).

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
refuses calls after a trap by itself too (`exclusive` in bashkit-wasi's `lib.rs`).

**One version source.** The poms carry `999-SNAPSHOT` and never repeat the
workspace version; a Maven release sets it from `Cargo.toml` with
`mvn versions:set`.

## Not included

Maven Central publishing, and what the [module](wasi-module.md#not-included) lacks.

## Verification

`.github/workflows/java.yml` builds the module once with clippy, runs it from a Python
host, then runs the Maven tests on Java 11 and 25 against it: shell basics and limits, commands
narrowing, Python, TypeScript and git, the filesystem shared with Java,
snapshots, HTTP grants, credentials and placeholders, a local HTTP server,
each hook point, and commands of the host.

## See also

- [WASI Module](wasi-module.md), what this package runs.
- [HTTP Transport](../security/http-transport.md), the transport-only wasm mode.
- [Browser Package](browser-package.md), the other WebAssembly build.
- [C API](c-api.md), the native embedding boundary.
