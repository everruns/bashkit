# TypeScript API reference

Auto-generated reference for the [`@everruns/bashkit`](https://www.npmjs.com/package/@everruns/bashkit) npm package. Reflects the latest published release.

> Install with `npm install @everruns/bashkit`. See the [Embedding guide](/docs/embedding/) and [LLM tools guide](/docs/llm-tools/) for task-oriented walkthroughs.

## Bash

Core bash interpreter with virtual filesystem.

State persists between calls — files created in one `execute()` are
available in subsequent calls.

```typescript
import { Bash } from '@everruns/bashkit';

const bash = new Bash();
const result = bash.executeSync('echo "Hello, World!"');
console.log(result.stdout); // Hello, World!\n
```

### Constructor

```typescript
new Bash(options?: BashOptions): Bash
```

### `addBuiltin`

```typescript
bash.addBuiltin(name: string, callback: BuiltinCallback): void
```

Register a JS callback as a custom bash builtin.

The callback receives a `BuiltinContext` and returns the stdout to
emit. Sync (`string`) and async (`Promise<string>`) returns are both
supported. Exceptions become stderr + exit code 1.

Safe to call at any time — the new builtin is visible to the next
`execute*()` invocation with no interpreter rebuild or VFS disturbance.
Survives `reset()`.

### `addCommand`

```typescript
bash.addCommand(name: string, command: AddOnCommand | CommandCallback): void
```

Register a live command with async byte I/O and separate exit status.

### `analyze`

```typescript
bash.analyze(script: string): ScriptAnalysis
```

Analyze a script without running it.

Parses `script` with this instance's parser limits and reports the
commands, redirect targets, and function definitions it statically refers
to. Nothing is executed and no instance state changes.

Intended for permission prompts and audit logging. **Advisory only** —
static analysis cannot see through dynamic dispatch, `eval`, functions, or
aliases, so check `isOpaque` before treating an allowlist match as safe.

```typescript
const analysis = bash.analyze("cat notes.txt | grep -i todo");
if (!analysis.isOpaque && analysis.commandNames.every(isReadOnly)) {
  await bash.execute(script);
}
```

### `appendFile`

```typescript
bash.appendFile(path: string, content: string): void
```

Append content to a file.

### `cancel`

```typescript
bash.cancel(): void
```

Cancel the currently running execution.

### `capabilities`

```typescript
bash.capabilities(): CapabilityFingerprint
```

Fingerprint this instance's environment.

Compare against `snapshotCapabilities(...)` to tell whether a stored commit
will pass a given checkout policy before attempting the restore.

### `checkout`

```typescript
bash.checkout(commitId: string, objects: Record<string, Uint8Array<ArrayBufferLike>>, policy?: CheckoutPolicy): void
```

Restore the state a commit describes, pulling objects from a store.

This is how rewinds and forks work: check out any commit, tip or not.
Nothing is mutated if the checkout fails.

### `chmod`

```typescript
bash.chmod(path: string, mode: number): void
```

Change file permissions (octal mode, e.g. 0o755).

### `clearCancel`

```typescript
bash.clearCancel(): void
```

Clear the cancellation flag so subsequent executions proceed normally.

Call this after `cancel()` once the in-flight execution has finished and
you want to reuse the same instance without discarding shell or VFS state.

### `commit`

```typescript
bash.commit(options?: CommitOptions): PackedCommit
```

Capture state as a content-addressed commit for session history.

Returns the objects to persist and the commit id to remember. Pass the ids
your store already holds via `options.have` to keep consecutive commits
incremental — unchanged files then cost a hash reference instead of a copy.

A fork is a commit whose parent is not the branch tip: pass any earlier
commit id in `options.parents`.

```ts
const store: Record<string, Buffer> = {};
const first = bash.commit();
Object.assign(store, first.objects);

await bash.execute("echo more >> /log.txt");
const second = bash.commit({ parents: [first.id], have: Object.keys(store) });
```

### `execute`

```typescript
bash.execute(commands: string, options?: ExecuteOptions): Promise<ExecResult>
```

Execute bash commands asynchronously, returning a Promise.

Non-blocking for the Node.js event loop.
If `onOutput` is provided, it receives chunk objects with `{ stdout, stderr }`
during execution. Chunks are not line-aligned. The callback must be
synchronous; Promise-returning handlers are rejected. Do not re-enter the
same instance from `onOutput` via `execute*`, `readFile`, `fs()`, etc.

```typescript
const result = await bash.execute('echo hello');
console.log(result.stdout); // hello\n
```

### `executeOrThrow`

```typescript
bash.executeOrThrow(commands: string, options?: ExecuteOptions): Promise<ExecResult>
```

Execute bash commands asynchronously. Throws `BashError` on non-zero exit.

### `executeSync`

```typescript
bash.executeSync(commands: string, options?: ExecuteOptions): ExecResult
```

Execute bash commands synchronously and return the result.

If `signal` is provided, the execution will be cancelled when the signal
is aborted. If `onOutput` is provided, it receives chunk objects with
`{ stdout, stderr }` during execution. Chunks are not line-aligned. The callback must be
synchronous; Promise-returning handlers are rejected. Do not re-enter the
same instance from `onOutput` via `execute*`, `readFile`, `fs()`, etc.

### `executeSyncOrThrow`

```typescript
bash.executeSyncOrThrow(commands: string, options?: ExecuteOptions): ExecResult
```

Execute bash commands synchronously. Throws `BashError` on non-zero exit.

### `exists`

```typescript
bash.exists(path: string): boolean
```

Check if a path exists in the virtual filesystem.

### `fs`

```typescript
bash.fs(): FileSystem
```

Get a FileSystem handle for direct VFS operations.

### `glob`

```typescript
bash.glob(pattern: string): string[]
```

Find files matching a name pattern. Returns absolute paths.

### `ls`

```typescript
bash.ls(path?: string): string[]
```

List entry names in a directory. Returns empty array if directory does not exist.

### `lstat`

```typescript
bash.lstat(path: string): { created: number; fileType: string; mode: number; modified: number; size: number }
```

Like `stat`, but a symlink reports itself (`fileType: "symlink"`).

### `mkdir`

```typescript
bash.mkdir(path: string, recursive?: boolean): void
```

Create a directory. If recursive is true, creates parents as needed.

### `mount`

```typescript
bash.mount(vfsPath: string, fs: FileSystem, readOnly?: boolean): void
```

Mount either a host directory or a FileSystem into the VFS.

With `readOnly=true` a FileSystem is wrapped in `ReadOnlyFs`: reads keep
working while mutations (and `chmod`) fail at the host layer, so
sandboxed code cannot rewrite the mounted tree. This is host-enforced
protection — POSIX mode bits remain metadata-only and are not enforced.
Recorded, so `reset()` replays the protection. Default mounts writable.

### `readDir`

```typescript
bash.readDir(path: string): ({ metadata: { created: number; fileType: string; mode: number; modified: number; size: number }; name: string })[]
```

List directory entries with metadata.

### `readFile`

```typescript
bash.readFile(path: string): string
```

Read a file from the virtual filesystem as a UTF-8 string.

### `readLink`

```typescript
bash.readLink(path: string): string
```

Read the target of a symbolic link.

### `remove`

```typescript
bash.remove(path: string, recursive?: boolean): void
```

Remove a file or directory. If recursive is true, removes contents.

### `removeBuiltin`

```typescript
bash.removeBuiltin(name: string): void
```

Remove a previously registered custom builtin.

### `reset`

```typescript
bash.reset(): void
```

Reset interpreter to fresh state, preserving configuration.

### `restoreSnapshot`

```typescript
bash.restoreSnapshot(data: Uint8Array, options?: SnapshotOptions): void
```

Restore interpreter state from a previously captured snapshot.
Preserves current configuration (limits, builtins) but replaces
shell state and VFS contents.

### `restoreSnapshotKeyed`

```typescript
bash.restoreSnapshotKeyed(data: Uint8Array, key: Uint8Array): void
```

Restore interpreter state from a HMAC-protected snapshot.

### `setEnv`

```typescript
bash.setEnv(key: string, value: string): void
```

Set an exported environment variable on the live interpreter.

The env counterpart to runtime `Bash.mount` — usable after
construction, so a reusable setup bundle (mount + env + builtins) can be
applied to an existing instance instead of only through
`BashOptions`. Scripts see it as `$NAME`; child contexts see it in
`env`. A later script assignment wins.

Survives `reset()`, like `customBuiltins` and unlike env a *script*
exported: only host-set values are replayed on rebuild.

```typescript
const bash = new Bash();
bash.mount("/skills/my-skill", skillFs);
bash.setEnv("SKILL_PATH", "/skills/my-skill");
await bash.execute('cat "$SKILL_PATH/SKILL.md"');
```

### `shellState`

```typescript
bash.shellState(): ShellState
```

Capture a lightweight snapshot of shell state (variables, env, cwd,
arrays, aliases, traps) for inspection — e.g. prompt rendering or
debugging. Function definitions are omitted; use `snapshot()` for full
state capture/restore.

### `snapshot`

```typescript
bash.snapshot(options?: SnapshotOptions): Uint8Array
```

Serialize interpreter state (variables, VFS, counters) to a Uint8Array.

Use `hmacKey` when snapshots are stored outside the current trust boundary
(network, user uploads, shared storage). Without `hmacKey`, the snapshot
digest only detects accidental corruption and is forgeable.

```typescript
const bash = new Bash();
await bash.execute("x=42");
const snapshot = bash.snapshot();
// persist snapshot...
const bash2 = Bash.fromSnapshot(snapshot);
const r = await bash2.execute("echo $x"); // "42\n"
```

### `snapshotKeyed`

```typescript
bash.snapshotKeyed(key: Uint8Array, options?: SnapshotOptions): Uint8Array
```

Serialize interpreter state with HMAC-SHA256 using a caller-provided key.
Use for snapshots crossing trust boundaries.

### `stat`

```typescript
bash.stat(path: string): { created: number; fileType: string; mode: number; modified: number; size: number }
```

Get metadata for a path (fileType, size, mode, timestamps), following symlinks.

### `symlink`

```typescript
bash.symlink(target: string, link: string): void
```

Create a symbolic link pointing to target.

### `unmount`

```typescript
bash.unmount(vfsPath: string): void
```

Unmount a previously mounted filesystem.

### `writeFile`

```typescript
bash.writeFile(path: string, content: string): void
```

Write a string to a file in the virtual filesystem.

### `create`

```typescript
Bash.create(options?: BashOptions): Promise<Bash>
```

Create a Bash instance with support for async file providers.

Use this instead of `new Bash()` when file values are async functions.

```typescript
const bash = await Bash.create({
  files: {
    "/data/remote.json": async () => await fetchData(),
  }
});
```

### `fromSnapshot`

```typescript
Bash.fromSnapshot(data: Uint8Array, snapshotOptions?: SnapshotOptions, options?: BashOptions): Bash
```

Create a new Bash instance from a snapshot.

```typescript
const snapshot = existingBash.snapshot();
const restored = Bash.fromSnapshot(snapshot);
```

### `fromSnapshotKeyed`

```typescript
Bash.fromSnapshotKeyed(data: Uint8Array, key: Uint8Array, options?: BashOptions): Bash
```

Create a new Bash instance from a HMAC-protected snapshot.

## BashTool

Bash interpreter with tool-contract metadata.

Use this when integrating with AI frameworks that need tool definitions.

```typescript
import { BashTool } from '@everruns/bashkit';

const tool = new BashTool();
console.log(tool.name);           // "bashkit"
console.log(tool.inputSchema());  // JSON schema string
console.log(tool.help());         // Markdown help document

const result = tool.executeSync('echo hello');
console.log(result.stdout);       // hello\n
```

### Constructor

```typescript
new BashTool(options?: BashOptions): BashTool
```

### `name`

```typescript
name: string
```

Tool name.

### `shortDescription`

```typescript
shortDescription: string
```

Short description.

### `version`

```typescript
version: string
```

Tool version.

### `addBuiltin`

```typescript
bashTool.addBuiltin(name: string, callback: BuiltinCallback): void
```

Register a JS callback as a custom builtin. See `Bash.addBuiltin`.

### `addCommand`

```typescript
bashTool.addCommand(name: string, command: AddOnCommand | CommandCallback): void
```

Register a live command with async byte I/O and separate exit status.

### `analyze`

```typescript
bashTool.analyze(script: string): ScriptAnalysis
```

Analyze a script without running it.

Parses `script` with this instance's parser limits and reports the
commands, redirect targets, and function definitions it statically refers
to. Nothing is executed and no instance state changes.

Intended for permission prompts and audit logging. **Advisory only** —
static analysis cannot see through dynamic dispatch, `eval`, functions, or
aliases, so check `isOpaque` before treating an allowlist match as safe.

```typescript
const analysis = bash.analyze("cat notes.txt | grep -i todo");
if (!analysis.isOpaque && analysis.commandNames.every(isReadOnly)) {
  await bash.execute(script);
}
```

### `appendFile`

```typescript
bashTool.appendFile(path: string, content: string): void
```

Append content to a file.

### `cancel`

```typescript
bashTool.cancel(): void
```

Cancel the currently running execution.

### `chmod`

```typescript
bashTool.chmod(path: string, mode: number): void
```

Change file permissions (octal mode, e.g. 0o755).

### `clearCancel`

```typescript
bashTool.clearCancel(): void
```

Clear the cancellation flag so subsequent executions proceed normally.

Call this after `cancel()` once the in-flight execution has finished and
you want to reuse the same instance without discarding shell or VFS state.

### `description`

```typescript
bashTool.description(): string
```

Token-efficient tool description.

### `execute`

```typescript
bashTool.execute(commands: string, options?: ExecuteOptions): Promise<ExecResult>
```

Execute bash commands asynchronously, returning a Promise.

If `onOutput` is provided, it must be synchronous; Promise-returning
handlers are rejected. Do not re-enter the same instance from `onOutput`
via `execute*`, `readFile`, `fs()`, etc.

### `executeOrThrow`

```typescript
bashTool.executeOrThrow(commands: string, options?: ExecuteOptions): Promise<ExecResult>
```

Execute bash commands asynchronously. Throws `BashError` on non-zero exit.

### `executeSync`

```typescript
bashTool.executeSync(commands: string, options?: ExecuteOptions): ExecResult
```

Execute bash commands synchronously and return the result.

If `onOutput` is provided, it must be synchronous; Promise-returning
handlers are rejected. Do not re-enter the same instance from `onOutput`
via `execute*`, `readFile`, `fs()`, etc.

### `executeSyncOrThrow`

```typescript
bashTool.executeSyncOrThrow(commands: string, options?: ExecuteOptions): ExecResult
```

Execute bash commands synchronously. Throws `BashError` on non-zero exit.

### `exists`

```typescript
bashTool.exists(path: string): boolean
```

Check whether a path exists in the virtual filesystem.

### `fs`

```typescript
bashTool.fs(): FileSystem
```

Get a FileSystem handle for direct VFS operations.

### `glob`

```typescript
bashTool.glob(pattern: string): string[]
```

Find files matching a name pattern. Returns absolute paths.

### `help`

```typescript
bashTool.help(): string
```

Markdown help document.

### `inputSchema`

```typescript
bashTool.inputSchema(): string
```

JSON input schema as string.

### `ls`

```typescript
bashTool.ls(path?: string): string[]
```

List entry names in a directory. Returns empty array if directory does not exist.

### `lstat`

```typescript
bashTool.lstat(path: string): { created: number; fileType: string; mode: number; modified: number; size: number }
```

Like `stat`, but a symlink reports itself (`fileType: "symlink"`).

### `mkdir`

```typescript
bashTool.mkdir(path: string, recursive?: boolean): void
```

Create a directory. If recursive is true, creates parents as needed.

### `mount`

```typescript
bashTool.mount(vfsPath: string, fs: FileSystem, readOnly?: boolean): void
```

Mount either a host directory or a FileSystem into the VFS.

With `readOnly=true` a FileSystem is wrapped in `ReadOnlyFs`: reads keep
working while mutations (and `chmod`) fail at the host layer, so
sandboxed code cannot rewrite the mounted tree. This is host-enforced
protection — POSIX mode bits remain metadata-only and are not enforced.
Recorded, so `reset()` replays the protection. Default mounts writable.

### `outputSchema`

```typescript
bashTool.outputSchema(): string
```

JSON output schema as string.

### `readDir`

```typescript
bashTool.readDir(path: string): ({ metadata: { created: number; fileType: string; mode: number; modified: number; size: number }; name: string })[]
```

List directory entries with metadata.

### `readFile`

```typescript
bashTool.readFile(path: string): string
```

Read file contents from the virtual filesystem.
Throws `BashError` if the file does not exist.

### `readLink`

```typescript
bashTool.readLink(path: string): string
```

Read the target of a symbolic link.

### `remove`

```typescript
bashTool.remove(path: string, recursive?: boolean): void
```

Remove a file or directory. If recursive is true, removes contents.

### `removeBuiltin`

```typescript
bashTool.removeBuiltin(name: string): void
```

Remove a previously registered custom builtin.

### `reset`

```typescript
bashTool.reset(): void
```

Reset interpreter to fresh state, preserving configuration.

### `restoreSnapshot`

```typescript
bashTool.restoreSnapshot(data: Uint8Array, options: SnapshotOptions & { hmacKey: Uint8Array }): void
```

Restore interpreter state from an HMAC-authenticated snapshot.
Preserves current configuration (limits, identity) but replaces
shell state and VFS contents.

### `restoreSnapshotKeyed`

```typescript
bashTool.restoreSnapshotKeyed(data: Uint8Array, key: Uint8Array): void
```

Restore interpreter state from a HMAC-protected snapshot.

### `setEnv`

```typescript
bashTool.setEnv(key: string, value: string): void
```

Set an exported environment variable. See `Bash.setEnv`.

### `shellState`

```typescript
bashTool.shellState(): ShellState
```

Capture a lightweight snapshot of shell state (variables, env, cwd,
arrays, aliases, traps) for inspection — e.g. prompt rendering or
debugging. Function definitions are omitted; use `snapshot()` for full
state capture/restore.

### `snapshot`

```typescript
bashTool.snapshot(options: SnapshotOptions & { hmacKey: Uint8Array }): Uint8Array
```

Serialize interpreter state (variables, VFS, counters) to an
HMAC-authenticated Uint8Array. BashTool snapshots require `hmacKey` because
they include tenant-controlled shell state, VFS contents, and counters.

### `snapshotKeyed`

```typescript
bashTool.snapshotKeyed(key: Uint8Array, options?: SnapshotOptions): Uint8Array
```

Serialize interpreter state with HMAC-SHA256 using a caller-provided key.

### `stat`

```typescript
bashTool.stat(path: string): { created: number; fileType: string; mode: number; modified: number; size: number }
```

Get metadata for a path (fileType, size, mode, timestamps), following symlinks.

### `symlink`

```typescript
bashTool.symlink(target: string, link: string): void
```

Create a symbolic link pointing to target.

### `systemPrompt`

```typescript
bashTool.systemPrompt(): string
```

Compact system prompt for orchestration.

### `unmount`

```typescript
bashTool.unmount(vfsPath: string): void
```

Unmount a previously mounted filesystem.

### `writeFile`

```typescript
bashTool.writeFile(path: string, content: string): void
```

Write content to a file in the virtual filesystem.
Creates parent directories as needed.

### `create`

```typescript
BashTool.create(options?: BashOptions): Promise<BashTool>
```

Create a BashTool instance with support for async file providers.

### `fromSnapshot`

```typescript
BashTool.fromSnapshot(data: Uint8Array, options: undefined | BashOptions, snapshotOptions: SnapshotOptions & { hmacKey: Uint8Array }): BashTool
```

Create a new BashTool instance from an HMAC-authenticated snapshot.

Any provided Bash options are applied before restoring the snapshot so
limits and identity settings survive round-trips.

### `fromSnapshotKeyed`

```typescript
BashTool.fromSnapshotKeyed(data: Uint8Array, key: Uint8Array, options?: BashOptions): BashTool
```

Create a new BashTool instance from a HMAC-protected snapshot.

## FileSystem

### Constructor

```typescript
new FileSystem(options?: { fsLimits?: FsLimits }): FileSystem
```

An empty in-memory filesystem; `fsLimits` sets quotas over the defaults.

### `appendFile`

```typescript
fileSystem.appendFile(path: string, content: string): void
```

### `chmod`

```typescript
fileSystem.chmod(path: string, mode: number): void
```

### `copy`

```typescript
fileSystem.copy(fromPath: string, toPath: string): void
```

### `exists`

```typescript
fileSystem.exists(path: string): boolean
```

### `lstat`

```typescript
fileSystem.lstat(path: string): { created: number; fileType: string; mode: number; modified: number; size: number }
```

### `mkdir`

```typescript
fileSystem.mkdir(path: string, recursive?: boolean): void
```

### `readDir`

```typescript
fileSystem.readDir(path: string): ({ metadata: { created: number; fileType: string; mode: number; modified: number; size: number }; name: string })[]
```

### `readFile`

```typescript
fileSystem.readFile(path: string): string
```

### `readLink`

```typescript
fileSystem.readLink(path: string): string
```

### `remove`

```typescript
fileSystem.remove(path: string, recursive?: boolean): void
```

### `rename`

```typescript
fileSystem.rename(fromPath: string, toPath: string): void
```

### `stat`

```typescript
fileSystem.stat(path: string): { created: number; fileType: string; mode: number; modified: number; size: number }
```

### `symlink`

```typescript
fileSystem.symlink(target: string, link: string): void
```

### `toExternal`

```typescript
fileSystem.toExternal(): unknown
```

### `writeFile`

```typescript
fileSystem.writeFile(path: string, content: string): void
```

### `fromExternal`

```typescript
FileSystem.fromExternal(external: unknown): FileSystem
```

### `fromNative`

```typescript
FileSystem.fromNative(nativeFs: any, owner?: object): FileSystem
```

### `host`

```typescript
FileSystem.host(host: HostFileSystem, options?: { maxDirEntries?: number; maxFileSize?: number }): FileSystem
```

Create a filesystem that an object of the host answers.

Every file operation of a script calls a method of `host`. Nothing is
copied in, and unlike `FileSystem.lazy` nothing is cached. `read`,
`stat` and `readDir` are required. With `write` the filesystem is writable.
`@everruns/bashkit-wasm` takes the same object as `fs`.

The methods run on the JS event loop, so use `execute()`. Synchronous
access (`executeSync()`, `bash.readFile()`) fails with an error instead of
deadlocking. Such a filesystem cannot be exported with `toExternal()`.

```typescript
const notes = new Map([["a.txt", "alpha\n"]]);
const fs = FileSystem.host({
  stat: (path) => {
    if (path === "/") return { type: "dir" };
    const note = notes.get(path.slice(1));
    if (note !== undefined) return { type: "file", size: note.length };
    throw Object.assign(new Error("no such note"), { code: "ENOENT" });
  },
  readDir: () => [...notes.keys()].map((name) => ({ name, type: "file" })),
  read: (path) => notes.get(path.slice(1))!,
});
bash.mount("/notes", fs);
await bash.execute("cat /notes/a.txt");
```

`options.maxFileSize` is the largest file that `read` may return, in bytes
(default 10,000,000). `readRange` is not limited by it.
`options.maxDirEntries` is the most entries that `readDir` may return
(default 100,000). A glob over a larger directory ends the script with an
error.

### `lazy`

```typescript
FileSystem.lazy(source: LazyFileSystemSource, options?: { fsLimits?: FsLimits }): FileSystem
```

Create a filesystem whose layout and contents are loaded on demand.

Nothing is fetched up front. A directory is listed (via `readDir`) the
first time a script lists, stats or opens something inside it, and a
file's content is fetched (via `readFile`) the first time it is read.
Results are cached per handle (bounded; oldest entries are evicted), and
concurrent first reads of one path share a single call. The filesystem
is read-only.

Callbacks run on the JS event loop, so use `execute()` (async).
Synchronous access (`executeSync()`, `bash.readFile()`, `fs.readFile()`)
to a path that is not cached yet fails with an error instead of
deadlocking, as do `ctx.fs` reads in custom builtins. Helper threads
(sqlite `-backend vfs`) only see files a script has already read. Lazy handles cannot be exported with
`toExternal()`.

```typescript
const repo = FileSystem.lazy({
  readDir: async (path) => (await s3.list(path)).map((o) => ({
    name: o.name, type: o.isDir ? "dir" : "file", size: o.size,
  })),
  readFile: (path) => s3.getText(path),
});
const bash = new Bash();
bash.mount("/repo", repo);
await bash.execute("grep -rl TODO /repo/src");
```

`options.fsLimits` changes the limits: `maxFileSize` bounds one file,
`maxTotalBytes` and `maxFileCount` bound the cached content.

### `real`

```typescript
FileSystem.real(hostPath: string, options: FileSystemRealOptions): FileSystem
```

## BashError

Error thrown when a bash command execution fails.

### Properties

- **`exitCode`** — `number`
- **`stderr`** — `string`

### Constructor

```typescript
new BashError(result: ExecResult): BashError
```

### `display`

```typescript
bashError.display(): string
```

## Terminal

Interactive bash session on an in-memory terminal: type keys, run until
the shell needs input, read the screen as text. `vi`, `less` and `more`
work.

```typescript
const t = new Terminal({ rows: 24, cols: 80 });
await t.call("vi notes.txt<Enter>");
const out = await t.call("ihello<Esc>:wq<Enter>");
out.commands[0].exit_code; // 0
```

### Constructor

```typescript
new Terminal(options?: TerminalOptions): Terminal
```

### `exitCode`

```typescript
exitCode: null | number
```

Shell exit code once the session has exited.

### `activity`

```typescript
terminal.activity(): TerminalActivityInfo
```

What the session is doing.

### `call`

```typescript
terminal.call(input: string | TerminalCallArgs, waitMs?: number): Promise<TerminalCallResult>
```

Agent step: type `input` in Vim key notation (`"ls<Enter>"`,
`"ihi<Esc>:wq<Enter>"`, `"<C-c>"`), wait up to `waitMs` (default 5000),
and report the screen, activity and finished commands. Pass an object
to forward a model's tool call as is (`wait_for`, `screen`, ...).

### `cursor`

```typescript
terminal.cursor(): [number, number]
```

Cursor position `[row, col]`, zero-based.

### `historyText`

```typescript
terminal.historyText(): string
```

Screen plus up to 1000 lines of scrollback.

### `inputPrompt`

```typescript
terminal.inputPrompt(): null | string
```

While `read`/`select` waits for a typed line, the question on the cursor line; else null.

### `isAlternateScreen`

```typescript
terminal.isAlternateScreen(): boolean
```

True while a full-screen program such as `vi` is open.

### `readFile`

```typescript
terminal.readFile(path: string): Promise<Buffer<ArrayBufferLike>>
```

Read a file from the session's virtual filesystem.

### `resize`

```typescript
terminal.resize(rows: number, cols: number): void
```

Resize the terminal; a running `vi` redraws.

### `runUntilIdle`

```typescript
terminal.runUntilIdle(timeoutMs?: number): Promise<"exited" | "idle" | "timeout">
```

Run until the session needs input or exits, or `timeoutMs` passes.

### `screenText`

```typescript
terminal.screenText(): string
```

Visible screen as plain text.

### `send`

```typescript
terminal.send(data: string | Uint8Array<ArrayBufferLike>): number
```

Queue raw input as if typed (`"\r"` Enter, `"\x1b"` Escape, `"\x03"` Ctrl-C).

### `size`

```typescript
terminal.size(): [number, number]
```

`[rows, cols]`.

### `systemPrompt`

```typescript
terminal.systemPrompt(): string
```

Terse usage guide for a system prompt.

### `takeOutput`

```typescript
terminal.takeOutput(): Buffer
```

Raw output bytes since the last call, for a renderer such as xterm.js.

### `takeTranscript`

```typescript
terminal.takeTranscript(): TerminalCommandRecord[]
```

Commands that finished since the last call.

### `toolDefinition`

```typescript
terminal.toolDefinition(): TerminalToolDefinition
```

OpenAI-compatible function definition for `Terminal.call`.

## getVersion()

```typescript
getVersion(): string
```

Get the bashkit version string.

## snapshotAncestry()

```typescript
snapshotAncestry(commitId: string, objects: Record<string, Buffer<ArrayBufferLike>>, limit?: number): string[]
```

Walk ancestry newest-first, stopping at `limit` or at the first commit the
store does not contain.

## snapshotCapabilities()

```typescript
snapshotCapabilities(commitId: string, objects: Record<string, Buffer<ArrayBufferLike>>): CapabilityFingerprint
```

Capability fingerprint of the instance that produced this commit.

## snapshotDiff()

```typescript
snapshotDiff(commitA: string, commitB: string, objects: Record<string, Buffer<ArrayBufferLike>>): SnapshotDiff
```

Compare two commits.

## snapshotMeta()

```typescript
snapshotMeta(commitId: string, objects: Record<string, Buffer<ArrayBufferLike>>): Record<string, string>
```

Host metadata attached when the commit was made.

## snapshotParents()

```typescript
snapshotParents(commitId: string, objects: Record<string, Buffer<ArrayBufferLike>>): string[]
```

Commits the given commit descends from.

## snapshotPlanCheckout()

```typescript
snapshotPlanCheckout(commitId: string, objects: Record<string, Buffer<ArrayBufferLike>>): string[]
```

Object ids needed to check out this commit that `objects` lacks.

Call repeatedly — each wave reveals the next — until it returns an empty
array. Use this to fetch a large session's objects lazily.

## snapshotReachable()

```typescript
snapshotReachable(commitId: string, objects: Record<string, Buffer<ArrayBufferLike>>): string[]
```

Every object this commit reaches, for host-side garbage collection.

## AddOnCommand

A command of an add-on package, such as `markkit()` of
`@everruns/bashkit-markkit`.

### Fields

- **`external`** — `unknown`

  Native handle.
- **`name`** — `string`

## AnalyzedCommand

One simple command found by `analyze()`.

`name` and each entry of `args` are `null` when the word is not fully
literal — a computed name or argument is reported as unknown, never as safe.

### Fields

- **`args`** — `(null | string)[]`

  One entry per argument; `null` when not fully literal.
- **`assignments`** — `string[]`

  Names of prefix assignments (`FOO=1 cmd` → `["FOO"]`).
- **`context`** — `string`

  `"direct"`, `"substitution"`, or `"function_body"`.
- **`isAssignmentOnly`** — `boolean`

  True for a bare assignment (`FOO=1`), which names no command and hides
  nothing — distinguishes it from a genuinely unknown name.
- **`name?`** — `null | string`

  Command name, or `null` when it is not statically known.

  `Option<Option<_>>` so the field is always present and explicitly
  `null` — an omitted property would read as "no such field".

## AnalyzedRedirect

One file redirect found by `analyze()`.

### Fields

- **`isWrite`** — `boolean`

  True for modes that can create or modify a file.
- **`mode`** — `string`

  `"read"`, `"write"`, or `"append"`.
- **`path?`** — `null | string`

  Target path, or `null` when it is not fully literal.

## AnalyzedUpload

A local file that `curl`, `wget`, or `scp` would send, found by `analyze()`.

### Fields

- **`command`** — `string`

  `"curl"`, `"wget"`, or `"scp"`.
- **`context`** — `string`

  `"direct"`, `"substitution"`, or `"function_body"`.
- **`option?`** — `null | string`

  Option naming the file (`"-d"`, `"-F"`, `"--post-file"`, ...), or
  `null` for an `scp` source operand.
- **`path?`** — `null | string`

  Local path, or `null` when the argument is not fully literal.

## BashOptions

Options for creating a Bash or BashTool instance.

### Fields

- **`allowedMountPaths?`** — `string[]`

  Allowlist of host path prefixes permitted for real filesystem mounts.

  Required for `mounts` and runtime `mount()` APIs. Mount targets must
  resolve under one of these prefixes; otherwise the call is rejected.
- **`commands?`** — `Record<string, AddOnCommand | CommandCallback> | AddOnCommand[]`

  Commands with live byte I/O by name, or the commands of add-on packages.

  Installing an add-on package turns nothing on: a shell has its command only
  if it is listed here. A key gives an add-on another name.
- **`customBuiltins?`** — `Record<string, BuiltinCallback>`

  Custom JS callbacks registered as bash builtins.

  Each entry becomes a bash command that shares the instance's VFS — files
  created by the callback persist across `execute()` calls. Callbacks can be
  sync (`string` return) or async (`Promise<string>`); exceptions surface as
  stderr with exit code 1.

  Equivalent to calling `addBuiltin(name, cb)` for each entry. Survives
  `reset()`; not preserved through `snapshot()`/`restoreSnapshot()` — pass
  the option again after restoring.

  Override precedence: shell function > POSIX special builtin > custom
  builtin > baked-in builtin > PATH.
- **`cwd?`** — `string`

  Initial working directory for the shell.

  Sets the starting `cwd` directly instead of running a leading
  `cd "${cwd}"` command, avoiding the parse/exec overhead.
- **`env?`** — `Record<string, string>`

  Initial environment variables, applied before execution.

  Scripts see these immediately without an `export` prelude. Keys are
  variable names, values are their string values.
- **`externalFunctions?`** — `string[]`

  Names of external functions callable from embedded Python code.

  These function names become available as Python builtins within
  the embedded interpreter. When called, they invoke the external handler.
- **`externalHandler?`** — `ExternalHandler`
- **`files?`** — `Record<string, FileValue>`

  Files to mount in the virtual filesystem.
  Keys are absolute paths, values are content strings or lazy providers.

  String values are mounted immediately. Function values are called on
  first read and the result is cached.
- **`fsLimits?`** — `FsLimits`

  Quotas for the built-in filesystem, over the profile's.

  Names left out keep the profile's value. Unknown names and values that
  are not non-negative integers throw a `TypeError`.
- **`hostname?`** — `string`
- **`maxCommands?`** — `number`
- **`maxExecCalls?`** — `number`

  Session-wide cap on `execute*()` calls for this instance (default 1,000).

  Unlike `maxCommands`, this counts across calls so a tenant cannot dodge
  per-call limits by splitting work. Snapshots carry the count; `reset()`
  clears it. Raise it for long agent sessions.
- **`maxInputBytes?`** — `number`

  Maximum script input size in UTF-8 bytes.

  Async execute validates this before entering the per-instance queue so
  oversized calls cannot wait while retaining large command strings.
- **`maxLiveIntermediateBytes?`** — `number`

  Memory that the commands of one call may hold at a time for their work
  (default 32,000,000). A download is held as a whole, so a `git clone` of a
  large repository needs more.
- **`maxLoopIterations?`** — `number`
- **`maxMemory?`** — `number`

  Maximum interpreter memory in bytes (variables, arrays, functions).

  Caps the total byte budget for variable storage and function bodies.
  Prevents OOM from untrusted input such as exponential string doubling.
- **`maxSessionCommands?`** — `number`

  Session-wide cap on commands across all calls (default 100,000).
- **`maxTotalLoopIterations?`** — `number`
- **`mcp?`** — `McpMountConfig[]`

  MCP servers mounted as files, with the openai/mcpfs interface.

  Each entry mounts at `path` (there is no default). Tools are executables
  under `tools/`, resources are files under `resources/`, and `search`
  finds both. Nothing connects until a script first touches the mount.
  `url` servers go through the instance network: their URLs are added to
  the allowlist when `network` is omitted, and `bearer`/`headers` become
  credentials injected by the host, so scripts never see them. `request`
  servers call your function with JSON-RPC `(method, params)`; they need
  `execute()` (not `executeSync()`). Survives `reset()`.
- **`mounts?`** — `({ path: string; root: string; writable?: boolean })[]`

  Real filesystem mounts. Each mount maps a host directory into the VFS.
- **`network?`** — `NetworkOptions`

  Outbound network configuration. When set, enables `curl`/`wget`
  restricted to the configured allowlist, with optional transparent
  credential injection. Omitted = network disabled (no `curl`/`wget`).

  Must specify either `allow` (list of URL patterns) or `allowAll: true`,
  not both. `blockPrivateIps` defaults to `true`.
- **`profile?`** — `ExecutionProfileName`

  Named resource-policy baseline. Individual limit options override it.
- **`python?`** — `boolean`

  Enable embedded Python execution (`python`/`python3` builtins).

  When true, bash scripts can use `python -c '...'` or `python3 script.py`
  to run Python code within the sandbox.
- **`pythonImports?`** — `boolean`

  Let `import` load local `.py` modules from the virtual filesystem
  (CPython search order: the script's directory, or the cwd for `-c` and
  stdin, then exported `PYTHONPATH`). Off by default; requires
  `python: true`. Bundled modules cannot be shadowed, and per-run caps
  bound module count, size and searches.
- **`readonlyFilesystem?`** — `boolean`

  Deny all filesystem mutations after `files` and `mounts` are applied.

  Covers scripts and the host-side write helpers alike.
- **`sqlite?`** — `boolean`

  Enable the embedded SQLite builtin (`sqlite`/`sqlite3`).

  Backed by Turso. When `true`, the binding both registers the builtin
  and injects `BASHKIT_ALLOW_INPROCESS_SQLITE=1` so the runtime gate is
  satisfied. Defaults to `false`. Default `SqliteLimits` apply: 4 MiB
  script cap, 256 MiB DB cap, 30 s wall-clock budget,
  resource-affecting PRAGMAs and `ATTACH`/`DETACH` rejected.
- **`timeoutMs?`** — `number`

  Execution timeout in milliseconds. Also the limit of each embedded
  Python, TypeScript and SQLite run.

  When set, commands that exceed this duration are aborted with
  exit code 124 (matching the bash `timeout` convention).
- **`typescript?`** — `boolean`
- **`typescriptExternalFunctions?`** — `string[]`
- **`typescriptExternalHandler?`** — `TypeScriptExternalHandler`
- **`username?`** — `string`

## BuiltinContext

Execution context passed to a custom builtin registered via
`customBuiltins` or `addBuiltin`.

`name`, `argv`, `stdin`, `env`, and `cwd` are snapshots of the shell
state at invocation time; `fs` is a live handle to the interpreter's
virtual filesystem.

### Fields

- **`argv`** — `string[]`

  Arguments (not including the command name).
- **`cwd`** — `string`

  Current working directory.
- **`env`** — `Record<string, string>`

  Environment variables visible at the call site.
- **`fs`** — `FileSystem`

  Live handle to the interpreter's virtual filesystem — the same VFS the
  executing script sees. Reads observe earlier script writes and writes
  are visible to subsequent commands. Inherits mounts and read-only
  configuration.
- **`http`** — `null | ShellHttpClient`

  The shell's own HTTP client, or `null` without the `network` option.
- **`name`** — `string`

  The command name as invoked.
- **`signal`** — `AbortSignal`

  Execution-scoped cancellation signal.

  Aborted on `bash.cancel()`, caller `signal` abort, and execution timeout.
  Pass to `fetch` (or use `ctx.fetch`) so hanging I/O aborts promptly.
- **`stdin`** — `null | string`

  Piped input, or `null` if there is no pipe.

### `fetch`

```typescript
fetch(input: any, init?: any): Promise<Response>
```

Cancellation-aware fetch: combines `signal` with `init.signal`
so either source aborts the request.

This is the `fetch` of Node: it reaches every host. For requests that
keep to the shell's `network` allowlist use `BuiltinContext.http`.

### `onCancel`

```typescript
onCancel(handler: () => void): () => void
```

Run `handler` on cancellation. Returns an unsubscribe function.
The handler fires at most once per invocation.

### `throwIfCancelled`

```typescript
throwIfCancelled(): void
```

Throw an `AbortError` when `signal` is aborted.

## CapabilityFingerprint

The environment that produced a commit.

### Fields

- **`bashkitVersion`** — `string`
- **`builtins`** — `string[]`
- **`features`** — `string[]`
- **`fsBackend`** — `string`

## CommandContext

Request-scoped byte I/O for a live shell command.

### Fields

- **`argv`** — `string[]`
- **`cwd`** — `string`
- **`env`** — `Record<string, string>`
- **`fs`** — `FileSystem`
- **`http`** — `null | ShellHttpClient`

  The shell's own HTTP client, or `null` without the `network` option.
- **`name`** — `string`
- **`stderr`** — `{ write:  }`
- **`stdin`** — `AsyncIterable<Uint8Array<ArrayBufferLike>, any, any> & { readChunk:  }`
- **`stdout`** — `{ write:  }`

## CommitOptions

Options for `Bash.commit`.

### Fields

- **`excludeFilesystem?`** — `boolean`
- **`excludeFunctions?`** — `boolean`
- **`have?`** — `string[]`

  Object ids the store already holds, so they are not emitted again.
- **`meta?`** — `Record<string, string>`

  Opaque host metadata. Bashkit stores it verbatim.
- **`parents?`** — `string[]`

  Commits this one descends from. Pass a non-tip id to fork.

## CredentialHeader

A single HTTP header (name/value pair) for credential injection.

### Fields

- **`name`** — `string`
- **`value`** — `string`

## ExecResult

Result from executing bash commands.

### Fields

- **`error?`** — `string`
- **`exitCode`** — `number`
- **`finalEnv?`** — `Record<string, string>`
- **`stderr`** — `string`
- **`stderrBytes`** — `number[]`
- **`stderrTruncated`** — `boolean`
- **`stdout`** — `string`
- **`stdoutBytes`** — `number[]`
- **`stdoutTruncated`** — `boolean`
- **`success`** — `boolean`

  True if exit_code is 0.

## ExecuteOptions

### Fields

- **`capture?`** — `number`

  Capture this many bytes per stream in addition to optional live sinks.
- **`onOutput?`** — `OnOutput`

  Live chunk callback. Must be synchronous.

  Limitation: do not call back into the same `Bash` / `BashTool` instance
  from this handler (`execute*`, `readFile`, `fs()`, etc.). The current
  binding rejects same-instance re-entry to avoid deadlocks and runtime
  panics.
- **`signal?`** — `AbortSignal`
- **`stderr?`** — `(bytes: Uint8Array) => void | Promise<void>`
- **`stdout?`** — `(bytes: Uint8Array) => void | Promise<void>`

  Awaited byte sinks apply backpressure. Omitted capture retains no output.

## FileSystemRealOptions

Standalone filesystem handle for direct VFS operations and native addon interop.

### Fields

- **`allowedMountPaths`** — `string[]`
- **`maxFileSize?`** — `number`

  Largest file a read may return, in bytes (default 10,000,000). Writes are
  not limited. `Bash` mounts of a host path use `fsLimits.maxFileSize` of
  the `Bash` instead.
- **`writable?`** — `boolean`

## FsLimits

Quotas for the built-in in-memory filesystem (`BashOptions.fsLimits`).

The same set as the Python binding's `fs_limits=`.

### Fields

- **`maxDirCount?`** — `number`
- **`maxFileCount?`** — `number`
- **`maxFilenameLength?`** — `number`

  Bytes in one path component.
- **`maxFileSize?`** — `number`

  Bytes in one file.
- **`maxPathDepth?`** — `number`
- **`maxPathLength?`** — `number`

  Bytes in a whole path.
- **`maxTotalBytes?`** — `number`

  Bytes over all files.

## HostDirEntry

One entry returned by `HostFileSystem.readDir`.

### Fields

- **`gid?`** — `number`
- **`mode?`** — `number`

  Permission bits, e.g. `0o644`.
- **`mtimeMs?`** — `number`

  Modification time in milliseconds since the Unix epoch.
- **`name`** — `string`

  Entry name: a single path component (no `/`, `\` or control characters, not `.` or `..`).
- **`size?`** — `number`

  Size in bytes (default 0).
- **`type`** — `"file" | "dir" | "symlink"`
- **`uid?`** — `number`

## HostFileStat

What `HostFileSystem.stat` returns.

### Fields

- **`gid?`** — `number`
- **`mode?`** — `number`

  Permission bits, e.g. `0o644`.
- **`mtimeMs?`** — `number`

  Modification time in milliseconds since the Unix epoch.
- **`size?`** — `number`

  Size in bytes (default 0).
- **`type`** — `"file" | "dir" | "symlink"`
- **`uid?`** — `number`

## HostFileSystem

The object behind `FileSystem.host`: the same one that
`@everruns/bashkit-wasm` takes as `fs`. Each method may return its value or a
`Promise`. Paths are absolute within this filesystem.

Throw an `Error` with a `code` (`ENOENT`, `EACCES`, ...) for a failure.

### `append`

```typescript
append(path: string, content: Uint8Array): MaybePromise<void>
```

Default: `read` and `write`.

### `chmod`

```typescript
chmod(path: string, mode: number): MaybePromise<void>
```

Default: accepted and ignored.

### `copy`

```typescript
copy(from: string, to: string): MaybePromise<void>
```

Default: `read` and `write`.

### `exists`

```typescript
exists(path: string): MaybePromise<boolean>
```

Default: whether `stat` succeeds.

### `mkdir`

```typescript
mkdir(path: string, recursive: boolean): MaybePromise<void>
```

### `read`

```typescript
read(path: string): MaybePromise<string | ArrayBuffer | Uint8Array<ArrayBufferLike>>
```

### `readDir`

```typescript
readDir(path: string): MaybePromise<HostDirEntry[]>
```

### `readLink`

```typescript
readLink(path: string): MaybePromise<string>
```

### `readRange`

```typescript
readRange(path: string, offset: number, size: number): MaybePromise<ArrayBuffer | Uint8Array<ArrayBufferLike>>
```

With it, files above 1 MiB are read in parts of at most `size` bytes.

### `remove`

```typescript
remove(path: string, recursive: boolean): MaybePromise<void>
```

### `rename`

```typescript
rename(from: string, to: string): MaybePromise<void>
```

Default, for files: `copy` and `remove`.

### `stat`

```typescript
stat(path: string): MaybePromise<HostFileStat>
```

### `symlink`

```typescript
symlink(target: string, link: string): MaybePromise<void>
```

### `write`

```typescript
write(path: string, content: Uint8Array): MaybePromise<void>
```

Without it the filesystem is read-only.

## HostFunctionContext

### Fields

- **`signal`** — `AbortSignal`

  Aborted when execution is cancelled, times out, or completes.

## LazyDirEntry

One entry returned by `LazyFileSystemSource.readDir`.

### Fields

- **`mode?`** — `number`

  Permission bits, e.g. `0o644`.
- **`modified?`** — `number`

  Modification time in milliseconds since the Unix epoch.
- **`name`** — `string`

  Entry name: a single path component (no `/`, `\` or control characters, not `.` or `..`).
- **`size?`** — `number`

  File size in bytes, reported by `stat`/`ls -l` until the file is read.
- **`type`** — `"file" | "dir"`

## LazyFileSystemSource

Host callbacks behind `FileSystem.lazy`. Paths are absolute within the
lazy filesystem (a mount at `/repo` sees `/repo/src` as `/src`).
Return `null`/`undefined` for a path that does not exist.

### `readDir`

```typescript
readDir(path: string): MaybePromise<undefined | null | LazyDirEntry[]>
```

List one directory. Normally called once per directory (cached).

### `readFile`

```typescript
readFile(path: string): MaybePromise<undefined | null | string | Uint8Array<ArrayBufferLike>>
```

Return one file's content. Normally called once per file (cached).

## McpMountConfig

One MCP mount for `BashOptions.mcp`.

### Fields

- **`path`** — `string`

  Absolute mount path, e.g. `/mcp`.
- **`resourceTimeoutMs?`** — `number`

  Longest one resource read may take, in milliseconds (default 5000).
- **`servers`** — `McpServerConfig[]`
- **`single?`** — `boolean`

  Mount one server at the root instead of under its name.
- **`toolTimeoutMs?`** — `number`

  Longest one tool call may take, in milliseconds (default 5000). `timeoutMs`
  still ends the whole execution.

## McpNotification

One notification of an MCP server, see `McpServerConfig.stream`.

### Fields

- **`method`** — `string`
- **`params?`** — `unknown`

## McpServerConfig

One MCP server in `McpMountConfig`: exactly one of `url` or `request`.

### Fields

- **`bearer?`** — `string`

  Bearer token injected by the host for `url` servers.
- **`headers?`** — `Record<string, string>`

  Extra headers injected by the host for `url` servers.
- **`name`** — `string`

  Directory name under the mount (`/` not allowed).
- **`request?`** — `(method: string, params: unknown) => unknown`

  In-process server: called with a JSON-RPC method and params; returns
  (or resolves to) the result. Throw an error with a numeric `code` for a
  JSON-RPC error.
- **`resources?`** — `string[]`

  Resource URIs to expose even when `resources/list` omits them.
- **`stream?`** — `(method: string, params: unknown, options: { signal: AbortSignal }) => AsyncIterable<McpNotification>`

  Pushes MCP Events for a `request` server (`events/stream`): an async
  generator that yields each notification. `signal` aborts when the script
  stops reading. Without it events are polled for through `request`.
- **`url?`** — `string`

  Streamable HTTP endpoint.

## NetworkCredential

Credential injected into outbound HTTP requests matching `pattern`.

`kind` selects the shape: `"bearer"` (requires `token`), `"header"`
(requires `name` + `value`), or `"headers"` (requires `headers`).
Scripts never see the secret — it is attached on the wire only.

### Fields

- **`headers?`** — `CredentialHeader[]`

  Header list (for `kind: "headers"`).
- **`kind`** — `string`

  One of `"bearer"`, `"header"`, `"headers"`.
- **`name?`** — `string`

  Header name (for `kind: "header"`).
- **`pattern`** — `string`

  URL pattern the credential applies to (e.g. `https://api.example.com/**`).
- **`token?`** — `string`

  Bearer token (for `kind: "bearer"`).
- **`value?`** — `string`

  Header value (for `kind: "header"`).

## NetworkCredentialPlaceholder

Placeholder-mode credential injection: `env` is set to an opaque
placeholder value visible to scripts; outbound requests matching
`pattern` have the placeholder replaced with the real credential.

### Fields

- **`env`** — `string`

  Environment variable that receives the placeholder value.
- **`headers?`** — `CredentialHeader[]`

  Header list (for `kind: "headers"`).
- **`kind`** — `string`

  One of `"bearer"`, `"header"`, `"headers"`.
- **`name?`** — `string`

  Header name (for `kind: "header"`).
- **`pattern`** — `string`

  URL pattern the credential applies to.
- **`token?`** — `string`

  Bearer token (for `kind: "bearer"`).
- **`value?`** — `string`

  Header value (for `kind: "header"`).

## NetworkOptions

Outbound network configuration (enables `curl`/`wget`).

Must specify either `allow` (list of URL patterns) or `allowAll: true`,
not both. `blockPrivateIps` defaults to `true`.

### Fields

- **`allow?`** — `string[]`

  URL patterns permitted for outbound requests.
- **`allowAll?`** — `boolean`

  Allow all outbound requests (mutually exclusive with `allow`).
- **`blockPrivateIps?`** — `boolean`

  Block requests resolving to private/loopback IPs (default: true).
- **`credentialPlaceholders?`** — `NetworkCredentialPlaceholder[]`

  Placeholder-mode credential injection (see type docs).
- **`credentials?`** — `NetworkCredential[]`

  Credentials injected transparently into matching requests.
- **`maxResponseBytes?`** — `number`

  Most bytes one answer may bring (default: 10 MiB, or 2 MiB with the
  hardened profile). A clone of a large repository needs more, and
  `fsLimits` to keep it.
- **`timeoutMs?`** — `number`

  Longest one request may take, in milliseconds (default: 30000, or
  10000 with the hardened profile). At most 600000. `curl --max-time`
  overrides it for one request.

## OutputChunk

### Fields

- **`stderr`** — `string`
- **`stdout`** — `string`

## PackedCommit

A commit plus the objects a host needs to persist.

### Fields

- **`id`** — `string`

  Content address of this commit — store it per message.
- **`objectCount`** — `number`
- **`objects`** — `Record<string, Buffer<ArrayBufferLike>>`

  Objects to persist, keyed by hex object id.
- **`packed`** — `null | Buffer<ArrayBufferLike>`

  Self-contained bytes equivalent to `snapshot()`, or `null` when `have`
  made the commit incremental — packing one would produce bytes that cannot
  be restored.
- **`selfContained`** — `boolean`

  Whether this commit carries every object needed to restore it.
- **`storedBytes`** — `number`

## ScriptAnalysis

Result of `analyze()` — what a script statically refers to.

**Advisory only.** Static analysis cannot see through dynamic dispatch,
`eval`, functions, or aliases; those set `isOpaque`. Enforcement stays with
the builtin registry, the network allowlist, and the mount policy.

### Fields

- **`commandNames`** — `string[]`

  Distinct statically known command names, in first-seen order.
- **`commands`** — `AnalyzedCommand[]`

  Every simple command, in source order.
- **`functions`** — `string[]`

  Function names the script defines.
- **`hasCommandSubstitution`** — `boolean`

  Script contains `$(…)`, backticks, or process substitution.
- **`hasDynamicCommands`** — `boolean`

  Some command name is not statically known.
- **`hasInterpreterReentry`** — `boolean`

  Script hands a script back to the interpreter: `eval`, `source`, `.`,
  or a nested `bash`/`sh`.
- **`isOpaque`** — `boolean`

  The script hides work: dynamic command, `eval`/`source`, or truncated.
  Allowlist checks must treat this as "ask the user".
- **`redirects`** — `AnalyzedRedirect[]`

  Every file redirect target, in source order.
- **`truncated`** — `boolean`

  Node budget hit — `commands` and `redirects` are incomplete.
- **`uploads`** — `AnalyzedUpload[]`

  Local files that `curl`, `wget`, or `scp` would send, in source order.

## ShellHttpClient

The HTTP client of the shell that runs a callback.

The `network` option applies as to `curl`: allowlist, private address check,
credentials and timeout. The client stops working when the execution ends.

### `fetch`

```typescript
fetch(input: string | URL | Request, init?: RequestInit): Promise<Response>
```

Like the global `fetch`, with these differences: a refused URL rejects with
the error `code` `"EACCES"`, a timeout with `"ETIMEDOUT"`; redirects are not
followed (read `location` and make another request, which is checked in
turn); the body arrives whole; the methods are GET, POST, PUT, DELETE, HEAD
and PATCH.

## ShellState

Lightweight snapshot of shell state for inspection (prompt rendering,
debugging). Mirrors the Python binding's `ShellState`; omits function
definitions (use `snapshot()` for full state capture/restore).

### Fields

- **`aliases`** — `Record<string, string>`

  Shell aliases.
- **`arrays`** — `Record<string, Record<string, string>>`

  Indexed arrays: name → { index (as string) → value }. Sparse indices
  are preserved, hence a map rather than a dense JS array.
- **`assocArrays`** — `Record<string, Record<string, string>>`

  Associative arrays: name → { key → value }.
- **`cwd`** — `string`

  Current working directory.
- **`env`** — `Record<string, string>`

  Environment variables.
- **`lastExitCode`** — `number`

  Exit code of the last executed command.
- **`traps`** — `Record<string, string>`

  Trap handlers keyed by signal/condition name.
- **`variables`** — `Record<string, string>`

  Shell variables (non-exported).

## SnapshotDiff

What changed between two commits.

### Fields

- **`filesAdded`** — `string[]`
- **`filesModified`** — `string[]`
- **`filesRemoved`** — `string[]`
- **`shellChanged`** — `boolean`

## SnapshotOptions

### Fields

- **`excludeFilesystem?`** — `boolean`
- **`excludeFunctions?`** — `boolean`
- **`hmacKey?`** — `Uint8Array<ArrayBufferLike>`

  Secret key used to authenticate snapshot bytes with HMAC-SHA256.
  Required for BashTool snapshots because tool snapshots may cross tenant
  or network trust boundaries. Recommended for any snapshot accepted from
  users, shared storage, or remote callers.

## TerminalActivityInfo

What the session is doing.

### Fields

- **`command?`** — `string`

  The running command line (state `"running"`).
- **`exitCode?`** — `number`

  Shell exit code (state `"exited"`).
- **`state`** — `string`

  `"prompt"`, `"continuation"`, `"running"` or `"exited"`.

## TerminalCallArgs

Arguments of `Terminal.call`, named as in `toolDefinition()`.

### Fields

- **`close?`** — `boolean`

  Close the named session instead of typing into it.
- **`input?`** — `string`

  Keys in Vim notation (`"ls<Enter>"`, `"<C-c>"`).
- **`screen?`** — `"full" | "changes" | "none"`

  `full` (default), `changes` (only changed rows) or `none`.
- **`session?`** — `string`

  Terminal tab to use (default `main`); created on first use, files shared.
- **`wait_for?`** — `string`

  Regex: return as soon as command output printed during the call matches.
- **`wait_ms?`** — `number`

  How long to wait for the session to need input (default 5000).

## TerminalCallResult

### Fields

- **`activity`** — `"input" | "prompt" | "continuation" | "running" | "exited"`

  `input`: a running command waits for a typed line (see `input_prompt`).
- **`closed?`** — `boolean`

  The session was closed (`close: true`).
- **`commands`** — `({ command: string; exit_code: number; output: string; output_truncated?: boolean })[]`

  Commands that finished during this call.
- **`cursor?`** — `{ col: number; row: number }`

  Cursor position, 0-based (screen `changes`).
- **`exit_code?`** — `number`

  Shell exit code (activity `exited`).
- **`full_screen`** — `boolean`

  A full-screen program such as vi or less is open.
- **`input_prompt?`** — `string`

  Question on the cursor line while activity is `input`.
- **`matched?`** — `boolean`

  Whether `wait_for` matched (only when it was given).
- **`restarted?`** — `boolean`

  The session had exited and a fresh shell started for this call.
- **`running_command?`** — `string`

  Command line still running (activity `running`).
- **`screen?`** — `string`

  Visible screen as plain text (screen `full`).
- **`screen_changes?`** — `({ row: number; text: string })[]`

  Rows changed since the previous call (screen `changes`).
- **`session?`** — `string`

  Session this result is for, when more than one is open.
- **`sessions?`** — `({ activity: string; name: string })[]`

  Every open session and its activity, when more than one is open.
- **`waiting_for_input`** — `boolean`

  False when `waitMs` ran out while a command was still working.

## TerminalCommandRecord

One finished command line.

### Fields

- **`command`** — `string`
- **`exitCode`** — `number`
- **`output`** — `string`

  Combined stdout and stderr with `\n` line endings.
- **`outputTruncated`** — `boolean`

## TerminalOptions

### Fields

- **`cols?`** — `number`
- **`cwd?`** — `string`
- **`env?`** — `Record<string, string>`
- **`hostname?`** — `string`
- **`rows?`** — `number`
- **`username?`** — `string`

## TerminalToolDefinition

OpenAI-compatible function definition returned by `Terminal.toolDefinition()`.

### Fields

- **`function`** — `{ description: string; name: string; parameters: { properties: Record<string, Record<string, unknown>>; required?: string[]; type: "object" } }`
- **`type`** — `"function"`

## BuiltinCallback

Callback signature for custom builtins. Return the stdout to emit.
Both sync (`string`) and async (`Promise<string>`) returns are supported.
Exceptions / rejections surface as stderr with exit code 1.

```typescript
type BuiltinCallback = (ctx: BuiltinContext) => string | Promise<string>
```

## CheckoutPolicy

How strictly a checkout enforces the capability fingerprint recorded in a
commit.

`"superset"` (default) is the safe everyday choice: the restoring instance
must have everything the snapshot's environment had, but extra builtins are
fine, so snapshots keep restoring after a bashkit upgrade adds one.

```typescript
type CheckoutPolicy = "strict" | "superset" | "force"
```

## CommandCallback

```typescript
type CommandCallback = (ctx: CommandContext) => Promise<number | { exitCode: number }>
```

## ExecutionProfileName

```typescript
type ExecutionProfileName = typeof ExecutionProfile[keyof typeof ExecutionProfile]
```

## ExternalHandler

```typescript
type ExternalHandler = (name: string, args: RuntimeValue[], kwargs: Record<string, RuntimeValue>, context: HostFunctionContext) => RuntimeValue | undefined | Promise<RuntimeValue | undefined>
```

## FileValue

A file value: either a string, a sync function returning a string,
or an async function returning a Promise<string>.

Function values are resolved lazily on first read and cached.

```typescript
type FileValue = string | () => string | () => Promise<string>
```

## OnOutput

```typescript
type OnOutput = (chunk: OutputChunk) => void
```

## RuntimeValue

```typescript
type RuntimeValue = null | boolean | number | string | RuntimeValue[] | object
```

## TypeScriptExternalHandler

```typescript
type TypeScriptExternalHandler = (name: string, args: RuntimeValue[], context: HostFunctionContext) => RuntimeValue | undefined | Promise<RuntimeValue | undefined>
```

---

# Subpath modules

## `@everruns/bashkit/scripted`

Multi-tool orchestration for Bashkit (`ScriptedTool`).

Register JS callbacks as bash builtins; one bash script composes them with
pipes, loops, and `jq` in a logic-only shell.

### ScriptedTool

Compose JS callbacks as bash builtins for multi-tool orchestration.

Each registered tool becomes a bash builtin command. An LLM (or user) writes
a single bash script that pipes, loops, and branches across all tools.

```typescript
import { ScriptedTool } from '@everruns/bashkit/scripted';

const tool = new ScriptedTool({ name: "api" });
tool.addTool("greet", "Greet user",
  (params) => `hello ${params.name ?? "world"}\n`
);
const result = tool.executeSync("greet --name Alice");
console.log(result.stdout); // hello Alice\n
```

### Constructor

```typescript
new ScriptedTool(options: ScriptedToolOptions): ScriptedTool
```

### `name`

```typescript
name: string
```

Tool name.

### `shortDescription`

```typescript
shortDescription: string
```

Short description.

### `version`

```typescript
version: string
```

Tool version.

### `addTool`

```typescript
scriptedTool.addTool(name: string, description: string, callback: ToolCallback, schema?: Record<string, unknown>): void
```

Register a tool command.

### `description`

```typescript
scriptedTool.description(): string
```

Token-efficient tool description.

### `env`

```typescript
scriptedTool.env(key: string, value: string): void
```

Add an environment variable visible inside scripts.

### `execute`

```typescript
scriptedTool.execute(commands: string): Promise<ExecResult>
```

Execute a bash script asynchronously, returning a Promise.

This is the recommended execution method for ScriptedTool since
tool callbacks require the Node.js event loop to be running.

### `executeOrThrow`

```typescript
scriptedTool.executeOrThrow(commands: string): Promise<ExecResult>
```

Execute asynchronously. Throws `BashError` on non-zero exit.

### `executeSync`

```typescript
scriptedTool.executeSync(commands: string): ExecResult
```

Execute a bash script synchronously.

Note: ScriptedTool callbacks run asynchronously via Node's event loop.
If a registered tool is invoked, this method returns a non-zero result
instead of queueing a callback that would deadlock. Use `execute()`
(async) for scripts that call registered tools. Only use this for scripts
that don't invoke any registered tools (e.g., pure bash).

### `executeSyncOrThrow`

```typescript
scriptedTool.executeSyncOrThrow(commands: string): ExecResult
```

Execute synchronously. Throws `BashError` on non-zero exit.

Same caveats as `executeSync()` — throws when a registered tool would
require the blocked Node event loop. Use `executeOrThrow()` instead.

### `help`

```typescript
scriptedTool.help(): string
```

Markdown help document.

### `inputSchema`

```typescript
scriptedTool.inputSchema(): string
```

JSON input schema as string.

### `outputSchema`

```typescript
scriptedTool.outputSchema(): string
```

JSON output schema as string.

### `systemPrompt`

```typescript
scriptedTool.systemPrompt(): string
```

Compact system prompt for orchestration.

### `toolCount`

```typescript
scriptedTool.toolCount(): number
```

Number of registered tools.

### ScriptedToolOptions

Options for creating a ScriptedTool instance.

### Fields

- **`maxCommands?`** — `number`
- **`maxLoopIterations?`** — `number`
- **`name`** — `string`
- **`shortDescription?`** — `string`

### ToolCallback

Callback type for ScriptedTool tool commands.

Receives parsed `--key value` flags as `params` and optional piped input as `stdin`.
Must return a string.

```typescript
type ToolCallback = (params: Record<string, unknown>, stdin: string | null) => string
```

## `@everruns/bashkit/langchain`

LangChain.js integration for Bashkit.

Provides LangChain-compatible tools wrapping BashTool and ScriptedTool
for use with LangChain agents and chains.

```typescript
import { createBashTool, createScriptedTool } from '@everruns/bashkit/langchain';

// Basic bash tool
const tool = createBashTool();
const result = await tool.invoke({ commands: "echo hello" });

// Scripted tool
import { ScriptedTool } from '@everruns/bashkit/scripted';
const st = new ScriptedTool({ name: "api" });
st.addTool("greet", "Greet user", (p) => `hello ${p.name}\n`);
const langchainTool = createScriptedTool(st);
```

### createBashTool()

```typescript
createBashTool(options?: Omit<BashOptions, "files">): DynamicStructuredTool
```

Create a LangChain-compatible Bashkit tool.

Returns a `DynamicStructuredTool` that can be passed directly to
LangChain agents like `createReactAgent`.

```typescript
import { createBashTool } from '@everruns/bashkit/langchain';
import { createReactAgent } from '@langchain/langgraph/prebuilt';

const tool = createBashTool({ username: "agent" });
const agent = createReactAgent({ llm: model, tools: [tool] });
```

### createScriptedTool()

```typescript
createScriptedTool(scriptedTool: ScriptedTool): DynamicStructuredTool
```

Create a LangChain-compatible tool from a configured ScriptedTool.

The ScriptedTool should already have tools registered via `addTool()`.

```typescript
import { ScriptedTool } from '@everruns/bashkit/scripted';
import { createScriptedTool } from '@everruns/bashkit/langchain';

const st = new ScriptedTool({ name: "api" });
st.addTool("get_data", "Fetch data", (p) => JSON.stringify({ id: p.id }));
const tool = createScriptedTool(st);
```

## `@everruns/bashkit/anthropic`

Anthropic SDK adapter for Bashkit.

Returns a ready-to-use `{ system, tools, handler }` object for Claude's
`messages.create()` API, eliminating boilerplate for tool integration.

```typescript
import Anthropic from "@anthropic-ai/sdk";
import { bashTool } from "@everruns/bashkit/anthropic";

const client = new Anthropic();
const bash = bashTool();

const response = await client.messages.create({
  model: "claude-haiku-4-5-20251001",
  max_tokens: 1024,
  system: bash.system,
  tools: bash.tools,
  messages: [{ role: "user", content: "List files in /home" }],
});

for (const block of response.content) {
  if (block.type === "tool_use") {
    const result = await bash.handler(block);
    // send result back as tool_result
  }
}
```

### bashTool()

```typescript
bashTool(options?: BashToolOptions): BashToolAdapter
```

Create a bash tool adapter for the Anthropic SDK.

Returns `{ system, tools, handler }` that plugs directly into
`client.messages.create()`.

```typescript
import Anthropic from "@anthropic-ai/sdk";
import { bashTool } from "@everruns/bashkit/anthropic";

const client = new Anthropic();
const bash = bashTool({ files: { "/data.txt": "hello" } });

const response = await client.messages.create({
  model: "claude-haiku-4-5-20251001",
  max_tokens: 256,
  system: bash.system,
  tools: bash.tools,
  messages: [{ role: "user", content: "Read /data.txt" }],
});
```

### BashToolAdapter

Return value of `bashTool()`.

### Fields

- **`bash`** — `BashTool`

  The underlying BashTool instance for direct access.
- **`handler`** — `(toolUse: ToolUseBlock, options: HandlerOptions) => Promise<ToolResult>`

  Handler that executes a tool_use block and returns a tool_result.

  Pass an AbortSignal via the options parameter to cancel execution
  when the framework aborts the tool call:

  ```typescript
  const controller = new AbortController();
  const result = await bash.handler(block, { signal: controller.signal });
  ```
- **`system`** — `string`

  System prompt describing bash capabilities and constraints.
- **`tools`** — `AnthropicTool[]`

  Tool definitions for Anthropic's messages.create() API.

### BashToolOptions

Options for configuring the bash tool adapter.

### Fields

- **`allowedMountPaths?`** — `string[]`

  Allowlist of host path prefixes permitted for real filesystem mounts.

  Required for `mounts` and runtime `mount()` APIs. Mount targets must
  resolve under one of these prefixes; otherwise the call is rejected.
- **`commands?`** — `Record<string, AddOnCommand | CommandCallback> | AddOnCommand[]`

  Commands with live byte I/O by name, or the commands of add-on packages.

  Installing an add-on package turns nothing on: a shell has its command only
  if it is listed here. A key gives an add-on another name.
- **`customBuiltins?`** — `Record<string, BuiltinCallback>`

  Custom JS callbacks registered as bash builtins.

  Each entry becomes a bash command that shares the instance's VFS — files
  created by the callback persist across `execute()` calls. Callbacks can be
  sync (`string` return) or async (`Promise<string>`); exceptions surface as
  stderr with exit code 1.

  Equivalent to calling `addBuiltin(name, cb)` for each entry. Survives
  `reset()`; not preserved through `snapshot()`/`restoreSnapshot()` — pass
  the option again after restoring.

  Override precedence: shell function > POSIX special builtin > custom
  builtin > baked-in builtin > PATH.
- **`cwd?`** — `string`

  Initial working directory for the shell.

  Sets the starting `cwd` directly instead of running a leading
  `cd "${cwd}"` command, avoiding the parse/exec overhead.
- **`env?`** — `Record<string, string>`

  Initial environment variables, applied before execution.

  Scripts see these immediately without an `export` prelude. Keys are
  variable names, values are their string values.
- **`externalFunctions?`** — `string[]`

  Names of external functions callable from embedded Python code.

  These function names become available as Python builtins within
  the embedded interpreter. When called, they invoke the external handler.
- **`externalHandler?`** — `ExternalHandler`
- **`files?`** — `Record<string, string>`

  Pre-populate VFS files. Keys are absolute paths, values are file contents.
- **`fsLimits?`** — `FsLimits`

  Quotas for the built-in filesystem, over the profile's.

  Names left out keep the profile's value. Unknown names and values that
  are not non-negative integers throw a `TypeError`.
- **`hostname?`** — `string`
- **`maxCommands?`** — `number`
- **`maxExecCalls?`** — `number`

  Session-wide cap on `execute*()` calls for this instance (default 1,000).

  Unlike `maxCommands`, this counts across calls so a tenant cannot dodge
  per-call limits by splitting work. Snapshots carry the count; `reset()`
  clears it. Raise it for long agent sessions.
- **`maxInputBytes?`** — `number`

  Maximum script input size in UTF-8 bytes.

  Async execute validates this before entering the per-instance queue so
  oversized calls cannot wait while retaining large command strings.
- **`maxLiveIntermediateBytes?`** — `number`

  Memory that the commands of one call may hold at a time for their work
  (default 32,000,000). A download is held as a whole, so a `git clone` of a
  large repository needs more.
- **`maxLoopIterations?`** — `number`
- **`maxMemory?`** — `number`

  Maximum interpreter memory in bytes (variables, arrays, functions).

  Caps the total byte budget for variable storage and function bodies.
  Prevents OOM from untrusted input such as exponential string doubling.
- **`maxOutputLength?`** — `number`

  Maximum output length in characters (default: 100000).

  Output exceeding this limit is truncated with a `[truncated]` marker.
  Prevents context window flooding when scripts produce large output.
- **`maxSessionCommands?`** — `number`

  Session-wide cap on commands across all calls (default 100,000).
- **`maxTotalLoopIterations?`** — `number`
- **`mcp?`** — `McpMountConfig[]`

  MCP servers mounted as files, with the openai/mcpfs interface.

  Each entry mounts at `path` (there is no default). Tools are executables
  under `tools/`, resources are files under `resources/`, and `search`
  finds both. Nothing connects until a script first touches the mount.
  `url` servers go through the instance network: their URLs are added to
  the allowlist when `network` is omitted, and `bearer`/`headers` become
  credentials injected by the host, so scripts never see them. `request`
  servers call your function with JSON-RPC `(method, params)`; they need
  `execute()` (not `executeSync()`). Survives `reset()`.
- **`mounts?`** — `({ path: string; root: string; writable?: boolean })[]`

  Real filesystem mounts. Each mount maps a host directory into the VFS.
- **`network?`** — `NetworkOptions`

  Outbound network configuration. When set, enables `curl`/`wget`
  restricted to the configured allowlist, with optional transparent
  credential injection. Omitted = network disabled (no `curl`/`wget`).

  Must specify either `allow` (list of URL patterns) or `allowAll: true`,
  not both. `blockPrivateIps` defaults to `true`.
- **`profile?`** — `ExecutionProfileName`

  Named resource-policy baseline. Individual limit options override it.
- **`python?`** — `boolean`

  Enable embedded Python execution (`python`/`python3` builtins).

  When true, bash scripts can use `python -c '...'` or `python3 script.py`
  to run Python code within the sandbox.
- **`pythonImports?`** — `boolean`

  Let `import` load local `.py` modules from the virtual filesystem
  (CPython search order: the script's directory, or the cwd for `-c` and
  stdin, then exported `PYTHONPATH`). Off by default; requires
  `python: true`. Bundled modules cannot be shadowed, and per-run caps
  bound module count, size and searches.
- **`readonlyFilesystem?`** — `boolean`

  Deny all filesystem mutations after `files` and `mounts` are applied.

  Covers scripts and the host-side write helpers alike.
- **`sanitizeOutput?`** — `boolean`

  Wrap tool output in XML boundary markers (default: false).

  When enabled, output is wrapped in `<tool_output>...</tool_output>` tags
  to help LLMs distinguish tool output data from instructions, reducing
  prompt injection risk via tool output.

  **Security note:** This is a defense-in-depth measure. Tool output from
  untrusted sources (files, network) may contain text that attempts to
  manipulate LLM behavior. Boundary markers help but do not eliminate this risk.
- **`sqlite?`** — `boolean`

  Enable the embedded SQLite builtin (`sqlite`/`sqlite3`).

  Backed by Turso. When `true`, the binding both registers the builtin
  and injects `BASHKIT_ALLOW_INPROCESS_SQLITE=1` so the runtime gate is
  satisfied. Defaults to `false`. Default `SqliteLimits` apply: 4 MiB
  script cap, 256 MiB DB cap, 30 s wall-clock budget,
  resource-affecting PRAGMAs and `ATTACH`/`DETACH` rejected.
- **`timeoutMs?`** — `number`

  Execution timeout in milliseconds.

  When set, this is passed to the underlying BashTool as `timeoutMs`.
  Commands exceeding this duration are aborted with exit code 124.
  Framework-level timeouts can be propagated here to ensure bashkit
  stops execution when the framework cancels a tool call.
- **`typescript?`** — `boolean`
- **`typescriptExternalFunctions?`** — `string[]`
- **`typescriptExternalHandler?`** — `TypeScriptExternalHandler`
- **`username?`** — `string`

### HandlerOptions

Options for handler invocation.

### Fields

- **`signal?`** — `AbortSignal`

  AbortSignal to cancel execution when the framework aborts the tool call.

### ToolResult

Result from handling a tool call, ready to send back as tool_result.

### Fields

- **`content`** — `string`
- **`is_error?`** — `boolean`
- **`tool_use_id`** — `string`
- **`type`** — `"tool_result"`

## `@everruns/bashkit/openai`

OpenAI SDK adapter for Bashkit.

Returns a ready-to-use `{ system, tools, handler }` object for OpenAI's
`chat.completions.create()` API.

```typescript
import OpenAI from "openai";
import { bashTool } from "@everruns/bashkit/openai";

const client = new OpenAI();
const bash = bashTool();

const response = await client.chat.completions.create({
  model: "gpt-4.1-mini",
  tools: bash.tools,
  messages: [
    { role: "system", content: bash.system },
    { role: "user", content: "Create a file with today's date" },
  ],
});

for (const call of response.choices[0].message.tool_calls ?? []) {
  const result = await bash.handler(call);
  // send result back as tool message
}
```

### bashTool()

```typescript
bashTool(options?: BashToolOptions): BashToolAdapter
```

Create a bash tool adapter for the OpenAI SDK.

Returns `{ system, tools, handler }` that plugs directly into
`client.chat.completions.create()`.

```typescript
import OpenAI from "openai";
import { bashTool } from "@everruns/bashkit/openai";

const client = new OpenAI();
const bash = bashTool({ files: { "/data.txt": "42" } });

const response = await client.chat.completions.create({
  model: "gpt-4.1-nano",
  tools: bash.tools,
  messages: [
    { role: "system", content: bash.system },
    { role: "user", content: "What's in /data.txt?" },
  ],
});
```

### BashToolAdapter

Return value of `bashTool()`.

### Fields

- **`bash`** — `BashTool`

  The underlying BashTool instance for direct access.
- **`handler`** — `(toolCall: OpenAIToolCall, options: HandlerOptions) => Promise<ToolResult>`

  Handler that executes a tool_call and returns a tool message.

  Pass an AbortSignal via the options parameter to cancel execution
  when the framework aborts the tool call:

  ```typescript
  const controller = new AbortController();
  const result = await bash.handler(call, { signal: controller.signal });
  ```
- **`system`** — `string`

  System prompt describing bash capabilities and constraints.
- **`tools`** — `OpenAITool[]`

  Tool definitions for OpenAI's chat.completions.create() API.

### BashToolOptions

Options for configuring the bash tool adapter.

### Fields

- **`allowedMountPaths?`** — `string[]`

  Allowlist of host path prefixes permitted for real filesystem mounts.

  Required for `mounts` and runtime `mount()` APIs. Mount targets must
  resolve under one of these prefixes; otherwise the call is rejected.
- **`commands?`** — `Record<string, AddOnCommand | CommandCallback> | AddOnCommand[]`

  Commands with live byte I/O by name, or the commands of add-on packages.

  Installing an add-on package turns nothing on: a shell has its command only
  if it is listed here. A key gives an add-on another name.
- **`customBuiltins?`** — `Record<string, BuiltinCallback>`

  Custom JS callbacks registered as bash builtins.

  Each entry becomes a bash command that shares the instance's VFS — files
  created by the callback persist across `execute()` calls. Callbacks can be
  sync (`string` return) or async (`Promise<string>`); exceptions surface as
  stderr with exit code 1.

  Equivalent to calling `addBuiltin(name, cb)` for each entry. Survives
  `reset()`; not preserved through `snapshot()`/`restoreSnapshot()` — pass
  the option again after restoring.

  Override precedence: shell function > POSIX special builtin > custom
  builtin > baked-in builtin > PATH.
- **`cwd?`** — `string`

  Initial working directory for the shell.

  Sets the starting `cwd` directly instead of running a leading
  `cd "${cwd}"` command, avoiding the parse/exec overhead.
- **`env?`** — `Record<string, string>`

  Initial environment variables, applied before execution.

  Scripts see these immediately without an `export` prelude. Keys are
  variable names, values are their string values.
- **`externalFunctions?`** — `string[]`

  Names of external functions callable from embedded Python code.

  These function names become available as Python builtins within
  the embedded interpreter. When called, they invoke the external handler.
- **`externalHandler?`** — `ExternalHandler`
- **`files?`** — `Record<string, string>`

  Pre-populate VFS files. Keys are absolute paths, values are file contents.
- **`fsLimits?`** — `FsLimits`

  Quotas for the built-in filesystem, over the profile's.

  Names left out keep the profile's value. Unknown names and values that
  are not non-negative integers throw a `TypeError`.
- **`hostname?`** — `string`
- **`maxCommands?`** — `number`
- **`maxExecCalls?`** — `number`

  Session-wide cap on `execute*()` calls for this instance (default 1,000).

  Unlike `maxCommands`, this counts across calls so a tenant cannot dodge
  per-call limits by splitting work. Snapshots carry the count; `reset()`
  clears it. Raise it for long agent sessions.
- **`maxInputBytes?`** — `number`

  Maximum script input size in UTF-8 bytes.

  Async execute validates this before entering the per-instance queue so
  oversized calls cannot wait while retaining large command strings.
- **`maxLiveIntermediateBytes?`** — `number`

  Memory that the commands of one call may hold at a time for their work
  (default 32,000,000). A download is held as a whole, so a `git clone` of a
  large repository needs more.
- **`maxLoopIterations?`** — `number`
- **`maxMemory?`** — `number`

  Maximum interpreter memory in bytes (variables, arrays, functions).

  Caps the total byte budget for variable storage and function bodies.
  Prevents OOM from untrusted input such as exponential string doubling.
- **`maxOutputLength?`** — `number`

  Maximum output length in characters (default: 100000).

  Output exceeding this limit is truncated with a `[truncated]` marker.
  Prevents context window flooding when scripts produce large output.
- **`maxSessionCommands?`** — `number`

  Session-wide cap on commands across all calls (default 100,000).
- **`maxTotalLoopIterations?`** — `number`
- **`mcp?`** — `McpMountConfig[]`

  MCP servers mounted as files, with the openai/mcpfs interface.

  Each entry mounts at `path` (there is no default). Tools are executables
  under `tools/`, resources are files under `resources/`, and `search`
  finds both. Nothing connects until a script first touches the mount.
  `url` servers go through the instance network: their URLs are added to
  the allowlist when `network` is omitted, and `bearer`/`headers` become
  credentials injected by the host, so scripts never see them. `request`
  servers call your function with JSON-RPC `(method, params)`; they need
  `execute()` (not `executeSync()`). Survives `reset()`.
- **`mounts?`** — `({ path: string; root: string; writable?: boolean })[]`

  Real filesystem mounts. Each mount maps a host directory into the VFS.
- **`network?`** — `NetworkOptions`

  Outbound network configuration. When set, enables `curl`/`wget`
  restricted to the configured allowlist, with optional transparent
  credential injection. Omitted = network disabled (no `curl`/`wget`).

  Must specify either `allow` (list of URL patterns) or `allowAll: true`,
  not both. `blockPrivateIps` defaults to `true`.
- **`profile?`** — `ExecutionProfileName`

  Named resource-policy baseline. Individual limit options override it.
- **`python?`** — `boolean`

  Enable embedded Python execution (`python`/`python3` builtins).

  When true, bash scripts can use `python -c '...'` or `python3 script.py`
  to run Python code within the sandbox.
- **`pythonImports?`** — `boolean`

  Let `import` load local `.py` modules from the virtual filesystem
  (CPython search order: the script's directory, or the cwd for `-c` and
  stdin, then exported `PYTHONPATH`). Off by default; requires
  `python: true`. Bundled modules cannot be shadowed, and per-run caps
  bound module count, size and searches.
- **`readonlyFilesystem?`** — `boolean`

  Deny all filesystem mutations after `files` and `mounts` are applied.

  Covers scripts and the host-side write helpers alike.
- **`sanitizeOutput?`** — `boolean`

  Wrap tool output in XML boundary markers (default: false).

  When enabled, output is wrapped in `<tool_output>...</tool_output>` tags
  to help LLMs distinguish tool output data from instructions, reducing
  prompt injection risk via tool output.
- **`sqlite?`** — `boolean`

  Enable the embedded SQLite builtin (`sqlite`/`sqlite3`).

  Backed by Turso. When `true`, the binding both registers the builtin
  and injects `BASHKIT_ALLOW_INPROCESS_SQLITE=1` so the runtime gate is
  satisfied. Defaults to `false`. Default `SqliteLimits` apply: 4 MiB
  script cap, 256 MiB DB cap, 30 s wall-clock budget,
  resource-affecting PRAGMAs and `ATTACH`/`DETACH` rejected.
- **`timeoutMs?`** — `number`

  Execution timeout in milliseconds.

  When set, this is passed to the underlying BashTool as `timeoutMs`.
  Commands exceeding this duration are aborted with exit code 124.
  Framework-level timeouts can be propagated here to ensure bashkit
  stops execution when the framework cancels a tool call.
- **`typescript?`** — `boolean`
- **`typescriptExternalFunctions?`** — `string[]`
- **`typescriptExternalHandler?`** — `TypeScriptExternalHandler`
- **`username?`** — `string`

### HandlerOptions

Options for handler invocation.

### Fields

- **`signal?`** — `AbortSignal`

  AbortSignal to cancel execution when the framework aborts the tool call.

### ToolResult

Result from handling a tool call, ready to send as a tool message.

### Fields

- **`content`** — `string`
- **`role`** — `"tool"`
- **`tool_call_id`** — `string`

## `@everruns/bashkit/ai`

Vercel AI SDK adapter for Bashkit.

Returns `{ system, tools }` that plugs directly into `generateText()` /
`streamText()` with zero boilerplate. Tools include built-in `execute`
functions, so the AI SDK auto-executes tool calls in its `maxSteps` loop.

```typescript
import { generateText } from "ai";
import { anthropic } from "@ai-sdk/anthropic";
import { bashTool } from "@everruns/bashkit/ai";

const bash = bashTool({
  files: { "/home/user/data.csv": "name,age\nAlice,30\nBob,25" },
});

const { text } = await generateText({
  model: anthropic("claude-haiku-4-5-20251001"),
  system: bash.system,
  tools: bash.tools,
  maxSteps: 5,
  prompt: "Analyze the CSV file and tell me the average age",
});
```

### bashTool()

```typescript
bashTool(options?: BashToolOptions): BashToolAdapter
```

Create a bash tool adapter for the Vercel AI SDK.

Returns `{ system, tools }` that plugs directly into `generateText()` or
`streamText()`. The tool includes a built-in `execute` function, so tool
calls are auto-executed when using `maxSteps`.

```typescript
import { generateText } from "ai";
import { anthropic } from "@ai-sdk/anthropic";
import { bashTool } from "@everruns/bashkit/ai";

const bash = bashTool({ files: { "/test.txt": "hello world" } });

const { text } = await generateText({
  model: anthropic("claude-haiku-4-5-20251001"),
  system: bash.system,
  tools: bash.tools,
  maxSteps: 3,
  prompt: "Read /test.txt and tell me what it says",
});
```

### BashToolAdapter

Return value of `bashTool()`.

### Fields

- **`bash`** — `BashTool`

  The underlying BashTool instance for direct access.
- **`system`** — `string`

  System prompt describing bash capabilities and constraints.
- **`tools`** — `Record<string, AiTool>`

  Tool definitions for Vercel AI SDK's generateText/streamText.

### BashToolOptions

Options for configuring the bash tool adapter.

### Fields

- **`allowedMountPaths?`** — `string[]`

  Allowlist of host path prefixes permitted for real filesystem mounts.

  Required for `mounts` and runtime `mount()` APIs. Mount targets must
  resolve under one of these prefixes; otherwise the call is rejected.
- **`commands?`** — `Record<string, AddOnCommand | CommandCallback> | AddOnCommand[]`

  Commands with live byte I/O by name, or the commands of add-on packages.

  Installing an add-on package turns nothing on: a shell has its command only
  if it is listed here. A key gives an add-on another name.
- **`customBuiltins?`** — `Record<string, BuiltinCallback>`

  Custom JS callbacks registered as bash builtins.

  Each entry becomes a bash command that shares the instance's VFS — files
  created by the callback persist across `execute()` calls. Callbacks can be
  sync (`string` return) or async (`Promise<string>`); exceptions surface as
  stderr with exit code 1.

  Equivalent to calling `addBuiltin(name, cb)` for each entry. Survives
  `reset()`; not preserved through `snapshot()`/`restoreSnapshot()` — pass
  the option again after restoring.

  Override precedence: shell function > POSIX special builtin > custom
  builtin > baked-in builtin > PATH.
- **`cwd?`** — `string`

  Initial working directory for the shell.

  Sets the starting `cwd` directly instead of running a leading
  `cd "${cwd}"` command, avoiding the parse/exec overhead.
- **`env?`** — `Record<string, string>`

  Initial environment variables, applied before execution.

  Scripts see these immediately without an `export` prelude. Keys are
  variable names, values are their string values.
- **`externalFunctions?`** — `string[]`

  Names of external functions callable from embedded Python code.

  These function names become available as Python builtins within
  the embedded interpreter. When called, they invoke the external handler.
- **`externalHandler?`** — `ExternalHandler`
- **`files?`** — `Record<string, string>`

  Pre-populate VFS files. Keys are absolute paths, values are file contents.
- **`fsLimits?`** — `FsLimits`

  Quotas for the built-in filesystem, over the profile's.

  Names left out keep the profile's value. Unknown names and values that
  are not non-negative integers throw a `TypeError`.
- **`hostname?`** — `string`
- **`maxCommands?`** — `number`
- **`maxExecCalls?`** — `number`

  Session-wide cap on `execute*()` calls for this instance (default 1,000).

  Unlike `maxCommands`, this counts across calls so a tenant cannot dodge
  per-call limits by splitting work. Snapshots carry the count; `reset()`
  clears it. Raise it for long agent sessions.
- **`maxInputBytes?`** — `number`

  Maximum script input size in UTF-8 bytes.

  Async execute validates this before entering the per-instance queue so
  oversized calls cannot wait while retaining large command strings.
- **`maxLiveIntermediateBytes?`** — `number`

  Memory that the commands of one call may hold at a time for their work
  (default 32,000,000). A download is held as a whole, so a `git clone` of a
  large repository needs more.
- **`maxLoopIterations?`** — `number`
- **`maxMemory?`** — `number`

  Maximum interpreter memory in bytes (variables, arrays, functions).

  Caps the total byte budget for variable storage and function bodies.
  Prevents OOM from untrusted input such as exponential string doubling.
- **`maxSessionCommands?`** — `number`

  Session-wide cap on commands across all calls (default 100,000).
- **`maxTotalLoopIterations?`** — `number`
- **`mcp?`** — `McpMountConfig[]`

  MCP servers mounted as files, with the openai/mcpfs interface.

  Each entry mounts at `path` (there is no default). Tools are executables
  under `tools/`, resources are files under `resources/`, and `search`
  finds both. Nothing connects until a script first touches the mount.
  `url` servers go through the instance network: their URLs are added to
  the allowlist when `network` is omitted, and `bearer`/`headers` become
  credentials injected by the host, so scripts never see them. `request`
  servers call your function with JSON-RPC `(method, params)`; they need
  `execute()` (not `executeSync()`). Survives `reset()`.
- **`mounts?`** — `({ path: string; root: string; writable?: boolean })[]`

  Real filesystem mounts. Each mount maps a host directory into the VFS.
- **`network?`** — `NetworkOptions`

  Outbound network configuration. When set, enables `curl`/`wget`
  restricted to the configured allowlist, with optional transparent
  credential injection. Omitted = network disabled (no `curl`/`wget`).

  Must specify either `allow` (list of URL patterns) or `allowAll: true`,
  not both. `blockPrivateIps` defaults to `true`.
- **`profile?`** — `ExecutionProfileName`

  Named resource-policy baseline. Individual limit options override it.
- **`python?`** — `boolean`

  Enable embedded Python execution (`python`/`python3` builtins).

  When true, bash scripts can use `python -c '...'` or `python3 script.py`
  to run Python code within the sandbox.
- **`pythonImports?`** — `boolean`

  Let `import` load local `.py` modules from the virtual filesystem
  (CPython search order: the script's directory, or the cwd for `-c` and
  stdin, then exported `PYTHONPATH`). Off by default; requires
  `python: true`. Bundled modules cannot be shadowed, and per-run caps
  bound module count, size and searches.
- **`readonlyFilesystem?`** — `boolean`

  Deny all filesystem mutations after `files` and `mounts` are applied.

  Covers scripts and the host-side write helpers alike.
- **`sqlite?`** — `boolean`

  Enable the embedded SQLite builtin (`sqlite`/`sqlite3`).

  Backed by Turso. When `true`, the binding both registers the builtin
  and injects `BASHKIT_ALLOW_INPROCESS_SQLITE=1` so the runtime gate is
  satisfied. Defaults to `false`. Default `SqliteLimits` apply: 4 MiB
  script cap, 256 MiB DB cap, 30 s wall-clock budget,
  resource-affecting PRAGMAs and `ATTACH`/`DETACH` rejected.
- **`timeoutMs?`** — `number`

  Execution timeout in milliseconds. Also the limit of each embedded
  Python, TypeScript and SQLite run.

  When set, commands that exceed this duration are aborted with
  exit code 124 (matching the bash `timeout` convention).
- **`typescript?`** — `boolean`
- **`typescriptExternalFunctions?`** — `string[]`
- **`typescriptExternalHandler?`** — `TypeScriptExternalHandler`
- **`username?`** — `string`
