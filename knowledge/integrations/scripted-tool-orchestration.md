---
type: Subsystem Design
title: Scripted Tool Orchestration
description: Composition of tool definitions and callbacks into Bash-scripted orchestrators.
tags:
  - bashkit
  - tools
  - orchestration
---

# Scripted Tool Orchestration

## Status

Implemented

## Summary

Compose tool definitions (`ToolDef`) + execution callbacks into a single `ScriptedTool` that accepts bash scripts. Each sub-tool becomes a builtin command, letting LLMs orchestrate N tools in one call using pipes, variables, loops, and conditionals.

`ScriptedTool` always runs in code/logic mode: bash is the control-flow and data-transformation language, not a VFS shell, filesystem primitives, path script execution, file redirection, and process substitution are unavailable.

`ScriptedToolBuilder` and `ScriptingToolSetBuilder` also implement the shared toolkit-library contract from [the tool contract](tool-contract.md): locale-aware metadata, `build_service()`, `build_tool_definition()`, `build_input_schema()`, `build_output_schema()`, single-use `ToolExecution`.

## Crate

Separate crate `bashkit-scripted-tool` (lib `bashkit_scripted_tool`), published to crates.io in lockstep with `bashkit` (was the `scripted_tool` feature of core until 0.18.x). Decision: core stays the sandboxed interpreter + `BashTool`; everything built on `ToolDef` (`ToolDef`/`ToolArgs`/`ToolImpl`, `ToolRegistry`, `ScriptedTool`, `ScriptingToolSet`, the logic-only shell profile) lives here, built only on core public APIs. Features: `python`, `typescript`, `jq` (forward to core), `tracing`. `ToolRegistry::install(builder)` replaces the old `BashBuilder::tool_registry`; it reads `BashBuilder::execution_profile()` for Python/TypeScript limits and registers `python`/`python3` + the TypeScript extension with the registry's external handler + prelude. Core extension points it depends on: `RuntimeCallContext`, `ShellFeatures` + `builtin_filter`, `Python::with_external_handler_and_prelude`, `TypeScriptExtension::with_external_handler_and_prelude`, `ExecutionCapability::derive`, `ExecutionBudget::run`, `bashkit::time` (wasm-safe `Instant`/`timeout`/`sleep`). Migration guide: `docs/migrating-scripted-tool.md`.

## Bindings

Python: `from bashkit.scripted import ScriptedTool` (`bashkit/scripted.py` re-exports the native class). `bashkit.ScriptedTool` resolves through a module `__getattr__` that emits `FutureWarning`; it is not in `bashkit.__all__`, so `from bashkit import *` stays silent.

JS: `import { ScriptedTool } from "@everruns/bashkit/scripted"` (`scripted.ts`, `exports["./scripted"]`). The root keeps `@deprecated` aliases (`ScriptedTool`, `ScriptedToolOptions`, `ToolCallback`) bound to the same class. Helpers shared with `Bash`/`BashTool` (native loader, input-size guard, async queue, `BashError`) live in non-exported `internal.ts`, so neither entry imports the other and there is no ESM cycle. Generated API references render `bashkit.scripted` / `@everruns/bashkit/scripted` as their own sections and skip deprecated aliases. Keep both deprecated entry points for existing callers. Use the scripted modules in new examples.

