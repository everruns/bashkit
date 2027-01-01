# Embedded TypeScript (ZapCode)

> **Experimental.** ZapCode is an early-stage TypeScript interpreter that may
> have undiscovered crash or security bugs. Bashkit enforces the memory and
> wall-clock limits itself (ZapCode only counts allocations and VM time). The
> integration should be treated as experimental.

Bashkit embeds the [ZapCode](https://github.com/TheUncharted/zapcode) TypeScript
interpreter, a pure-Rust implementation with ~2µs cold start, no V8 dependency,
and built-in sandboxing. TypeScript runs entirely in-memory with configurable
resource limits and no host access.

**See also:**
- [Threat Model](./threat-model.md) - Security considerations (TM-TS-*)
- [Custom Builtins](./custom_builtins.md) - Writing your own builtins
- [Compatibility Reference](./compatibility.md) - Bash feature support
- [`knowledge/runtimes/zapcode-runtime.md`][spec] - Full specification

## Quick Start

Enable the `typescript` feature, install `bashkit::MeteredAllocator` as the
global allocator (the memory limit reads it; without it `ts` refuses to run;
`bashkit::MeteredAllocator::new(mimalloc::MiMalloc)` wraps another allocator,
see the Python guide), and register via builder:

```rust
use bashkit::Bash;

#[global_allocator]
static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder().typescript().build();

let result = bash.exec("ts -c \"console.log('hello from ZapCode')\"").await?;
assert_eq!(result.stdout, "hello from ZapCode\n");
# Ok(())
# }
```

You can also register the same builtins through the extension model:

```rust
use bashkit::{Bash, TypeScriptExtension};

let bash = Bash::builder()
    .extension(TypeScriptExtension::default())
    .build();
```

## Usage Patterns

### Shared Tool Registry

With the [`bashkit-scripted-tool`](https://docs.rs/bashkit-scripted-tool) crate
(feature `typescript`), one `ToolRegistry` exposes dot-separated definitions as
shell commands and ergonomic TypeScript namespaces:

```typescript
const orders = await tools.orders.list({customer: "acme"});
const matches = await tools.discover({category: "orders"});
```

These calls use the same schema validation, approval/policy hook, deadline,
sanitized errors, callback instance, and request-local trace as shell and
Python calls. After any external call, prefer the last-expression return pattern
because ZapCode does not retain later `console.log()` output.

### Command aliases

Five commands are registered, all running the same ZapCode interpreter:

| Command | Inline flag | Example |
|---------|-------------|---------|
| `ts` | `-c` | `ts -c "console.log('hi')"` |
| `typescript` | `-c` | `typescript -c "1 + 2"` |
| `node` | `-e` | `node -e "console.log('hi')"` |
| `deno` | `-e` | `deno -e "console.log('hi')"` |
| `bun` | `-e` | `bun -e "console.log('hi')"` |

Both `-c` and `-e` are accepted by all aliases.

### Inline Code

```bash
ts -c "console.log(2 ** 10)"
# Output: 1024

# Node.js, Deno, and Bun aliases also work
node -e "console.log('hello')"
deno -e "console.log('hello')"
bun -e "console.log('hello')"
```

### Expression Evaluation

When no `console.log()` is called, the last expression is displayed (REPL behavior):

```bash
ts -c "1 + 2 * 3"
# Output: 7
```

### Script Files (from VFS)

```bash
cat > /tmp/script.ts << 'EOF'
const data = [1, 2, 3, 4, 5];
const sum = data.reduce((a, b) => a + b, 0);
console.log(`sum=${sum}, avg=${sum / data.length}`);
EOF
ts /tmp/script.ts
```

### Pipelines and Command Substitution

```bash
result=$(ts -c "console.log(42 * 3)")
echo "Result: $result"

echo "console.log('piped')" | ts
```

### Example: data processing pipeline

Bash and TypeScript can work together in a single session, each using their
strengths:

```bash
# Step 1: Bash generates raw data
for i in $(seq 1 5); do
    echo "$i,$((i * 10))" >> /tmp/data.csv
done

# Step 2: TypeScript processes it
ts -c "
const csv = await readFile('/tmp/data.csv');
const values = csv.trim().split('\n').map(line => +line.split(',')[1]);
const total = values.reduce((sum, value) => sum + value, 0);
await writeFile('/tmp/summary.txt', 'Total: ' + total + '\n');
"

# Step 3: Bash uses the result
cat /tmp/summary.txt
# Output: Total: 150
```

## Virtual Filesystem (VFS) Bridging

VFS operations are available as async global functions in the TypeScript
environment. Files created by bash are readable from TypeScript and vice versa.

### Bash → TypeScript

```bash
echo "important data" > /tmp/shared.txt
ts -c "await readFile('/tmp/shared.txt')"
# Output: important data
```

### TypeScript → Bash

```bash
ts -c "await writeFile('/tmp/result.txt', 'computed by ts\n')"
cat /tmp/result.txt
# Output: computed by ts
```

File reads and directory results count toward the runtime's memory limit and
the request's shared input and live-byte limits. Custom filesystem backends
must implement bounded reads to serve these operations.

### Supported VFS Operations

| Operation | Function | Return |
|-----------|----------|--------|
| Read file | `readFile(path)` | `string` |
| Write file | `writeFile(path, content)` | `void` |
| Check exists | `exists(path)` | `boolean` |
| List directory | `readDir(path)` | `string[]` |
| Create directory | `mkdir(path)` | `void` |
| Delete | `remove(path)` | `void` |
| File metadata | `stat(path)` | JSON string |

### Architecture

```text
TS code → ZapCode VM → ExternalFn("readFile", [path]) → Bashkit VFS → resume
```

ZapCode suspends at external function calls, Bashkit bridges them to the VFS,
then resumes execution with the return value.

**Note:** `console.log()` output produced *after* a VFS call is not captured
due to a `zapcode-core` API limitation. Use the return-value pattern instead,
the last expression's value is printed automatically.

## Resource Limits

Registered host callbacks accept up to 100,000 argument values, 10,000,000
UTF-8 bytes of strings and object keys, and 64 nesting levels from the argument
array per call. Bashkit rejects calls above these limits before invoking the callback.

Default limits prevent runaway TypeScript code. Customize via `TypeScriptLimits`:

```rust,no_run
use bashkit::{Bash, TypeScriptLimits};
use std::time::Duration;

# fn main() {
let bash = Bash::builder()
    .typescript_with_limits(
        TypeScriptLimits::default()
            .max_duration(Duration::from_secs(5))
            .max_memory(16 * 1024 * 1024)   // 16 MB
            .max_allocations(100_000)
            .max_stack_depth(100)
    )
    .build();
# }
```

| Limit | Default | Purpose |
|-------|---------|---------|
| Duration | 30 seconds | Execution timeout |
| Memory | 64 MB | Heap memory cap |
| Stack depth | 512 | Call stack depth |
| Allocations | 1,000,000 | Heap allocation cap |
| Source nesting | ~1,000 (fixed) | Parser/compiler depth; deeper source fails with `ts: source is too deeply nested` |

When the duration limit fires, the command exits with status 124 and prints
`ts: execution timed out after Ns` on stderr, like coreutils `timeout` and
`python3`. Any other error (including a script's own `throw`) exits 1.

Native VM steps use dedicated 128 MiB-stack threads so accepted parser depth
cannot overflow the host stack. A process-wide admission limit bounds active
VM threads across every `Bash` instance and keeps their joins off Tokio async
workers. The default is available CPU parallelism capped at four. Configure it
once, before the first TypeScript execution:

```rust
use bashkit::configure_typescript_vm_concurrency;

configure_typescript_vm_concurrency(2)?;
# Ok::<(), bashkit::TypeScriptVmConcurrencyError>(())
```

Excess calls wait asynchronously, and that queue time consumes each call's
own duration limit. If an admitted VM step outlives the caller deadline it may
finish in the background, but it retains its slot until it stops, so abandoned
work cannot exceed the configured cap. wasm32 has no native threads; VM steps
there still run synchronously on the JavaScript event loop.

## Configuration

Use `TypeScriptConfig` for full control over aliases and hint behavior:

```rust,no_run
use bashkit::{Bash, TypeScriptConfig, TypeScriptLimits};
use std::time::Duration;

# fn main() {
// Default: ts, typescript, node, deno, bun + unsupported-mode hints
let bash = Bash::builder().typescript().build();

// Only ts/typescript commands, no node/deno/bun aliases
let bash = Bash::builder()
    .typescript_with_config(TypeScriptConfig::default().compat_aliases(false))
    .build();

// Disable unsupported-mode hints (plain errors only)
let bash = Bash::builder()
    .typescript_with_config(TypeScriptConfig::default().unsupported_mode_hint(false))
    .build();

// Custom limits + selective config
let bash = Bash::builder()
    .typescript_with_config(
        TypeScriptConfig::default()
            .limits(TypeScriptLimits::default().max_duration(Duration::from_secs(5)))
            .compat_aliases(false)
    )
    .build();
# }
```

### Unsupported Mode Hints

When enabled (default), using unsupported Node/Deno/Bun flags or subcommands
produces helpful guidance:

```text
$ node --inspect app.js
node: unsupported option or subcommand: --inspect
hint: This is an embedded TypeScript interpreter (ZapCode), not Node.js.
hint: Only inline execution is supported:
hint:   node -e "console.log('hello')"   # run inline code
hint:   node script.js                   # run file from VFS
hint:   echo "code" | node               # pipe code via stdin
```

## LLM Tool Integration

When using `BashTool` for AI agents, call `.typescript()` on the tool builder:

```rust,ignore
use bashkit::{BashTool, Tool};

let tool = BashTool::builder()
    .typescript()
    .build();

// help() and system_prompt() automatically document TypeScript limitations
let help = tool.help();
```

The builtin's `llm_hint()` is automatically included in the tool's documentation,
so LLMs know not to generate code using `import`, `eval()`, or HTTP.

## Supported TypeScript features

| Feature | Example |
|---------|---------|
| Variables | `let x = 10; const y = 20;` |
| Arrow functions | `const add = (a: number, b: number) => a + b;` |
| Template literals | `` `hello ${name}` `` |
| Destructuring | `const { x, y } = obj; const [a, b] = arr;` |
| Async/await | `const data = await readFile('/tmp/f.txt');` |
| Array methods | `.map()`, `.filter()`, `.reduce()`, `.forEach()`, `.find()` |
| Loops | `for`, `for...of`, `while`, `do...while` |
| Conditionals | `if/else`, ternary, `switch/case` with `return` inside a function |
| Type annotations | Parsed and accepted but not enforced at runtime |
| Math | `Math.floor()`, `Math.min()`, `Math.max()`, `Math.round()` etc. |
| JSON | `JSON.parse()`, `JSON.stringify()` |
| Closures | Full lexical scoping with closure capture |
| Generators | `function*` with `yield` |

## Limitations

**No `import`/`require`.** ZapCode has no module system. All code runs in a
single scope.

**No `for...in`, rest elements or destructured parameters.** `for...in` is an
error. `const [a, ...rest] = arr` leaves `rest` undefined, and a parameter such as
`([a, b]) => a + b` gets the wrong value. Use `for...of`, `slice()` and a plain
parameter.

**`switch` only inside a function.** At the top level of a script, a `switch` with
`break` fails.

**No `Number()` or `parseInt()`.** Use a unary plus: `+"42"`.

**No `eval()`/`Function()`.** Dynamic code generation is blocked at the
language level.

**No HTTP/network.** No `fetch`, `XMLHttpRequest`, or network APIs. ZapCode
has no network primitives.

**No `process`/`Deno`/`Bun` globals.** Runtime-specific APIs are not available.
Only standard TypeScript/JavaScript language features work.

**No npm packages.** Only built-in language features and registered external
functions are available.

**stdout after VFS calls.** `console.log()` output after an `await readFile()`
or similar VFS call is not captured. Use the return-value pattern: make the
last expression the value you want printed.

## Security

All TypeScript execution runs in a virtual environment:

- **No host filesystem access**: all paths resolve through the VFS
- **No network access**: no sockets, HTTP, or DNS
- **No dynamic code execution**: `eval()`, `Function()`, `import` blocked
- **Resource limited**: time, memory, stack depth, and allocation caps
- **Path traversal safe**: `../..` is resolved by VFS path normalization
- **Opt-in only**: requires both `typescript` feature AND `.typescript()` builder call

See threat IDs TM-TS-001 through TM-TS-023 in the [threat model](./threat-model.md).

[spec]: https://github.com/everruns/bashkit/blob/main/knowledge/runtimes/zapcode-runtime.md
