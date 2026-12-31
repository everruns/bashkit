# bashkit-wasi

Bashkit as one WebAssembly file, `bashkit_wasi.wasm`, for programs that embed a
WASI runtime.

**JavaScript: use [`bashkit-wasm`](../bashkit-wasm/README.md). Anything else: use
`bashkit-wasi`.** Python, Java, Rust, Node.js and C have packages of their own that
are easier to use, see the [list](../../docs/start.md). This file is for a language
without one, such as Go, or for a program that wants Bashkit inside of a
WebAssembly sandbox.

**Experimental.** The interface can change in any release. The
[changelog](../../CHANGELOG.md) says so when it does, under Breaking Changes, and
the [interface version](#interface-version) goes up.

## Download

Each [release](https://github.com/everruns/bashkit/releases) after 0.26.0 has two
files, at addresses that don't change:

```text
https://github.com/everruns/bashkit/releases/download/v<version>/bashkit_wasi.wasm
https://github.com/everruns/bashkit/releases/download/v<version>/bashkit_wasi.wasm.sha256
```

Check the download with `sha256sum -c bashkit_wasi.wasm.sha256`, and pin a version.
The file is about 21 MB, less than 8 MB compressed. The licenses of code from
other projects in Bashkit are in [THIRD_PARTY_LICENSES](../../THIRD_PARTY_LICENSES).

To build it: `rustup target add wasm32-wasip1`, then

```sh
cargo build -p bashkit-wasi --target wasm32-wasip1 --profile wasm-release
```

## Try it

[`examples/python`](examples/python) has a complete host in one file, for
[wasmtime](https://pypi.org/project/wasmtime/). It is the best companion to this
page, and CI tests the module with it.

```python
from bashkit_wasi import Bash, Module

bash = Bash(Module("bashkit_wasi.wasm"))
print(bash.exec("echo '[1,2,3]' | jq add"))  # (0, b'6\n', b'')
```

## What it contains

The [built-in commands](../../README.md#built-in-commands) with `jq`, and on request
`python`, `typescript` and `git`. HTTP, hooks and commands of the host go through
functions that the host provides. SSH, SQLite, `markkit`, `fetchkit` and `llm` are
not part of it. `bashkit_exec` returns when the script has ended; there is no
streaming of its output.

## What the host has to do

Bashkit decides what a script may do. The host has these duties:

- **Use an instance for one shell and one thread.** Tenants need instances of their
  own. The compiled module can be shared.
- **Give the directory `/` and nothing else.** It is the file system of the shell. The
  runtime has to stop paths and symbolic links that lead out of it; wasmtime does.
  Don't pass the environment or the arguments of the host.
- **Bound the memory of the instance** in the runtime. Bashkit's limits cover what
  scripts use, not the module as a whole.
- **Have a limit on time outside of the module** if a script must never run longer.
  Bashkit's own `timeout` is checked between steps of the shell.
- **Connect only to the addresses in the `http` request.** A second lookup can give
  another address than the one that was checked (DNS rebinding). Don't follow
  redirects either: Bashkit does, and checks each one.
- **Report addresses in `resolve`, don't judge them.** Bashkit refuses private ones.
- **Don't let an exception of a callback pass through the module.** Reply with a
  failure. The module refuses every call after it was left like this, or after a trap;
  make a new instance then.
- **Treat what comes from the module as input from the script**: URLs, headers,
  arguments of commands, and output.

Do not put the secrets of the host into `env`: scripts can read it. A
[credential](#configuration) of a grant is added to requests without the script
seeing it, though the host's `http` function and its hooks do.

## Interface

The module is a WASI preview 1 reactor. Call `_initialize` once if it is exported.

### Interface version

This page describes version **1**. One number covers the exports, the imports and
all encodings. It goes up with every change that a host could notice, also when a
field is added.

`bashkit_interface_version() -> i32` returns the version of the module. This function
stays the same in every version. The configuration starts with the version that the
host speaks, and `bashkit_init` refuses another one.

### Buffers

A pointer and a length travel as one `i64`, called *packed* here:
`pointer << 32 | length`. Read it as unsigned.

To pass bytes to an export, get memory from `bashkit_alloc(length) -> pointer`, write
to it, call, and free it with `bashkit_free(pointer, length)`. A packed result belongs
to the host, which frees it the same way. `bashkit_last_error` is the exception: its
buffer belongs to the module.

### Exports

| Export | Does |
|---|---|
| `bashkit_init(ptr, len) -> i32` | Makes the shell from a [configuration](#configuration). 0, or 1 on an error |
| `bashkit_exec(ptr, len) -> packed` | Runs a script, UTF-8. State and files stay for the next one. 0 on an error of the host; an error of the script is a result |
| `bashkit_builtins() -> packed` | Names of the commands, separated by NUL |
| `bashkit_snapshot() -> packed` | State and files as bytes, 0 on an error |
| `bashkit_restore(ptr, len) -> i32` | Replaces state and files with a snapshot. 0, or 1 on an error |
| `bashkit_last_error() -> packed` | Reason of the last error, UTF-8. Don't free it |
| `bashkit_alloc`, `bashkit_free` | See [Buffers](#buffers) |
| `bashkit_interface_version() -> i32` | See [Interface version](#interface-version) |

The result of `bashkit_exec` is `i32` exit code, `u32` length of stdout, `u32` length
of stderr, then both. The output is bytes, which are not always UTF-8.

Snapshots are not authenticated. Restore only what comes from a place that you trust.

### Encoding

Everything else uses one encoding, little-endian and without padding:

| Type | Bytes |
|---|---|
| `u8`, `u32`, `i32`, `u64` | the number |
| `bool` | a `u8`, 0 or 1 |
| `bytes` | `u32` length, then the bytes |
| `str` | `bytes` in UTF-8 |
| `T?` | `bool`, then a `T` if it is 1 |
| `[T]` | `u32` count, then each `T` |

### Configuration

The fields in order:

| Field | Type | Meaning |
|---|---|---|
| version | `u8` | 1 |
| profile | `str` | `standard`, `hardened` or `interactive` |
| username | `str` | one path segment, such as `sandbox` |
| cwd | `str?` | not empty |
| hostname | `str?` | not empty |
| env | `[(str, str)]` | names and values |
| commands | `[str]` | commands that the shell has. `*` is all but `python`, `typescript` and `git`, which are named |
| limits | `[(str, u64)]` | see below |
| own root | `bool` | 1 if `/` is a directory of the caller. The file system limits of the profile apply only with 0; with 1, those in `limits` |
| http | `[grant]` | nothing is allowed without one |
| hooks | `[str]` | points that the host wants to hear about |
| host commands | `[str]` | commands that the host implements |

A **grant** is `str` URL, `str` access, `bool` whether private IP addresses are
allowed, and `credential?`.

- The URL is `scheme://host[:port][/path]`. The host can start with `*.`, and `*` alone
  is every URL.
- Access is `read_only` (GET and HEAD), `read_write` (also POST, PUT and PATCH) or
  `full`.
- A **credential** is `str` `bearer` and `str` token, or `str` `header`, `str` name and
  `str` value. After it comes `str?` placeholder: the name of a variable whose value in
  a request's headers is replaced by the secret. It needs a grant with an exact host.

A **limit** is a name and a number; times are in milliseconds. An unknown name is an
error. [`policy.rs`](src/policy.rs) has all of them, among them `timeout`,
`max_commands`, `max_loop_iterations`, `max_stdout_bytes`, `max_stderr_bytes`,
`max_total_bytes`, `max_file_size`, `http_timeout` and `http_max_response_bytes`.
The [configuration guide](../../docs/configuration.md) explains them.

### Imports

Four functions of the module `bashkit_wasi`, all
`(ptr: i32, len: i32) -> packed`. The host reads the request, gets a buffer for its
reply from `bashkit_alloc`, and returns it packed. The module frees it. All four must
be there, but `http` and `resolve` are called only with grants, `hook` only for the
points in the configuration, and `command` only for the host's commands. While one of
them runs, `bashkit_alloc` is the only export to call.

#### `resolve`

Request: `str` host, `u32` port. Reply: `str` `ok`, then `[bytes]`, each address as 4
or 16 bytes. Or a failure.

A **failure** is `str` kind and `str` message. The kind is `denied`, `timeout`,
`too_large` or `transport`.

#### `http`

Request:

| Field | Type |
|---|---|
| method, URL | `str`, `str` |
| headers | `[(str, str)]` |
| body | `bytes?` |
| timeout, timeout to connect | `u64`, `u64` in milliseconds; 0 for the second is none of its own |
| largest answer | `u64` in bytes. Stop reading there and reply `too_large` |
| private | `bool`, the grant allows private IP addresses |
| addresses | `[bytes]`, checked ones to connect to. Empty if the host is an IP address or `private` is 1 |

Reply: `str` `ok`, `u32` status, `[(str, str)]` headers, `bytes` body. Or a failure.

#### `hook`

Request: `str` point, then the event. Reply: `bool` 0 and the event, changed or not. Or
`bool` 1 and `str` reason, to cancel.

| Point | Event |
|---|---|
| `before_exec` | `str` script |
| `after_exec` | `str` script, `str` stdout, `str` stderr, `i32` exit code |
| `before_tool` | `str` command, `[str]` arguments |
| `after_tool` | `str` command, `str` stdout, `i32` exit code |
| `before_http` | `str` method, `str` URL, `[(str, str)]` headers |
| `after_http` | `str` URL, `u32` status, `[(str, str)]` headers |
| `on_error` | `str` message |
| `on_exit` | `i32` exit code |

#### `command`

The module has one thread, so it asks what a command does instead of waiting for its
end. Each request starts with `str` operation:

| Operation | Then | Reply |
|---|---|---|
| `start` | `str` name, `[str]` arguments, `[(str, str)]` environment, `str` working directory | `bool` 1 and `u32` id, or `bool` 0 and `str` reason |
| `next` | `u32` id, `u32` milliseconds that the host may wait | an event |
| `input` | `u32` id, `bytes` input; none is the end of the input | nothing |
| `close` | `u32` id. The command is not needed any more | nothing |

An event is one of

- `str` `stdout` or `stderr`, and `bytes`
- `str` `stdin`: the command waits for input. Send it once, `input` follows
- `str` `wait`: nothing yet
- `str` `exit` and `i32` exit code. The id is free after it, and no `close` follows
