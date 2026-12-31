import {
  assertRuntimeAccess,
  captureRuntimeSession,
  configureRuntimeFunctions,
  executeNativeRuntime,
  validateRuntimeFunctions,
} from "./runtime-functions.js";
import type {
  RuntimeFunctionOptions,
  RuntimeSession,
} from "./runtime-functions.js";
export type {
  ExternalHandler,
  TypeScriptExternalHandler,
  HostFunctionContext,
  RuntimeValue,
} from "./runtime-functions.js";
import { AsyncResource } from "node:async_hooks";
import { types } from "node:util";
import type {
  Bash as NativeBashType,
  BashTool as NativeBashToolType,
  ExecResult,
  BashOptions as NativeBashOptions,
  SnapshotOptions as NativeSnapshotOptions,
  NetworkOptions,
  NetworkCredential,
  NetworkCredentialPlaceholder,
  CredentialHeader,
  ShellState,
  ScriptAnalysis,
  AnalyzedCommand,
  AnalyzedRedirect,
  AnalyzedUpload,
  ExecutionProfileName as NativeExecutionProfileName,
  Terminal as NativeTerminalType,
  TerminalOptions,
  TerminalCommandRecord,
  TerminalActivityInfo,
} from "./index.cjs";
import {
  BashError,
  DEFAULT_MAX_INPUT_BYTES,
  inputTooLargeExecResult,
  native,
  queueAsyncExecute,
} from "./internal.js";

export type {
  ScriptAnalysis,
  AnalyzedCommand,
  AnalyzedRedirect,
  AnalyzedUpload,
};
export { BashError };
export type { TerminalOptions, TerminalCommandRecord, TerminalActivityInfo };

/** Closed typed execution-policy selectors. */
export const ExecutionProfile = Object.freeze({
  Hardened: "Hardened",
  Standard: "Standard",
  Interactive: "Interactive",
} as const);
export type ExecutionProfileName =
  (typeof ExecutionProfile)[keyof typeof ExecutionProfile];

const NativeBash: typeof NativeBashType = native.Bash;
const NativeBashTool: typeof NativeBashToolType = native.BashTool;
const NativeTerminal: typeof NativeTerminalType = native.Terminal;
const nativeGetVersion: () => string = native.getVersion;
const nativeCommandReadChunk: (input: unknown) => Promise<Uint8Array | null> =
  native.__commandReadChunk;
const nativeCommandWrite: (
  output: unknown,
  bytes: Uint8Array,
) => Promise<void> = native.__commandWrite;
const nativeHttpRequest: (
  client: unknown,
  method: string,
  url: string,
  headers: string[][],
  body?: Uint8Array,
) => Promise<{ status: number; headers: string[][]; body: Uint8Array }> =
  native.__httpRequest;
const nativeCreateFileSystem: (fsLimits?: FsLimits) => any =
  native.__createFileSystem;
const nativeRealFileSystem: (
  hostPath: string,
  writable?: boolean,
  allowedMountPaths?: string[],
  fsLimits?: FsLimits,
) => any = native.__realFileSystem;
const nativeImportFileSystem: (external: unknown) => any =
  native.__importFileSystem;
const nativeLazyFileSystem: (
  dispatcher: (request: string) => Promise<string>,
  fsLimits?: FsLimits,
) => any = native.__lazyFileSystem;
const nativeHostFileSystem: (
  dispatcher: (request: string) => Promise<string>,
  methods: string[],
  fsLimits?: FsLimits,
  maxDirEntries?: number,
) => any = native.__hostFileSystem;
const nativeFileSystemToExternal: (fs: any) => unknown =
  native.__fileSystemToExternal;
const nativeFileSystemReadFile: (fs: any, path: string) => string =
  native.__fileSystemReadFile;
const nativeFileSystemWriteFile: (
  fs: any,
  path: string,
  content: string,
) => void = native.__fileSystemWriteFile;
const nativeFileSystemAppendFile: (
  fs: any,
  path: string,
  content: string,
) => void = native.__fileSystemAppendFile;
const nativeFileSystemMkdir: (
  fs: any,
  path: string,
  recursive?: boolean,
) => void = native.__fileSystemMkdir;
const nativeFileSystemRemove: (
  fs: any,
  path: string,
  recursive?: boolean,
) => void = native.__fileSystemRemove;
const nativeFileSystemStat: (
  fs: any,
  path: string,
) => {
  fileType: string;
  size: number;
  mode: number;
  modified: number;
  created: number;
} = native.__fileSystemStat;
const nativeFileSystemLstat: typeof nativeFileSystemStat =
  native.__fileSystemLstat;
const nativeFileSystemExists: (fs: any, path: string) => boolean =
  native.__fileSystemExists;
const nativeFileSystemReadDir: (
  fs: any,
  path: string,
) => Array<{
  name: string;
  metadata: {
    fileType: string;
    size: number;
    mode: number;
    modified: number;
    created: number;
  };
}> = native.__fileSystemReadDir;
const nativeFileSystemSymlink: (fs: any, target: string, link: string) => void =
  native.__fileSystemSymlink;
const nativeFileSystemReadLink: (fs: any, path: string) => string =
  native.__fileSystemReadLink;
const nativeFileSystemChmod: (fs: any, path: string, mode: number) => void =
  native.__fileSystemChmod;
const nativeFileSystemRename: (
  fs: any,
  fromPath: string,
  toPath: string,
) => void = native.__fileSystemRename;
const nativeFileSystemCopy: (
  fs: any,
  fromPath: string,
  toPath: string,
) => void = native.__fileSystemCopy;

export type {
  ExecResult,
  NetworkOptions,
  NetworkCredential,
  NetworkCredentialPlaceholder,
  CredentialHeader,
  ShellState,
};

/**
 * A file value: either a string, a sync function returning a string,
 * or an async function returning a Promise<string>.
 *
 * Function values are resolved lazily on first read and cached.
 */
export type FileValue = string | (() => string) | (() => Promise<string>);

/**
 * Execution context passed to a custom builtin registered via
 * `customBuiltins` or `addBuiltin`.
 *
 * `name`, `argv`, `stdin`, `env`, and `cwd` are snapshots of the shell
 * state at invocation time; `fs` is a live handle to the interpreter's
 * virtual filesystem.
 */
export interface BuiltinContext {
  /** The command name as invoked. */
  readonly name: string;
  /** Arguments (not including the command name). */
  readonly argv: string[];
  /** Piped input, or `null` if there is no pipe. */
  readonly stdin: string | null;
  /** Environment variables visible at the call site. */
  readonly env: Record<string, string>;
  /** Current working directory. */
  readonly cwd: string;
  /**
   * Live handle to the interpreter's virtual filesystem — the same VFS the
   * executing script sees. Reads observe earlier script writes and writes
   * are visible to subsequent commands. Inherits mounts and read-only
   * configuration.
   */
  readonly fs: FileSystem;
  /**
   * Execution-scoped cancellation signal.
   *
   * Aborted on `bash.cancel()`, caller `signal` abort, and execution timeout.
   * Pass to `fetch` (or use `ctx.fetch`) so hanging I/O aborts promptly.
   */
  readonly signal: AbortSignal;
  /** Throw an `AbortError` when `signal` is aborted. */
  throwIfCancelled(): void;
  /**
   * Run `handler` on cancellation. Returns an unsubscribe function.
   * The handler fires at most once per invocation.
   */
  onCancel(handler: () => void): () => void;
  /**
   * Cancellation-aware fetch: combines `signal` with `init.signal`
   * so either source aborts the request.
   *
   * This is the `fetch` of Node: it reaches every host. For requests that
   * keep to the shell's `network` allowlist use {@link BuiltinContext.http}.
   */
  fetch(input: any, init?: any): Promise<Response>;
  /** The shell's own HTTP client, or `null` without the `network` option. */
  readonly http: ShellHttpClient | null;
}

/**
 * The HTTP client of the shell that runs a callback.
 *
 * The `network` option applies as to `curl`: allowlist, private address check,
 * credentials and timeout. The client stops working when the execution ends.
 */
export interface ShellHttpClient {
  /**
   * Like the global `fetch`, with these differences: a refused URL rejects with
   * the error `code` `"EACCES"`, a timeout with `"ETIMEDOUT"`; redirects are not
   * followed (read `location` and make another request, which is checked in
   * turn); the body arrives whole; the methods are GET, POST, PUT, DELETE, HEAD
   * and PATCH.
   */
  fetch(input: string | URL | Request, init?: RequestInit): Promise<Response>;
}

/**
 * A command of an add-on package, such as `markkit()` of
 * `@everruns/bashkit-markkit`.
 */
export interface AddOnCommand {
  readonly name: string;
  /** Native handle. */
  readonly external: unknown;
}

/**
 * Callback signature for custom builtins. Return the stdout to emit.
 * Both sync (`string`) and async (`Promise<string>`) returns are supported.
 * Exceptions / rejections surface as stderr with exit code 1.
 */
export type BuiltinCallback = (ctx: BuiltinContext) => string | Promise<string>;

/**
 * Quotas for the built-in in-memory filesystem ({@link BashOptions.fsLimits}).
 *
 * The same set as the Python binding's `fs_limits=`.
 */
export interface FsLimits {
  /** Bytes over all files. */
  maxTotalBytes?: number;
  /** Bytes in one file. */
  maxFileSize?: number;
  maxFileCount?: number;
  maxDirCount?: number;
  maxPathDepth?: number;
  /** Bytes in one path component. */
  maxFilenameLength?: number;
  /** Bytes in a whole path. */
  maxPathLength?: number;
}

/**
 * Options for creating a Bash or BashTool instance.
 */
export interface BashOptions extends RuntimeFunctionOptions {
  /** Named resource-policy baseline. Individual limit options override it. */
  profile?: ExecutionProfileName;
  username?: string;
  hostname?: string;
  /**
   * Initial working directory for the shell.
   *
   * Sets the starting `cwd` directly instead of running a leading
   * `cd "${cwd}"` command, avoiding the parse/exec overhead.
   *
   * @example
   * ```typescript
   * const bash = new Bash({ cwd: "/home/user" });
   * ```
   */
  cwd?: string;
  /**
   * Initial environment variables, applied before execution.
   *
   * Scripts see these immediately without an `export` prelude. Keys are
   * variable names, values are their string values.
   *
   * @example
   * ```typescript
   * const bash = new Bash({ env: { HOME: "/home/user", LANG: "en_US.UTF-8" } });
   * ```
   */
  env?: Record<string, string>;
  maxCommands?: number;
  maxLoopIterations?: number;
  maxTotalLoopIterations?: number;
  /**
   * Session-wide cap on `execute*()` calls for this instance (default 1,000).
   *
   * Unlike `maxCommands`, this counts across calls so a tenant cannot dodge
   * per-call limits by splitting work. Snapshots carry the count; `reset()`
   * clears it. Raise it for long agent sessions.
   *
   * @example
   * ```typescript
   * const bash = new Bash({ maxExecCalls: 50_000 });
   * ```
   */
  maxExecCalls?: number;
  /**
   * Session-wide cap on commands across all calls (default 100,000).
   */
  maxSessionCommands?: number;
  /**
   * Maximum script input size in UTF-8 bytes.
   *
   * Async execute validates this before entering the per-instance queue so
   * oversized calls cannot wait while retaining large command strings.
   */
  maxInputBytes?: number;
  /**
   * Memory that the commands of one call may hold at a time for their work
   * (default 32,000,000). A download is held as a whole, so a `git clone` of a
   * large repository needs more.
   */
  maxLiveIntermediateBytes?: number;
  /**
   * Maximum interpreter memory in bytes (variables, arrays, functions).
   *
   * Caps the total byte budget for variable storage and function bodies.
   * Prevents OOM from untrusted input such as exponential string doubling.
   *
   * @example
   * ```typescript
   * const bash = new Bash({ maxMemory: 10 * 1024 * 1024 }); // 10 MB
   * ```
   */
  maxMemory?: number;
  /**
   * Execution timeout in milliseconds. Also the limit of each embedded
   * Python, TypeScript and SQLite run.
   *
   * When set, commands that exceed this duration are aborted with
   * exit code 124 (matching the bash `timeout` convention).
   *
   * @example
   * ```typescript
   * const bash = new Bash({ timeoutMs: 30000 }); // 30 seconds
   * ```
   */
  timeoutMs?: number;
  /**
   * Files to mount in the virtual filesystem.
   * Keys are absolute paths, values are content strings or lazy providers.
   *
   * String values are mounted immediately. Function values are called on
   * first read and the result is cached.
   *
   * @example
   * ```typescript
   * const bash = await Bash.create({
   *   files: {
   *     "/data/config.json": '{"key": "value"}',
   *     "/data/large.json": () => fetchData(),
   *     "/data/remote.txt": async () => await fetch(url).then(r => r.text()),
   *   }
   * });
   * ```
   */
  files?: Record<string, FileValue>;
  /**
   * Real filesystem mounts. Each mount maps a host directory into the VFS.
   *
   * @example
   * ```typescript
   * const bash = new Bash({
   *   mounts: [
   *     { path: "/docs", root: "/real/path/to/docs" },
   *   ],
   * });
   * ```
   */
  mounts?: Array<{ path: string; root: string; writable?: boolean }>;
  /**
   * Allowlist of host path prefixes permitted for real filesystem mounts.
   *
   * Required for `mounts` and runtime `mount()` APIs. Mount targets must
   * resolve under one of these prefixes; otherwise the call is rejected.
   */
  allowedMountPaths?: string[];
  /**
   * Quotas for the built-in filesystem, over the profile's.
   *
   * Names left out keep the profile's value. Unknown names and values that
   * are not non-negative integers throw a `TypeError`.
   *
   * @example
   * ```typescript
   * const bash = new Bash({ fsLimits: { maxFileCount: 50_000 } });
   * ```
   */
  fsLimits?: FsLimits;
  /**
   * Deny all filesystem mutations after `files` and `mounts` are applied.
   *
   * Covers scripts and the host-side write helpers alike.
   */
  readonlyFilesystem?: boolean;
  /**
   * Enable embedded Python execution (`python`/`python3` builtins).
   *
   * When true, bash scripts can use `python -c '...'` or `python3 script.py`
   * to run Python code within the sandbox.
   */
  python?: boolean;
  /**
   * Let `import` load local `.py` modules from the virtual filesystem
   * (CPython search order: the script's directory, or the cwd for `-c` and
   * stdin, then exported `PYTHONPATH`). Off by default; requires
   * `python: true`. Bundled modules cannot be shadowed, and per-run caps
   * bound module count, size and searches.
   */
  pythonImports?: boolean;
  /**
   * Enable the embedded SQLite builtin (`sqlite`/`sqlite3`).
   *
   * Backed by Turso. When `true`, the binding both registers the builtin
   * and injects `BASHKIT_ALLOW_INPROCESS_SQLITE=1` so the runtime gate is
   * satisfied. Defaults to `false`. Default `SqliteLimits` apply: 4 MiB
   * script cap, 256 MiB DB cap, 30 s wall-clock budget,
   * resource-affecting PRAGMAs and `ATTACH`/`DETACH` rejected.
   */
  sqlite?: boolean;
  /**
   * Outbound network configuration. When set, enables `curl`/`wget`
   * restricted to the configured allowlist, with optional transparent
   * credential injection. Omitted = network disabled (no `curl`/`wget`).
   *
   * Must specify either `allow` (list of URL patterns) or `allowAll: true`,
   * not both. `blockPrivateIps` defaults to `true`.
   *
   * @example
   * ```typescript
   * const bash = new Bash({
   *   network: {
   *     allow: ["https://api.example.com/**"],
   *     credentials: [
   *       { pattern: "https://api.example.com/**", kind: "bearer", token: secret },
   *     ],
   *   },
   * });
   * ```
   */
  network?: NetworkOptions;
  /**
   * Names of external functions callable from embedded Python code.
   *
   * These function names become available as Python builtins within
   * the embedded interpreter. When called, they invoke the external handler.
   */
  externalFunctions?: string[];
  /**
   * Custom JS callbacks registered as bash builtins.
   *
   * Each entry becomes a bash command that shares the instance's VFS — files
   * created by the callback persist across `execute()` calls. Callbacks can be
   * sync (`string` return) or async (`Promise<string>`); exceptions surface as
   * stderr with exit code 1.
   *
   * Equivalent to calling `addBuiltin(name, cb)` for each entry. Survives
   * `reset()`; not preserved through `snapshot()`/`restoreSnapshot()` — pass
   * the option again after restoring.
   *
   * Override precedence: shell function > POSIX special builtin > custom
   * builtin > baked-in builtin > PATH.
   *
   * @example
   * ```typescript
   * const bash = new Bash({
   *   customBuiltins: {
   *     "get-order": (ctx) =>
   *       JSON.stringify({ id: ctx.argv[0], status: "shipped" }) + "\n",
   *   },
   * });
   * await bash.execute("mkdir -p /scratch");
   * await bash.execute("get-order 42 > /scratch/order.json");
   * console.log((await bash.execute("cat /scratch/order.json")).stdout);
   * ```
   */
  customBuiltins?: Record<string, BuiltinCallback>;
  /**
   * Commands with live byte I/O by name, or the commands of add-on packages.
   *
   * Installing an add-on package turns nothing on: a shell has its command only
   * if it is listed here. A key gives an add-on another name.
   *
   * @example
   * ```typescript
   * import { markkit } from "@everruns/bashkit-markkit";
   * const bash = new Bash({ commands: [markkit()] });
   * ```
   */
  commands?: AddOnCommand[] | Record<string, CommandCallback | AddOnCommand>;
  /**
   * MCP servers mounted as files, with the openai/mcpfs interface.
   *
   * Each entry mounts at `path` (there is no default). Tools are executables
   * under `tools/`, resources are files under `resources/`, and `search`
   * finds both. Nothing connects until a script first touches the mount.
   * `url` servers go through the instance network: their URLs are added to
   * the allowlist when `network` is omitted, and `bearer`/`headers` become
   * credentials injected by the host, so scripts never see them. `request`
   * servers call your function with JSON-RPC `(method, params)`; they need
   * `execute()` (not `executeSync()`). Survives `reset()`.
   *
   * @example
   * ```typescript
   * const bash = new Bash({
   *   mcp: [{ path: "/mcp", servers: [{ name: "crm", url: "https://crm.example/mcp", bearer: token }] }],
   * });
   * await bash.execute("/mcp/crm/search --tools contact");
   * ```
   */
  mcp?: McpMountConfig[];
}

