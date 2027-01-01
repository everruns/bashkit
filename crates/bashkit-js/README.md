# @everruns/bashkit

Sandboxed bash interpreter for JavaScript and TypeScript. Native NAPI-RS bindings to the `bashkit` Rust core for Node.js, Bun, and Deno.

Homepage: [bashkit.sh](https://bashkit.sh)

## Features

- Sandboxed, in-process execution with a virtual filesystem
- Full bash syntax: variables, pipelines, redirects, loops, functions, and arrays
- 200+ built-in commands including `grep`, `sed`, `awk`, `jq`, `curl`, and `find`
- Sync and async execution APIs
- Direct VFS helpers, standalone `FileSystem` handles, and live mounts
- Cancellation support via `cancel()`
- Sticky cancellation recovery via `clearCancel()`
- Snapshot and restore support on `Bash`
- Outbound HTTP (`curl`/`wget`) behind a URL allowlist with transparent credential injection
- AI framework adapters for OpenAI, Anthropic, Vercel AI SDK, and LangChain

## Install

```bash
npm install @everruns/bashkit   # Node.js
bun add @everruns/bashkit       # Bun
deno add npm:@everruns/bashkit  # Deno
```

The native binary comes in a separate package for each platform, such as
`@everruns/bashkit-linux-x64-gnu`. They are optional dependencies, and the
package manager installs the one that fits. Keep optional dependencies on
(no `--omit=optional`), and install on the system that runs the code: a
`node_modules` copied from macOS into a Linux container has the wrong binary.

Use a patched, supported Node.js release. The October 2026 security minimums
are **22.23.4**, **24.22.1**, and **26.12.1** in their respective release lines;
keep taking subsequent upstream security updates. The package's `engines >=18`
is an ABI compatibility floor, not security support for EOL Node 18/20. The
Node 20 CI lane checks legacy compatibility only. Bashkit does not bundle Node.

## Quick Start

### Sync Execution

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash();

const result = bash.executeSync('echo "Hello, World!"');
console.log(result.stdout); // Hello, World!\n

bash.executeSync("X=42");
console.log(bash.executeSync("echo $X").stdout); // 42\n
```

### Async Execution

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash();

const result = await bash.execute('echo -e "banana\\napple\\ncherry" | sort');
console.log(result.stdout); // apple\nbanana\ncherry\n

await bash.execute('printf "data\\n" > /tmp/file.txt');
console.log((await bash.execute("cat /tmp/file.txt")).stdout); // data\n
```

### Live Output

```typescript
const bash = new Bash();

const result = await bash.execute(
  "for i in 1 2 3; do echo out-$i; echo err-$i >&2; done",
  {
    onOutput({ stdout, stderr }) {
      if (stdout) process.stdout.write(stdout);
      if (stderr) process.stderr.write(stderr);
    },
  },
);
```

`onOutput` is optional and fires during execution with chunk objects shaped like
`{ stdout, stderr }`. Chunks are not line-aligned or exact terminal interleaving, but
concatenating all callback chunks matches the final `ExecResult.stdout` and
`ExecResult.stderr`. The handler must be synchronous; Promise-returning
handlers are rejected. Do not call back into the same `Bash` / `BashTool`
instance from `onOutput` via `execute*`, `readFile`, `fs()`, or similar
same-instance APIs.

## Configuration

### BashOptions

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash({
  username: "agent",
  hostname: "sandbox",
  cwd: "/home/agent",
  env: { PROJECT: "bashkit" },
  maxCommands: 1000,
  maxLoopIterations: 10000,
  maxMemory: 10 * 1024 * 1024,
  timeoutMs: 30_000,
  maxExecCalls: 20_000, // session-wide execute() cap (default 1,000)
  mounts: [{ path: "/workspace", root: "./src", writable: true }],
  python: false,
});
```

## Virtual Filesystem

### Direct Methods on Bash and BashTool

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash();

bash.mkdir("/data", true);
bash.writeFile("/data/config.json", '{"debug":true}');
bash.appendFile("/data/config.json", "\n");

console.log(bash.readFile("/data/config.json"));
console.log(bash.exists("/data/config.json"));
console.log(bash.ls("/data"));
console.log(bash.glob("/data/*.json"));
```

`BashTool` exposes the same direct filesystem helpers.

### FileSystem Accessor

```typescript
import { Bash, FileSystem } from "@everruns/bashkit";

const source = new FileSystem();
source.writeFile("/org/repo/README.md", "hello\n");

const bash = new Bash();
bash.mount("/workspace", source);

console.log(bash.executeSync("cat /workspace/org/repo/README.md").stdout);
```

Call `bash.fs()` or `tool.fs()` when you need a live handle to the current interpreter filesystem. Use `new FileSystem()` or `FileSystem.real(...)` when you need a standalone mountable filesystem.

### Native Addon Interop

```typescript
import { Bash, FileSystem } from "@everruns/bashkit";
import { createFilesystem } from "filesystem-addon";

const imported = FileSystem.fromExternal(createFilesystem());

const bash = new Bash();
bash.mount("/workspace", imported);
console.log(bash.executeSync("ls /workspace").stdout);
```

`toExternal()` / `fromExternal()` exchange an opaque native `External` token for
the versioned stable ABI handle, so JavaScript cannot inspect or mutate native
handle bytes. Native addons should depend on `bashkit` with the `interop`
feature and use `bashkit::interop::fs`.

### Pre-Initialized Files

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash({
  files: {
    "/config.json": '{"key":"value"}',
    "/lazy.txt": () => "computed on first read",
  },
});

console.log(bash.readFile("/config.json"));

const asyncBash = await Bash.create({
  files: {
    "/async.txt": async () => "loaded asynchronously",
  },
});
```

### Real Filesystem Mounts

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash({
  mounts: [
    { path: "/docs", root: "./docs" },
    { path: "/workspace", root: "./src", writable: true },
  ],
});

console.log(bash.executeSync("ls /workspace").stdout);
```

### Live Mounts

```typescript
import { Bash, FileSystem } from "@everruns/bashkit";

const bash = new Bash();
const workspace = FileSystem.real("./src", {
  writable: true,
  allowedMountPaths: ["./src"],
});

bash.mount("/workspace", workspace);
console.log(bash.executeSync("ls /workspace").stdout);
bash.unmount("/workspace");
```

A script can read files up to 10 MB from a real directory. Pass `maxFileSize`
to `FileSystem.real()` to change that. A host path given to `new Bash({ mounts })`
or `bash.mount()` uses the `fsLimits.maxFileSize` of the `Bash`.

### Lazy Filesystems

`FileSystem.lazy()` loads a tree on demand from two callbacks, so a large
or remote tree (an object store, a git host, a database) never has to be
listed up front. A directory is listed the first time a script lists, stats
or opens something inside it, and a file is fetched the first time a script
reads it. It is built on the core Rust `LazyFs`, which Rust embedders use
directly through a `LazyProvider`.

```typescript
import { Bash, FileSystem } from "@everruns/bashkit";

const repo = FileSystem.lazy({
  // Return null/undefined for a directory that does not exist.
  readDir: async (path) =>
    (await store.list(path)).map((o) => ({
      name: o.name,
      type: o.isDir ? "dir" : "file",
      size: o.size, // optional: shown by stat / ls -l before the file is read
    })),
  // Return a string or Uint8Array, or null/undefined if missing.
  readFile: (path) => store.get(path),
});

const bash = new Bash();
bash.mount("/repo", repo);
await bash.execute("grep -rl TODO /repo/src"); // lists /, /src, then reads matches
```

- Paths are absolute within the lazy filesystem, so a mount at `/repo`
  passes `/src` for `/repo/src`.
- An error with a known `code`, such as `EACCES`, is that error for the command
  (`cat: /repo/x: Permission denied`). Of any other error the script sees the
  message, without paths and addresses.
- Results are cached per handle and shared by every instance that mounts it.
  Concurrent first reads of one path share one call, and missing paths are
  remembered. The cache is bounded by 100 MB and 10,000 files of content and
  1,000,000 directory entries, and evicts oldest entries first. Change the
  first two with `maxTotalBytes` and `maxFileCount` in
  `FileSystem.lazy(source, { fsLimits })`. There is no invalidation: create a
  new handle to see changes in the source.
- The filesystem is read-only. Scripts can only reach paths a parent listing
  declared, entry names follow the same rules as in-memory files (no `/`,
  `\`, control characters or bidi overrides), and files
  whose declared `size` exceeds the file limit (10 MB, or
  `fsLimits.maxFileSize`) fail with `File too large` without being fetched.
  Content that turns out larger is
  rejected after `readFile` returns it, so declare `size` when you know it.
- Callback errors reach the script as a short message with host paths and
  IPv4 addresses removed; stacks are never exposed. Other text (hostnames,
  credentials) passes through, so keep secrets out of error messages.
- Callbacks run on the JS event loop, so use `execute()` (with or without
  live output); reads there wait for the loop if it is busy. Synchronous
  access (`executeSync()`, `bash.readFile()`) to a path that is not cached
  yet fails with an error instead of deadlocking; so do `ctx.fs` reads in
  custom builtins and command callbacks, which run on the JS thread. Helper
  threads (sqlite's `-backend vfs`) never call back into JS either: they see
  only files a script has already read, otherwise sqlite reports an empty
  database. For sqlite, copy the database out first
  (`cp /repo/app.db /tmp/ && sqlite3 /tmp/app.db ...`), since sqlite on any
  read-only mount also fails to flush.
- `timeoutMs` bounds a pending callback. `cancel()` takes effect once pending
  callbacks settle. Each pending callback holds one of 10 process-wide
  callback slots (shared with custom builtins), so a callback that never
  settles, or ten callbacks that each wait on a nested `execute()` needing
  another lazy read, stall every callback until `timeoutMs`. A callback that
  awaits `execute()` on the same instance waits for itself until
  `timeoutMs`. Give slow callbacks their own timeouts.
- Lazy handles mount only through `bash.mount()`. `toExternal()` throws on
  the handle, and on `bash.fs()` and callback `ctx.fs` of an instance that
  has had a lazy mount (also after it is unmounted). Conversely, an instance
  whose filesystem was already exported (for example mounted into another
  instance with `other.mount(path, bash.fs())`) refuses lazy mounts.
- Use `files: { path: () => content }` for a small, fixed set of paths; it is
  resolved when the instance is created. Use `FileSystem.lazy()` when the
  layout itself should be loaded on demand.


### Host Filesystems

`FileSystem.host()` turns an object into a filesystem, writes included. Every
file operation of a script calls a method of the object; nothing is copied in
and nothing is cached. Use it for content that the host changes while scripts
run, or that scripts may change. For a large read-only tree, `FileSystem.lazy()`
needs fewer calls.

```typescript
import { Bash, FileSystem } from "@everruns/bashkit";

const notes = new Map([["a.txt", "alpha\n"]]);
const missing = () =>
  Object.assign(new Error("no such note"), { code: "ENOENT" });

const fs = FileSystem.host({
  stat(path) {
    if (path === "/") return { type: "dir" };
    const note = notes.get(path.slice(1));
    if (note === undefined) throw missing();
    return { type: "file", size: note.length };
  },
  readDir: () => [...notes.keys()].map((name) => ({ name, type: "file" })),
  read(path) {
    const note = notes.get(path.slice(1));
    if (note === undefined) throw missing();
    return note;
  },
  write: (path, bytes) => {
    notes.set(path.slice(1), new TextDecoder().decode(bytes));
  },
});

const bash = new Bash();
bash.mount("/notes", fs);
await bash.execute("echo beta >> /notes/a.txt; cat /notes/a.txt");
```

- `read`, `stat` and `readDir` are required, and each method may return its
  value or a `Promise`. Without `write` the filesystem is read-only. `mkdir`,
  `remove`, `rename`, `append`, `copy`, `symlink`, `readLink`, `chmod` and
  `exists` are optional. The same object works as `fs` of
  `@everruns/bashkit-wasm`, which needs `write`, `mkdir`, `remove` and `exists`
  as well.
- With `readRange(path, offset, size)`, files above 1 MiB are read in parts.
- An `Error` with a `code` such as `EACCES` is that error for the command.
- `read` may return at most `maxFileSize` bytes (`FileSystem.host(obj, {
  maxFileSize })`, default 10,000,000), and `readDir` at most `maxDirEntries`
  entries (default 100,000). A listing above that is an error, and a glob over
  it ends the script.
- The rules of lazy filesystems for `execute()`, helper threads, pending calls
  and `toExternal()` hold here too. A write that is pending when `timeoutMs`
  ends the command may still complete.

## MCP Servers as Files

The `mcp` option mounts MCP servers with the
[openai/mcpfs](https://github.com/openai/mcpfs) layout: tools are executables,
resources are files, and `search` finds both. Nothing connects until a script
touches the mount.

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash({
  mcp: [{ path: "/mcp", servers: [{ name: "crm", url: "https://crm.example/mcp", bearer: token }] }],
});
await bash.execute("/mcp/crm/search --tools contact");
```

Each server has exactly one of `url` (optional `bearer` or `headers`, injected by
the host so scripts never see them) or `request`, a function
`(method, params) => result | Promise<result>` for in-process servers.
`request` servers need `execute()`; `executeSync()` fails fast instead of
deadlocking. A `request` server can add `stream(method, params, { signal })`, an
async generator that pushes
[MCP Events](https://github.com/everruns/bashkit/blob/main/crates/bashkit/docs/mcpfs.md#events-from-a-host-callback)
to `/mcp/crm/events/<type>/subscribe`. `single: true` mounts one server at the root. `new BashTool({ mcp })`
adds a usage line to the system prompt. See the
[mcpfs guide](https://github.com/everruns/bashkit/blob/main/crates/bashkit/docs/mcpfs.md).

## Error Handling

```typescript
import { Bash, BashError } from "@everruns/bashkit";

const bash = new Bash();

try {
  bash.executeSyncOrThrow("exit 1");
} catch (err) {
  if (err instanceof BashError) {
    console.log(err.exitCode);
    console.log(err.stderr);
  }
}
```

## Cancellation

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash();

const running = bash.execute("sleep 60");
bash.cancel();
await running;

bash.clearCancel(); // preserve session/VFS state before reusing the instance
```

`cancel()` sets a sticky flag that causes future executions to fail with
`"execution cancelled"`. Call `clearCancel()` after the cancelled execution
has finished to reuse the same instance without losing shell or VFS state.
Use `reset()` only when you want to discard state entirely.

`BashTool` exposes the same `cancel()`, `clearCancel()`, and `reset()` methods.
For synchronous execution, `executeSync(...)` and `executeSyncOrThrow(...)`
also accept `{ signal }`.

Async `execute(...)` calls are serialized per instance and keep a bounded
backlog. If too many executions are already pending on one `Bash`, `BashTool`,
or `ScriptedTool`, the next async call rejects instead of retaining another
queued command string. Commands larger than `maxInputBytes` are rejected before
entering the async queue.

## BashTool

`BashTool` wraps the interpreter with tool-contract metadata for agent frameworks:

- `name`
- `version`
- `shortDescription`
- `description()`
- `help()`
- `systemPrompt()`
- `inputSchema()`
- `outputSchema()`

```typescript
import { BashTool } from "@everruns/bashkit";

const tool = new BashTool();

console.log(tool.name);
console.log(tool.inputSchema());

const result = tool.executeSync("echo hello");
console.log(result.stdout);
```

## ScriptedTool

Use `ScriptedTool` to register JavaScript callbacks as bash-callable tools:

```typescript
import { ScriptedTool } from "@everruns/bashkit/scripted";

const tool = new ScriptedTool({ name: "api" });
tool.addTool("get_user", "Fetch user by ID", (params) => {
  return JSON.stringify({ id: params.id, name: "Alice" });
});

const result = tool.executeSync("get_user --id 1 | jq -r '.name'");
console.log(result.stdout); // Alice
```

## Custom Builtins

Register JS callbacks as bash builtins that share the `Bash` / `BashTool`
instance's VFS, files created in one call persist across `execute()` calls.

```typescript
import { Bash } from "@everruns/bashkit";

// Constructor-time registration
const bash = new Bash({
  customBuiltins: {
    "get-order": (ctx) =>
      JSON.stringify({ id: ctx.argv[0], status: "shipped" }) + "\n",
  },
});

// Or post-construction (safe to call at any time — no interpreter rebuild)
bash.addBuiltin("greet", (ctx) => `hello ${ctx.argv[0] ?? "world"}\n`);

// Tool output flows through the shared VFS
await bash.execute("mkdir -p /scratch");
await bash.execute("get-order 42 > /scratch/order.json");
console.log((await bash.execute("cat /scratch/order.json")).stdout);
// {"id":"42","status":"shipped"}

bash.removeBuiltin("greet"); // when you no longer need it
```

Callbacks can be sync (`string` return) or async (`Promise<string>`). Both
are awaited uniformly by the Rust side. Exceptions / rejections become
stderr with exit code 1.

```typescript
const bash = new Bash({
  customBuiltins: {
    fetch: async (ctx) => {
      const data = await fetchSomething(ctx.argv[0]);
      return JSON.stringify(data) + "\n";
    },
    fail: () => {
      throw new Error("nope"); // → stderr, exit 1
    },
  },
});
```

The callback receives a `BuiltinContext`:

- `name: string`, command name as invoked
- `argv: string[]`, arguments (not including the command name)
- `stdin: string | null`, piped input, or `null` if no pipe
- `env: Record<string, string>`, environment variables (only exported names)
- `cwd: string`, current working directory
- `fs: FileSystem`, live handle to the instance's virtual filesystem
- `http: ShellHttpClient | null`, the shell's own HTTP client, `null` without `network`

`ctx.http.fetch(url, init)` keeps to the shell's allowlist and gives a standard
`Response`. `ctx.fetch` is Node's global `fetch` with the abort signal wired in,
and applies none of the `network` options.

`ctx.fs` is the same VFS the executing script sees: reads observe earlier
script writes, and writes are visible to subsequent commands. It inherits
mounts and read-only configuration.

```typescript
const bash = new Bash({
  customBuiltins: {
    head10: (ctx) =>
      ctx.fs.readFile(ctx.argv[0]).split("\n").slice(0, 10).join("\n") + "\n",
  },
});
await bash.execute("head10 /var/log/app.log");
```

Override precedence: shell function > POSIX special builtin > custom builtin

> baked-in builtin > `PATH`. Custom builtins can override baked-in commands
> (e.g. wrap `cat`), but shell functions defined in the script still win.

Custom builtins survive `reset()`. They are host-side configuration and **not**
part of a snapshot: pass `customBuiltins` again to `fromSnapshot()`, or register
the same names before `restoreSnapshot()`.

Use `execute()` (async). If the script invokes a custom builtin under
`executeSync()` the builtin fails fast with exit code 1 and stderr
`"<name>: custom builtins require execute() (async). ..."` instead of
deadlocking, the JS event loop is blocked while the synchronous call is
in flight, so the underlying `Promise<string>` callback could never run.

## Add-on Commands

`git`, `mk` of markkit (documents to Markdown), `fetchkit` (web pages to Markdown) and
`llm` (language models) are packages of their own, each with its own native binary:

```bash
npm install @everruns/bashkit-git @everruns/bashkit-markkit
```

```typescript
import { Bash } from "@everruns/bashkit";
import { git } from "@everruns/bashkit-git";
import { markkit } from "@everruns/bashkit-markkit";

const author = { name: "Agent", email: "agent@example.com" };
const bash = new Bash({ commands: [git({ author }), markkit()] });
bash.executeSync(`
  git init -q repo && cd repo
  mk extract ../report.pdf --file > report.md
  git add . && git commit -m "Add the report"
`);
```

A shell has a command only if you pass it in `commands`. It uses that shell's
files, pipes, network allowlist and limits, and works with `executeSync()`.
Setup for all of them: [Optional commands](../../docs/optional-commands.md#node-add-ons).

## Script Analysis

`analyze()` reports what a script statically refers to, commands, arguments,
redirect targets, function definitions, without running it. Use it to decide
whether a model-produced command needs user approval.

```typescript
const analysis = bash.analyze("cat notes.txt | grep -i todo > out.txt");

analysis.commandNames;          // ["cat", "grep"]
analysis.commands[1].args;      // ["-i", "todo"]
analysis.redirects[0].path;     // "out.txt"
analysis.redirects[0].isWrite;  // true
analysis.isOpaque;              // false
```

Words that are not fully literal report `null`, never a partial string:

```typescript
const a = bash.analyze('rm "$target" /tmp/fixed');
a.commands[0].args; // [null, "/tmp/fixed"]
```

**Advisory only.** Static analysis cannot see through dynamic dispatch, `eval`
(also behind `builtin`/`command`), `trap` actions, aliases, or prompt strings.
Those set `isOpaque`, and an allowlist check must consult it, `c=rm; $c -rf /data` contains no disallowed command name:

```typescript
const READ_ONLY = new Set(["ls", "cat", "head", "grep", "wc", "echo"]);

function safeToRun(script: string): boolean {
  let analysis;
  try {
    analysis = bash.analyze(script);   // throws if the script does not parse
  } catch {
    return false;
  }
  if (analysis.isOpaque) return false;
  return analysis.commands.every(
    (c) => c.isAssignmentOnly || (c.name != null && READ_ONLY.has(c.name)),
  );
}
```

Commands inside `$(…)`, loops, branches, and function bodies are reported too,
each tagged with `context` (`"direct"`, `"substitution"`, `"function_body"`), so
`echo $(rm -rf /)` never looks like a bare `echo`. Enforcement stays with the
builtin registry, the network allowlist, and the mount policy.

## Snapshot / Restore

State snapshots are available on both `Bash` and `BashTool` instances.

Security: unkeyed `Bash` snapshots use a public corruption-detection digest and
are forgeable. Use `hmacKey` whenever snapshot bytes cross a trust boundary
(network, user uploads, shared storage). `BashTool` snapshots require `hmacKey`
because they include tool session state, VFS contents, and counters that may be
restored in multi-tenant agent services.

```typescript
import { Bash, BashTool } from "@everruns/bashkit";

const bash = new Bash({ username: "agent", maxCommands: 100 });
await bash.execute(
  "export BUILD_ID=42; mkdir -p /workspace && cd /workspace && echo ready > state.txt",
);

const snapshot = bash.snapshot();
const shellOnly = bash.snapshot({ excludeFilesystem: true });
const promptOnly = bash.snapshot({
  excludeFilesystem: true,
  excludeFunctions: true,
});

const secretKey = Buffer.from(process.env.BASHKIT_SNAPSHOT_KEY!, "hex");
const keyedSnapshot = bash.snapshotKeyed(secretKey);
const keyedRestored = Bash.fromSnapshotKeyed(keyedSnapshot, secretKey);

const restored = Bash.fromSnapshot(snapshot);
console.log((await restored.execute("echo $BUILD_ID")).stdout); // 42\n

restored.reset();
restored.restoreSnapshot(snapshot);
restored.restoreSnapshot(shellOnly);
restored.restoreSnapshotKeyed(keyedSnapshot, secretKey);
console.log(restored.executeSync("pwd").stdout); // /workspace\n

const tool = new BashTool({ username: "agent", maxCommands: 5 });
tool.executeSync("export TOOL_STATE=ready");

const hmacKey = new TextEncoder().encode(process.env.SNAPSHOT_SECRET!);
const toolSnapshot = tool.snapshot({ hmacKey });
const toolShellOnly = tool.snapshot({ excludeFilesystem: true, hmacKey });
const restoredTool = BashTool.fromSnapshot(
  toolSnapshot,
  {
    username: "agent",
    maxCommands: 5,
  },
  { hmacKey },
);

console.log(restoredTool.executeSync("echo $TOOL_STATE").stdout); // ready\n
restoredTool.restoreSnapshot(toolShellOnly, { hmacKey });
```

## Network

Outbound HTTP (`curl` / `wget`) is disabled by default. Enable it with the
`network` option, which requires either an explicit URL allowlist or
`allowAll: true`:

```typescript
const bash = new Bash({
  network: {
    allow: ["https://api.example.com/**"],
    blockPrivateIps: true, // default
    timeoutMs: 60_000, // longest single request (default 30 s, at most 10 min)
    maxResponseBytes: 50_000_000, // largest single answer (default 10 MiB)
  },
});

await bash.execute("curl https://api.example.com/users"); // allowed
await bash.execute("curl https://evil.example.org"); // denied: not in allowlist
```

### Credential Injection

Attach credentials to matching requests without exposing them to scripts:

```typescript
const bash = new Bash({
  network: {
    allow: ["https://api.example.com/**"],
    // Direct injection — the script never sees the secret.
    credentials: [
      {
        pattern: "https://api.example.com/**",
        kind: "bearer",
        token: process.env.API_TOKEN!,
      },
    ],
    // Placeholder mode — the script sees an opaque `bk_placeholder_...`
    // value in $MY_TOKEN; it is swapped for the real secret on the wire.
    credentialPlaceholders: [
      {
        env: "MY_TOKEN",
        pattern: "https://api.example.com/**",
        kind: "header",
        name: "X-Api-Key",
        value: process.env.API_KEY!,
      },
    ],
  },
});
```

Credential kinds: `"bearer"` (requires `token`), `"header"` (requires
`name` + `value`), `"headers"` (requires `headers: Array<{ name, value }>`).

## Framework Integrations

### OpenAI

```typescript
import { bashTool } from "@everruns/bashkit/openai";

const bash = bashTool();
```

### Anthropic

```typescript
import { bashTool } from "@everruns/bashkit/anthropic";

const bash = bashTool();
```

### Vercel AI SDK

```typescript
import { bashTool } from "@everruns/bashkit/ai";

const bash = bashTool();
```

### LangChain

```typescript
import {
  createBashTool,
  createScriptedTool,
} from "@everruns/bashkit/langchain";
```

## API Reference

### Bash

- `new Bash(options?)`
- `Bash.create(options?)`
- `executeSync(commands, options?)`
- `execute(commands, options?)`
- `executeSyncOrThrow(commands, options?)`
- `executeOrThrow(commands, options?)`
- `cancel()`
- `clearCancel()`
- `reset()`
- `addBuiltin(name, callback)` / `removeBuiltin(name)`, register/unregister persistent JS builtins
- `addCommand(name, callback)`, register a streaming command that reads and writes chunks
- `setEnv(key, value)`
- `snapshot(options?)` / `snapshotKeyed(key, options?)`
- `restoreSnapshot(data, options?)` / `restoreSnapshotKeyed(data, key)`
- `Bash.fromSnapshot(data, options?)` / `Bash.fromSnapshotKeyed(data, key)`
- `commit(options?)` / `checkout(...)` / `capabilities()`, snapshot history (see [Snapshotting](https://github.com/everruns/bashkit/blob/main/docs/snapshotting.md))
- Direct VFS helpers: `readFile`, `writeFile`, `appendFile`, `mkdir`, `remove`, `exists`, `stat`, `lstat`, `chmod`, `symlink`, `readLink`, `readDir`, `ls`, `glob`, `mount`, `unmount`, `fs`
- `shellState()`, lightweight inspection snapshot (variables, env, cwd, arrays, aliases, traps)
- `analyze(script)`, static, pre-execution introspection (see [Script Analysis](#script-analysis))

### BashTool

- All execution, cancellation (`cancel()`, `clearCancel()`), reset, custom builtins, snapshot, restore, and direct VFS helpers from `Bash`
- Tool metadata: `name`, `version`, `shortDescription`
- `snapshot({ hmacKey, ...options })`
- `restoreSnapshot(data, { hmacKey })`
- `BashTool.fromSnapshot(data, options?, { hmacKey })`
- `description()`
- `help()`
- `systemPrompt()`
- `inputSchema()`
- `outputSchema()`

### ScriptedTool

- `new ScriptedTool(options)`
- `addTool(name, description, callback, schema?)`
- `executeSync(script)`
- `execute(script)`
- `executeSyncOrThrow(script)`
- `executeOrThrow(script)`
- `env(key, value)`
- `toolCount()`

### BashOptions

- `username?: string`
- `hostname?: string`
- `cwd?: string`, initial working directory (avoids a leading `cd`)
- `env?: Record<string, string>`, initial environment variables (avoids an `export` prelude)
- `maxCommands?: number`
- `maxLoopIterations?: number`, per loop
- `maxTotalLoopIterations?: number`, over all loops of a call
- `maxExecCalls?: number`, session-wide cap on `execute*()` calls per instance (default 1,000; snapshots carry the count, `reset()` clears it)
- `maxSessionCommands?: number`, session-wide cap on commands across calls (default 100,000)
- `maxMemory?: number`
- `maxInputBytes?: number`
- `maxLiveIntermediateBytes?: number`, working memory of the commands
- `fsLimits?: FsLimits`, filesystem quotas over the profile's: `maxTotalBytes`, `maxFileSize`, `maxFileCount`, `maxDirCount`, `maxPathDepth`, `maxFilenameLength`, `maxPathLength`
- `readonlyFilesystem?: boolean`, deny every change after `files` and `mounts` are applied
- `timeoutMs?: number`, execution timeout; also the limit of each embedded Python, TypeScript and SQLite run (default 30 s)
- `files?: Record<string, string | (() => string) | (() => Promise<string>)>`
- `mounts?: Array<{ path: string; root: string; writable?: boolean }>`
- `allowedMountPaths?: string[]`, host path prefixes that mounts may use
- `python?: boolean`
- `pythonImports?: boolean`, let embedded Python import local `.py` files
- `sqlite?: boolean`, opt into embedded SQLite
- `externalFunctions?: string[]`, Python host function names
- `externalHandler?: ExternalHandler`, sync/async Python dispatcher `(name, args, kwargs, { signal })`
- `typescript?: boolean`, opt into embedded TypeScript (`ts`/`node`/`deno`/`bun`)
- `typescriptExternalFunctions?: string[]`
- `typescriptExternalHandler?: TypeScriptExternalHandler`, dispatcher `(name, args, { signal })`

- `customBuiltins?: Record<string, (ctx: BuiltinContext) => string | Promise<string>>`, JS callbacks registered as bash builtins (see [Custom Builtins](#custom-builtins))
- `commands?: AddOnCommand[] | Record<string, CommandCallback | AddOnCommand>`, commands of [add-on packages](#add-on-commands), and streaming commands as with `addCommand`
- `mcp?: McpMountConfig[]`, MCP servers mounted as files (see [MCP Servers as Files](#mcp-servers-as-files))
- `profile?: ExecutionProfileName`, preset of the limits above
- `network?: NetworkOptions`, outbound HTTP configuration (see [Network](#network))

Host calls require asynchronous `execute()`. See the [host function guide](../../docs/start-node.md#python-and-typescript-host-functions) for JSON values, caller context, cancellation and reentry rules.

### ScriptAnalysis

Returned by `analyze(script)`.

- `commands: AnalyzedCommand[]`, every simple command, in source order
- `redirects: AnalyzedRedirect[]`, `{ path: string | null, mode: "read" | "write" | "append", isWrite: boolean }`
- `functions: string[]`, function names the script defines
- `commandNames: string[]`, distinct statically known names, first-seen order
- `hasDynamicCommands: boolean` / `hasInterpreterReentry: boolean` / `hasCommandSubstitution: boolean` / `truncated: boolean`
- `isOpaque: boolean`, the script hides work; allowlist checks must treat this as "ask"

`AnalyzedCommand`: `{ name: string | null, args: Array<string | null>, context: "direct" | "substitution" | "function_body", assignments: string[], isAssignmentOnly: boolean }`

### BuiltinContext

- `name: string`, command name as invoked
- `argv: string[]`, arguments (not including the command name)
- `stdin: string | null`, piped input, `null` if no pipe
- `env: Record<string, string>`, exported environment variables
- `cwd: string`, current working directory
- `fs: FileSystem`, live handle to the instance's virtual filesystem
- `http: ShellHttpClient | null`, the shell's own HTTP client, `null` without `network`

### ExecuteOptions

- `signal?: AbortSignal`
- `onOutput?: (chunk: { stdout: string; stderr: string }) => void`

### ExecResult and BashError

- `ExecResult.stdout`
- `ExecResult.stderr`
- `ExecResult.exitCode`
- `ExecResult.error`
- `ExecResult.success`
- `ExecResult.stdoutTruncated`
- `ExecResult.stderrTruncated`
- `BashError.exitCode`
- `BashError.stderr`

## Platform Support

| OS      | Architecture        |
| ------- | ------------------- |
| macOS   | `x86_64`, `aarch64` |
| Linux   | `x86_64`, `aarch64` |
| Windows | `x86_64`            |

Linux needs glibc, so Alpine Linux is not supported.

This package is a native addon, so it does not load in browsers or edge
runtimes. Use
[`@everruns/bashkit-wasm`](https://www.npmjs.com/package/@everruns/bashkit-wasm)
there.

## How It Works

The JavaScript package wraps the Rust `bashkit` interpreter through NAPI-RS bindings. Commands execute in-process against a virtual filesystem, with the Rust core enforcing parsing, execution, and resource limits while the JS wrapper exposes a TypeScript-friendly API and framework adapters.

## Part of Everruns

Bashkit is part of the [Everruns](https://github.com/everruns) ecosystem. See the [bashkit monorepo](https://github.com/everruns/bashkit) for the Rust core, the Python package (`bashkit`), and related tooling.

## License

MIT
