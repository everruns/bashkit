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
| **`bashkit-shell`** | **5.5 MB** | **11.7 MB** |
| `bash` | 6.8 MB | 16.1 MB |
| `gcr.io/distroless/base-debian12` (no shell) | 8.2 MB | 22.2 MB |
| `debian:stable-slim` | 29.9 MB | 81.6 MB |

A container starts, runs `sh -c :` and ends in the same time as one of
`busybox`, `alpine` or `bash` (145 to 155 ms here): the runtime takes nearly all
of it, the shell 2 ms.

`--build-arg FEATURES=...` chooses what is in the program. The default is
`interactive,jq`. `http` (curl and wget), `git`, `tzdata` and `iconv` are off;
with all of them the program has 20.9 MB instead of 11.7 MB.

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

`--target wasi` builds the same shell as a WebAssembly module, for containerd
with a wasmtime shim:

```bash
docker build -f images/shell/Dockerfile --target wasi -t bashkit-shell:wasi .
ctr run --rm --runtime io.containerd.wasmtime.v1 --platform wasi/wasm \
  docker.io/library/bashkit-shell:wasi c1 /sh.wasm -c 'echo hi'
```

It has no network and no line editor. `docker run` cannot start it: Docker adds
a time namespace, which the shim refuses.

## Limits

- **No other programs.** A shell without processes cannot run a machine program:
  it reports `Exec format error` and 126. As a base image it fits scripts and
  data, not a compiled service that `sh` has to start. `ENTRYPOINT ["/app"]`
  works, since the runtime starts that.
- **`docker run IMAGE ls` fails,** because there is no file `/bin/ls`. Use
  `sh -c ls`.
- **SIGTERM ends the shell at once** with 143. A `trap ... TERM` does not run.
- **`id` always says 1000,** the image's user, also with `--user`.
- **Large files are slow to write** through the shell: 100 MB with `cat > file` take
  4.5 s, dash needs 0.1 s.
- `ps`, `uname` and `free` describe bashkit's sandbox, not the machine.