/** One notification of an MCP server, see {@link McpServerConfig.stream}. */
export interface McpNotification {
  method: string;
  params?: unknown;
}

/** One MCP server in {@link McpMountConfig}: exactly one of `url` or `request`. */
export interface McpServerConfig {
  /** Directory name under the mount (`/` not allowed). */
  name: string;
  /** Streamable HTTP endpoint. */
  url?: string;
  /** Bearer token injected by the host for `url` servers. */
  bearer?: string;
  /** Extra headers injected by the host for `url` servers. */
  headers?: Record<string, string>;
  /**
   * In-process server: called with a JSON-RPC method and params; returns
   * (or resolves to) the result. Throw an error with a numeric `code` for a
   * JSON-RPC error.
   */
  request?: (method: string, params: unknown) => unknown | Promise<unknown>;
  /**
   * Pushes MCP Events for a `request` server (`events/stream`): an async
   * generator that yields each notification. `signal` aborts when the script
   * stops reading. Without it events are polled for through `request`.
   */
  stream?: (
    method: string,
    params: unknown,
    options: { signal: AbortSignal },
  ) => AsyncIterable<McpNotification>;
  /** Resource URIs to expose even when `resources/list` omits them. */
  resources?: string[];
}

/** One MCP mount for {@link BashOptions.mcp}. */
export interface McpMountConfig {
  /** Absolute mount path, e.g. `/mcp`. */
  path: string;
  servers: McpServerConfig[];
  /** Mount one server at the root instead of under its name. */
  single?: boolean;
  /**
   * Longest one tool call may take, in milliseconds (default 5000). `timeoutMs`
   * still ends the whole execution.
   */
  toolTimeoutMs?: number;
  /** Longest one resource read may take, in milliseconds (default 5000). */
  resourceTimeoutMs?: number;
}

export interface SnapshotOptions {
  excludeFilesystem?: boolean;
  excludeFunctions?: boolean;
  /**
   * Secret key used to authenticate snapshot bytes with HMAC-SHA256.
   * Required for BashTool snapshots because tool snapshots may cross tenant
   * or network trust boundaries. Recommended for any snapshot accepted from
   * users, shared storage, or remote callers.
   */
  hmacKey?: Uint8Array;
}

export interface OutputChunk {
  stdout: string;
  stderr: string;
}

export type OnOutput = (chunk: OutputChunk) => void;

/** Request-scoped byte I/O for a live shell command. */
export interface CommandContext {
  name: string;
  argv: string[];
  env: Record<string, string>;
  cwd: string;
  fs: FileSystem;
  stdin: AsyncIterable<Uint8Array> & {
    readChunk(): Promise<Uint8Array | null>;
  };
  stdout: { write(bytes: Uint8Array): Promise<void> };
  stderr: { write(bytes: Uint8Array): Promise<void> };
  /** The shell's own HTTP client, or `null` without the `network` option. */
  http: ShellHttpClient | null;
}
export type CommandCallback = (
  ctx: CommandContext,
) => Promise<number | { exitCode: number }>;

export interface ExecuteOptions {
  /** Capture this many bytes per stream in addition to optional live sinks. */
  capture?: number;
  /** Awaited byte sinks apply backpressure. Omitted capture retains no output. */
  stdout?: (bytes: Uint8Array) => void | Promise<void>;
  stderr?: (bytes: Uint8Array) => void | Promise<void>;

  signal?: AbortSignal;
  /**
   * Live chunk callback. Must be synchronous.
   *
   * Limitation: do not call back into the same `Bash` / `BashTool` instance
   * from this handler (`execute*`, `readFile`, `fs()`, etc.). The current
   * binding rejects same-instance re-entry to avoid deadlocks and runtime
   * panics.
   */
  onOutput?: OnOutput;
}

type NativeOnOutput = (chunkPair: [string, string]) => string | undefined;
const ASYNC_ON_OUTPUT_ERROR =
  "onOutput must be synchronous and must not return a Promise";

function isAsyncFunction(fn: Function): boolean {
  return Object.prototype.toString.call(fn) === "[object AsyncFunction]";
}

function isPromiseLike(value: unknown): value is PromiseLike<unknown> {
  return (
    value !== null &&
    (typeof value === "object" || typeof value === "function") &&
    typeof (value as { then?: unknown }).then === "function"
  );
}

function cancelledExecResult(): ExecResult {
  // Preserve prior behavior: cancellation does not populate stderr.
  return {
    stdout: "",
    stdoutBytes: [],
    stderr: "",
    stderrBytes: [],
    exitCode: 1,
    error: "execution cancelled",
    stdoutTruncated: false,
    stderrTruncated: false,
    finalEnv: undefined,
    success: false,
  };
}

function bindOnOutputToCurrentAsyncContext(onOutput: OnOutput): OnOutput {
  return AsyncResource.bind(onOutput) as OnOutput;
}

function toNativeOnOutput(onOutput?: OnOutput): NativeOnOutput | undefined {
  if (!onOutput) return undefined;
  if (isAsyncFunction(onOutput)) {
    throw new TypeError(ASYNC_ON_OUTPUT_ERROR);
  }
  const onOutputWithContext = bindOnOutputToCurrentAsyncContext(onOutput);
  // The native binding passes one tuple payload `[stdoutChunk, stderrChunk]`.
  // Adapt that odd FFI shape here so the public wrapper API stays future-proof.
  return ([stdoutChunk, stderrChunk]) => {
    try {
      const result = onOutputWithContext({
        stdout: stdoutChunk,
        stderr: stderrChunk,
      });
      if (isPromiseLike(result)) {
        void Promise.resolve(result).catch(() => {});
        return ASYNC_ON_OUTPUT_ERROR;
      }
      return undefined;
    } catch (error) {
      // THREAT[TM-INF-028]: never propagate error.stack — it contains host file
      // paths and function names. Use error.message only, and strip path-like
      // patterns so attacker-controlled output cannot smuggle them.
      const raw =
        error instanceof Error
          ? (error.message ?? error.toString())
          : String(error);
      // Remove absolute-path and file:// URL segments from the message.
      // Use a negative lookbehind so paths after punctuation (e.g. "at(/home/…")
      // are also stripped, not just paths preceded by whitespace.
      const sanitized = raw
        .replace(/file:\/\/[^\s]*/g, "<path>")
        .replace(/(?<!\w)\/[^\s]*/g, "<path>");
      return sanitized.slice(0, 256) || "output callback failed";
    }
  };
}

/**
 * Resolve file values: sync functions are called immediately,
 * async functions are awaited. Returns a plain string map.
 */
async function resolveFiles(
  files?: Record<string, FileValue>,
): Promise<Record<string, string> | undefined> {
  if (!files) return undefined;
  const resolved: Record<string, string> = {};
  for (const [path, value] of Object.entries(files)) {
    if (typeof value === "string") {
      resolved[path] = value;
    } else if (typeof value === "function") {
      const result = value();
      resolved[path] =
        result instanceof Promise ? await result : (result as string);
    }
  }
  return resolved;
}

/**
 * Resolve file values synchronously. Throws if any value is async.
 */
function resolveFilesSync(
  files?: Record<string, FileValue>,
): Record<string, string> | undefined {
  if (!files) return undefined;
  const resolved: Record<string, string> = {};
  for (const [path, value] of Object.entries(files)) {
    if (typeof value === "string") {
      resolved[path] = value;
    } else if (typeof value === "function") {
      const result = value();
      if (result instanceof Promise) {
        throw new Error(
          `File "${path}" has an async provider. Use Bash.create() instead of new Bash() for async file values.`,
        );
      }
      resolved[path] = result as string;
    }
  }
  return resolved;
}

const FS_LIMIT_KEYS = [
  "maxTotalBytes",
  "maxFileSize",
  "maxFileCount",
  "maxDirCount",
  "maxPathDepth",
  "maxFilenameLength",
  "maxPathLength",
] as const satisfies readonly (keyof FsLimits)[];

/** Refuse a misspelled or malformed quota: ignoring it would drop a bound. */
function checkedFsLimits(limits?: FsLimits): FsLimits | undefined {
  if (limits === undefined) return undefined;
  if (typeof limits !== "object" || limits === null || Array.isArray(limits)) {
    throw new TypeError("fsLimits must be an object");
  }
  for (const [key, value] of Object.entries(limits)) {
    if (!(FS_LIMIT_KEYS as readonly string[]).includes(key)) {
      throw new TypeError(
        `unknown fsLimits key ${JSON.stringify(key)}; expected one of ${FS_LIMIT_KEYS.join(", ")}`,
      );
    }
    if (value !== undefined && !(Number.isSafeInteger(value) && value >= 0)) {
      throw new TypeError(`fsLimits.${key} must be a non-negative integer`);
    }
  }
  return limits;
}

function toNativeOptions(
  options?: BashOptions,
  resolvedFiles?: Record<string, string>,
): NativeBashOptions | undefined {
  validateRuntimeFunctions(options);
  if (!options && !resolvedFiles) return undefined;
  return {
    username: options?.username,
    profile: options?.profile as NativeExecutionProfileName | undefined,
    hostname: options?.hostname,
    cwd: options?.cwd,
    env: options?.env,
    maxCommands: options?.maxCommands,
    maxLoopIterations: options?.maxLoopIterations,
    maxTotalLoopIterations: options?.maxTotalLoopIterations,
    maxExecCalls: options?.maxExecCalls,
    maxSessionCommands: options?.maxSessionCommands,
    maxMemory: options?.maxMemory,
    maxInputBytes: options?.maxInputBytes,
    maxLiveIntermediateBytes: options?.maxLiveIntermediateBytes,
    timeoutMs: options?.timeoutMs,
    files: resolvedFiles,
    mounts: options?.mounts?.map((m) => ({
      hostPath: m.root,
      vfsPath: m.path,
      writable: m.writable,
    })),
    allowedMountPaths: options?.allowedMountPaths,
    fsLimits: checkedFsLimits(options?.fsLimits),
    readonlyFilesystem: options?.readonlyFilesystem,
    python: options?.python,
    pythonImports: options?.pythonImports,
    externalFunctions: options?.externalFunctions,
    typescript: options?.typescript,
    typescriptExternalFunctions: options?.typescriptExternalFunctions,
    sqlite: options?.sqlite,
    network: mcpNetwork(options),
  };
}

const MCP_TIMEOUT_KEYS = ["toolTimeoutMs", "resourceTimeoutMs"] as const;
const MCP_MOUNT_KEYS = ["path", "servers", "single", ...MCP_TIMEOUT_KEYS];
const MCP_SERVER_KEYS = [
  "name",
  "url",
  "bearer",
  "headers",
  "request",
  "stream",
  "resources",
];

