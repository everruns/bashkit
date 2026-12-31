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

## Without a Linux kernel

| Form | What runs the program | State |
|---|---|---|
| `scratch` image with `seccomp.json` | the host kernel, 100 system calls | tested in CI |
| `--runtime vm`, the same image | Unikraft in a virtual machine | tested in CI, x86_64 |
| `--runtime wasi`, `--target wasi` | wasmtime | tested in CI |

`images/shell/test.sh` is the same for all three.

- **Runtimes of our own that wrap `runc`** (`images/shell/runtimes`). `runc` still
  makes the container: namespaces, cgroups, user, mounts, signals. Only its first
  program is another one, a small host for the machine or the module. So Docker's
  options work without code for each, and an escape from the guest ends up in a
  container. Found ready-made: `crun` with wasmtime loses exit codes; runwasi
  refuses the time namespace of Docker 29; `urunc` needs KVM and a file for itself
  in the image, and returns QEMU's exit code in place of the program's.
- **`wasi` compiles once.** A module takes 3 s to compile. The runtime does that
  before the container exists and keeps the result under the module's hash in
  `/var/cache/wasi-runtime`. Compiled code is trusted, so only root may write
  there (TM-FS-023).
- **`vm` shares only the container's files** with the guest, over 9p from
  `/rootfs`. QEMU, its libraries and `/proc` are outside of that directory, so the
  guest cannot reach the memory of its own host (TM-FS-024).
- **`hostio`** (`images/shell/unikernel/hostio`) is a Unikraft library: arguments,
  stdin, stdout, stderr, terminal settings, window size and the exit code go in
  frames over a virtio console. The exit code is sent last; the host then ends QEMU.
- **Four patches to Unikraft**: the user of the container is the user of the guest;
  `path_conv` no longer drops the `/` before a name that starts with a dot, which
  put `/dir/.x` into `/dir.x`; closing a file no longer syncs it to the host's
  disk, which took most of the time of a write (Linux does not either, and the
  host's page cache outlives the machine); and `O_PATH`, with which `cap-std` goes
  through each directory of a path, no longer opens it over 9p. Sources are pinned by commit in
  `runtimes/Dockerfile`.
- **The shell runs in a thread with a stack of 8 MiB.** Unikraft's first stack has
  512 KiB, below what the interpreter wants free, so it mapped 4 MiB for each poll.
- **Files are slower in `vm`**: each append to one looks its path up four times over
  9p. `cat` therefore writes to a file in parts of 64 KiB (`CommandOutput::chunk_bytes`);
  with 4 KiB, a pipe's capacity, 4 MB took 15 s without KVM.
- Hyperlight has no files or processes to be a container's shell with; see
  [Non-JS WebAssembly Embedding](../runtimes/non-js-wasm.md).
