# Embedded Python (Monty)

> **Experimental.** Monty is an early-stage Python interpreter that may have
> undiscovered crash or security bugs. Resource limits are enforced by Monty's
> runtime and a per-VM allocator meter. The integration should be treated as experimental.

Bashkit embeds the [Monty](https://github.com/pydantic/monty) Python interpreter,
a pure-Rust implementation of Python 3.12. Python runs entirely in-memory with
configurable resource limits and no host access.

**See also:**
- [Embedded CPython (WebAssembly)](./cpython.md) - Full CPython 3.14 in a wasm sandbox (`cpython` feature)
- [Threat Model](./threat-model.md) - Security considerations (TM-PY-*)
- [Custom Builtins](./custom_builtins.md) - Writing your own builtins
- [Compatibility Reference](./compatibility.md) - Bash feature support
- [`knowledge/runtimes/python-builtin.md`][spec] - Full specification

## Quick Start

Enable the `python` feature, install `bashkit::MeteredAllocator` as the global
allocator (Monty's memory limit reads it; without it `python3` refuses to run),
and register via builder:

```rust
use bashkit::Bash;

#[global_allocator]
static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .python()
    .env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1")
    .build();

let result = bash.exec("python3 -c \"print('hello from Monty')\"").await?;
assert_eq!(result.stdout, "hello from Monty\n");
# Ok(())
# }
```

## Usage Patterns

### Shared Tool Registry

With the [`bashkit-scripted-tool`](https://docs.rs/bashkit-scripted-tool) crate
(feature `python`), one `ToolRegistry` can expose the same definitions and
callbacks as shell commands and Python functions:

```rust,ignore
use bashkit::Bash;
use bashkit_scripted_tool::{ToolArgs, ToolDef, ToolRegistry};

let registry = ToolRegistry::builder()
    .tool_fn(ToolDef::new("orders.list", "List orders"), |_args: &ToolArgs| {
        Ok(r#"[{"id": 1}]"#.to_string())
    })
    .build();
let bash = registry.install(Bash::builder()).build();
```

```python
orders = tools.orders.list({"customer": "acme"})
matches = tools.discover({"category": "orders"})
```

Schema validation, policy, deadlines, sanitized errors, callbacks, and tracing
are shared with shell and TypeScript calls. Python execution still requires the
normal `BASHKIT_ALLOW_INPROCESS_PYTHON=1` operator opt-in.

### Host Initialization

Rust embedders can register a `Python` builtin with
`with_external_handler_and_prelude(names, handler, source)` to define a `tools`
object or other helpers before user code. The initialization and user script are
compiled separately in shared globals, so each may begin with `from __future__`
imports. Future directives apply to their own module.

Tracebacks retain the script's original filename and line numbers; initialization
frames are named `<bashkit prelude>` (or `<bashkit prelude: initialization>` if
the script itself uses that filename). Both stages share the invocation's memory,
print-output and time limits. Globals are fresh for each Python command.

### Inline Code

```bash
python3 -c "print(2 ** 10)"
# Output: 1024
```

### Expression Values Are Not Echoed

Like CPython, `python3 -c`, script files and stdin do not print the value of
the last expression. Use `print()`:

```bash
python3 -c "2 + 2"          # prints nothing
python3 -c "print(2 + 2)"   # Output: 4
```

### Script Files (from VFS)

```bash
cat > /tmp/script.py << 'EOF'
data = [1, 2, 3, 4, 5]
print(f"sum={sum(data)}, avg={sum(data)/len(data)}")
EOF
python3 /tmp/script.py
```

### Pipelines and Command Substitution

```bash
result=$(python3 -c "print(42 * 3)")
echo "Result: $result"

echo "print('piped')" | python3
```

## Virtual Filesystem (VFS) Bridging

Python `open()` and `pathlib.Path` operations are bridged to Bashkit's virtual
filesystem. Files created by bash are readable from Python and vice versa.

### Bash → Python

```bash
echo "important data" > /tmp/shared.txt
python3 -c "
content = open('/tmp/shared.txt').read()
print(f'Got: {content.strip()}')
"
```

### Python → Bash

```bash
python3 -c "
with open('/tmp/result.txt', 'w') as f:
    _ = f.write('computed by python\n')
"
cat /tmp/result.txt
```

File reads and directory results count toward the runtime's memory limit and
the request's shared input and live-byte limits. Custom filesystem backends
must implement bounded reads to serve these operations.

### Supported File Operations

| Operation | Example |
|-----------|---------|
| Open/read | `open('f.txt').read()` |
| Open/write | `open('f.txt', 'w').write('data')` |
| Open/append | `open('f.txt', 'a').write('more')` |
| Path open | `Path('f.txt').open('r')` |
| Read text | `Path('f.txt').read_text()` |
| Read bytes | `Path('f.txt').read_bytes()` |
| Write text | `Path('f.txt').write_text('data')` |
| Write bytes | `Path('f.txt').write_bytes(b'data')` |
| Exists | `Path('f.txt').exists()` |
| Is file/dir | `Path('f.txt').is_file()`, `.is_dir()` |
| Mkdir | `Path('d').mkdir(parents=True, exist_ok=True)` |
| Delete | `Path('f.txt').unlink()` |
| List dir | `Path('.').iterdir()` |
| Stat | `Path('f.txt').stat().st_size` |
| Rename | `Path('old').rename('new')` |
| Env vars | `os.getenv('KEY')`, `os.environ` |

### Architecture

```text
Python code → Monty VM → OsCall(Open/ReadText, path) → Bashkit VFS → resume
```

Monty pauses at filesystem operations, Bashkit bridges them to the VFS, then
resumes execution with the result (or a Python exception like `FileNotFoundError`).

## Resource Limits

Default limits prevent runaway Python code. Customize via `PythonLimits`:

```rust,no_run
use bashkit::{Bash, PythonLimits};
use std::time::Duration;

# fn main() {
let bash = Bash::builder()
    .python_with_limits(
        PythonLimits::default()
            .max_duration(Duration::from_secs(5))
            .max_memory(16 * 1024 * 1024)   // 16 MB
            .max_recursion(50)
    )
    .build();
# }
```

| Limit | Default | Purpose |
|-------|---------|---------|
| Duration | 30 seconds | Execution timeout |
| Memory | 64 MB | Heap memory cap, also caps collected `print` output |
| Recursion | 200 | Call stack depth |

Memory is counted per run from real allocator bytes, so concurrent runs in one
process (one per tenant, for example) never share or steal each other's
budget, and hitting the cap raises `MemoryError` in that run only. This needs
`bashkit::MeteredAllocator` as the global allocator of your binary; the CLI and
the Python, Node and C bindings already install it. It wraps the system
allocator and only does work while a Monty run is executing on the thread.

To keep your own allocator, wrap it instead of `System`:

```rust,ignore
// Keep mimalloc (or jemalloc) and still meter Monty/ZapCode runs:
#[global_allocator]
static GLOBAL: bashkit::MeteredAllocator<mimalloc::MiMalloc> =
    bashkit::MeteredAllocator::new(mimalloc::MiMalloc);

// or, with jemalloc (one global allocator per binary):
// #[global_allocator]
// static GLOBAL: bashkit::MeteredAllocator<tikv_jemallocator::Jemalloc> =
//     bashkit::MeteredAllocator::new(tikv_jemallocator::Jemalloc);
```

A `GlobalAlloc` you already wrap (for metrics, say) can call
`bashkit::vm_meter::charge_current(bytes)` on allocation and growth and
`bashkit::vm_meter::refund_current(bytes)` on free and shrink instead.

## Local Module Imports (opt-in)

By default `import` only reaches Monty's bundled modules. Hosts that run
scripts with shared code (for example an agent skill with a `lib/` package)
can let `import` load `.py` files from the virtual filesystem:

```rust,no_run
use bashkit::{Bash, PythonLimits};

# fn main() {
let bash = Bash::builder()
    .python_with_limits(PythonLimits::default().vfs_imports(true))
    .build();
# }
```

Python: `Bash(python=True, python_imports=True)`. Node:
`new Bash({ python: true, pythonImports: true })`.

The search order follows CPython's `sys.path`:

1. The script's directory for `python3 path/to/script.py`; the working
   directory for `-c` and stdin.
2. Each entry of an exported `PYTHONPATH` (relative entries resolve against
   the working directory).
3. For `import pkg.sub`, the package's `__path__`.

In each directory `name/__init__.py` is tried before `name.py`. Like CPython,
`cd /skill && python3 scripts/fetch.py` does *not* search `/skill`; set
`PYTHONPATH=/skill` to share a top-level package between scripts:

```bash
export PYTHONPATH=/skill
python3 /skill/scripts/fetch.py   # from lib.client import fetch
```

Guarantees:

- Bundled modules (`json`, `os`, `re`, ...) always win: a VFS `json.py`
  cannot shadow them.
- Reads go through the VFS only, like `open()`; host paths stay unreachable.
- Each `python3` run starts with an empty module cache, so edits are seen on
  the next run and nothing is shared between runs or tenants.
- Import-time code runs under the same time, memory and recursion limits.

| Limit | Default | Error |
|-------|---------|-------|
| `max_import_modules` | 256 per run | `ImportError: import of 'x' exceeds the VFS module limit (256)` |
| `max_import_module_bytes` | 1 MiB per module | `ImportError: module 'x' is larger than the import size limit (...)` |
| `max_import_lookups` | 1024 searches per run, misses included | `ImportError: import of 'x' exceeds the VFS module search limit (1024)` |

Not supported: `from x import *`, relative imports, `__import__` and
`importlib` (Monty limitations).

Runnable examples: [`python_skill_imports.rs`](https://github.com/everruns/bashkit/blob/main/crates/bashkit/examples/python_skill_imports.rs)
and [`skill_imports.py`](https://github.com/everruns/bashkit/blob/main/crates/bashkit-python/examples/skill_imports.py).

Turn this on only for VFS trees whose contents you trust as code: any `.py`
file written into a searched directory runs when its name is imported
(TM-PY-040).

## LLM Tool Integration

When using `BashTool` for AI agents, call `.python()` on the tool builder:

```rust,no_run
use bashkit::{BashTool, Tool};

# fn main() {
let tool = BashTool::builder()
    .python()
    .build();

// help() and system_prompt() automatically document Python limitations
let help = tool.help();  // Includes a Markdown Notes section with Python hints
# }
```

The builtin's `llm_hint()` is automatically included in the tool's documentation,
so LLMs know file I/O is VFS-scoped, HTTP is unavailable and classes are limited.

`BashTool::builder().python_with_external_handler(limits, names, handler)` exposes the same named callbacks through the Rust tool builder. The Python runtime gate still applies. Foreign bindings can use `bashkit::runtime_value` for bounded JSON conversion; native Rust callbacks keep their Monty value types.

## Limitations

**VFS-only file I/O.** `open()` and `pathlib.Path` read/write Bashkit's virtual
filesystem, not the host filesystem:

```python
from pathlib import Path

with open('/tmp/data.txt', 'w') as f:
    f.write('hello')

content = Path('/tmp/data.txt').read_text()
```

**No HTTP/network.** No `socket`, `urllib`, `requests`, or `http.client` modules.
Monty has no network primitives and no OsCall variants for network operations.

**Part of the class system.** Classes with inheritance, class decorators,
dataclasses and `match` statements work. `super()`, `@property`, `@classmethod`,
`@staticmethod`, metaclasses and subclasses of built-in types (custom exceptions
too) do not. Generators (`yield`) and `del` are missing as well.

**No gaps in binary files.** Binary files can `seek()` and write anywhere up to
their end. A write past the end raises `NotImplementedError`.

**No third-party imports.** Only Monty's bundled modules (`json`, `math`, `re`,
`datetime`, `pathlib`, `os`, `sys`, `typing`, `csv`, `collections`, `itertools`,
`functools`, `dataclasses`, `hashlib`, `base64`, `random`, `decimal`,
`unicodedata`, `statistics`, `bisect`, `copy`, `fnmatch`, `tomllib`, `asyncio`,
`time`) are available, plus your own `.py` files from the VFS when
[local module imports](#local-module-imports-opt-in) are on. No `pip install`,
no `import numpy`.

**`re` is bounded.** Plain patterns run on a linear-time engine; patterns with
backreferences or lookaround hit a backtracking cap (`re.PatternError`) rather
than hanging, and loops of matches stop at the time limit.

**Fixed clock.** `datetime.now()` and `date.today()` return a fixed virtual
instant (2024-01-01), and `time.sleep` returns immediately.

## Security

All Python execution runs in a virtual environment:

- **No host filesystem access**: all paths resolve through the VFS
- **No network access**: no sockets, HTTP, or DNS
- **No process spawning**: no `os.system()`, `subprocess`, or `__import__('os')`
- **Resource limited**: time, memory (including collected output), and recursion caps
- **Path traversal safe**: `../..` is resolved by VFS path normalization

See threat IDs TM-PY-001 through TM-PY-041 in the [threat model](./threat-model.md).

[spec]: https://github.com/everruns/bashkit/blob/main/knowledge/runtimes/python-builtin.md