function validateMcp(mcp: McpMountConfig[] | undefined): void {
  if (mcp === undefined) return;
  if (!Array.isArray(mcp)) throw new TypeError("mcp must be an array");
  mcp.forEach((m, i) => {
    const label = `mcp[${i}]`;
    for (const key of Object.keys(m ?? {})) {
      if (!MCP_MOUNT_KEYS.includes(key)) {
        throw new Error(
          `${label}: unknown key '${key}' (supported: ${MCP_MOUNT_KEYS.join(", ")})`,
        );
      }
    }
    for (const key of MCP_TIMEOUT_KEYS) {
      const ms = m[key];
      if (
        ms !== undefined &&
        !(Number.isInteger(ms) && ms > 0 && ms <= 0xffffffff)
      ) {
        throw new Error(
          `${label}['${key}'] must be a positive integer (milliseconds)`,
        );
      }
    }
    if (typeof m.path !== "string" || !m.path.startsWith("/")) {
      throw new Error(
        `${label} needs an absolute 'path' (there is no default)`,
      );
    }
    if (!Array.isArray(m.servers) || m.servers.length === 0) {
      throw new Error(`${label}['servers'] must be a non-empty array`);
    }
    if (m.single && m.servers.length !== 1) {
      throw new Error(`${label}: 'single' needs exactly one server`);
    }
    m.servers.forEach((s, j) => {
      const sl = `${label}['servers'][${j}]`;
      for (const key of Object.keys(s ?? {})) {
        if (!MCP_SERVER_KEYS.includes(key)) {
          throw new Error(
            `${sl}: unknown key '${key}' (supported: ${MCP_SERVER_KEYS.join(", ")})`,
          );
        }
      }
      if (typeof s.name !== "string" || s.name === "" || s.name.includes("/")) {
        throw new Error(`${sl}: invalid name '${s.name}'`);
      }
      if ((s.url === undefined) === (s.request === undefined)) {
        throw new Error(`${sl} needs exactly one of 'url' or 'request'`);
      }
      if (s.stream !== undefined) {
        if (s.request === undefined)
          throw new Error(`${sl}: 'stream' goes with 'request'`);
        if (typeof s.stream !== "function")
          throw new TypeError(`${sl}['stream'] must be a function`);
      }
      if (s.url !== undefined) {
        if (!/^https?:\/\//.test(s.url))
          throw new Error(`${sl}['url'] must be an http(s) URL`);
        if (s.bearer !== undefined && s.headers !== undefined) {
          throw new Error(`${sl}: pass 'bearer' or 'headers', not both`);
        }
      } else {
        if (typeof s.request !== "function")
          throw new TypeError(`${sl}['request'] must be a function`);
        if (s.bearer !== undefined || s.headers !== undefined) {
          throw new Error(
            `${sl}: 'bearer'/'headers' apply to 'url' servers only`,
          );
        }
      }
    });
  });
}

/** `network` with MCP `url` servers allowed (when `network` is omitted) and their credentials added. */
function mcpNetwork(options?: BashOptions): NetworkOptions | undefined {
  validateMcp(options?.mcp);
  const servers = (options?.mcp ?? [])
    .flatMap((m) => m.servers)
    .filter((s) => s.url !== undefined);
  if (servers.length === 0) return options?.network;
  const network: NetworkOptions = options?.network
    ? { ...options.network }
    : { allow: servers.map((s) => s.url as string) };
  const credentials: NetworkCredential[] = [...(network.credentials ?? [])];
  for (const s of servers) {
    if (s.bearer !== undefined) {
      credentials.push({
        pattern: s.url as string,
        kind: "bearer",
        token: s.bearer,
      });
    } else if (s.headers !== undefined) {
      credentials.push({
        pattern: s.url as string,
        kind: "headers",
        headers: Object.entries(s.headers).map(([name, value]) => ({
          name,
          value,
        })),
      });
    }
  }
  if (credentials.length > 0) network.credentials = credentials;
  return network;
}

function mcpErrorMessage(err: unknown): string {
  const message = err instanceof Error ? err.message : String(err);
  return message.slice(0, 4096);
}

function mcpError(err: unknown): string {
  const code = (err as { code?: unknown } | null)?.code;
  return JSON.stringify({
    error: {
      message: mcpErrorMessage(err),
      code: typeof code === "number" && Number.isFinite(code) ? code : undefined,
    },
  });
}

/** Serves the `stream` messages of `src/mcp.rs`, one iterator per open stream. */
function mcpStreams(
  servers: McpServerConfig[],
): (request: {
  stream: number;
  close?: boolean;
  server: number;
  method: string;
  params: unknown;
}) => Promise<string> {
  const open = new Map<
    number,
    { items: AsyncIterator<McpNotification>; abort: AbortController }
  >();
  const close = (id: number) => {
    const stream = open.get(id);
    open.delete(id);
    stream?.abort.abort();
    // Runs the generator's `finally`, once its pending `next()` settles.
    Promise.resolve(stream?.items.return?.()).catch(() => {});
  };
  return async ({ stream: id, close: closing, server, method, params }) => {
    if (closing) {
      close(id);
      return "{}";
    }
    let stream = open.get(id);
    if (stream === undefined) {
      const abort = new AbortController();
      const items = (
        servers[server].stream as NonNullable<McpServerConfig["stream"]>
      )(method, params, { signal: abort.signal })[Symbol.asyncIterator]();
      stream = { items, abort };
      open.set(id, stream);
    }
    const { done, value } = await stream.items.next();
    return JSON.stringify(
      done
        ? { done }
        : { notification: { method: value.method, params: value.params } },
    );
  };
}

function registerMcpMounts(
  native: {
    mountMcp(
      vfsPath: string,
      config: string,
      dispatcher?: (request: string) => Promise<string>,
    ): void;
  },
  mcp: McpMountConfig[] | undefined,
): void {
  for (const m of mcp ?? []) {
    const callbacks = m.servers.map((s) => s.request);
    const streams = mcpStreams(m.servers);
    const config = JSON.stringify({
      single: m.single ?? false,
      tool_timeout_ms: m.toolTimeoutMs,
      resource_timeout_ms: m.resourceTimeoutMs,
      servers: m.servers.map((s) => ({
        name: s.name,
        url: s.url,
        callback: s.request !== undefined,
        stream: s.stream !== undefined,
        resources: s.resources,
      })),
    });
    const dispatcher = callbacks.some((c) => c !== undefined)
      ? async (request: string): Promise<string> => {
          try {
            const message = JSON.parse(request);
            if (message.stream !== undefined) return await streams(message);
            const { server, method, params } = message;
            const result = await (
              callbacks[server] as NonNullable<McpServerConfig["request"]>
            )(method, params);
            return JSON.stringify({ result: result ?? null });
          } catch (err) {
            return mcpError(err);
          }
        }
      : undefined;
    native.mountMcp(m.path, config, dispatcher);
  }
}

function toNativeSnapshotOptions(
  options?: SnapshotOptions,
): NativeSnapshotOptions | undefined {
  if (!options) return undefined;
  return {
    excludeFilesystem: options.excludeFilesystem,
    excludeFunctions: options.excludeFunctions,
    hmacKey: options.hmacKey ? Buffer.from(options.hmacKey) : undefined,
  };
}

function requireSnapshotHmacKey(options?: SnapshotOptions): void {
  if (!options?.hmacKey || options.hmacKey.byteLength === 0) {
    throw new Error(
      "BashTool snapshots require SnapshotOptions.hmacKey for HMAC authentication",
    );
  }
}

function isFileSystemLike(value: unknown): value is { toExternal(): unknown } {
  return (
    typeof (value as { toExternal?: unknown } | null)?.toExternal === "function"
  );
}

/**
 * Standalone filesystem handle for direct VFS operations and native addon interop.
 */
export interface FileSystemRealOptions {
  writable?: boolean;
  allowedMountPaths: string[];
  /**
   * Largest file a read may return, in bytes (default 10,000,000). Writes are
   * not limited. `Bash` mounts of a host path use `fsLimits.maxFileSize` of
   * the `Bash` instead.
   */
  maxFileSize?: number;
}

/** One entry returned by {@link LazyFileSystemSource.readDir}. */
export interface LazyDirEntry {
  /** Entry name: a single path component (no `/`, `\` or control characters, not `.` or `..`). */
  name: string;
  type: "file" | "dir";
  /** File size in bytes, reported by `stat`/`ls -l` until the file is read. */
  size?: number;
  /** Permission bits, e.g. `0o644`. */
  mode?: number;
  /** Modification time in milliseconds since the Unix epoch. */
  modified?: number;
}

type MaybePromise<T> = T | Promise<T>;

/**
 * Host callbacks behind {@link FileSystem.lazy}. Paths are absolute within the
 * lazy filesystem (a mount at `/repo` sees `/repo/src` as `/src`).
 * Return `null`/`undefined` for a path that does not exist.
 */
export interface LazyFileSystemSource {
  /** List one directory. Normally called once per directory (cached). */
  readDir(path: string): MaybePromise<LazyDirEntry[] | null | undefined>;
  /** Return one file's content. Normally called once per file (cached). */
  readFile(path: string): MaybePromise<string | Uint8Array | null | undefined>;
}

/** What {@link HostFileSystem.stat} returns. */
export interface HostFileStat {
  type: "file" | "dir" | "symlink";
  /** Size in bytes (default 0). */
  size?: number;
  /** Permission bits, e.g. `0o644`. */
  mode?: number;
  /** Modification time in milliseconds since the Unix epoch. */
  mtimeMs?: number;
  uid?: number;
  gid?: number;
}

/** One entry returned by {@link HostFileSystem.readDir}. */
export interface HostDirEntry extends HostFileStat {
  /** Entry name: a single path component (no `/`, `\` or control characters, not `.` or `..`). */
  name: string;
}

/**
 * The object behind {@link FileSystem.host}: the same one that
 * `@everruns/bashkit-wasm` takes as `fs`. Each method may return its value or a
 * `Promise`. Paths are absolute within this filesystem.
 *
 * Throw an `Error` with a `code` (`ENOENT`, `EACCES`, ...) for a failure.
 */
export interface HostFileSystem {
  read(path: string): MaybePromise<string | Uint8Array | ArrayBuffer>;
  stat(path: string): MaybePromise<HostFileStat>;
  readDir(path: string): MaybePromise<HostDirEntry[]>;
  /** With it, files above 1 MiB are read in parts of at most `size` bytes. */
  readRange?(
    path: string,
    offset: number,
    size: number,
  ): MaybePromise<Uint8Array | ArrayBuffer>;
  /** Default: whether `stat` succeeds. */
  exists?(path: string): MaybePromise<boolean>;
  readLink?(path: string): MaybePromise<string>;
  /** Without it the filesystem is read-only. */
  write?(path: string, content: Uint8Array): MaybePromise<void>;
  /** Default: `read` and `write`. */
  append?(path: string, content: Uint8Array): MaybePromise<void>;
  mkdir?(path: string, recursive: boolean): MaybePromise<void>;
  remove?(path: string, recursive: boolean): MaybePromise<void>;
  /** Default, for files: `copy` and `remove`. */
  rename?(from: string, to: string): MaybePromise<void>;
  /** Default: `read` and `write`. */
  copy?(from: string, to: string): MaybePromise<void>;
  symlink?(target: string, link: string): MaybePromise<void>;
  /** Default: accepted and ignored. */
  chmod?(path: string, mode: number): MaybePromise<void>;
}

const HOST_FS_REQUIRED = ["read", "stat", "readDir"] as const;
const HOST_FS_OPTIONAL = [
  "readRange",
  "exists",
  "readLink",
  "write",
  "append",
  "mkdir",
  "remove",
  "rename",
  "copy",
  "symlink",
  "chmod",
] as const;

/**
 * Native handles of `FileSystem.lazy()` and `FileSystem.host()` instances. Module-private so lazy
 * handles mount directly (see `mountLazyFileSystem`) without exposing a
 * public accessor; other filesystems keep the `toExternal()` path.
 */
const lazyFileSystemNatives = new WeakMap<object, unknown>();

function bytesToBase64(bytes: Uint8Array): string {
  const NodeBuffer = (
    globalThis as {
      Buffer?: {
        from(
          b: ArrayBufferLike,
          o: number,
          l: number,
        ): { toString(e: string): string };
      };
    }
  ).Buffer;
  if (NodeBuffer) {
    return NodeBuffer.from(
      bytes.buffer,
      bytes.byteOffset,
      bytes.byteLength,
    ).toString("base64");
  }
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function base64ToBytes(base64: string): Uint8Array {
  const NodeBuffer = (
    globalThis as {
      Buffer?: { from(s: string, e: string): ArrayLike<number> };
    }
  ).Buffer;
  // A copy: a small Buffer is a view of a pool that the host must not see.
  if (NodeBuffer) return new Uint8Array(NodeBuffer.from(base64, "base64"));
  return Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
}

/**
 * THREAT[TM-INF-036]: callback errors reach script stderr, so expose only a
 * bounded message with host paths and IPv4 addresses stripped, never a
 * stack. Hostnames and other text pass through: hosts must not put secrets
 * in error messages.
 */
function sanitizeLazyFsError(error: unknown): string {
  const raw = error instanceof Error ? error.message : String(error);
  return (
    raw
      .replace(/file:\/\/[^\s]*/g, "<path>")
      .replace(/(?<!\w)\/[^\s]*/g, "<path>")
      .replace(/[A-Za-z]:[\\/][^\s]*/g, "<path>")
      .replace(/\b\d{1,3}(?:\.\d{1,3}){3}(?::\d+)?\b/g, "<addr>")
      .slice(0, 256) || "lazy filesystem callback failed"
  );
}

/** Replace lone surrogates so JSON transport cannot fail on the native side. */
function toWellFormedText(text: string): string {
  const s = text as string & { toWellFormed?: () => string };
  if (typeof s.toWellFormed === "function") return s.toWellFormed();
  return new TextDecoder().decode(new TextEncoder().encode(text));
}

/** UTF-8 size of `text` without encoding it (a lone surrogate counts as U+FFFD). */
function utf8ByteLength(text: string): number {
  const NodeBuffer = (
    globalThis as { Buffer?: { byteLength(s: string, e: string): number } }
  ).Buffer;
  if (NodeBuffer) return NodeBuffer.byteLength(text, "utf8");
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.codePointAt(i)!;
    if (code > 0xffff) i++;
    bytes += code < 0x80 ? 1 : code < 0x800 ? 2 : code > 0xffff ? 4 : 3;
  }
  return bytes;
}

function numberOrUndefined(value: unknown): number | undefined {
  return typeof value === "number" ? value : undefined;
}

/** Longer than any valid entry name, so a cut name is still rejected natively. */
const LAZY_MAX_NAME_UNITS = 1024;
/**
 * Characters the native side rejects in entry names anyway. Rejecting them
 * here keeps JSON escaping of the remaining names at most 2x their UTF-8 size.
 */
const LAZY_UNSAFE_NAME = /[\u0000-\u001f\u007f\\]/;
/** Upper bound on one encoded entry besides its name: keys, type, numbers. */
const LAZY_ENTRY_OVERHEAD_BYTES = 512;

/** A listing over a limit. The native side makes the error a glob stops at. */
class ListingRefused extends Error {
  constructor(readonly refused: "entries" | "bytes") {
    super("directory listing is too large");
  }
}

/**
 * Entries of a listing for the native side. The encoded size is bounded before
 * it is built: names are kept up to 1024 UTF-16 units each, so the entry count
 * alone does not bound it.
 */
function encodeListing<E extends { name: string; type: string }>(
  entries: E[],
  limit: number,
  maxBytes: number | undefined,
  details: (entry: E) => Record<string, number | undefined>,
): object[] {
  if (entries.length > limit) {
    throw new ListingRefused("entries");
  }
  const budget = maxBytes ?? Number.MAX_SAFE_INTEGER;
  let encodedBytes = 0;
  const wire = new Array(entries.length);
  for (let i = 0; i < entries.length; i++) {
    const e = entries[i];
    const name =
      typeof e?.name === "string"
        ? toWellFormedText(e.name.slice(0, LAZY_MAX_NAME_UNITS))
        : "";
    if (LAZY_UNSAFE_NAME.test(name)) {
      throw new Error("filesystem readDir returned an invalid entry name");
    }
    encodedBytes += 2 * utf8ByteLength(name) + LAZY_ENTRY_OVERHEAD_BYTES;
    if (encodedBytes > budget) {
      throw new ListingRefused("bytes");
    }
    wire[i] = {
      name,
      type: typeof e?.type === "string" ? e.type.slice(0, 32) : "",
      ...details(e),
    };
  }
  return wire;
}

/** Content for the native side; `undefined` if it is neither text nor bytes. */
function encodeContent(content: unknown, limit: number): string | undefined {
  if (typeof content === "string") {
    const size = utf8ByteLength(content);
    if (size > limit) return JSON.stringify({ oversize: size });
    return JSON.stringify({ text: toWellFormedText(content) });
  }
  if (content instanceof Uint8Array) {
    if (content.byteLength > limit) {
      return JSON.stringify({ oversize: content.byteLength });
    }
    return JSON.stringify({ base64: bytesToBase64(content) });
  }
  return undefined;
}

function encodeFsError(error: unknown): string {
  if (error instanceof ListingRefused) {
    return JSON.stringify({ refused: error.refused });
  }
  const code = (error as { code?: unknown } | null | undefined)?.code;
  return JSON.stringify({
    error: sanitizeLazyFsError(error),
    code: typeof code === "string" ? code.slice(0, 32) : undefined,
  });
}

/**
 * Adapt {@link LazyFileSystemSource} to the native JSON dispatcher ABI.
 *
 * THREAT[TM-DOS-159]: file sizes, entry counts and a listing's encoded size
 * are checked before content is escaped, base64 encoded or copied to the
 * native side, because a listing may omit or understate `size`.
 */
function makeLazyFsDispatcher(
  source: LazyFileSystemSource,
): (request: string) => Promise<string> {
  return async (request: string) => {
    try {
      const { op, path, limit, maxBytes } = JSON.parse(request) as {
        op: string;
        path: string;
        limit: number;
        maxBytes?: number;
      };
      if (op === "readDir") {
        const entries = await source.readDir(path);
        if (entries == null) return JSON.stringify({ missing: true });
        if (!Array.isArray(entries)) {
          throw new TypeError("readDir must return an array");
        }
        const wire = encodeListing(entries, limit, maxBytes, (e) => ({
          size: numberOrUndefined(e?.size),
          mode: numberOrUndefined(e?.mode),
          modified: numberOrUndefined(e?.modified),
        }));
        return JSON.stringify({ entries: wire });
      }
      if (op === "readFile") {
        const content = await source.readFile(path);
        if (content == null) return JSON.stringify({ missing: true });
        const encoded = encodeContent(content, limit);
        if (encoded !== undefined) return encoded;
        throw new TypeError("readFile must return a string or Uint8Array");
      }
      throw new Error("unknown lazy filesystem operation");
    } catch (error) {
      return encodeFsError(error);
    }
  };
}

function hostDetails(
  e: HostFileStat | undefined,
): Record<string, number | undefined> {
  return {
    size: numberOrUndefined(e?.size),
    mode: numberOrUndefined(e?.mode),
    modified: numberOrUndefined(e?.mtimeMs),
    uid: numberOrUndefined(e?.uid),
    gid: numberOrUndefined(e?.gid),
  };
}

/** Adapt {@link HostFileSystem} to the native JSON dispatcher ABI. */
function makeHostFsDispatcher(
  host: HostFileSystem,
): (request: string) => Promise<string> {
  return async (request: string) => {
    try {
      const r = JSON.parse(request) as {
        op: string;
        path: string;
        to: string;
        limit: number;
        maxBytes?: number;
        offset: number;
        base64: string;
        recursive: boolean;
        mode: number;
      };
      switch (r.op) {
        case "read":
        case "readRange": {
          const value =
            r.op === "read"
              ? await host.read(r.path)
              : await host.readRange!(r.path, r.offset, r.limit);
          const content =
            value instanceof ArrayBuffer ? new Uint8Array(value) : value;
          const encoded = encodeContent(content, r.limit);
          if (encoded !== undefined) return encoded;
          throw new TypeError(
            `${r.op} must return a string, Uint8Array or ArrayBuffer`,
          );
        }
        case "stat": {
          const stat = await host.stat(r.path);
          if (typeof stat?.type !== "string") {
            throw new TypeError("stat must return an object with a type");
          }
          const type = stat.type.slice(0, 32);
          return JSON.stringify({ stat: { type, ...hostDetails(stat) } });
        }
        case "readDir": {
          const entries = await host.readDir(r.path);
          if (!Array.isArray(entries)) {
            throw new TypeError("readDir must return an array");
          }
          return JSON.stringify({
            entries: encodeListing(entries, r.limit, r.maxBytes, hostDetails),
          });
        }
        case "exists": {
          const exists = await host.exists!(r.path);
          if (typeof exists !== "boolean") {
            throw new TypeError("exists must return a boolean");
          }
          return JSON.stringify({ exists });
        }
        case "readLink": {
          const link = await host.readLink!(r.path);
          if (typeof link !== "string" || link.length > 4096) {
            throw new TypeError("readLink must return a path");
          }
          return JSON.stringify({ link: toWellFormedText(link) });
        }
        case "write":
          await host.write!(r.path, base64ToBytes(r.base64));
          break;
        case "append":
          await host.append!(r.path, base64ToBytes(r.base64));
          break;
        case "mkdir":
          await host.mkdir!(r.path, r.recursive);
          break;
        case "remove":
          await host.remove!(r.path, r.recursive);
          break;
        case "rename":
          await host.rename!(r.path, r.to);
          break;
        case "copy":
          await host.copy!(r.path, r.to);
          break;
        case "symlink":
          await host.symlink!(r.path, r.to);
          break;
        case "chmod":
          await host.chmod!(r.path, r.mode);
          break;
        default:
          throw new Error("unknown host filesystem operation");
      }
      return "{}";
    } catch (error) {
      return encodeFsError(error);
    }
  };
}

export class FileSystem {
  private nativeValue: any;
  private owner?: object;
  private get native(): any {
    if (this.owner) assertRuntimeAccess(this.owner);
    return this.nativeValue;
  }
  private set native(value: any) {
    this.nativeValue = value;
  }
  private external?: unknown;

  /** An empty in-memory filesystem; `fsLimits` sets quotas over the defaults. */
  constructor(options?: { fsLimits?: FsLimits }) {
    this.native = nativeCreateFileSystem(checkedFsLimits(options?.fsLimits));
  }

  static fromNative(nativeFs: any, owner?: object): FileSystem {
    const fs = Object.create(FileSystem.prototype) as FileSystem;
    fs.native = nativeFs;
    fs.owner = owner;
    fs.external = undefined;
    return fs;
  }

  static real(hostPath: string, options: FileSystemRealOptions): FileSystem {
    if (!options || !Array.isArray(options.allowedMountPaths)) {
      throw new TypeError("FileSystem.real requires options.allowedMountPaths");
    }
    return FileSystem.fromNative(
      nativeRealFileSystem(
        hostPath,
        options.writable,
        options.allowedMountPaths,
        checkedFsLimits(
          options.maxFileSize === undefined
            ? undefined
            : { maxFileSize: options.maxFileSize },
        ),
      ),
    );
  }

  /**
   * Create a filesystem whose layout and contents are loaded on demand.
   *
   * Nothing is fetched up front. A directory is listed (via `readDir`) the
   * first time a script lists, stats or opens something inside it, and a
   * file's content is fetched (via `readFile`) the first time it is read.
   * Results are cached per handle (bounded; oldest entries are evicted), and
   * concurrent first reads of one path share a single call. The filesystem
   * is read-only.
   *
   * Callbacks run on the JS event loop, so use `execute()` (async).
   * Synchronous access (`executeSync()`, `bash.readFile()`, `fs.readFile()`)
   * to a path that is not cached yet fails with an error instead of
   * deadlocking, as do `ctx.fs` reads in custom builtins. Helper threads
   * (sqlite `-backend vfs`) only see files a script has already read. Lazy handles cannot be exported with
   * `toExternal()`.
   *
   * @example
   * ```typescript
   * const repo = FileSystem.lazy({
   *   readDir: async (path) => (await s3.list(path)).map((o) => ({
   *     name: o.name, type: o.isDir ? "dir" : "file", size: o.size,
   *   })),
   *   readFile: (path) => s3.getText(path),
   * });
   * const bash = new Bash();
   * bash.mount("/repo", repo);
   * await bash.execute("grep -rl TODO /repo/src");
   * ```
   *
   * `options.fsLimits` changes the limits: `maxFileSize` bounds one file,
   * `maxTotalBytes` and `maxFileCount` bound the cached content.
   */
  static lazy(
    source: LazyFileSystemSource,
    options?: { fsLimits?: FsLimits },
  ): FileSystem {
    if (
      !source ||
      typeof source.readDir !== "function" ||
      typeof source.readFile !== "function"
    ) {
      throw new TypeError(
        "FileSystem.lazy requires readDir and readFile callbacks",
      );
    }
    const native = nativeLazyFileSystem(
      makeLazyFsDispatcher(source),
      checkedFsLimits(options?.fsLimits),
    );
    const fs = FileSystem.fromNative(native);
    lazyFileSystemNatives.set(fs, native);
    return fs;
  }

  /**
   * Create a filesystem that an object of the host answers.
   *
   * Every file operation of a script calls a method of `host`. Nothing is
   * copied in, and unlike {@link FileSystem.lazy} nothing is cached. `read`,
   * `stat` and `readDir` are required. With `write` the filesystem is writable.
   * `@everruns/bashkit-wasm` takes the same object as `fs`.
   *
   * The methods run on the JS event loop, so use `execute()`. Synchronous
   * access (`executeSync()`, `bash.readFile()`) fails with an error instead of
   * deadlocking. Such a filesystem cannot be exported with `toExternal()`.
   *
   * @example
   * ```typescript
   * const notes = new Map([["a.txt", "alpha\n"]]);
   * const fs = FileSystem.host({
   *   stat: (path) => {
   *     if (path === "/") return { type: "dir" };
   *     const note = notes.get(path.slice(1));
   *     if (note !== undefined) return { type: "file", size: note.length };
   *     throw Object.assign(new Error("no such note"), { code: "ENOENT" });
   *   },
   *   readDir: () => [...notes.keys()].map((name) => ({ name, type: "file" })),
   *   read: (path) => notes.get(path.slice(1))!,
   * });
   * bash.mount("/notes", fs);
   * await bash.execute("cat /notes/a.txt");
   * ```
   *
   * `options.maxFileSize` is the largest file that `read` may return, in bytes
   * (default 10,000,000). `readRange` is not limited by it.
   * `options.maxDirEntries` is the most entries that `readDir` may return
   * (default 100,000). A glob over a larger directory ends the script with an
   * error.
   */
  static host(
    host: HostFileSystem,
    options?: { maxFileSize?: number; maxDirEntries?: number },
  ): FileSystem {
    const maxDirEntries = options?.maxDirEntries;
    if (
      maxDirEntries !== undefined &&
      !(Number.isSafeInteger(maxDirEntries) && maxDirEntries >= 0)
    ) {
      throw new TypeError("maxDirEntries must be a non-negative integer");
    }
    const has = (name: string) =>
      typeof (host as unknown as Record<string, unknown> | null)?.[name] ===
      "function";
    for (const name of HOST_FS_REQUIRED) {
      if (!has(name)) {
        throw new TypeError(
          `FileSystem.host needs an object with the method '${name}'`,
        );
      }
    }
    const native = nativeHostFileSystem(
      makeHostFsDispatcher(host),
      HOST_FS_OPTIONAL.filter(has),
      checkedFsLimits(
        options?.maxFileSize === undefined
          ? undefined
          : { maxFileSize: options.maxFileSize },
      ),
      maxDirEntries,
    );
    const fs = FileSystem.fromNative(native);
    lazyFileSystemNatives.set(fs, native);
    return fs;
  }

  static fromExternal(external: unknown): FileSystem {
    const fs = FileSystem.fromNative(nativeImportFileSystem(external));
    fs.external = external;
    return fs;
  }

  toExternal(): unknown {
    this.external ??= nativeFileSystemToExternal(this.native);
    return this.external;
  }

  readFile(path: string): string {
    return nativeFileSystemReadFile(this.native, path);
  }

  writeFile(path: string, content: string): void {
    nativeFileSystemWriteFile(this.native, path, content);
  }

  appendFile(path: string, content: string): void {
    nativeFileSystemAppendFile(this.native, path, content);
  }

  mkdir(path: string, recursive?: boolean): void {
    nativeFileSystemMkdir(this.native, path, recursive);
  }

  remove(path: string, recursive?: boolean): void {
    nativeFileSystemRemove(this.native, path, recursive);
  }

  stat(path: string): {
    fileType: string;
    size: number;
    mode: number;
    modified: number;
    created: number;
  } {
    return nativeFileSystemStat(this.native, path);
  }

  lstat(path: string): {
    fileType: string;
    size: number;
    mode: number;
    modified: number;
    created: number;
  } {
    return nativeFileSystemLstat(this.native, path);
  }

  exists(path: string): boolean {
    return nativeFileSystemExists(this.native, path);
  }

  readDir(path: string): Array<{
    name: string;
    metadata: {
      fileType: string;
      size: number;
      mode: number;
      modified: number;
      created: number;
    };
  }> {
    return nativeFileSystemReadDir(this.native, path);
  }

  symlink(target: string, link: string): void {
    nativeFileSystemSymlink(this.native, target, link);
  }

  readLink(path: string): string {
    return nativeFileSystemReadLink(this.native, path);
  }

  chmod(path: string, mode: number): void {
    nativeFileSystemChmod(this.native, path, mode);
  }

  rename(fromPath: string, toPath: string): void {
    nativeFileSystemRename(this.native, fromPath, toPath);
  }

  copy(fromPath: string, toPath: string): void {
    nativeFileSystemCopy(this.native, fromPath, toPath);
  }
}

function streamingError(error: unknown): Error {
  const raw = error instanceof Error ? error.message : String(error);
  return new Error(
    raw
      .replace(/file:\/\/[^\s]*/g, "<path>")
      .replace(/(?<!\w)\/[^\s]*/g, "<path>")
      .slice(0, 256) || "host callback failed",
  );
}

function makeCommandDispatcher(
  callback: CommandCallback,
  ownerRef: WeakRef<object>,
) {
  return async ([payload, fs, input, stdout, stderr, http]: [
    string,
    unknown,
    unknown,
    unknown,
    unknown,
    unknown,
  ]): Promise<number> => {
    const readChunk = () => nativeCommandReadChunk(input);
    const stdin: CommandContext["stdin"] = {
      readChunk,
      async *[Symbol.asyncIterator]() {
        for (;;) {
          const bytes = await readChunk();
          if (bytes == null) return;
          yield bytes;
        }
      },
    };
    const owner = ownerRef.deref();
    const release = owner ? enterLiveOwner(owner) : () => {};
    try {
      const status = await callback({
        ...JSON.parse(payload),
        fs: FileSystem.fromNative(fs),
        stdin,
        stdout: { write: (bytes) => nativeCommandWrite(stdout, bytes) },
        stderr: { write: (bytes) => nativeCommandWrite(stderr, bytes) },
        http: shellHttpClient(http),
      });
      const code = typeof status === "number" ? status : status?.exitCode;
      if (!Number.isInteger(code) || code < -0x80000000 || code > 0x7fffffff)
        throw new TypeError("command must return a 32-bit integer exit status");
      return code;
    } catch (error) {
      throw streamingError(error);
    } finally {
      release();
    }
  };
}

function registerCommands(
  native: NativeBashType | NativeBashToolType,
  commands?: BashOptions["commands"],
) {
  if (Array.isArray(commands)) {
    for (const command of commands) registerCommand(native, undefined, command);
    return;
  }
  for (const [name, command] of Object.entries(commands ?? {}))
    registerCommand(native, name, command);
}

function registerCommand(
  native: NativeBashType | NativeBashToolType,
  name: string | undefined,
  command: CommandCallback | AddOnCommand,
): void {
  if (typeof command === "object" && command !== null && "external" in command) {
    native.addAddOn(command.external, name);
    return;
  }
  if (name === undefined || typeof command !== "function") {
    throw new TypeError(
      typeof command === "function"
        ? "commands: call the add-on's function, as in [markkit()], or name a callback, as in { name: callback }"
        : "commands: expected a command of an add-on package or a function",
    );
  }
  native.addCommand(
    name,
    makeCommandDispatcher(command, new WeakRef(native)),
  );
}

const NULL_BODY_STATUS = new Set([204, 205, 304]);

function shellHttpError(error: unknown): Error {
  const message = error instanceof Error ? error.message : String(error);
  const code = message.includes("access denied")
    ? "EACCES"
    : message.includes("timed out")
      ? "ETIMEDOUT"
      : undefined;
  return Object.assign(new Error(message), code ? { code } : {});
}

function shellHttpClient(
  handle: unknown,
  signal?: AbortSignal,
): ShellHttpClient | null {
  if (handle == null) return null;
  return {
    async fetch(input, init) {
      // `Request` gives the body, headers and method their `fetch` meaning.
      const request = new Request(input, init);
      const abort = signal
        ? combineWithBuiltinSignal(signal, request.signal)
        : request.signal;
      abort.throwIfAborted();
      const body = request.body
        ? new Uint8Array(await request.arrayBuffer())
        : undefined;
      let onAbort = () => {};
      const aborted = new Promise<never>((_, reject) => {
        onAbort = () => reject(abort.reason);
        abort.addEventListener("abort", onAbort, { once: true });
      });
      const sent = nativeHttpRequest(
        handle,
        request.method,
        request.url,
        [...request.headers],
        body,
      ).catch((error: unknown) => {
        throw shellHttpError(error);
      });
      try {
        const reply = await Promise.race([sent, aborted]);
        return new Response(
          NULL_BODY_STATUS.has(reply.status)
            ? null
            : (reply.body as Uint8Array<ArrayBuffer>),
          {
            status: reply.status,
            headers: reply.headers as [string, string][],
          },
        );
      } finally {
        abort.removeEventListener("abort", onAbort);
      }
    },
  };
}

const liveSinkOwners = new WeakMap<object, Set<symbol>>();

/** AbortControllers for in-flight executions, keyed by native handle. */
const activeBuiltinControllers = new WeakMap<object, AbortController>();

/** Never-aborted fallback for builtins invoked without an execution. */
const NEVER_ABORTED_SIGNAL: AbortSignal = new AbortController().signal;

/** Controllers for executions in which at least one custom builtin ran. */
const builtinConsumedControllers = new WeakSet<AbortController>();

/**
 * Controllers whose execution-timeout mirror fired. The mirror observes the
 * same deadline as the native timeout but can win the race; when it does and
 * the builtin still resolved gracefully, the execution result is coerced to
 * exit 124 below so the timeout is never masked as success.
 */
const timeoutFiredControllers = new WeakSet<AbortController>();

/**
 * Coerce a graceful exit 0 to 124 when this execution's timeout mirror fired.
 *
 * Every `executeNative` call on the async paths goes through here. Open-coding
 * it is what let the paths drift: only `Bash.execute`'s no-caller-signal branch
 * had the check, so the same race reported 124 there and 0 from `BashTool`, and
 * from `Bash` itself whenever the caller also passed a `signal`.
 */
function applyTimeoutMirror(
  inFlight: AbortController | undefined,
  result: ExecResult,
): ExecResult {
  if (
    result.exitCode === 0 &&
    inFlight &&
    timeoutFiredControllers.has(inFlight)
  ) {
    timeoutFiredControllers.delete(inFlight);
    return { ...result, exitCode: 124 };
  }
  return result;
}

function markBuiltinSignalUsed(native: object): AbortSignal {
  const controller = activeBuiltinControllers.get(native);
  if (controller) builtinConsumedControllers.add(controller);
  return controller?.signal ?? NEVER_ABORTED_SIGNAL;
}

function builtinCancelledError(): Error {
  const error = new Error("Builtin execution cancelled");
  error.name = "AbortError";
  return error;
}

function combineWithBuiltinSignal(signal: AbortSignal, initSignal?: AbortSignal | null): AbortSignal {
  if (!initSignal) return signal;
  const anyCombine = (AbortSignal as unknown as { any?: (signals: AbortSignal[]) => AbortSignal }).any;
  if (typeof anyCombine === "function") return anyCombine.call(AbortSignal, [signal, initSignal]);
  if (signal.aborted) return signal;
  if (initSignal.aborted) return initSignal;
  const controller = new AbortController();
  const onAbort = (): void => {
    controller.abort();
  };
  signal.addEventListener("abort", onAbort, { once: true });
  initSignal.addEventListener("abort", onAbort, { once: true });
  return controller.signal;
}
function enterLiveOwner(owner: object): () => void {
  const active = liveSinkOwners.get(owner) ?? new Set<symbol>();
  const token = Symbol();
  active.add(token);
  liveSinkOwners.set(owner, active);
  return () => {
    active.delete(token);
    if (active.size === 0 && liveSinkOwners.get(owner) === active)
      liveSinkOwners.delete(owner);
  };
}
function hasLiveOptions(options?: ExecuteOptions): boolean {
  return (
    options?.capture !== undefined ||
    options?.stdout !== undefined ||
    options?.stderr !== undefined
  );
}
function validateLiveOptions(options?: ExecuteOptions): void {
  if (!hasLiveOptions(options)) return;
  if (options?.onOutput)
    throw new TypeError(
      "use stdout/stderr byte sinks instead of onOutput with streaming options",
    );
  if (
    options?.capture !== undefined &&
    (!Number.isInteger(options.capture) ||
      options.capture < 0 ||
      options.capture > 0xffffffff)
  ) {
    throw new TypeError("capture must be a non-negative 32-bit byte limit");
  }
  for (const sink of [options?.stdout, options?.stderr])
    if (sink !== undefined && typeof sink !== "function")
      throw new TypeError("output sinks must be callable");
}
function executeNative(
  native: NativeBashType | NativeBashToolType,
  commands: string,
  options?: ExecuteOptions,
  runtimeSession?: RuntimeSession,
): Promise<ExecResult> {
  if (!hasLiveOptions(options))
    return executeNativeRuntime(
      native,
      commands,
      toNativeOnOutput(options?.onOutput),
      runtimeSession,
    ).finally(() => liveSinkOwners.delete(native));
  const wrap = (sink?: (bytes: Uint8Array) => void | Promise<void>) =>
    sink === undefined
      ? undefined
      : AsyncResource.bind(async ([bytes]: [Uint8Array]) => {
          const release = enterLiveOwner(native);
          try {
            await sink(bytes);
          } catch (error) {
            throw streamingError(error);
          } finally {
            release();
          }
        });
  return native
    .executeLive(
      commands,
      options?.capture,
      wrap(options?.stdout),
      wrap(options?.stderr),
      runtimeSession?.dispatch,
    )
    .finally(() => liveSinkOwners.delete(native));
}

/** The native side reads no message from other values, `DOMException` included. */
function nativeError(e: unknown): Error {
  if (types.isNativeError(e)) return e;
  const { name, message } = (e ?? {}) as { name?: unknown; message?: unknown };
  return new Error(message ? `${name ?? "Error"}: ${message}` : String(e));
}

/**
 * Wrap a {@link BuiltinCallback} for the native `addBuiltin` ABI.
 *
 * The native side passes the JSON-serialized context plus an opaque VFS
 * handle. Like the output callback, the napi TSFN delivers the
 * `(String, External)` args as one `[payload, fsHandle]` tuple; this
 * wrapper adapts that odd FFI shape into a single {@link BuiltinContext}
 * object with a live `fs` accessor.
 *
 * The Rust side expects a uniform `Promise<string>` return, so we always
 * route the callback result through `Promise.resolve` — sync `string`
 * returns get wrapped, native `Promise<string>` returns pass through, and
 * synchronous throws become rejected promises. Either way, the Rust adapter
 * sees one shape: a Promise it can `.await`.
 */
function makeBuiltinDispatcher(
  callback: BuiltinCallback,
  resolveSignal?: () => AbortSignal,
): (requestPair: [string, unknown, unknown]) => Promise<string> {
  return (requestPair: [string, unknown, unknown]) => {
    try {
      const [payload, fsHandle, httpHandle] = requestPair;
      const parsed = JSON.parse(payload) as Omit<
        BuiltinContext,
        "fs" | "signal" | "throwIfCancelled" | "onCancel" | "fetch" | "http"
      >;
      const signal = resolveSignal?.() ?? NEVER_ABORTED_SIGNAL;
      const throwIfCancelled = (): void => {
        if (signal.aborted) throw builtinCancelledError();
      };
      const onCancel = (handler: () => void): (() => void) => {
        if (signal.aborted) {
          handler();
          return () => {};
        }
        signal.addEventListener("abort", handler, { once: true });
        return () => signal.removeEventListener("abort", handler);
      };
      const ctx: BuiltinContext = {
        ...parsed,
        fs: FileSystem.fromNative(fsHandle),
        signal,
        throwIfCancelled,
        onCancel,
        fetch: (input: any, init?: any) =>
          globalThis.fetch(input, {
            ...init,
            signal: combineWithBuiltinSignal(signal, init?.signal),
          }),
        http: shellHttpClient(httpHandle, signal),
      };
      return Promise.resolve(callback(ctx)).catch((e) => {
        throw nativeError(e);
      });
    } catch (e) {
      return Promise.reject(nativeError(e));
    }
  };
}

/**
 * Register each entry of `builtins` on `native` via `addBuiltin`.
 * Idempotent for empty/undefined input.
 */
function registerCustomBuiltins(
  native: {
    addBuiltin(
      name: string,
      dispatch: (requestPair: [string, unknown, unknown]) => Promise<string>,
    ): void;
  },
  builtins: Record<string, BuiltinCallback> | undefined,
): void {
  if (!builtins) return;
  for (const [name, cb] of Object.entries(builtins)) {
    native.addBuiltin(
      name,
      makeBuiltinDispatcher(cb, () => markBuiltinSignalUsed(native)),
    );
  }
}

const TIMEOUT_MIRROR_SLACK_MS = 50;

/**
 * Run `fn` with an execution-scoped AbortController registered for `native`.
 * Aborts on caller-signal abort; the controller is removed afterwards.
 */
async function withBuiltinCancellation(
  native: object,
  callerSignal: AbortSignal | undefined,
  timeoutMs: number | undefined,
  fn: () => Promise<ExecResult>,
): Promise<ExecResult> {
  const controller = new AbortController();
  activeBuiltinControllers.set(native, controller);
  const onCallerAbort = (): void => {
    controller.abort();
  };
  if (callerSignal?.aborted) onCallerAbort();
  else callerSignal?.addEventListener("abort", onCallerAbort, { once: true });
  // Mirror the native execution timeout so hanging builtins using
  // `ctx.signal`/`ctx.fetch` abort promptly. This never calls
  // `native.cancel()`; the native timeout still produces exit 124. It gets a
  // head start: an abort that came first made the callback fail with exit 1.
  let timeout: ReturnType<typeof setTimeout> | undefined;
  // Monotonic: the mirror is a `setTimeout`, so compare against the same
  // kind of clock rather than a wall clock a host time change could move.
  const mirrorStart = performance.now();
  if (timeoutMs !== undefined && timeoutMs > 0) {
    timeout = setTimeout(() => {
      timeoutFiredControllers.add(controller);
      onCallerAbort();
    }, timeoutMs + TIMEOUT_MIRROR_SLACK_MS);
  }
  let settled: ExecResult | undefined;
  try {
    settled = await fn();
    return settled;
  } finally {
    if (timeout !== undefined) {
      clearTimeout(timeout);
      // The mirror and the native deadline observe the same duration, so the
      // native side can resolve this execution just before the JS timer gets
      // to run. Clearing the timer then would strand a builtin that outlived
      // the deadline: `ctx.signal` would never fire and its `ctx.fetch` would
      // keep hanging on after `execute()` already returned 124. Fire the
      // mirror here instead, so the builtin signal aborts whichever side
      // observed the deadline first. `abort()` dispatches listeners
      // synchronously, so `onCancel` handlers run before this function's
      // promise resolves.
      //
      // Both conditions are needed, and neither alone is enough. Elapsed time
      // alone would also fire on a graceful run that completed just under the
      // deadline but reached this cleanup just over it, pairing exit 0 with an
      // aborted signal. Exit 124 alone would fire on a script that merely ran
      // `exit 124` well inside its budget. Together they describe only a run
      // the deadline actually ended.
      if (
        timeoutMs !== undefined &&
        !controller.signal.aborted &&
        settled?.exitCode === 124 &&
        performance.now() - mirrorStart >= timeoutMs
      ) {
        onCallerAbort();
      }
    }
    callerSignal?.removeEventListener("abort", onCallerAbort);
    if (activeBuiltinControllers.get(native) === controller) {
      activeBuiltinControllers.delete(native);
    }
  }
}

/**
 * Core bash interpreter with virtual filesystem.
 *
 * State persists between calls — files created in one `execute()` are
 * available in subsequent calls.
 *
 * @example
 * ```typescript
 * import { Bash } from '@everruns/bashkit';
 *
 * const bash = new Bash();
 * const result = bash.executeSync('echo "Hello, World!"');
 * console.log(result.stdout); // Hello, World!\n
 * ```
 */
export class Bash {
  private native: NativeBashType;
  private maxInputBytes: number;
  private builtinTimeoutMs: number | undefined;

  constructor(options?: BashOptions) {
    const resolved = resolveFilesSync(options?.files);
    this.native = new NativeBash(toNativeOptions(options, resolved));
    this.maxInputBytes = options?.maxInputBytes ?? DEFAULT_MAX_INPUT_BYTES;
    this.builtinTimeoutMs = options?.timeoutMs;
    this.native = configureRuntimeFunctions(this.native, options);
    registerCustomBuiltins(this.native, options?.customBuiltins);
    registerMcpMounts(this.native, options?.mcp);
    registerCommands(this.native, options?.commands);
  }

  /**
   * Create a Bash instance with support for async file providers.
   *
   * Use this instead of `new Bash()` when file values are async functions.
   *
   * @example
   * ```typescript
   * const bash = await Bash.create({
   *   files: {
   *     "/data/remote.json": async () => await fetchData(),
   *   }
   * });
   * ```
   */
  static async create(options?: BashOptions): Promise<Bash> {
    const resolved = await resolveFiles(options?.files);
    const instance = Object.create(Bash.prototype) as Bash;
    instance.native = new NativeBash(toNativeOptions(options, resolved));
    instance.maxInputBytes = options?.maxInputBytes ?? DEFAULT_MAX_INPUT_BYTES;
    instance.builtinTimeoutMs = options?.timeoutMs;
    instance.native = configureRuntimeFunctions(instance.native, options);
    registerCustomBuiltins(instance.native, options?.customBuiltins);
    registerMcpMounts(instance.native, options?.mcp);
    registerCommands(instance.native, options?.commands);
    return instance;
  }

  /** Register a live command with async byte I/O and separate exit status. */
  addCommand(name: string, command: CommandCallback | AddOnCommand): void {
    registerCommand(this.native, name, command);
  }

  /**
   * Register a JS callback as a custom bash builtin.
   *
   * The callback receives a {@link BuiltinContext} and returns the stdout to
   * emit. Sync (`string`) and async (`Promise<string>`) returns are both
   * supported. Exceptions become stderr + exit code 1.
   *
   * Safe to call at any time — the new builtin is visible to the next
   * `execute*()` invocation with no interpreter rebuild or VFS disturbance.
   * Survives `reset()`.
   */
  addBuiltin(name: string, callback: BuiltinCallback): void {
    const native = this.native;
    native.addBuiltin(
      name,
      makeBuiltinDispatcher(callback, () => markBuiltinSignalUsed(native)),
    );
  }

  /** Remove a previously registered custom builtin. */
  removeBuiltin(name: string): void {
    this.native.removeBuiltin(name);
  }

  /**
   * Set an exported environment variable on the live interpreter.
   *
   * The env counterpart to runtime {@link Bash.mount} — usable after
   * construction, so a reusable setup bundle (mount + env + builtins) can be
   * applied to an existing instance instead of only through
   * {@link BashOptions}. Scripts see it as `$NAME`; child contexts see it in
   * `env`. A later script assignment wins.
   *
   * Survives `reset()`, like `customBuiltins` and unlike env a *script*
   * exported: only host-set values are replayed on rebuild.
   *
   * @example
   * ```typescript
   * const bash = new Bash();
   * bash.mount("/skills/my-skill", skillFs);
   * bash.setEnv("SKILL_PATH", "/skills/my-skill");
   * await bash.execute('cat "$SKILL_PATH/SKILL.md"');
   * ```
   */
  setEnv(key: string, value: string): void {
    this.native.setEnv(key, value);
  }

  /**
   * Execute bash commands synchronously and return the result.
   *
   * If `signal` is provided, the execution will be cancelled when the signal
   * is aborted. If `onOutput` is provided, it receives chunk objects with
   * `{ stdout, stderr }` during execution. Chunks are not line-aligned. The callback must be
   * synchronous; Promise-returning handlers are rejected. Do not re-enter the
   * same instance from `onOutput` via `execute*`, `readFile`, `fs()`, etc.
   */
  executeSync(commands: string, options?: ExecuteOptions): ExecResult {
    if (hasLiveOptions(options))
      throw new TypeError("streaming I/O requires async execute()");
    const inputLimitResult = inputTooLargeExecResult(
      commands,
      this.maxInputBytes,
    );
    if (inputLimitResult) {
      return inputLimitResult;
    }
    const nativeOnOutput = toNativeOnOutput(options?.onOutput);
    if (options?.signal) {
      const signal = options.signal;
      if (signal.aborted) {
        return cancelledExecResult();
      }
      const onAbort = () => this.native.cancel();
      signal.addEventListener("abort", onAbort, { once: true });
      try {
        return this.native.executeSync(commands, nativeOnOutput);
      } finally {
        signal.removeEventListener("abort", onAbort);
        if (signal.aborted) {
          this.native.clearCancel();
        }
      }
    }
    return this.native.executeSync(commands, nativeOnOutput);
  }

  /**
   * Execute bash commands asynchronously, returning a Promise.
   *
   * Non-blocking for the Node.js event loop.
   * If `onOutput` is provided, it receives chunk objects with `{ stdout, stderr }`
   * during execution. Chunks are not line-aligned. The callback must be
   * synchronous; Promise-returning handlers are rejected. Do not re-enter the
   * same instance from `onOutput` via `execute*`, `readFile`, `fs()`, etc.
   *
   * @example
   * ```typescript
   * const result = await bash.execute('echo hello');
   * console.log(result.stdout); // hello\n
   * ```
   */
  async execute(
    commands: string,
    options?: ExecuteOptions,
  ): Promise<ExecResult> {
    if (liveSinkOwners.has(this.native))
      throw new Error("host callbacks cannot re-enter the same Bash instance");
    validateLiveOptions(options);
    const runtimeSession = captureRuntimeSession(this.native);
    const signal = options?.signal;
    if (signal?.aborted) {
      return cancelledExecResult();
    }
    const inputLimitResult = inputTooLargeExecResult(
      commands,
      this.maxInputBytes,
    );
    if (inputLimitResult) {
      return inputLimitResult;
    }
    return queueAsyncExecute(this, () =>
      withBuiltinCancellation(this.native, signal, this.builtinTimeoutMs, async () => {
      if (signal?.aborted) {
        return cancelledExecResult();
      }
      if (signal) {
        let signalTriggered = false;
        const onAbort = () => {
          signalTriggered = true;
          this.native.cancel();
        };
        signal.addEventListener("abort", onAbort, { once: true });
        const inFlight = activeBuiltinControllers.get(this.native);
        try {
          return applyTimeoutMirror(
            inFlight,
            await executeNative(
              this.native,
              commands,
              options,
              runtimeSession,
            ),
          );
        } finally {
          signal.removeEventListener("abort", onAbort);
          if (signalTriggered) {
            this.native.clearCancel();
          }
        }
      }
      const inFlight = activeBuiltinControllers.get(this.native);
      try {
        return applyTimeoutMirror(
          inFlight,
          await executeNative(this.native, commands, options, runtimeSession),
        );
      } finally {
        // `bash.cancel()` aborts the execution-scoped controller without a
        // caller signal. When a custom builtin consumed that cancellation,
        // clear the native cancelled flag so the next command on this
        // instance runs normally; shell and VFS state is preserved.
        // Executions without custom builtins stay sticky until clearCancel().
        if (
          inFlight?.signal.aborted &&
          builtinConsumedControllers.has(inFlight)
        ) {
          builtinConsumedControllers.delete(inFlight);
          try {
            this.native.clearCancel();
          } catch {
            // Ignore: native may already be torn down.
          }
        }
      }
      }),
    ).finally(() => runtimeSession?.finish());
  }

  /**
   * Execute bash commands synchronously. Throws `BashError` on non-zero exit.
   */
  executeSyncOrThrow(commands: string, options?: ExecuteOptions): ExecResult {
    const result = this.executeSync(commands, options);
    if (result.exitCode !== 0) {
      throw new BashError(result);
    }
    return result;
  }

  /**
   * Execute bash commands asynchronously. Throws `BashError` on non-zero exit.
   */
  async executeOrThrow(
    commands: string,
    options?: ExecuteOptions,
  ): Promise<ExecResult> {
    const result = await this.execute(commands, options);
    if (result.exitCode !== 0) {
      throw new BashError(result);
    }
    return result;
  }

  /**
   * Analyze a script without running it.
   *
   * Parses `script` with this instance's parser limits and reports the
   * commands, redirect targets, and function definitions it statically refers
   * to. Nothing is executed and no instance state changes.
   *
   * Intended for permission prompts and audit logging. **Advisory only** —
   * static analysis cannot see through dynamic dispatch, `eval`, functions, or
   * aliases, so check `isOpaque` before treating an allowlist match as safe.
   *
   * @throws if the script does not parse — treat that as "deny or prompt",
   * never as "no commands".
   *
   * @example
   * ```typescript
   * const analysis = bash.analyze("cat notes.txt | grep -i todo");
   * if (!analysis.isOpaque && analysis.commandNames.every(isReadOnly)) {
   *   await bash.execute(script);
   * }
   * ```
   */
  analyze(script: string): ScriptAnalysis {
    return this.native.analyze(script);
  }

  /**
   * Cancel the currently running execution.
   */
  cancel(): void {
    try {
      activeBuiltinControllers.get(this.native)?.abort();
    } catch {
      // Ignore: abort must never break cancel.
    }
    this.native.cancel();
  }

  /**
   * Clear the cancellation flag so subsequent executions proceed normally.
   *
   * Call this after `cancel()` once the in-flight execution has finished and
   * you want to reuse the same instance without discarding shell or VFS state.
   */
  clearCancel(): void {
    this.native.clearCancel();
  }

  /**
   * Reset interpreter to fresh state, preserving configuration.
   */
  reset(): void {
    this.native.reset();
  }

  // Snapshot / Resume

  /**
   * Serialize interpreter state (variables, VFS, counters) to a Uint8Array.
   *
   * Use `hmacKey` when snapshots are stored outside the current trust boundary
   * (network, user uploads, shared storage). Without `hmacKey`, the snapshot
   * digest only detects accidental corruption and is forgeable.
   *
   * @example
   * ```typescript
   * const bash = new Bash();
   * await bash.execute("x=42");
   * const snapshot = bash.snapshot();
   * // persist snapshot...
   * const bash2 = Bash.fromSnapshot(snapshot);
   * const r = await bash2.execute("echo $x"); // "42\n"
   * ```
   */
  snapshot(options?: SnapshotOptions): Uint8Array {
    return this.native.snapshot(toNativeSnapshotOptions(options));
  }

  /**
   * Capture state as a content-addressed commit for session history.
   *
   * Returns the objects to persist and the commit id to remember. Pass the ids
   * your store already holds via `options.have` to keep consecutive commits
   * incremental — unchanged files then cost a hash reference instead of a copy.
   *
   * A fork is a commit whose parent is not the branch tip: pass any earlier
   * commit id in `options.parents`.
   *
   * @example
   * ```ts
   * const store: Record<string, Buffer> = {};
   * const first = bash.commit();
   * Object.assign(store, first.objects);
   *
   * await bash.execute("echo more >> /log.txt");
   * const second = bash.commit({ parents: [first.id], have: Object.keys(store) });
   * ```
   */
  commit(options?: CommitOptions): PackedCommit {
    const packed = this.native.commit(options);
    // napi maps a Rust `None` to `undefined`; normalize so the documented
    // `Buffer | null` contract holds and `=== null` works as written.
    return { ...packed, packed: packed.packed ?? null };
  }

  /**
   * Restore the state a commit describes, pulling objects from a store.
   *
   * This is how rewinds and forks work: check out any commit, tip or not.
   * Nothing is mutated if the checkout fails.
   *
   * @param policy `"superset"` (default) requires this instance to have every
   *   capability the snapshot's did; `"strict"` demands an exact match;
   *   `"force"` skips the check.
   */
  checkout(
    commitId: string,
    objects: Record<string, Uint8Array>,
    policy?: CheckoutPolicy,
  ): void {
    const buffers: Record<string, Buffer> = {};
    for (const [id, blob] of Object.entries(objects)) {
      buffers[id] = Buffer.from(blob);
    }
    this.native.checkout(commitId, buffers, policy);
  }

  /**
   * Fingerprint this instance's environment.
   *
   * Compare against `snapshotCapabilities(...)` to tell whether a stored commit
   * will pass a given checkout policy before attempting the restore.
   */
  capabilities(): CapabilityFingerprint {
    return this.native.capabilities();
  }

  /**
   * Restore interpreter state from a previously captured snapshot.
   * Preserves current configuration (limits, builtins) but replaces
   * shell state and VFS contents.
   */
  restoreSnapshot(data: Uint8Array, options?: SnapshotOptions): void {
    this.native.restoreSnapshot(
      Buffer.from(data),
      toNativeSnapshotOptions(options),
    );
  }

  /**
   * Serialize interpreter state with HMAC-SHA256 using a caller-provided key.
   * Use for snapshots crossing trust boundaries.
   */
  snapshotKeyed(key: Uint8Array, options?: SnapshotOptions): Uint8Array {
    return this.native.snapshotKeyed(
      Buffer.from(key),
      toNativeSnapshotOptions(options),
    );
  }

  /**
   * Restore interpreter state from a HMAC-protected snapshot.
   */
  restoreSnapshotKeyed(data: Uint8Array, key: Uint8Array): void {
    this.native.restoreSnapshotKeyed(Buffer.from(data), Buffer.from(key));
  }

  /**
   * Create a new Bash instance from a snapshot.
   *
   * @example
   * ```typescript
   * const snapshot = existingBash.snapshot();
   * const restored = Bash.fromSnapshot(snapshot);
   * ```
   */
  static fromSnapshot(
    data: Uint8Array,
    snapshotOptions?: SnapshotOptions,
    options?: BashOptions,
  ): Bash {
    const instance = Object.create(Bash.prototype) as Bash;
    const resolved = resolveFilesSync(options?.files);
    instance.native = new NativeBash(toNativeOptions(options, resolved));
    instance.native = configureRuntimeFunctions(instance.native, options);
    // Before the restore, which checks that the snapshot's commands are there.
    registerCustomBuiltins(instance.native, options?.customBuiltins);
    registerCommands(instance.native, options?.commands);
    instance.restoreSnapshot(data, snapshotOptions);
    registerMcpMounts(instance.native, options?.mcp);
    instance.maxInputBytes = options?.maxInputBytes ?? DEFAULT_MAX_INPUT_BYTES;
    instance.builtinTimeoutMs = options?.timeoutMs;
    return instance;
  }

  /**
   * Create a new Bash instance from a HMAC-protected snapshot.
   */
  static fromSnapshotKeyed(
    data: Uint8Array,
    key: Uint8Array,
    options?: BashOptions,
  ): Bash {
    const instance = Object.create(Bash.prototype) as Bash;
    const resolved = resolveFilesSync(options?.files);
    instance.native = new NativeBash(toNativeOptions(options, resolved));
    instance.native = configureRuntimeFunctions(instance.native, options);
    // Before the restore, which checks that the snapshot's commands are there.
    registerCustomBuiltins(instance.native, options?.customBuiltins);
    registerCommands(instance.native, options?.commands);
    instance.restoreSnapshotKeyed(data, key);
    registerMcpMounts(instance.native, options?.mcp);
    instance.maxInputBytes = options?.maxInputBytes ?? DEFAULT_MAX_INPUT_BYTES;
    instance.builtinTimeoutMs = options?.timeoutMs;
    return instance;
  }

  // VFS — direct filesystem access

  /** Read a file from the virtual filesystem as a UTF-8 string. */
  readFile(path: string): string {
    return this.native.readFile(path);
  }

  /** Write a string to a file in the virtual filesystem. */
  writeFile(path: string, content: string): void {
    this.native.writeFile(path, content);
  }

  /** Create a directory. If recursive is true, creates parents as needed. */
  mkdir(path: string, recursive?: boolean): void {
    this.native.mkdir(path, recursive);
  }

  /** Check if a path exists in the virtual filesystem. */
  exists(path: string): boolean {
    return this.native.exists(path);
  }

  /** Remove a file or directory. If recursive is true, removes contents. */
  remove(path: string, recursive?: boolean): void {
    this.native.remove(path, recursive);
  }

  /** Get metadata for a path (fileType, size, mode, timestamps), following symlinks. */
  stat(path: string): {
    fileType: string;
    size: number;
    mode: number;
    modified: number;
    created: number;
  } {
    return this.native.stat(path);
  }

  /** Like `stat`, but a symlink reports itself (`fileType: "symlink"`). */
  lstat(path: string): {
    fileType: string;
    size: number;
    mode: number;
    modified: number;
    created: number;
  } {
    return this.native.lstat(path);
  }

  /** Append content to a file. */
  appendFile(path: string, content: string): void {
    this.native.appendFile(path, content);
  }

  /** Change file permissions (octal mode, e.g. 0o755). */
  chmod(path: string, mode: number): void {
    this.native.chmod(path, mode);
  }

  /** Create a symbolic link pointing to target. */
  symlink(target: string, link: string): void {
    this.native.symlink(target, link);
  }

  /** Read the target of a symbolic link. */
  readLink(path: string): string {
    return this.native.readLink(path);
  }

  /** List directory entries with metadata. */
  readDir(path: string): Array<{
    name: string;
    metadata: {
      fileType: string;
      size: number;
      mode: number;
      modified: number;
      created: number;
    };
  }> {
    return this.native.readDir(path);
  }

  /** Get a FileSystem handle for direct VFS operations. */
  fs(): FileSystem {
    return FileSystem.fromNative(this.native.fs(), this.native);
  }

  mount(vfsPath: string, fs: FileSystem, readOnly?: boolean): void;
  mount(hostPath: string, vfsPath: string, writable?: boolean): void;
  /**
   * Mount either a host directory or a FileSystem into the VFS.
   *
   * With `readOnly=true` a FileSystem is wrapped in `ReadOnlyFs`: reads keep
   * working while mutations (and `chmod`) fail at the host layer, so
   * sandboxed code cannot rewrite the mounted tree. This is host-enforced
   * protection — POSIX mode bits remain metadata-only and are not enforced.
   * Recorded, so `reset()` replays the protection. Default mounts writable.
   */
  mount(
    hostPathOrVfsPath: string,
    vfsPathOrFs: string | FileSystem,
    writableOrReadOnly?: boolean,
  ): void {
    if (isFileSystemLike(vfsPathOrFs)) {
      const lazyNative = lazyFileSystemNatives.get(vfsPathOrFs as object);
      if (lazyNative !== undefined) {
        this.native.mountLazyFileSystem(
          hostPathOrVfsPath,
          lazyNative,
          writableOrReadOnly,
        );
      } else {
        this.native.mountFileSystem(
          hostPathOrVfsPath,
          (vfsPathOrFs as { toExternal(): unknown }).toExternal(),
          writableOrReadOnly,
        );
      }
      return;
    }
    this.native.mount(hostPathOrVfsPath, vfsPathOrFs, writableOrReadOnly);
  }

  /** Unmount a previously mounted filesystem. */
  unmount(vfsPath: string): void {
    this.native.unmount(vfsPath);
  }

  /**
   * List entry names in a directory. Returns empty array if directory does not exist.
   */
  ls(path?: string): string[] {
    const target = path ?? ".";
    try {
      return this.native.readDir(target).map((e: { name: string }) => e.name);
    } catch {
      return [];
    }
  }

  /**
   * Find files matching a name pattern. Returns absolute paths.
   */
  glob(pattern: string): string[] {
    // Reject patterns containing shell metacharacters to prevent injection.
    // Allow only safe glob characters: alphanumeric, *, ?, [], ., -, _, /
    if (/[^a-zA-Z0-9*?\[\]._ /-]/.test(pattern)) {
      return [];
    }
    const result = this.executeSync(
      `find / -name '${pattern}' -type f 2>/dev/null`,
    );
    if (result.exitCode !== 0) return [];
    return result.stdout
      .split("\n")
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
  }

  /**
   * Capture a lightweight snapshot of shell state (variables, env, cwd,
   * arrays, aliases, traps) for inspection — e.g. prompt rendering or
   * debugging. Function definitions are omitted; use `snapshot()` for full
   * state capture/restore.
   */
  shellState(): ShellState {
    return this.native.shellState();
  }
}

/**
 * Bash interpreter with tool-contract metadata.
 *
 * Use this when integrating with AI frameworks that need tool definitions.
 *
 * @example
 * ```typescript
 * import { BashTool } from '@everruns/bashkit';
 *
 * const tool = new BashTool();
 * console.log(tool.name);           // "bashkit"
 * console.log(tool.inputSchema());  // JSON schema string
 * console.log(tool.help());         // Markdown help document
 *
 * const result = tool.executeSync('echo hello');
 * console.log(result.stdout);       // hello\n
 * ```
 */
export class BashTool {
  private native: NativeBashToolType;
  private maxInputBytes: number;
  private builtinTimeoutMs: number | undefined;

  constructor(options?: BashOptions) {
    const resolved = resolveFilesSync(options?.files);
    this.native = new NativeBashTool(toNativeOptions(options, resolved));
    this.maxInputBytes = options?.maxInputBytes ?? DEFAULT_MAX_INPUT_BYTES;
    this.builtinTimeoutMs = options?.timeoutMs;
    this.native = configureRuntimeFunctions(this.native, options);
    registerCustomBuiltins(this.native, options?.customBuiltins);
    registerMcpMounts(this.native, options?.mcp);
    registerCommands(this.native, options?.commands);
  }

  /**
   * Create a BashTool instance with support for async file providers.
   */
  static async create(options?: BashOptions): Promise<BashTool> {
    const resolved = await resolveFiles(options?.files);
    const instance = Object.create(BashTool.prototype) as BashTool;
    instance.native = new NativeBashTool(toNativeOptions(options, resolved));
    instance.maxInputBytes = options?.maxInputBytes ?? DEFAULT_MAX_INPUT_BYTES;
    instance.builtinTimeoutMs = options?.timeoutMs;
    instance.native = configureRuntimeFunctions(instance.native, options);
    registerCustomBuiltins(instance.native, options?.customBuiltins);
    registerMcpMounts(instance.native, options?.mcp);
    registerCommands(instance.native, options?.commands);
    return instance;
  }

  /** Register a live command with async byte I/O and separate exit status. */
  addCommand(name: string, command: CommandCallback | AddOnCommand): void {
    registerCommand(this.native, name, command);
  }

  /** Register a JS callback as a custom builtin. See {@link Bash.addBuiltin}. */
  addBuiltin(name: string, callback: BuiltinCallback): void {
    const native = this.native;
    native.addBuiltin(
      name,
      makeBuiltinDispatcher(callback, () => markBuiltinSignalUsed(native)),
    );
  }

  /** Remove a previously registered custom builtin. */
  removeBuiltin(name: string): void {
    this.native.removeBuiltin(name);
  }

  /** Set an exported environment variable. See {@link Bash.setEnv}. */
  setEnv(key: string, value: string): void {
    this.native.setEnv(key, value);
  }

  /**
   * Execute bash commands synchronously and return the result.
   *
   * If `onOutput` is provided, it must be synchronous; Promise-returning
   * handlers are rejected. Do not re-enter the same instance from `onOutput`
   * via `execute*`, `readFile`, `fs()`, etc.
   */
  executeSync(commands: string, options?: ExecuteOptions): ExecResult {
    if (hasLiveOptions(options))
      throw new TypeError("streaming I/O requires async execute()");
    const inputLimitResult = inputTooLargeExecResult(
      commands,
      this.maxInputBytes,
    );
    if (inputLimitResult) {
      return inputLimitResult;
    }
    const nativeOnOutput = toNativeOnOutput(options?.onOutput);
    if (options?.signal) {
      const signal = options.signal;
      if (signal.aborted) {
        return cancelledExecResult();
      }
      const onAbort = () => this.native.cancel();
      signal.addEventListener("abort", onAbort, { once: true });
      try {
        return this.native.executeSync(commands, nativeOnOutput);
      } finally {
        signal.removeEventListener("abort", onAbort);
        if (signal.aborted) {
          this.native.clearCancel();
        }
      }
    }
    return this.native.executeSync(commands, nativeOnOutput);
  }

  /**
   * Execute bash commands asynchronously, returning a Promise.
   *
   * If `onOutput` is provided, it must be synchronous; Promise-returning
   * handlers are rejected. Do not re-enter the same instance from `onOutput`
   * via `execute*`, `readFile`, `fs()`, etc.
   */
  async execute(
    commands: string,
    options?: ExecuteOptions,
  ): Promise<ExecResult> {
    if (liveSinkOwners.has(this.native))
      throw new Error("host callbacks cannot re-enter the same Bash instance");
    validateLiveOptions(options);
    const runtimeSession = captureRuntimeSession(this.native);
    const signal = options?.signal;
    if (signal?.aborted) {
      return cancelledExecResult();
    }
    const inputLimitResult = inputTooLargeExecResult(
      commands,
      this.maxInputBytes,
    );
    if (inputLimitResult) {
      return inputLimitResult;
    }
    return queueAsyncExecute(this, () =>
      withBuiltinCancellation(this.native, signal, this.builtinTimeoutMs, async () => {
      if (signal?.aborted) {
        return cancelledExecResult();
      }
      if (signal) {
        let signalTriggered = false;
        const onAbort = () => {
          signalTriggered = true;
          this.native.cancel();
        };
        signal.addEventListener("abort", onAbort, { once: true });
        const inFlight = activeBuiltinControllers.get(this.native);
        try {
          return applyTimeoutMirror(
            inFlight,
            await executeNative(
              this.native,
              commands,
              options,
              runtimeSession,
            ),
          );
        } finally {
          signal.removeEventListener("abort", onAbort);
          if (signalTriggered) {
            this.native.clearCancel();
          }
        }
      }
      const inFlight = activeBuiltinControllers.get(this.native);
      try {
        return applyTimeoutMirror(
          inFlight,
          await executeNative(this.native, commands, options, runtimeSession),
        );
      } finally {
        // `bash.cancel()` aborts the execution-scoped controller without a
        // caller signal. When a custom builtin consumed that cancellation,
        // clear the native cancelled flag so the next command on this
        // instance runs normally; shell and VFS state is preserved.
        // Executions without custom builtins stay sticky until clearCancel().
        if (
          inFlight?.signal.aborted &&
          builtinConsumedControllers.has(inFlight)
        ) {
          builtinConsumedControllers.delete(inFlight);
          try {
            this.native.clearCancel();
          } catch {
            // Ignore: native may already be torn down.
          }
        }
      }
      }),
    ).finally(() => runtimeSession?.finish());
  }

  /**
   * Execute bash commands synchronously. Throws `BashError` on non-zero exit.
   */
  executeSyncOrThrow(commands: string, options?: ExecuteOptions): ExecResult {
    const result = this.executeSync(commands, options);
    if (result.exitCode !== 0) {
      throw new BashError(result);
    }
    return result;
  }

  /**
   * Execute bash commands asynchronously. Throws `BashError` on non-zero exit.
   */
  async executeOrThrow(
    commands: string,
    options?: ExecuteOptions,
  ): Promise<ExecResult> {
    const result = await this.execute(commands, options);
    if (result.exitCode !== 0) {
      throw new BashError(result);
    }
    return result;
  }

  /**
   * Analyze a script without running it.
   *
   * Parses `script` with this instance's parser limits and reports the
   * commands, redirect targets, and function definitions it statically refers
   * to. Nothing is executed and no instance state changes.
   *
   * Intended for permission prompts and audit logging. **Advisory only** —
   * static analysis cannot see through dynamic dispatch, `eval`, functions, or
   * aliases, so check `isOpaque` before treating an allowlist match as safe.
   *
   * @throws if the script does not parse — treat that as "deny or prompt",
   * never as "no commands".
   *
   * @example
   * ```typescript
   * const analysis = bash.analyze("cat notes.txt | grep -i todo");
   * if (!analysis.isOpaque && analysis.commandNames.every(isReadOnly)) {
   *   await bash.execute(script);
   * }
   * ```
   */
  analyze(script: string): ScriptAnalysis {
    return this.native.analyze(script);
  }

  /**
   * Cancel the currently running execution.
   */
  cancel(): void {
    try {
      activeBuiltinControllers.get(this.native)?.abort();
    } catch {
      // Ignore: abort must never break cancel.
    }
    this.native.cancel();
  }

  /**
   * Clear the cancellation flag so subsequent executions proceed normally.
   *
   * Call this after `cancel()` once the in-flight execution has finished and
   * you want to reuse the same instance without discarding shell or VFS state.
   */
  clearCancel(): void {
    this.native.clearCancel();
  }

  /**
   * Reset interpreter to fresh state, preserving configuration.
   */
  reset(): void {
    this.native.reset();
  }

  /**
   * Serialize interpreter state (variables, VFS, counters) to an
   * HMAC-authenticated Uint8Array. BashTool snapshots require `hmacKey` because
   * they include tenant-controlled shell state, VFS contents, and counters.
   */
  snapshot(options: SnapshotOptions & { hmacKey: Uint8Array }): Uint8Array {
    requireSnapshotHmacKey(options);
    return this.native.snapshot(toNativeSnapshotOptions(options));
  }

  /**
   * Restore interpreter state from an HMAC-authenticated snapshot.
   * Preserves current configuration (limits, identity) but replaces
   * shell state and VFS contents.
   */
  restoreSnapshot(
    data: Uint8Array,
    options: SnapshotOptions & { hmacKey: Uint8Array },
  ): void {
    requireSnapshotHmacKey(options);
    this.native.restoreSnapshot(
      Buffer.from(data),
      toNativeSnapshotOptions(options),
    );
  }

  /**
   * Serialize interpreter state with HMAC-SHA256 using a caller-provided key.
   */
  snapshotKeyed(key: Uint8Array, options?: SnapshotOptions): Uint8Array {
    return this.native.snapshotKeyed(
      Buffer.from(key),
      toNativeSnapshotOptions(options),
    );
  }

  /**
   * Restore interpreter state from a HMAC-protected snapshot.
   */
  restoreSnapshotKeyed(data: Uint8Array, key: Uint8Array): void {
    this.native.restoreSnapshotKeyed(Buffer.from(data), Buffer.from(key));
  }

  /**
   * Create a new BashTool instance from an HMAC-authenticated snapshot.
   *
   * Any provided Bash options are applied before restoring the snapshot so
   * limits and identity settings survive round-trips.
   */
  static fromSnapshot(
    data: Uint8Array,
    options: BashOptions | undefined,
    snapshotOptions: SnapshotOptions & { hmacKey: Uint8Array },
  ): BashTool {
    requireSnapshotHmacKey(snapshotOptions);
    const resolved = resolveFilesSync(options?.files);
    const instance = Object.create(BashTool.prototype) as BashTool;
    instance.native = new NativeBashTool(toNativeOptions(options, resolved));
    instance.native = configureRuntimeFunctions(instance.native, options);
    // Before the restore, which checks that the snapshot's commands are there.
    registerCustomBuiltins(instance.native, options?.customBuiltins);
    registerCommands(instance.native, options?.commands);
    instance.restoreSnapshot(data, snapshotOptions);
    registerMcpMounts(instance.native, options?.mcp);
    instance.maxInputBytes = options?.maxInputBytes ?? DEFAULT_MAX_INPUT_BYTES;
    instance.builtinTimeoutMs = options?.timeoutMs;
    return instance;
  }

  /**
   * Create a new BashTool instance from a HMAC-protected snapshot.
   */
  static fromSnapshotKeyed(
    data: Uint8Array,
    key: Uint8Array,
    options?: BashOptions,
  ): BashTool {
    const resolved = resolveFilesSync(options?.files);
    const instance = Object.create(BashTool.prototype) as BashTool;
    instance.native = new NativeBashTool(toNativeOptions(options, resolved));
    instance.native = configureRuntimeFunctions(instance.native, options);
    // Before the restore, which checks that the snapshot's commands are there.
    registerCustomBuiltins(instance.native, options?.customBuiltins);
    registerCommands(instance.native, options?.commands);
    instance.restoreSnapshotKeyed(data, key);
    registerMcpMounts(instance.native, options?.mcp);
    instance.maxInputBytes = options?.maxInputBytes ?? DEFAULT_MAX_INPUT_BYTES;
    instance.builtinTimeoutMs = options?.timeoutMs;
    return instance;
  }

  // ==========================================================================
  // VFS file helpers
  // ==========================================================================

  /**
   * Check whether a path exists in the virtual filesystem.
   */
  exists(path: string): boolean {
    try {
      return this.native.exists(path);
    } catch {
      return false;
    }
  }

  /**
   * Read file contents from the virtual filesystem.
   * Throws `BashError` if the file does not exist.
   */
  readFile(path: string): string {
    return this.native.readFile(path);
  }

  /**
   * Write content to a file in the virtual filesystem.
   * Creates parent directories as needed.
   */
  writeFile(path: string, content: string): void {
    // Ensure parent directory exists (matches prior shell-based behavior)
    const lastSlash = path.lastIndexOf("/");
    if (lastSlash > 0) {
      const parent = path.slice(0, lastSlash);
      try {
        this.native.mkdir(parent, true);
      } catch {
        // parent may already exist — ignore
      }
    }
    this.native.writeFile(path, content);
  }

  /** Create a directory. If recursive is true, creates parents as needed. */
  mkdir(path: string, recursive?: boolean): void {
    this.native.mkdir(path, recursive);
  }

  /** Remove a file or directory. If recursive is true, removes contents. */
  remove(path: string, recursive?: boolean): void {
    this.native.remove(path, recursive);
  }

  /** Get metadata for a path (fileType, size, mode, timestamps), following symlinks. */
  stat(path: string): {
    fileType: string;
    size: number;
    mode: number;
    modified: number;
    created: number;
  } {
    return this.native.stat(path);
  }

  /** Like `stat`, but a symlink reports itself (`fileType: "symlink"`). */
  lstat(path: string): {
    fileType: string;
    size: number;
    mode: number;
    modified: number;
    created: number;
  } {
    return this.native.lstat(path);
  }

  /** Append content to a file. */
  appendFile(path: string, content: string): void {
    this.native.appendFile(path, content);
  }

  /** Change file permissions (octal mode, e.g. 0o755). */
  chmod(path: string, mode: number): void {
    this.native.chmod(path, mode);
  }

  /** Create a symbolic link pointing to target. */
  symlink(target: string, link: string): void {
    this.native.symlink(target, link);
  }

  /** Read the target of a symbolic link. */
  readLink(path: string): string {
    return this.native.readLink(path);
  }

  /** List directory entries with metadata. */
  readDir(path: string): Array<{
    name: string;
    metadata: {
      fileType: string;
      size: number;
      mode: number;
      modified: number;
      created: number;
    };
  }> {
    return this.native.readDir(path);
  }

  /** Get a FileSystem handle for direct VFS operations. */
  fs(): FileSystem {
    return FileSystem.fromNative(this.native.fs(), this.native);
  }

  mount(vfsPath: string, fs: FileSystem, readOnly?: boolean): void;
  mount(hostPath: string, vfsPath: string, writable?: boolean): void;
  /**
   * Mount either a host directory or a FileSystem into the VFS.
   *
   * With `readOnly=true` a FileSystem is wrapped in `ReadOnlyFs`: reads keep
   * working while mutations (and `chmod`) fail at the host layer, so
   * sandboxed code cannot rewrite the mounted tree. This is host-enforced
   * protection — POSIX mode bits remain metadata-only and are not enforced.
   * Recorded, so `reset()` replays the protection. Default mounts writable.
   */
  mount(
    hostPathOrVfsPath: string,
    vfsPathOrFs: string | FileSystem,
    writableOrReadOnly?: boolean,
  ): void {
    if (isFileSystemLike(vfsPathOrFs)) {
      const lazyNative = lazyFileSystemNatives.get(vfsPathOrFs as object);
      if (lazyNative !== undefined) {
        this.native.mountLazyFileSystem(
          hostPathOrVfsPath,
          lazyNative,
          writableOrReadOnly,
        );
      } else {
        this.native.mountFileSystem(
          hostPathOrVfsPath,
          (vfsPathOrFs as { toExternal(): unknown }).toExternal(),
          writableOrReadOnly,
        );
      }
      return;
    }
    this.native.mount(hostPathOrVfsPath, vfsPathOrFs, writableOrReadOnly);
  }

  /** Unmount a previously mounted filesystem. */
  unmount(vfsPath: string): void {
    this.native.unmount(vfsPath);
  }

  /**
   * List entry names in a directory. Returns empty array if directory does not exist.
   */
  ls(path?: string): string[] {
    const target = path ?? ".";
    try {
      return this.native.readDir(target).map((e: { name: string }) => e.name);
    } catch {
      return [];
    }
  }

  /**
   * Find files matching a name pattern. Returns absolute paths.
   */
  glob(pattern: string): string[] {
    // Reject patterns containing shell metacharacters to prevent injection.
    // Allow only safe glob characters: alphanumeric, *, ?, [], ., -, _, /
    if (/[^a-zA-Z0-9*?\[\]._ /-]/.test(pattern)) {
      return [];
    }
    const result = this.executeSync(
      `find / -name '${pattern}' -type f 2>/dev/null`,
    );
    if (result.exitCode !== 0) return [];
    return result.stdout
      .split("\n")
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
  }

  /**
   * Capture a lightweight snapshot of shell state (variables, env, cwd,
   * arrays, aliases, traps) for inspection — e.g. prompt rendering or
   * debugging. Function definitions are omitted; use `snapshot()` for full
   * state capture/restore.
   */
  shellState(): ShellState {
    return this.native.shellState();
  }

  /** Tool name. */
  get name(): string {
    return this.native.name;
  }

  /** Short description. */
  get shortDescription(): string {
    return this.native.shortDescription;
  }

  /** Token-efficient tool description. */
  description(): string {
    return this.native.description();
  }

  /** Markdown help document. */
  help(): string {
    return this.native.help();
  }

  /** Compact system prompt for orchestration. */
  systemPrompt(): string {
    return this.native.systemPrompt();
  }

  /** JSON input schema as string. */
  inputSchema(): string {
    return this.native.inputSchema();
  }

  /** JSON output schema as string. */
  outputSchema(): string {
    return this.native.outputSchema();
  }

  /** Tool version. */
  get version(): string {
    return this.native.version;
  }
}

import {
  ScriptedTool as ScriptedToolClass,
  type ScriptedToolOptions as ScriptedToolOptionsType,
  type ToolCallback as ToolCallbackType,
} from "./scripted.js";

// Transition aliases: ScriptedTool moved to `@everruns/bashkit/scripted`.
// Retain for existing callers. New imports use the scripted module.

/** @deprecated Import `ScriptedTool` from `@everruns/bashkit/scripted`. */
export const ScriptedTool = ScriptedToolClass;
/** @deprecated Import `ScriptedTool` from `@everruns/bashkit/scripted`. */
export type ScriptedTool = ScriptedToolClass;
/** @deprecated Import `ScriptedToolOptions` from `@everruns/bashkit/scripted`. */
export type ScriptedToolOptions = ScriptedToolOptionsType;
/** @deprecated Import `ToolCallback` from `@everruns/bashkit/scripted`. */
export type ToolCallback = ToolCallbackType;

/**
 * How strictly a checkout enforces the capability fingerprint recorded in a
 * commit.
 *
 * `"superset"` (default) is the safe everyday choice: the restoring instance
 * must have everything the snapshot's environment had, but extra builtins are
 * fine, so snapshots keep restoring after a bashkit upgrade adds one.
 */
export type CheckoutPolicy = "strict" | "superset" | "force";

/** Options for {@link Bash.commit}. */
export interface CommitOptions {
  /** Commits this one descends from. Pass a non-tip id to fork. */
  parents?: string[];
  /** Opaque host metadata. Bashkit stores it verbatim. */
  meta?: Record<string, string>;
  /** Object ids the store already holds, so they are not emitted again. */
  have?: string[];
  excludeFilesystem?: boolean;
  excludeFunctions?: boolean;
}

/** A commit plus the objects a host needs to persist. */
export interface PackedCommit {
  /** Content address of this commit — store it per message. */
  id: string;
  /** Objects to persist, keyed by hex object id. */
  objects: Record<string, Buffer>;
  objectCount: number;
  storedBytes: number;
  /** Whether this commit carries every object needed to restore it. */
  selfContained: boolean;
  /**
   * Self-contained bytes equivalent to `snapshot()`, or `null` when `have`
   * made the commit incremental — packing one would produce bytes that cannot
   * be restored.
   */
  packed: Buffer | null;
}

/** What changed between two commits. */
export interface SnapshotDiff {
  filesAdded: string[];
  filesModified: string[];
  filesRemoved: string[];
  shellChanged: boolean;
}

/** The environment that produced a commit. */
export interface CapabilityFingerprint {
  bashkitVersion: string;
  builtins: string[];
  features: string[];
  fsBackend: string;
}

/** Commits the given commit descends from. */
export function snapshotParents(
  commitId: string,
  objects: Record<string, Buffer>,
): string[] {
  return native.snapshotParents(commitId, objects);
}

/** Host metadata attached when the commit was made. */
export function snapshotMeta(
  commitId: string,
  objects: Record<string, Buffer>,
): Record<string, string> {
  return native.snapshotMeta(commitId, objects);
}

/** Capability fingerprint of the instance that produced this commit. */
export function snapshotCapabilities(
  commitId: string,
  objects: Record<string, Buffer>,
): CapabilityFingerprint {
  return native.snapshotCapabilities(commitId, objects);
}

/**
 * Walk ancestry newest-first, stopping at `limit` or at the first commit the
 * store does not contain.
 */
export function snapshotAncestry(
  commitId: string,
  objects: Record<string, Buffer>,
  limit?: number,
): string[] {
  return native.snapshotAncestry(commitId, objects, limit);
}

/**
 * Object ids needed to check out this commit that `objects` lacks.
 *
 * Call repeatedly — each wave reveals the next — until it returns an empty
 * array. Use this to fetch a large session's objects lazily.
 */
export function snapshotPlanCheckout(
  commitId: string,
  objects: Record<string, Buffer>,
): string[] {
  return native.snapshotPlanCheckout(commitId, objects);
}

/** Every object this commit reaches, for host-side garbage collection. */
export function snapshotReachable(
  commitId: string,
  objects: Record<string, Buffer>,
): string[] {
  return native.snapshotReachable(commitId, objects);
}

/** Compare two commits. */
export function snapshotDiff(
  commitA: string,
  commitB: string,
  objects: Record<string, Buffer>,
): SnapshotDiff {
  return native.snapshotDiff(commitA, commitB, objects);
}

/** Result of {@link Terminal.call}. */
/** OpenAI-compatible function definition returned by `Terminal.toolDefinition()`. */
export interface TerminalToolDefinition {
  type: "function";
  function: {
    name: string;
    description: string;
    parameters: {
      type: "object";
      properties: Record<string, Record<string, unknown>>;
      required?: string[];
    };
  };
}

/** Arguments of {@link Terminal.call}, named as in `toolDefinition()`. */
export interface TerminalCallArgs {
  /** Keys in Vim notation (`"ls<Enter>"`, `"<C-c>"`). */
  input?: string;
  /** How long to wait for the session to need input (default 5000). */
  wait_ms?: number;
  /** Regex: return as soon as command output printed during the call matches. */
  wait_for?: string;
  /** `full` (default), `changes` (only changed rows) or `none`. */
  screen?: "full" | "changes" | "none";
  /** Terminal tab to use (default `main`); created on first use, files shared. */
  session?: string;
  /** Close the named session instead of typing into it. */
  close?: boolean;
}

export interface TerminalCallResult {
  /** Visible screen as plain text (screen `full`). */
  screen?: string;
  /** Rows changed since the previous call (screen `changes`). */
  screen_changes?: Array<{ row: number; text: string }>;
  /** Cursor position, 0-based (screen `changes`). */
  cursor?: { row: number; col: number };
  /** Whether `wait_for` matched (only when it was given). */
  matched?: boolean;
  /** Session this result is for, when more than one is open. */
  session?: string;
  /** Every open session and its activity, when more than one is open. */
  sessions?: Array<{ name: string; activity: string }>;
  /** The session had exited and a fresh shell started for this call. */
  restarted?: boolean;
  /** The session was closed (`close: true`). */
  closed?: boolean;
  /** `input`: a running command waits for a typed line (see `input_prompt`). */
  activity: "prompt" | "continuation" | "running" | "input" | "exited";
  /** Question on the cursor line while activity is `input`. */
  input_prompt?: string;
  /** Command line still running (activity `running`). */
  running_command?: string;
  /** Shell exit code (activity `exited`). */
  exit_code?: number;
  /** False when `waitMs` ran out while a command was still working. */
  waiting_for_input: boolean;
  /** A full-screen program such as vi or less is open. */
  full_screen: boolean;
  /** Commands that finished during this call. */
  commands: Array<{
    command: string;
    output: string;
    exit_code: number;
    output_truncated?: boolean;
  }>;
}

/**
 * Interactive bash session on an in-memory terminal: type keys, run until
 * the shell needs input, read the screen as text. `vi`, `less` and `more`
 * work.
 *
 * @example
 * ```typescript
 * const t = new Terminal({ rows: 24, cols: 80 });
 * await t.call("vi notes.txt<Enter>");
 * const out = await t.call("ihello<Esc>:wq<Enter>");
 * out.commands[0].exit_code; // 0
 * ```
 */
export class Terminal {
  private readonly native: NativeTerminalType;

  constructor(options?: TerminalOptions) {
    this.native = new NativeTerminal(options);
  }

  /** Queue raw input as if typed (`"\r"` Enter, `"\x1b"` Escape, `"\x03"` Ctrl-C). */
  send(data: string | Uint8Array): number {
    return this.native.send(
      typeof data === "string" ? data : Buffer.from(data),
    );
  }

  /** Run until the session needs input or exits, or `timeoutMs` passes. */
  runUntilIdle(timeoutMs?: number): Promise<"idle" | "exited" | "timeout"> {
    return this.native.runUntilIdle(timeoutMs) as Promise<
      "idle" | "exited" | "timeout"
    >;
  }

  /**
   * Agent step: type `input` in Vim key notation (`"ls<Enter>"`,
   * `"ihi<Esc>:wq<Enter>"`, `"<C-c>"`), wait up to `waitMs` (default 5000),
   * and report the screen, activity and finished commands. Pass an object
   * to forward a model's tool call as is (`wait_for`, `screen`, ...).
   */
  async call(
    input: string | TerminalCallArgs = "",
    waitMs?: number,
  ): Promise<TerminalCallResult> {
    const args: TerminalCallArgs =
      typeof input === "string" ? { input, wait_ms: waitMs } : input;
    return JSON.parse(await this.native.__callJson(JSON.stringify(args)));
  }

  /** Visible screen as plain text. */
  screenText(): string {
    return this.native.screenText();
  }

  /** Screen plus up to 1000 lines of scrollback. */
  historyText(): string {
    return this.native.historyText();
  }

  /** Raw output bytes since the last call, for a renderer such as xterm.js. */
  takeOutput(): Buffer {
    return this.native.takeOutput();
  }

  /** Commands that finished since the last call. */
  takeTranscript(): TerminalCommandRecord[] {
    return this.native.takeTranscript();
  }

  /** What the session is doing. */
  activity(): TerminalActivityInfo {
    return this.native.activity();
  }

  /** Cursor position `[row, col]`, zero-based. */
  cursor(): [number, number] {
    return this.native.cursor();
  }

  /** True while a full-screen program such as `vi` is open. */
  isAlternateScreen(): boolean {
    return this.native.isAlternateScreen();
  }

  /** While `read`/`select` waits for a typed line, the question on the cursor line; else null. */
  inputPrompt(): string | null {
    return this.native.inputPrompt() ?? null;
  }

  /** Resize the terminal; a running `vi` redraws. */
  resize(rows: number, cols: number): void {
    this.native.resize(rows, cols);
  }

  /** `[rows, cols]`. */
  size(): [number, number] {
    return this.native.size();
  }

  /** Shell exit code once the session has exited. */
  get exitCode(): number | null {
    return this.native.exitCode ?? null;
  }

  /** Read a file from the session's virtual filesystem. */
  readFile(path: string): Promise<Buffer> {
    return this.native.readFile(path);
  }

  /** OpenAI-compatible function definition for {@link Terminal.call}. */
  toolDefinition(): TerminalToolDefinition {
    return JSON.parse(this.native.__toolDefinitionJson());
  }

  /** Terse usage guide for a system prompt. */
  systemPrompt(): string {
    return this.native.systemPrompt();
  }
}

/**
 * Get the bashkit version string.
 */
export function getVersion(): string {
  return nativeGetVersion();
}
