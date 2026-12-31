---
type: Subsystem Design
title: Container Shell
description: Bashkit as the only program of a container image, on the container's real files, and its forms without Linux.
tags:
  - bashkit
  - docker
  - wasm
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
- **Profile `image`:** `release` with `opt-level = "s"` and fat LTO, 11.7 MB in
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

## Without a Linux kernel

| Form | What it needs | State |
|---|---|---|
| `scratch` image with `seccomp.json` | host kernel, 100 system calls | tested in CI |
| WASI module, `--target wasi` | containerd with a wasmtime shim | built in CI, run by hand |
| The static binary on Unikraft | a virtual machine; no Linux in it | booted by hand |

- The WASI image runs in containerd through runwasi's shim library. Docker 29
  cannot start it: it adds a time namespace, which the shim's `libcontainer`
  refuses. Docker also calls its Wasm workloads deprecated. Each start compiles
  the module (about 3 s) unless the shim keeps compiled modules.
- Unikraft's `base` kernel (0.21, 1.8 MB, x86_64) loads the unchanged binary
  from an initrd. Files, pipes and `jq` work. The exit code does not reach QEMU.
- Hyperlight has no files or processes to be a container's shell with; see
  [Non-JS WebAssembly Embedding](../runtimes/non-js-wasm.md).
