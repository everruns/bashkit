# Bashkit

[![PyPI](https://img.shields.io/pypi/v/bashkit)](https://pypi.org/project/bashkit/)

Sandboxed bash interpreter for Python. Native bindings to the `bashkit` Rust core for fast, in-process execution with a virtual filesystem.

Homepage: [bashkit.sh](https://bashkit.sh)

## Features

- Sandboxed execution in-process, without containers or subprocess orchestration
- Full bash syntax: variables, pipelines, redirects, loops, functions, and arrays
- 200+ built-in commands including `grep`, `sed`, `awk`, `jq`, `curl`, and `find`
- Persistent interpreter state across calls, including variables, cwd, and VFS contents
- Direct virtual filesystem APIs, constructor mounts, and live host mounts
- Snapshot and restore support on `Bash` and `BashTool`
- AI integrations for LangChain, PydanticAI, and Deep Agents

## Installation

```bash
pip install bashkit

# Optional integrations
pip install 'bashkit[langchain]'
pip install 'bashkit[pydantic-ai]'
pip install 'bashkit[deepagents]'
```

### Windows 11 Smart App Control

If importing the native module fails with `An Application Control policy has
blocked this file`, PondGuard's reported workaround is to pin
`bashkit==0.20.0` and run tests with `python -m pytest`. Keep Smart App Control
enabled. The pin was verified on the reporter's machine; both 0.20.0 and 0.20.1
Windows modules lack embedded Authenticode signatures, so other machines may
make a different trust decision. `python -m pytest` avoids a blocked launcher
but cannot load a blocked native module. See the
[Windows reproduction, evidence, and workaround guide](https://bashkit.sh/docs/start-python/#windows-11-smart-app-control).

## Quick Start

### Sync Execution

```python
from bashkit import Bash

bash = Bash()

result = bash.execute_sync("echo 'Hello, World!'")
print(result.stdout)  # Hello, World!

bash.execute_sync("export APP_ENV=dev")
print(bash.execute_sync("echo $APP_ENV").stdout)  # dev
```

### Async Execution

```python
import asyncio
from bashkit import Bash


async def main():
    bash = Bash()

    result = await bash.execute("echo -e 'banana\\napple\\ncherry' | sort")
    print(result.stdout)  # apple\nbanana\ncherry

    await bash.execute("printf 'data\\n' > /tmp/file.txt")
    saved = await bash.execute("cat /tmp/file.txt")
    print(saved.stdout)  # data


asyncio.run(main())
```

## Configuration

### Constructor Options

```python
from bashkit import Bash

bash = Bash(
    username="agent",
    hostname="sandbox",
    cwd="/home/agent",
    env={"LANG": "en_US.UTF-8"},
    max_commands=1000,
    max_loop_iterations=10000,  # per loop
    max_total_loop_iterations=100_000,  # over all loops of a call
    max_input_bytes=1_000_000,  # largest script
    max_live_intermediate_bytes=64_000_000,  # working memory of the commands
    max_memory=10 * 1024 * 1024,
    timeout_seconds=30,
    max_exec_calls=20_000,  # session-wide execute() cap (default 1,000)
    python=False,
)
```

`max_commands` and the other limits apply per `execute()` call. Each `Bash`
instance also has session-wide caps that count across calls: 1,000 `execute()`
calls (`max_exec_calls`) and 100,000 commands (`max_session_commands`). Raise
them for long agent sessions; snapshots carry the counts and `reset()` clears
them.

### Embedded Python and TypeScript

Native wheels include both runtimes, disabled by default. Enable only those
your application needs:

```python
from bashkit import BashTool

# Python also requires host opt-in; scripts cannot set this permission.
tool = BashTool(
    python=True,
    typescript=True,
    env={"BASHKIT_ALLOW_INPROCESS_PYTHON": "1"},
)
assert tool.execute_sync("python -c 'print(42)'").stdout == "42\n"
assert tool.execute_sync("ts -c '42'").stdout == "42\n"
```

LangChain's `BashkitTool` and deepagents' middleware/backend accept the same
flags. Runtime flags survive `reset()`; supply them explicitly when restoring
with `BashTool.from_snapshot()` or `BashTool.from_snapshot_keyed()`.

### Live Output

```python
from bashkit import Bash

bash = Bash()


def on_output(stdout: str, stderr: str) -> None:
    if stdout:
        print(stdout, end="", flush=True)
    if stderr:
        print(stderr, end="", flush=True)


result = bash.execute_sync(
    "for i in 1 2 3; do echo out-$i; echo err-$i >&2; done",
    on_output=on_output,
)
```

`on_output` is optional and fires during execution with chunked `(stdout, stderr)`
pairs. Chunks are not line-aligned or exact terminal interleaving, but
concatenating all callback chunks matches the final `ExecResult.stdout` and
`ExecResult.stderr`. The handler must be synchronous; `async def` callbacks and
callbacks that return awaitables are rejected.

## Virtual Filesystem

### Direct Methods on Bash and BashTool

```python
from bashkit import Bash

bash = Bash()
bash.mkdir("/data", recursive=True)
bash.write_file("/data/config.json", '{"debug": true}\n')
bash.append_file("/data/config.json", '{"trace": false}\n')

print(bash.read_file("/data/config.json"))
print(bash.exists("/data/config.json"))
print(bash.ls("/data"))
print(bash.glob("/data/*.json"))
```

The same direct filesystem helpers are available on `BashTool()`.

### FileSystem Accessor

```python
from bashkit import Bash

bash = Bash()
fs = bash.fs()

fs.mkdir("/data", recursive=True)
fs.write_file("/data/blob.bin", b"\x00\x01hello")
fs.copy("/data/blob.bin", "/data/backup.bin")

assert fs.read_file("/data/blob.bin") == b"\x00\x01hello"
assert fs.exists("/data/backup.bin")
```

### Native Extension Interop

```python
from bashkit import Bash, FileSystem

source = FileSystem()
source.write_file("/org/repo/README.md", b"hello\n")

capsule = source.to_capsule()
imported = FileSystem.from_capsule(capsule)

bash = Bash()
bash.mount("/workspace", imported)
print(bash.execute_sync("cat /workspace/org/repo/README.md").stdout)
```

`to_capsule()` / `from_capsule()` exchange a versioned stable ABI handle so
separate PyO3 extensions do not need to share bashkit's internal Rust object
layout. Native extensions should depend on `bashkit` with the `interop` feature
and use `bashkit::interop::fs`.

### Pre-Initialized Files

```python
from bashkit import Bash

bash = Bash(
    files={
        "/config/static.txt": "ready\n",
        "/config/report.json": lambda: '{"ok": true}\n',
    }
)

print(bash.execute_sync("cat /config/static.txt").stdout)
print(bash.execute_sync("cat /config/report.json").stdout)
```

### Real Filesystem Mounts

```python
from bashkit import Bash

bash = Bash(
    mounts=[
        {"host_path": "/path/to/data", "vfs_path": "/data"},
        {"host_path": "/path/to/workspace", "vfs_path": "/workspace", "writable": True},
    ]
)

print(bash.execute_sync("ls /workspace").stdout)
```

### Live Mounts

```python
from bashkit import Bash, FileSystem

bash = Bash()
workspace = FileSystem.real("/path/to/workspace", writable=True)

bash.mount("/workspace", workspace)
bash.execute_sync("echo 'hello' > /workspace/demo.txt")
bash.unmount("/workspace")
```

### A File System Answered by Python

`FileSystem.host(obj)` turns an object with a few methods into a filesystem, for
content that is not a directory on disk: a database, an archive, a project that
exists only in memory. Every file operation of the script calls the object.
Nothing is copied in, and nothing is cached.

```python
from bashkit import Bash, FileSystem


class Notes:
    notes = {"a.txt": b"alpha\n", "b.txt": b"beta\n"}

    def stat(self, path):
        if path == "/":
            return {"file_type": "directory"}
        if path[1:] not in self.notes:
            raise FileNotFoundError(path)
        return {"file_type": "file", "size": len(self.notes[path[1:]]), "mode": 0o644}

    def read_dir(self, path):
        return [{"name": n, "metadata": self.stat("/" + n)} for n in self.notes]

    def read_file(self, path):
        return self.notes[path[1:]]


bash = Bash()
bash.mount("/notes", FileSystem.host(Notes()), read_only=True)
print(bash.execute_sync("grep -l et /notes/*").stdout)  # /notes/b.txt
```

- **Methods.** `stat`, `read_dir` and `read_file` are required, with the same
  results as the methods of `FileSystem`. Add `read_range(path, offset, size)`
  and files above 1 MiB are read in parts, so `head -c 20` costs one small read.
  `exists` and `read_link` are optional.
- **Writes.** Without `write_file` the filesystem is read-only. With it,
  `append_file`, `mkdir(path, recursive)`, `remove(path, recursive)`, `rename`,
  `copy`, `symlink(target, link)` and `chmod(path, mode)` are optional.
  Appending, copying and renaming a file are made from the others if missing.
- **Errors.** Raise `FileNotFoundError`, `PermissionError` or another `OSError`
  with an `errno`. The script sees the usual text ("Permission denied"), never
  the text of the exception. Other exceptions are bugs of the host: they go to
  `sys.unraisablehook`, and the script sees only their type.
- **Threads.** The methods are plain ones, not `async`. They run on the thread
  that runs the script: the caller's with `execute_sync()`, a worker thread with
  `await bash.execute()`. An object tied to one thread, such as a `sqlite3`
  connection, needs `check_same_thread=False` for the latter.
- **Limits.** `max_file_size` is the largest file that `read_file` may return
  (default 10,000,000 bytes), and `max_dir_entries` the most entries one
  `read_dir` may return (default 100,000). A listing above that is an error, and
  a glob over it ends the script. A running method is not interrupted by the execution timeout.

## Network Access

`curl`, `wget`, and `http` are gated behind an explicit allowlist. Without a
`network=` kwarg outbound HTTP is disabled (the secure default). Pass an
explicit allowlist or `allow_all=True` to opt in:

```python
from bashkit import Bash

# Per-host allowlist - all other URLs are blocked.
bash = Bash(network={"allow": ["https://api.github.com", "https://api.openai.com/v1"]})

# Allow every URL (mirrors NetworkAllowlist::allow_all() in the Rust core).
trusted = Bash(network={"allow_all": True})

# Disable the SSRF guard if you legitimately need to reach a private IP.
local = Bash(network={"allow": ["http://127.0.0.1:8080"], "block_private_ips": False})

# Let one request take 2 minutes (default 30 s, at most 10 min).
slow = Bash(network={"allow": ["https://api.example.com"], "timeout_seconds": 120}, timeout_seconds=300)
```

`network=` is also accepted by `BashTool(...)` and persists across `reset()`
and `from_snapshot(...)`. An explicit `network={"allow": []}` blocks every
URL but is distinct from omitting `network=` entirely.

### Credential injection

Inject per-host credentials transparently so scripts never see the real
secret. Two modes are supported (mirroring the Rust `BashBuilder::credential`
and `BashBuilder::credential_placeholder` APIs):

```python
from bashkit import Bash

bash = Bash(
    network={
        "allow": ["https://api.github.com", "https://api.openai.com/v1"],
        # Direct injection — script has no knowledge of the credential.
        "credentials": [
            {
                "pattern": "https://api.github.com",
                "kind": "bearer",
                "token": "ghp_xxx",
            },
        ],
        # Placeholder mode — script sees an opaque placeholder via env var.
        "credential_placeholders": [
            {
                "env": "OPENAI_API_KEY",
                "pattern": "https://api.openai.com",
                "kind": "bearer",
                "token": "sk-real-key",
            },
        ],
    },
)
# Scripts can: curl -s https://api.github.com/repos/foo/bar
#   → Authorization: Bearer ghp_xxx is added on the wire.
# Scripts can: curl -s -H "Authorization: Bearer $OPENAI_API_KEY" \
#                   https://api.openai.com/v1/chat
#   → the placeholder is replaced with sk-real-key on the wire.
```

Each credential dict accepts `kind: "bearer"` (`token`),
`kind: "header"` (`name`, `value`), or `kind: "headers"` (a list of
`(name, value)` pairs). Injected headers overwrite script-provided headers
with the same name to prevent credential spoofing. Phase 2 of #1348 covers
the credential surface; request callbacks and bot-auth ship in follow-ups.

## MCP Servers as Files

`mcp=` mounts MCP servers with the [openai/mcpfs](https://github.com/openai/mcpfs)
layout: tools are executables, resources are files, and `search` finds both.
Nothing connects until a script touches the mount.

```python
from bashkit import Bash

bash = Bash(
    mcp=[
        {
            "path": "/mcp",
            "servers": [{"name": "crm", "url": "https://crm.example/mcp", "bearer": token}],
        }
    ]
)
bash.execute_sync("/mcp/crm/search --tools contact")
bash.execute_sync("/mcp/crm/tools/find_contact --email a@example.com")
```

Each server has exactly one of `url` (optional `bearer` or `headers`, injected by
the host so scripts never see them) or `request`, a sync callable
`request(method, params) -> result` for in-process servers. A `request` server can
add `stream(method, params)`, a generator that pushes
[MCP Events](https://github.com/everruns/bashkit/blob/main/crates/bashkit/docs/mcpfs.md#events-from-a-host-callback)
to `/mcp/crm/events/<type>/subscribe`. `"single": True` mounts one server at the root. `BashTool(mcp=...)` adds a usage line to the
system prompt. See the [mcpfs guide](https://github.com/everruns/bashkit/blob/main/crates/bashkit/docs/mcpfs.md).

## Error Handling

```python
from bashkit import Bash, BashError

bash = Bash()

try:
    bash.execute_sync_or_throw("exit 42")
except BashError as err:
    print(err.exit_code)  # 42
    print(err.stderr)
    print(str(err))
```

Use `execute_or_throw()` and `execute_sync_or_throw()` when you want failures surfaced as exceptions instead of inspecting `exit_code` manually.

## Cancellation

```python
from bashkit import Bash

bash = Bash()

bash.cancel()  # abort in-flight execution (no-op if idle)
bash.clear_cancel()  # clear the sticky flag so subsequent executions work
```

`cancel()` sets a sticky flag that causes every future `execute()` to fail
immediately with `"execution cancelled"`. Call `clear_cancel()` after the
cancelled execution finishes to restore the instance for reuse, this
preserves all VFS state. Use `reset()` only when you want to discard VFS
and shell state entirely.

`BashTool` exposes the same `cancel()`, `clear_cancel()`, and `reset()` methods.

## Shell State

```python
from bashkit import Bash

bash = Bash()
bash.execute_sync("mkdir -p /workspace && cd /workspace")

state = bash.shell_state()
prompt = f"{state.cwd}$ "
print(prompt)  # /workspace$

bash.execute_sync("cd /")
print(state.cwd)  # still /workspace
```

`ShellState` is a read-only snapshot for prompt rendering and inspection.
It is a Python-friendly inspection view rather than a full Rust-shell mirror,
and fields like `env`, `variables`, and `arrays` are exposed as immutable
mappings. Use `snapshot(exclude_filesystem=True)` when you need shell-only
restore bytes, or `snapshot(exclude_filesystem=True, exclude_functions=True)`
when prompt rendering does not need function restore.
Transient fields like `last_exit_code` and `traps` are captured on the snapshot,
but the next top-level `execute()` / `execute_sync()` clears them before running
the new command.
`BashTool` exposes the same `shell_state()` method.

## Script Analysis

`analyze()` reports what a script statically refers to, commands, arguments,
redirect targets, function definitions, without running it. Use it to decide
whether a model-produced command needs user approval.

```python
from bashkit import Bash, BashError

bash = Bash()
analysis = bash.analyze("cat notes.txt | grep -i todo > out.txt")

analysis.command_names  # ["cat", "grep"]
analysis.commands[1].args  # ["-i", "todo"]
analysis.redirects[0].path  # "out.txt"
analysis.redirects[0].is_write  # True
analysis.is_opaque  # False
```

Words that are not fully literal report `None`, never a partial string:

```python
bash.analyze('rm "$target" /tmp/fixed').commands[0].args  # [None, "/tmp/fixed"]
```

**Advisory only.** Static analysis cannot see through dynamic dispatch, `eval`
(also behind `builtin`/`command`), `trap` actions, aliases, or prompt strings.
Those set `is_opaque`, and an allowlist check must consult it, `c=rm; $c -rf /data` contains no disallowed command name:

```python
READ_ONLY = {"ls", "cat", "head", "grep", "wc", "echo"}


def safe_to_run(bash, script):
    try:
        analysis = bash.analyze(script)  # raises BashError if it does not parse
    except BashError:
        return False
    if analysis.is_opaque:
        return False
    return all(c.is_assignment_only or (c.name is not None and c.name in READ_ONLY) for c in analysis.commands)
```

Commands inside `$(…)`, loops, branches, and function bodies are reported too,
each tagged with `context` (`"direct"`, `"substitution"`, `"function_body"`), so
`echo $(rm -rf /)` never looks like a bare `echo`. Enforcement stays with the
builtin registry, the network allowlist, and the mount policy.

## BashTool

`BashTool` wraps `Bash` and adds tool-contract metadata for agent frameworks:

- `name`
- `short_description`
- `version`
- `description()`
- `help()`
- `system_prompt()`
- `input_schema()`
- `output_schema()`

```python
from bashkit import BashTool

tool = BashTool()

print(tool.description())
print(tool.input_schema())

result = tool.execute_sync("echo 'Hello from BashTool'")
print(result.stdout)
```

## Python Function Calls

Register host functions for code running in embedded Python. Both `Bash` and
`BashTool` accept `external_functions` and an async `external_handler`:

```python
from bashkit import BashTool


async def handler(name, args, kwargs):
    if name == "lookup":
        return {"value": args[0] * kwargs["multiplier"]}
    raise ValueError(f"Unknown function: {name}")


tool = BashTool(
    python=True,
    env={"BASHKIT_ALLOW_INPROCESS_PYTHON": "1"},
    external_functions=["lookup"],
    external_handler=handler,
)
result = await tool.execute("python -c 'print(lookup(21, multiplier=2)[\"value\"])'")
assert result.stdout == "42\n"
```

LangChain's `create_bash_tool` / `BashkitTool` and deepagents' middleware/backend
accept the same options. `ainvoke()` and `BashkitBackend.aexecute()` run callbacks
on the caller's active asyncio loop, preserving loop-bound clients and request
ContextVars. Use these async APIs in FastAPI async endpoints or notebook cells
with top-level `await`.

Synchronous execution works from ordinary threads, FastAPI sync endpoints, and
notebook cells with an already-running loop. It drives callbacks on a dedicated
private worker loop shared across synchronous calls to that instance. Clients
bound to another loop must use the async API. ContextVars are captured for each
execution; a shared instance serializes requests. Timeouts and cancellation
cancel that execution's pending callback tasks.

If another handler is already waiting on the current loop, synchronous access
to that same interpreter fails immediately: blocking the loop would deadlock
the handler. Use the async API or move the synchronous operation to
`asyncio.to_thread()`.

Callbacks are trusted host code: enforce service authorization and I/O limits
there. They cannot re-enter their own interpreter or live filesystem handles;
pass data through arguments/results or use another instance. Function names and
handlers survive `reset()` and in-place restore. Snapshot bytes do not serialize
callbacks: supply them again to `from_snapshot()` / `from_snapshot_keyed()`.

Runnable notebook: [`runtime_external_functions.ipynb`](../../examples/runtime_external_functions.ipynb).

### TypeScript Function Calls

`BashTool` and its LangChain/deepagents adapters also accept separate
`typescript_external_functions` / `typescript_external_handler` options:

```python
async def ts_handler(name, args):
    return {"value": args[0] * args[1]["multiplier"]}


tool = BashTool(
    typescript=True,
    typescript_external_functions=["lookup"],
    typescript_external_handler=ts_handler,
)
result = await tool.execute("ts -c 'const r = await lookup(21, {multiplier: 2}); r.value'")
assert result.stdout == "42\n"
```

TypeScript dispatch receives `(name, args)`; use an object argument for named
options. Values cross as `None`/null, booleans, signed 64-bit integers, finite
floats, strings, lists, and string-keyed dictionaries. `undefined` arguments map
to `None`; function arguments, unsupported return objects, non-finite numbers,
and nesting deeper than 64 levels are rejected. Python and TypeScript handlers
can coexist, share the VFS, and use the same thread/loop/reset/snapshot rules.
Native host handlers are unavailable in the Pyodide build.

ZapCode currently loses `console.log()` output produced after an external call.
Return the final expression as shown above, or write results into the VFS.

## Persistent Custom Builtins

Use `custom_builtins={...}` on `Bash` or `BashTool` when you want
constructor-time Python callback builtins without giving up persistent
shell/VFS state:

```python
from bashkit import Bash
import json


def get_order(ctx):
    if not ctx.argv or ctx.argv[0] in {"help", "--help"}:
        return "usage: get-order <get|help> [args]\n"
    if ctx.argv[0] == "get" and len(ctx.argv) >= 2:
        return json.dumps({"id": ctx.argv[1], "status": "shipped", "items": ["widget"]}) + "\n"
    return "usage: get-order <get|help> [args]\n"


bash = Bash(custom_builtins={"get-order": get_order})

bash.execute_sync("mkdir -p /scratch && get-order get 42 > /scratch/order.json")
result = bash.execute_sync("cat /scratch/order.json | jq -r '.items[]'")
print(result.stdout)  # widget
```

Callbacks receive a `BuiltinContext` object with raw `argv` tokens, optional
pipeline `stdin`, the current `cwd`, and visible `env`. They may return either
the builtin stdout string directly or a `BuiltinResult(stdout=..., stderr=...,
exit_code=...)` for explicit shell-shaped failures. Raise an exception for
unexpected callback failures. Async callbacks support the same return shapes.
`BashTool` exposes the same `custom_builtins` constructor kwarg and includes
registered command names in `help()` output for LLM-facing metadata.

```python
from bashkit import BuiltinResult


def view_image(ctx):
    if not ctx.argv:
        return BuiltinResult(stderr="view-image: missing path\n", exit_code=1)
    return BuiltinResult(stdout="")
```

When you use `await bash.execute(...)` or `await bash_tool.execute(...)`,
async callbacks are scheduled back onto the caller's active asyncio loop, so
loop-bound primitives like `asyncio.Event` and framework-owned clients keep
working. `execute_sync()` still supports async callbacks, but it drives them on
an internal private loop and should not be called from an async endpoint. The
commands of one pipeline run at the same time on that loop too, so
`producer | consumer` works with two commands from `add_command`.

### Requests from a callback

`ctx.http` is the client behind `curl`, so the shell's `network` options apply: the
allowlist, the block on private addresses, injected credentials and limits. It is
`None` without `network=`. Use it when a script chooses the URL; `requests` or
`httpx` in a callback apply none of them.

```python
def order(ctx):
    if ctx.http is None:
        return BuiltinResult(stderr="order: no network\n", exit_code=1)
    response = ctx.http.request("GET", f"https://api.example.com/orders/{ctx.argv[0]}")
    return response.text()


bash = Bash(custom_builtins={"order": order}, network={"allow": ["https://api.example.com"]})
```

`request(method, url, *, headers=None, body=None, timeout_seconds=None)` has an
awaitable twin, `request_async`. A refused URL raises `PermissionError`, a timeout `TimeoutError`.
Redirects are not followed: read the `location` header and ask again, so that
every hop is checked.

## Add-on Commands

`git`, `mk` of markkit (documents to Markdown), `fetchkit` (web pages to Markdown) and
`llm` (language models) are packages of their own, each with its own native binary:

```bash
pip install "bashkit[git,markkit]"
```

```python
from bashkit import Bash
from bashkit_git import git
from bashkit_markkit import markkit

bash = Bash(commands=[git(author=("Agent", "agent@example.com")), markkit()])
bash.execute_sync("""
git init -q repo && cd repo
mk extract ../report.pdf --file > report.md
git add . && git commit -m "Add the report"
""")
```

A shell has a command only if you pass it in `commands`. It uses that shell's
files, pipes, network allowlist and limits. Setup for all of them:
[Optional commands](https://github.com/everruns/bashkit/blob/main/docs/optional-commands.md#python-add-ons).

## ScriptedTool

Use `ScriptedTool` to register Python callbacks as bash-callable tools:

```python
from bashkit.scripted import ScriptedTool


def get_user(params, stdin=None):
    return '{"id": 1, "name": "Alice"}'


tool = ScriptedTool("api")
tool.add_tool(
    "get_user",
    "Fetch user by ID",
    callback=get_user,
    schema={"type": "object", "properties": {"id": {"type": "integer"}}},
)

result = tool.execute_sync("get_user --id 1 | jq -r '.name'")
print(result.stdout)  # Alice
```

`ScriptedTool` callbacks receive `(params_dict, stdin_or_none)` and must return
the tool stdout string. Async callbacks are also supported. `await tool.execute(...)`
runs async callbacks on the caller's active asyncio loop; `execute_sync()` falls
back to a private loop because there is no caller loop to reuse.

## Snapshot / Restore

```python
from bashkit import Bash

bash = Bash(username="agent", max_commands=100)
bash.execute_sync(
    'export BUILD_ID=42; greet() { echo "hi $1"; }; mkdir -p /workspace && cd /workspace && echo ready > state.txt'
)

snapshot = bash.snapshot()
shell_only = bash.snapshot(exclude_filesystem=True)
prompt_only = bash.snapshot(exclude_filesystem=True, exclude_functions=True)
trusted_snapshot = bash.snapshot_keyed(b"32+ bytes of application secret")

restored = Bash.from_snapshot(snapshot, username="agent", max_commands=100)
assert restored.execute_sync("echo $BUILD_ID").stdout.strip() == "42"
assert restored.execute_sync("greet agent").stdout.strip() == "hi agent"
assert restored.execute_sync("cat /workspace/state.txt").stdout.strip() == "ready"

restored.reset()
restored.restore_snapshot(snapshot)
assert restored.execute_sync("pwd").stdout.strip() == "/workspace"
restored.restore_snapshot(shell_only)
restored.restore_snapshot_keyed(trusted_snapshot, b"32+ bytes of application secret")
```

Unkeyed `snapshot()` bytes detect accidental corruption only. Use
`snapshot_keyed(...)`, `restore_snapshot_keyed(...)`, and
`from_snapshot_keyed(...)` whenever snapshot bytes cross trust boundaries such
as uploads, shared storage, or network transport.

`BashTool` exposes the same snapshot, restore, and keyed snapshot APIs.
Python callback builtins are host-side config, not serialized shell state, so
pass `custom_builtins=` again when constructing a restored instance if you
need them after snapshot restore.

## Framework Integrations

### LangChain

```python
from bashkit.langchain import create_bash_tool

tool = create_bash_tool(
    mounts=[
        {
            "host_path": "/path/to/docs",
            "vfs_path": "/docs",
            "writable": False,
        }
    ],
    allowed_mount_paths=["/path/to/docs"],
    readonly_filesystem=True,
    max_output_length=8_000,
)
```

### PydanticAI

```python
from bashkit.pydantic_ai import create_bash_tool

tool = create_bash_tool()
```

### Deep Agents

Requires Python 3.11+ and `pip install 'bashkit[deepagents]'`.
Full guide: [bashkit.sh/docs/deepagents](https://bashkit.sh/docs/deepagents/).

```python
from bashkit.deepagents import BashkitBackend

backend = BashkitBackend(timeout_seconds=30)
backend.write("/tmp/example.py", "print(42)")
assert backend.read("/tmp/example.py").file_data["content"] == "print(42)"
assert backend.grep("print", "/tmp", glob="*.py").matches[0]["line"] == 1
middleware = backend.create_middleware()  # Shares the same virtual filesystem
```

Uses the structured Deep Agents 0.7.32+ backend protocol. Shell execution reports
native output truncation; file operations preserve exact VFS contents. The
constructor `timeout_seconds` is the execution budget; a per-command `timeout`
from the agent can shorten it but never extend it. Images, PDFs and other
binary files are read as base64 (up to 500 KB) so multimodal models can see
them, and upload/download failures use the protocol's error codes
(`file_not_found`, `is_directory`, `permission_denied`, `invalid_path`).

Large command output is kept in the virtual filesystem: when Deep Agents
offloads an `execute` result, the full combined output (up to 10 MB, beyond the
1 MB in-memory stdout cap) is written to `/large_tool_results/<id>` and the
model gets a head/tail preview it can follow up with `grep` or `read_file`.
Shell state (`cd`, `export`, functions) carries over between commands.

`Bash`/`BashTool` `execute*` methods accept the same per-call cap directly:
`execute_sync("make test", timeout_seconds=10)`. `execute`/`execute_sync` can
also tee combined output to a VFS file:
`execute_sync("pytest", output_file="/tmp/pytest.log", max_output_file_bytes=10_000_000)`.

## API Reference

### Bash

- `execute(commands: str) -> ExecResult`
- `execute_sync(commands: str) -> ExecResult`
- `execute_or_throw(commands: str) -> ExecResult`
- `execute_sync_or_throw(commands: str) -> ExecResult`
- `cancel()`
- `clear_cancel()`
- `reset()`
- constructor kwarg: `custom_builtins={name: callback}`
- `snapshot() -> bytes`
- `snapshot_keyed(key: bytes) -> bytes`
- `restore_snapshot(data: bytes)`
- `restore_snapshot_keyed(data: bytes, key: bytes)`
- `from_snapshot(data: bytes, **kwargs) -> Bash`
- `from_snapshot_keyed(data: bytes, key: bytes, **kwargs) -> Bash`
- constructor kwarg: `network={"allow": [...], "block_private_ips": True, "timeout_seconds": 30, "max_response_bytes": 10_485_760}` or `network={"allow_all": True}`, optionally with `credentials=[...]` and `credential_placeholders=[...]`
- `commit(...)` / `checkout(...)` / `capabilities()`, snapshot history (see [Snapshotting](https://github.com/everruns/bashkit/blob/main/docs/snapshotting.md))
- `add_command(name, callback)`, register a streaming command that reads and writes chunks, or a command of an add-on package
- constructor kwarg: `commands=[markkit(), ...]`, commands of [add-on packages](#add-on-commands)
- `set_env(key: str, value: str)`
- `shell_state() -> ShellState`
- `mount(vfs_path: str, fs: FileSystem, *, read_only: bool = False)`
- `unmount(vfs_path: str)`
- Direct VFS helpers: `read_file`, `write_file`, `append_file`, `mkdir`, `remove`, `exists`, `stat`, `read_dir`, `ls`, `glob`, `symlink`, `chmod`, `read_link`; `fs()` returns the [FileSystem](#filesystem), which adds `copy` and `rename`
- `analyze(script: str) -> ScriptAnalysis`, static, pre-execution introspection (see [Script Analysis](#script-analysis))

### BashTool

- All execution, cancellation (`cancel()`, `clear_cancel()`), reset, snapshot, restore, mount, and direct VFS helpers from `Bash`
- constructor kwargs: `custom_builtins={name: callback}`, `commands=[...]`
- Tool metadata: `name`, `short_description`, `version`
- `description() -> str`
- `help() -> str`
- `system_prompt() -> str`
- `input_schema() -> str`
- `output_schema() -> str`

### ScriptAnalysis

Returned by `analyze(script)`.

- `commands: list[AnalyzedCommand]`, every simple command, in source order
- `redirects: list[AnalyzedRedirect]`, `path: str | None`, `mode: "read" | "write" | "append"`, `is_write: bool`
- `functions: list[str]`, function names the script defines
- `command_names: list[str]`, distinct statically known names, first-seen order
- `has_dynamic_commands` / `has_interpreter_reentry` / `has_command_substitution` / `truncated`
- `is_opaque: bool`, the script hides work; allowlist checks must treat this as "ask"
- `commands_named(name) -> list[AnalyzedCommand]`, `to_dict() -> dict`

`AnalyzedCommand`: `name: str | None`, `args: list[str | None]`, `context: str`, `assignments: list[str]`, `is_assignment_only: bool`

### ScriptedTool

- `add_tool(name, description, callback, schema=None)`
- `execute(script: str) -> ExecResult`
- `execute_sync(script: str) -> ExecResult`
- `execute_or_throw(script: str) -> ExecResult`
- `execute_sync_or_throw(script: str) -> ExecResult`
- `env(key: str, value: str)`
- `tool_count() -> int`

### FileSystem

- `mkdir(path, recursive=False)`
- `write_file(path, content)`
- `read_file(path) -> bytes`
- `append_file(path, content)`
- `exists(path) -> bool`
- `remove(path, recursive=False)`
- `stat(path) -> dict`
- `read_dir(path) -> list`
- `rename(src, dst)`
- `copy(src, dst)`
- `symlink(target, link)`
- `chmod(path, mode)`
- `read_link(path) -> str`
- `FileSystem.real(host_path, writable=False, max_file_size=None) -> FileSystem`; `max_file_size` is the largest file a read may return (default 10,000,000 bytes)
- `FileSystem.host(obj, *, max_file_size=None, max_dir_entries=None) -> FileSystem`; a filesystem that the methods of `obj` answer, see [above](#a-file-system-answered-by-python)
- `FileSystem.from_capsule(capsule) -> FileSystem`
- `FileSystem.to_capsule() -> object`

A failed operation raises `RuntimeError`. Its `errno` attribute, where the
failure has one, tells which it is: `errno.ENOENT`, `errno.EISDIR`.

### ExecResult and BashError

- `ExecResult.stdout`
- `ExecResult.stderr`
- `ExecResult.exit_code`
- `ExecResult.error`
- `ExecResult.success`
- `ExecResult.to_dict()`
- `BashError.exit_code`
- `BashError.stderr`

## Platform Support

- Linux: `x86_64`, `aarch64` (glibc and musl wheels), `riscv64` (glibc wheel)
- macOS: `x86_64`, `aarch64`
- Windows: `x86_64`
- Python: `3.9` through `3.14`

## How It Works

Bashkit is built on the `bashkit` Rust core, which implements a sandboxed bash interpreter and virtual filesystem. The Python package exposes that engine through a native extension, so commands run in-process with persistent state and resource limits, without shelling out to the host system.

## Part of Everruns

Bashkit is part of the [Everruns](https://github.com/everruns) ecosystem. See the [bashkit monorepo](https://github.com/everruns/bashkit) for the Rust core, the JavaScript package (`@everruns/bashkit`), and related tooling.

## License

MIT
