# Get started with WASI

`bashkit_wasi.wasm` is Bashkit as one WebAssembly file, for programs that embed a
WASI runtime such as [wasmtime](https://wasmtime.dev/).

**JavaScript: use the [browser package](start-browser.md), `bashkit-wasm`. Anything
else: use `bashkit-wasi`.** Rust, Python, Node and C also have native packages, which
are easier to use, see [Get started](start.md).

It is experimental: the interface can change in any release, and has a version that
your program checks.

## Install

Each [release](https://github.com/everruns/bashkit/releases) after 0.26.0 has the file
and its checksum. With the version that you want in `VERSION`:

```sh
base="https://github.com/everruns/bashkit/releases/download/v$VERSION"
curl -fLO "$base/bashkit_wasi.wasm"
curl -fLO "$base/bashkit_wasi.wasm.sha256"
sha256sum -c bashkit_wasi.wasm.sha256
```

## First script

There is no library for it: your program loads the file and gives it a directory and
four functions. The
[example host in Python](https://github.com/everruns/bashkit/tree/main/crates/bashkit-wasi/examples/python)
does all of it in one file. Copy `bashkit_wasi.py`, `pip install wasmtime`, and run:

```python
from bashkit_wasi import Bash, Module

bash = Bash(Module("bashkit_wasi.wasm"))
print(bash.exec("echo '[1,2,3]' | jq add"))  # (0, b'6\n', b'')
```

For another language, port that file. The
[interface](../crates/bashkit-wasi/README.md#interface) is described in full.

## What your program provides

- **Files**: a directory that the shell sees as `/`, and nothing else.
- **HTTP**: a function that looks up names and one that sends requests. Bashkit checks
  the grants, private addresses and each redirect.
- **Hooks and commands**, if you want them.
- **A bound on memory and time** for the whole module, from your runtime.

Read [what the host has to do](../crates/bashkit-wasi/README.md#what-the-host-has-to-do)
before you run scripts that you don't trust.

## What is not included

SSH, SQLite, `markkit`, `fetchkit` and `llm`. Output arrives when the script has
ended, without streaming.

## Next steps

- [Sandbox configuration & limits](configuration.md)
- [Networking](networking.md)
- [Security](security.md)
