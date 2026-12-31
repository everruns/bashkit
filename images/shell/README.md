# Bashkit as a container's shell

An image that holds one program, bashkit as `/bin/sh`, and nothing else: no
distribution, no libc, no packages. `/bin/bash` is a link to it. All commands
(`ls`, `grep`, `awk`, `jq` and so on) are parts of that program.

```bash
docker build -f images/shell/Dockerfile -t bashkit-shell .
docker run -it --rm bashkit-shell                       # a prompt
docker run --rm bashkit-shell sh -c 'seq 3 | jq -s add' # 6
docker run --rm -v "$PWD:/work" -w /work bashkit-shell sh script.sh
images/shell/test.sh bashkit-shell
```

It also works as a base image: `RUN` lines, `docker exec` and scripts that start
with `#!/bin/sh` run in it. No image is published yet.

## Size

linux/amd64, measured on 2026-12-31 from the layers of each image:

| Image | Download | On disk |
|---|---|---|
| `busybox:musl` | 0.9 MB | 1.8 MB |
| `busybox` | 2.2 MB | 4.7 MB |
| `bashkit-shell:wasi` | 3.1 MB | 8.6 MB |
| `alpine` | 3.9 MB | 8.8 MB |
| **`bashkit-shell`** | **5.5 MB** | **12.0 MB** |
| `bash` | 6.8 MB | 16.1 MB |
| `gcr.io/distroless/base-debian12` (no shell) | 8.2 MB | 22.2 MB |
| `debian:stable-slim` | 29.9 MB | 81.6 MB |

A container starts, runs `sh -c :` and ends in the same time as one of
`busybox`, `alpine` or `bash` (145 to 155 ms here): the runtime takes nearly all
of it, the shell 2 ms.

`--build-arg FEATURES=...` chooses what is in the program. The default is
`interactive,jq`. `http` (curl and wget), `git`, `tzdata` and `iconv` are off;
with all of them the program has about 21 MB instead of 12.0 MB.

## What the container still needs from Linux

Containers share the kernel of their host, so no Linux image is without one.
[seccomp.json](seccomp.json) keeps what the shell can ask of it to 100 system
calls. Docker's default allows more than 360.

```bash
docker run --rm --read-only --network none --cap-drop ALL \
  --security-opt no-new-privileges \
  --security-opt seccomp=images/shell/seccomp.json \
  bashkit-shell sh -c 'echo hi'
```

The profile is for the default features: it has no calls for the network.

## Without Linux

The image above is distroless: it has no files of a distribution, but like every
Linux container its program uses the kernel of the host, and Docker's own runtime
starts it. To run without that kernel is a matter of the host, not of the image,
so it needs another runtime there.

Two Docker runtimes in [runtimes](runtimes) start the shell with plain
`docker run`, but not as a Linux process:

| | `--runtime vm` | `--runtime wasi` |
|---|---|---|
| What runs | the same image, in a virtual machine with a Unikraft kernel of 0.6 MB | the image of `--target wasi`, a WebAssembly module in wasmtime |
| Start and end of `sh -c :` | 1.0 s without KVM | 0.3 s (`runc`: 0.25 s) |
| Line editor and history | yes | no |
| Platforms | x86_64 | x86_64, arm64 |

```bash
# Once, on the Linux machine where the Docker daemon runs. `vm` works the same way.
sudo docker build -f images/shell/runtimes/Dockerfile --target wasi -o /usr/local images/shell
```

```json
{ "runtimes": {
    "vm": { "path": "/usr/local/bin/vm-runtime" },
    "wasi": { "path": "/usr/local/bin/wasi-runtime" } } }
```

That goes into `/etc/docker/daemon.json` of the same machine; restart Docker
after it. With Docker Desktop the daemon runs in a Linux machine of its own, so
installing a runtime on macOS or Windows has no effect. Then:

```bash
docker run -it --rm --runtime vm bashkit-shell

docker build -f images/shell/Dockerfile --target wasi -t bashkit-shell:wasi .
docker run --rm --runtime wasi bashkit-shell:wasi sh -c 'echo hi; exit 3'
images/shell/test.sh bashkit-shell --runtime vm
```

Arguments, environment, volumes, stdin, exit codes, `docker stop`, `docker exec`
and limits on memory work as in any container. What does not:

- **No network** in either.
- `docker build` ignores runtimes, so `RUN` lines run on Linux, and not at all in
  the WASI image.
- `vm` needs `/dev/kvm` to be fast. Without it QEMU translates all code, and
  120 MB with `cat > file` take 26 s (`runc`: 1.1 s).
- `vm`: `docker exec` starts a second machine on the same files. It does not see
  the first one's memory or programs. `--init` does not work.
- `wasi`: Ctrl-C at the prompt ends the container.

## Limits

- **No other programs.** A shell without processes cannot run a machine program:
  it reports `Exec format error` and 126. As a base image it fits scripts and
  data, not a compiled service that `sh` has to start. `ENTRYPOINT ["/app"]`
  works, since the runtime starts that.
- **`docker run IMAGE ls` fails,** because there is no file `/bin/ls`. Use
  `sh -c ls`.
- **SIGTERM ends the shell at once** with 143. A `trap ... TERM` does not run.
- **`id` always says 1000,** the image's user, also with `--user`.
- `ps`, `uname` and `free` describe bashkit's sandbox, not the machine.