The December 2026 GitHub usage check found a [Python driver](https://github.com/looksystems/playground-harness/blob/71c037e9d320805e74c19b778ac2b5dbe156126e/src/python/bashkit_python_driver.py) importing the root alias. [Agentpool](https://github.com/phil65/agentpool/blob/da4db7df7cdb1195fd42562bbba19ae709406d5d/src/agentpool/tool_impls/sandbox_bash/wrapper.py) already uses the new import. Indexed results showed no independent JS caller after excluding references and repository copies. Search coverage cannot establish zero usage.

## Motivation

With many tools, each LLM tool call is a separate round-trip; a 5-tool data-gathering task costs 5+ turns. `ScriptedTool` lets the LLM write one bash script that calls all tools, pipes results through `jq`, and returns composed output, reducing latency and token cost.

Intended use is "code mode" only. Not for project/file manipulation; use `Bash` / `BashTool` when a virtual filesystem is part of the task.

## Design

### ToolDef, OpenAPI-style tool definition

```rust
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,  // JSON Schema, `{}` if unset
    pub tags: Vec<String>,                // optional, for discovery
    pub category: Option<String>,         // optional, for discovery
}
```

Builder: `new(name, description)`, `with_schema`, `with_tags`, `with_category`. Tags are free-form labels (e.g. `["admin", "billing"]`); category is a grouping key (e.g. `"payments"`) for progressive discovery.

### ToolArgs, parsed arguments passed to callbacks

```rust
pub struct ToolArgs {
    pub params: serde_json::Value,  // JSON object from --key value flags
    pub stdin: Option<String>,      // pipeline input from prior command
}
```

Typed accessors: `param_str` / `param_i64` / `param_f64` / `param_bool`.

### Callbacks

```rust
pub type ToolCallback = Arc<dyn Fn(&ToolArgs) -> Result<String, String> + Send + Sync>;
pub type AsyncToolCallback = Arc<
    dyn Fn(ToolArgs) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync,
>;
```

Return stdout string on success, error message on failure. Async takes owned `ToolArgs` (future may outlive the borrow); register via `.async_tool_fn(def, cb)`. Sync and async mix freely in one `ScriptedTool`, internally `CallbackKind::Async`, `.await`-ed inside `ToolBuiltinAdapter::execute()` (already `async fn`).

### ToolImpl, unified tool unit

```rust
pub struct ToolImpl {
    pub def: ToolDef,
    pub exec: Option<AsyncToolExec>,
    pub exec_sync: Option<SyncToolExec>,
    pub sanitize_errors: bool,
}
```

Combines metadata with optional sync + async exec fns (`with_exec`, `with_exec_sync`). Implements `Builtin`, so registrable in both `Bash` (`.builtin()`) and `ScriptedTool`/`ScriptingToolSet` (`.tool()`). Async path prefers `exec`, falls back to `exec_sync`; sync path the reverse (blocking on `exec`).

When used directly as a `Builtin`, callback `Err(String)` values are sanitized by default to `"<tool>: callback failed\n"` before reaching script-visible stderr, matches `ScriptedTool`'s safe default and prevents leaking host-side secrets, paths, connection strings, or stack traces. Trusted deployments opt out with `.sanitize_errors(false)`.

Backward-compat aliases: `ToolCallback = SyncToolExec`, `AsyncToolCallback = AsyncToolExec`.

### ToolDefExtension, Bash extension for ToolDef-backed commands

Implements the shared `Extension` trait; registers a group of `ToolDef`/callback pairs into any `Bash` instance. Contributes: one builtin per tool, `help`, `discover`, plus `--help`, `--dry-run`, callback error sanitization, and invocation tracing shared with `ScriptedTool`. `ScriptedTool` builds its per-call logic-only shell by installing this extension, so plain `Bash` and `ScriptedTool` use one command adapter path.

Invocation tracing is isolated by default: every `ToolDefExtensionBuilder::build()` mints a fresh bounded trace log, and `Clone` copies command configuration into a new empty log rather than sharing trace state. Hosts that need traces after moving an extension into a `Bash` must call `ToolDefExtension::invocation_trace()` first and retain the returned `ToolDefInvocationTrace` handle. Do not share one trace handle across tenants.

### ToolRegistry, one dispatcher across runtimes

`ToolRegistry` owns each `ToolDef`, callback `Arc`, approval/policy hook, schema
validation, callback-error sanitization, deadline enforcement, and trace dispatch.
`ToolRegistry::install(builder)` installs the same registry as shell commands
and, when enabled, into the embedded Python and TypeScript external-function
bridges. No executor framework or second callback adapter is involved.

Dot-separated tool names become runtime namespaces. A definition named
`orders.list` is invoked as `orders.list --customer acme` in shell,
`tools.orders.list({"customer": "acme"})` in Python, and
`await tools.orders.list({customer: "acme"})` in TypeScript. Runtime discovery is
`tools.discover({"category": "orders"})`; shell retains `help` and `discover`.

Inputs from every surface are normalized to JSON and checked against the same
schema before policy or callback execution. The validator covers object/array
shape, required and unknown properties, scalar types, enums, and recursive
properties/items. Local JSON Pointer `$ref` targets are resolved from the root
schema at every level; unresolved, external, non-string, and cyclic references
fail closed. Callback output containing JSON returns structured runtime values;
other output remains a string.

`ToolCallRequest`, carried through `ExecOptions::extensions`, supplies tenant
identity and a request-local `ToolDefInvocationTrace`. The request scope crosses
Monty/ZapCode suspension through core's public `RuntimeCallContext` (a Tokio
task-local the Python/TypeScript builtins set for every run), never mutable
registry state. Shell commands read the same data from `BuiltinContext`
(`execution_extension`, `execution_budget`, `execution_capability`,
`remaining_deadline`). Decision: the registry uses only these public request
accessors, so it lives in the separate `bashkit-scripted-tool` crate
without core knowing about tools.
Policy sees name, parameters, tenant, and surface; callbacks read tenant/surface
from `ToolArgs`. A shared registry therefore shares callbacks and policy while
keeping request traces and tenant context isolated. Registry callback futures use
the shell execution deadline; timeout drops the future and returns exit 1.

