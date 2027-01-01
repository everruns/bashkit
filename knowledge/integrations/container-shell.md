---
type: Subsystem Design
title: Container Shell
description: Bashkit as the only program of a container image, on the container's real files.
tags:
  - bashkit
  - docker
  - security
---

# Container Shell

## Status

`crates/bashkit-sh` (`publish = false`) and `images/shell`. CI builds and tests
the image (`shell-image.yml`); nothing publishes it. Use, sizes and limits are
in [images/shell/README.md](../../images/shell/README.md).

## Decisions

- **A program of its own, not a mode of the CLI.** The CLI hides its host; with
  `--mount-rw /` writes stay in memory, the environment is not passed and
  commands are counted. A container's shell needs the reverse,
  because the container is the sandbox: `/` is the real root, and environment,
  working directory, signals and exit codes pass through. No flag, variable or
  program name turns the CLI into it (TM-FS-022).
- **`FROM scratch`, one static binary.** A distroless base would add files that
  the program does not read: it has its own command set, needs no `/etc/passwd`
  for `USER 1000`, and carries CA roots only with the `http` feature.
- **musl, static.** glibc cannot be linked statically without losing name lookup.
  The allocator is dlmalloc, not musl's, which asks the kernel for a page and
  gives it back about once per command: a loop of 200,000 steps takes 2.0 s in
  place of 3.3 s, for 0.3 MB.
- **Profile `image`:** `release` with `opt-level = "s"` and fat LTO, 12.0 MB in
  place of 29 MB for a CLI with the same features. No UPX: it saves nothing in a
  layer that is compressed already, and the program would unpack into memory that
  containers cannot share.
- **Options are the interpreter's.** The arguments go to `sh "$@"` inside, so
  `-ec`, `-s` and script files behave as for a nested shell.
- **The shell's file is hidden and cannot be replaced** (`Root`). The interpreter
  shows a stub for each command in `/bin`; a real `/bin/sh` there would be a
  machine program that it cannot run, and `RUN ["/bin/sh", ...]` in a child shell
  would fail. `docker exec` needs the file to stay.
- **stdin is read on demand** (`ExecOptions::stdin_reader`). containerd leaves
  stdin open, so a shell that reads to the end first never starts.
- **No limits on data or time.** The container has its own; only the limits on
  nesting stay, for the stack.
- **Process 1:** the kernel drops signals without a handler for it, so the shell
  ends on TERM, HUP, INT and QUIT with 128 plus the signal.
- **Network:** the `http` feature allows every address. The container's network
  is the boundary, as for its files.

- **`cat` writes to a file in parts of 64 KiB** (`CommandOutput::chunk_bytes`),
  not of a pipe's 4 KiB: each part is an append, which looks the path up again.

## Tabled: without the host's kernel

A unikernel (Unikraft in a virtual machine) and a WebAssembly module (wasmtime)
ran the same shell under plain `docker run`. Both need a runtime of their own
installed next to the Docker daemon, which most users cannot do, and nobody asked
for it, so neither is kept. The last state is at commit `4f604f67` of pull request
3381. Known faults of the unikernel there: a large write hangs at times under KVM,
and output is lost when its reader is slow.

To narrow what the shell can ask of the host's kernel, use `seccomp.json` (100
system calls), or a runtime like gVisor, which needs no change to the image.