ZapCode cannot snapshot function values nested in a `tools` object at an external
call. The TypeScript adapter therefore token-rewrites only executable
`tools.<namespace>.<method>(...)` access to validated hidden external names and
JSON-encodes the argument before suspension. Strings and comments are skipped.

### ContextVar propagation (Python)

Python callbacks (sync and async) automatically see `contextvars.ContextVar` values set by the caller at `execute()` / `execute_sync()` time:

1. Each Python surface owns one long-lived callback engine holding reusable machinery only: `ctx.run(...)` callback entry and one cached private asyncio loop for sync fallback.
2. Each `execute()` / `execute_sync()` call creates a fresh callback session snapshotting the caller's `contextvars` state.
3. `execute()` also captures the caller's active asyncio loop via `TaskLocals`, so async callbacks schedule back onto that loop.
4. `Bash` / `BashTool` pass callback context through lease-backed execution extensions, so persistent builtin adapters resolve request state without mutating shared runtime state and retained callback arguments fail after request revocation.
5. Sync callbacks invoke via `ctx.run(fn, params, stdin)`.
6. Async callbacks are created under `ctx.run(...)`; when run on the caller loop, the session owns the spawned Python tasks so cancellation only affects that execution's callbacks.
7. `execute_sync()` has no caller-owned loop, so async callbacks fall back to the engine's private loop on the worker thread. Sync support preserved, but loop-bound caller resources only work with `await execute()`.

Enables framework patterns like LangGraph's `get_stream_writer()` and FastAPI request-scoped state.

**Caveat:** `execute_sync()` must not be called from an async endpoint running on the same thread as a Python event loop; use `await execute()` instead.

### Flag parsing

Implementation and per-syntax precedence: `parse_flags` in `crates/bashkit-scripted-tool/src/tool_def.rs`. Rules:

- `--key value` and `--key=value` parse into a JSON object. Type coercion follows `input_schema` property types (`integer`, `number`, `boolean`, `string`, `array`, `object`); bare `--flag` is `true` when schema says boolean. Unknown flags (not in schema) stay strings, **unless** the schema sets `"additionalProperties": false`, in which case an unknown flag is an error naming the flags the schema does define. That is the same rule `ToolRegistry` applies to structured calls, so one schema describes one command on both surfaces. Decision: an open schema stays permissive because a `ToolDef` without `additionalProperties` is not asserting a closed argument set; a closed one means a typo (`--limti 10`) is a mistake, not an extra string property to pass through and silently drop.
- Bounded before callback execution: parsed flag value bytes capped at 64 KiB per command invocation; array-typed flags capped at 4096 items after JSON parsing, comma splitting, and repeated-invocation appends. Oversized input fails before allocating the full `ToolArgs.params`.
- Aggregate types resolve through `$ref`, `oneOf`/`anyOf`/`allOf` branches, nullable shorthand (`type: ["array","null"]`), and implicit signals (`items` ⇒ array, `properties` ⇒ object). When the resolved type is aggregate and the raw value starts `[` or `{`, it parses as JSON; on parse failure the original string is preserved so downstream serde validation produces the real error.
- Schema-driven shorthand for aggregate flags:
  - **Object via pairs**: `--flag key=value ...` collected into one object, terminating at the next `--flag` or end of args; keys matched against object-schema property names (unknown keys error); values coerced per nested property schema.
  - **Array of objects via repeated pair groups**: each `--flag <pairs...>` contributes one object; repeats append. Mixing JSON and pair forms across invocations is allowed, within one invocation rejected.
  - **Array of scalars**: single arg comma-split (`--tags a,b,c`); repeats append; JSON form still works.
- Help output (`usage_from_schema`) advertises both forms: `--server <json|key=value...>`, `--tags <json|a,b,c>`.

### ScriptedToolBuilder

Two arguments per tool: definition + callback. `.tool_fn()` sync, `.async_tool_fn()` async; plus `.locale()`, `.short_description()`, `.env()`, `.limits()`, `.compact_prompt()`. Full example: `crates/bashkit-scripted-tool/examples/scripted_tool.rs`.

Each execution starts a fresh shell and invocation log. Registries share the
immutable registered-tool catalog across executions and extension clones.
Each shell still builds its command adapters and help data from that catalog.
Invocation traces remain scoped to each execution or extension clone.

`.builtin(name, Box<dyn Builtin>)` registers a raw-argv builtin alongside the `ToolDef` tools, mirroring `BashBuilder::builtin` and `BashToolBuilder::builtin`. Stored as `Arc<dyn Builtin>` so one instance is reused by the fresh shell each `execute()` builds.

Why it exists: `parse_flags` is schema-driven and only understands `--key value`. Commands that need positionals, short flags, `--`, or parse-time required-argument checking cannot be expressed as a `ToolDef`, and before this the only workaround was to rebuild the shell on `Bash::builder()` downstream, which was not possible while the logic-only switch was `pub(crate)` (core now exposes the generic `BashBuilder::shell_features` / `builtin_filter` switches it is built from). Registering the builtin gives it `ctx.args` unparsed, so it can use [`ClapBuiltin`](../foundations/builtins.md) — the house parser for `Bash` builtins — inside a `ScriptedTool`. Example: `crates/bashkit-scripted-tool/examples/scripted_tool_clap_builtin.rs`.

Security posture is unchanged. The builtin runs in the same logic-only shell and gets the same rejecting filesystem, so it cannot reach a real file; the logic-only decision stays enforced by the profile, not by the builtin allowlist. Registration order is custom builtins first, `ToolDefExtension` second: `BashBuilder` keys custom builtins by name and later registrations win, so a custom builtin can never shadow a registered tool command, `help`, or `discover`. A custom builtin is otherwise ordinary trusted host code — whatever it reaches, the script reaches. Its fatal `Err(Error)` diagnostics cross the same `sanitize_errors` boundary as `ToolDef` callback errors: generic by default, raw only after explicit opt-out. Cancellation and resource-limit errors are preserved because callers need their categories for control flow.

### ToolBuiltinAdapter (internal)

Wraps a callback as a `Builtin`: parses `--key value` flags from `ctx.args` using the tool's schema, then calls the callback with `ToolArgs`.

### ScriptedTool

Implements the `Tool` trait. Each `execute()`: fresh logic-only `Bash`, callbacks registered via `Arc::clone`, run script, return `ToolResponse { stdout, stderr, exit_code }`. Reusable, multiple `execute()` calls share the same `Arc` callback instances.

The logic-only shell keeps: variables, arrays, functions, arithmetic, command substitution; `if`/`case`/`for`/`while`; pipelines, heredocs, here-strings; callback commands plus `help` and `discover`; stdin transforms (`jq`, `grep`, `sed`, `awk`, `sort`, `cut`, `tr`, `wc`, `head`, `tail`, `seq`, `expr`).

Rejected filesystem surfaces: file commands (`cat`, `ls`, `find`, `mkdir`, `rm`, `cp`, `mv`, `touch`, `chmod`, `ln`, `stat`, `source`, `.`); path execution (`/tmp/script.sh`, `$PATH` lookup); file redirection (`<`, `>`, `>>`, `&>`) except `/dev/null`; process substitution; file operands to dual-use tools, the internal filesystem rejects all real operations with `filesystem access disabled`.

Decision: core has no named restricted mode. The logic-only shell is assembled
in `scripted_tool/logic_only.rs` from public switches:
`ShellFeatures::none()` (file redirects except `/dev/null`, process
substitution, and script execution — path, `$PATH`, `source`/`.`, `exec`,
`bash`, `sh` — all off), `builtin_filter` with the default-builtin allowlist,
and a filesystem that rejects every call. Any embedder can build its own
restricted shell the same way; the interpreter only enforces the switches.

### Built-in `help` command

`help --list` (names + descriptions), `help <tool>` (usage), `help <tool> --json` (machine-readable: `name`, `description`, `input_schema`), lets LLMs discover enum values, required fields, etc. at runtime without loading all schemas into context.

### Compact prompt mode

`ScriptedToolBuilder::compact_prompt(true)` switches `system_prompt()` to tool names + one-liners, deferring full schemas to `help`. For large tool sets (50+). Default `false` (full schemas, backward compatible).

### Built-in `discover` command

`discover --categories | --category X | --tag Y | --search text`, each with optional `--json`. Tools need `tags`/`category` set via `ToolDef` to appear in filtered results.

### LLM integration

`system_prompt()` generates markdown with available tool commands, input schemas (when present), and usage tips, see the `Tool` impl in `crates/bashkit-scripted-tool/src/scripted_tool/execute.rs`.

### Shared context across callbacks

Standard Rust closure capture: clone an `Arc` (e.g. an authenticated client) into each closure; `Arc<Mutex<T>>` for mutable state. No API change needed.

### State across execute() calls

Each `execute()` creates a fresh Bash interpreter (security: clean sandbox per call). The LLM carries state via its context window. Callback-level persistence: `Arc` state captured in closures persists across `execute()` calls since the same callback instances are reused.

### Execution trace access

`take_last_execution_trace()` returns inner command invocations from the most recent `execute()`, observability/eval telemetry, not scoring. Entries record command name, kind (`tool` / `help` / `discover`), raw argv tokens, exit code.

### ScriptingToolSet, mode-controlled multi-tool wrapper

Wraps `ScriptedTool`; `tools()` returns one or two tools by `DiscoveryMode`:

| Mode | `tools()` returns | When to use |
|------|------------------|-------------|
| `Exclusive` (default) | 1 tool: `ScriptedTool` with full schemas | Only tool the LLM has |
| `WithDiscovery` | 2 tools: `ScriptedTool` (compact) + `DiscoverTool` (`{name}_discover`) | Alongside other tools, or large tool sets |

`ScriptingToolSet` does **not** implement `Tool` itself, call `tools()` for `Vec<Box<dyn Tool>>` and register each. In discovery mode the script tool gets a compact prompt (names only) and all builtins; the discover tool's prompt focuses on `discover`/`help` and shares the same inner `ScriptedTool`, so the LLM can explore schemas before writing scripts. Builder mirrors `ScriptedToolBuilder` plus `.with_discovery()`.

## Module location

`crates/bashkit-scripted-tool/src/tool_def.rs` (ToolDef, ToolArgs, ToolImpl, exec types, `parse_flags`), `crates/bashkit-scripted-tool/src/tool_registry.rs` (cross-runtime registry, `install`), and `crates/bashkit-scripted-tool/src/scripted_tool/` (builder, extension + builtins, logic-only profile, `Tool` impl, toolset). Re-exports in the crate's `lib.rs`.

## Example

`crates/bashkit-scripted-tool/examples/scripted_tool.rs`, e-commerce API demo using `ToolDef` + closures (no trait impls). Run: `cargo run -p bashkit-scripted-tool --example scripted_tool`.

## Test coverage

Unit tests in the module cover builder configuration, help/discover introspection, flag parsing and coercion, pipelines, multi-step orchestration, error handling/fallback, stdin piping, loops, env vars, Arc reuse and fresh-interpreter isolation across `execute()` calls, and shared `Arc`/`Arc<Mutex<T>>` context. Cross-runtime integration tests (`crates/bashkit-scripted-tool/tests/`, CI: `cargo test -p bashkit-scripted-tool --features python,typescript,jq`) cover registry success, schema rejection, policy denial, sanitized callback failure, timeout cancellation, discovery, callback identity, and tenant/trace isolation.

## Security

Inherits all bashkit sandbox guarantees: virtual filesystem (no host access), resource limits, no network unless explicitly configured. `ScriptedTool` further uses a disabled filesystem backend and a reduced builtin surface so scripts cannot use VFS storage or path-based script execution. Sub-tool callback implementations control their own security boundaries.
