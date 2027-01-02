//! ts/node/deno/bun builtins via embedded ZapCode TypeScript interpreter
//!
//! # Direct Integration
//!
//! ZapCode runs directly in the host process. No subprocess, no V8, no IPC.
//! Resource limits (memory, time, stack depth, allocations) are enforced
//! by ZapCode's own VM, not by process isolation.
//!
//! # Overview
//!
//! Virtual TypeScript/JavaScript execution with resource limits and VFS access.
//! VFS operations are bridged via ZapCode's external function suspend/resume
//! mechanism. No real filesystem or network access.
//!
//! Supports: `ts -c "code"`, `ts script.ts`, stdin piping, and
//! `node`/`deno`/`bun` aliases.

use crate::time_compat::Instant;
use crate::zapcode_vendor as zapcode_core;
use async_trait::async_trait;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
#[cfg(not(target_family = "wasm"))]
use std::sync::OnceLock;
use std::time::Duration;
use zapcode_core::{ResourceLimits, RunResult, Value, VmState, ZapcodeRun};

use super::{Builtin, Context, ExecutionDeadline, Extension, RuntimeLimits, resolve_path};
use crate::error::Result;
use crate::fs::FileSystem;
use crate::fs::vfs_join;
use crate::interpreter::ExecResult;

/// TypeScript's default call-stack-depth cap. The other shared VM limits
/// (duration, memory) default via [`RuntimeLimits::default`].
const DEFAULT_MAX_STACK_DEPTH: usize = 512;

/// Default heap-allocation cap. TypeScript-only: ZapCode counts allocations,
/// Monty stopped exposing that axis in 0.0.19, so it is not a shared limit.
const DEFAULT_MAX_ALLOCATIONS: usize = 1_000_000;
/// Fixed shared-budget work charged per `ts` entry (same as the CPython runtime).
const TS_CALL_WORK_UNITS: u64 = 4096;

/// Native stack for the thread that parses, compiles and starts a script.
/// ZapCode recurses once or more per AST level with no depth guard, and a
/// stack overflow aborts the host process. Source deeper than
/// [`MAX_TS_NESTING`](super::typescript_nesting::MAX_TS_NESTING) is rejected
/// up front; this stack is sized so the accepted depth fits with margin even
/// in debug builds (32 MiB was the smallest that passed
/// `deep_nesting_at_the_limit_does_not_overflow` in a debug build; 128 MiB
/// gives 4x). The memory is reserved, not committed, until used.
#[cfg(not(target_family = "wasm"))]
const TS_VM_STACK_BYTES: usize = 128 * 1024 * 1024;

/// Upper bound used when the host does not configure TypeScript VM admission.
/// Four active 128 MiB stack reservations are a deliberate process-wide cap,
/// while smaller hosts default to their available CPU parallelism.
#[cfg(not(target_family = "wasm"))]
const DEFAULT_MAX_ACTIVE_TS_VMS: usize = 4;

/// Error returned by [`configure_typescript_vm_concurrency`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeScriptVmConcurrencyError {
    /// At least one VM slot is required.
    Zero,
    /// Tokio cannot represent this many semaphore permits.
    TooLarge { requested: usize, maximum: usize },
    /// TypeScript has already initialized the process-wide admission limit.
    AlreadyInitialized { active_limit: usize },
}

impl std::fmt::Display for TypeScriptVmConcurrencyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Zero => f.write_str("TypeScript VM concurrency must be at least 1"),
            Self::TooLarge { requested, maximum } => write!(
                f,
                "TypeScript VM concurrency {requested} exceeds the maximum {maximum}"
            ),
            Self::AlreadyInitialized { active_limit } => write!(
                f,
                "TypeScript VM concurrency is already initialized at {active_limit}"
            ),
        }
    }
}

impl std::error::Error for TypeScriptVmConcurrencyError {}

/// Configure the process-wide number of active native TypeScript VM steps.
///
/// Call this once, before the first TypeScript execution. Excess steps wait
/// asynchronously and their wait time consumes their own runtime deadline.
/// The default is the host's available parallelism, capped at four. The cap
/// bounds simultaneous 128 MiB native stack reservations across all `Bash`
/// instances in the process.
///
/// wasm32 has no native VM threads; a positive value is accepted as a no-op.
pub fn configure_typescript_vm_concurrency(
    max_active: usize,
) -> std::result::Result<(), TypeScriptVmConcurrencyError> {
    if max_active == 0 {
        return Err(TypeScriptVmConcurrencyError::Zero);
    }
    if max_active > tokio::sync::Semaphore::MAX_PERMITS {
        return Err(TypeScriptVmConcurrencyError::TooLarge {
            requested: max_active,
            maximum: tokio::sync::Semaphore::MAX_PERMITS,
        });
    }
    #[cfg(not(target_family = "wasm"))]
    {
        TS_VM_ADMISSION
            .set(VmAdmission::new(max_active))
            .map_err(|_| TypeScriptVmConcurrencyError::AlreadyInitialized {
                active_limit: vm_admission().limit,
            })?;
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone)]
struct VmAdmission {
    semaphore: Arc<tokio::sync::Semaphore>,
    limit: usize,
}

#[cfg(not(target_family = "wasm"))]
impl VmAdmission {
    fn new(limit: usize) -> Self {
        Self {
            semaphore: Arc::new(tokio::sync::Semaphore::new(limit)),
            limit,
        }
    }

    async fn acquire(
        &self,
        deadline: Option<Instant>,
        timer: &crate::time_compat::InstanceTimer,
    ) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let acquire = Arc::clone(&self.semaphore).acquire_owned();
        match deadline {
            Some(deadline) => {
                let remaining = deadline.checked_duration_since(Instant::now())?;
                timer.timeout(remaining, acquire).await.ok()?.ok()
            }
            None => acquire.await.ok(),
        }
    }
}

#[cfg(not(target_family = "wasm"))]
static TS_VM_ADMISSION: OnceLock<VmAdmission> = OnceLock::new();

#[cfg(not(target_family = "wasm"))]
fn vm_admission() -> &'static VmAdmission {
    TS_VM_ADMISSION.get_or_init(|| {
        let parallelism = std::thread::available_parallelism().map_or(1, usize::from);
        VmAdmission::new(parallelism.min(DEFAULT_MAX_ACTIVE_TS_VMS))
    })
}

/// Resource limits for the embedded TypeScript (ZapCode) interpreter.
///
/// Use the builder pattern to customize, or `Default` for the standard limits:
/// - 30 second timeout
/// - 64 MB memory
/// - 512 stack depth
/// - 1,000,000 allocations
///
/// # Example
///
/// ```rust
/// use bashkit::TypeScriptLimits;
/// use std::time::Duration;
///
/// let limits = TypeScriptLimits::default()
///     .max_duration(Duration::from_secs(5))
///     .max_memory(16 * 1024 * 1024);
///
/// assert_eq!(limits.common.max_duration, Duration::from_secs(5));
/// assert_eq!(limits.common.max_memory, 16 * 1024 * 1024);
/// ```
/// The individual limit axes live on [`common`](Self::common) (a shared
/// [`RuntimeLimits`]); read them as e.g. `limits.common.max_memory`. The fluent
/// setters below configure them directly.
#[derive(Debug, Clone)]
pub struct TypeScriptLimits {
    /// Shared VM resource limits (duration, memory, call depth).
    pub common: RuntimeLimits,
    /// Maximum heap allocations (default: 1,000,000). ZapCode-specific — the
    /// Python runtime has no equivalent cap.
    pub max_allocations: usize,
}

impl Default for TypeScriptLimits {
    fn default() -> Self {
        Self {
            common: RuntimeLimits {
                // TypeScript defaults to a call-stack depth of 512.
                max_call_depth: DEFAULT_MAX_STACK_DEPTH,
                ..RuntimeLimits::default()
            },
            max_allocations: DEFAULT_MAX_ALLOCATIONS,
        }
    }
}

impl TypeScriptLimits {
    /// Set max execution duration.
    #[must_use]
    pub fn max_duration(mut self, d: Duration) -> Self {
        self.common.max_duration = d;
        self
    }

    /// Set max memory in bytes.
    #[must_use]
    pub fn max_memory(mut self, bytes: usize) -> Self {
        self.common.max_memory = bytes;
        self
    }

    /// Set max call stack depth.
    #[must_use]
    pub fn max_stack_depth(mut self, depth: usize) -> Self {
        self.common.max_call_depth = depth;
        self
    }

    /// Set max heap allocations.
    #[must_use]
    pub fn max_allocations(mut self, n: usize) -> Self {
        self.max_allocations = n;
        self
    }

    /// Convert to ZapCode's `ResourceLimits`.
    fn to_zapcode_limits(&self) -> ResourceLimits {
        ResourceLimits {
            memory_limit_bytes: self.common.max_memory,
            time_limit_ms: self.common.max_duration.as_millis() as u64,
            max_stack_depth: self.common.max_call_depth,
            max_allocations: self.max_allocations,
        }
    }
}

/// Async handler for external TypeScript function calls.
///
/// Receives `(function_name, args)` when TypeScript calls a registered external function.
/// Arguments are limited to 100,000 values and 10,000,000 UTF-8 bytes of strings
/// and object keys per call, with a nesting limit of 64 from the argument array.
/// Return `Ok(Value)` for success or `Err(String)` for an error thrown in TypeScript.
pub type TypeScriptExternalFnHandler = Arc<
    dyn Fn(
            String,
            Vec<Value>,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<Value, String>> + Send>>
        + Send
        + Sync,
>;

/// External function configuration for the TypeScript builtin.
///
/// Groups function names and their async handler together.
/// Configure via [`BashBuilder::typescript_with_external_handler`](crate::BashBuilder::typescript_with_external_handler).
#[derive(Clone)]
pub struct TypeScriptExternalFns {
    /// Function names callable from TypeScript.
    names: Vec<String>,
    /// Async handler invoked when TypeScript calls one of these functions.
    handler: TypeScriptExternalFnHandler,
    prelude: Option<String>,
    rewrites: Vec<(String, String)>,
}

impl std::fmt::Debug for TypeScriptExternalFns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypeScriptExternalFns")
            .field("names", &self.names)
            .field("handler", &"<fn>")
            .finish()
    }
}

/// VFS-bridged external function names automatically registered by the builtin.
const VFS_FUNCTIONS: &[&str] = &[
    "readFile",
    "writeFile",
    "exists",
    "readDir",
    "mkdir",
    "remove",
    "stat",
];

/// Configuration for the TypeScript builtin.
///
/// Controls which command aliases are registered and whether unsupported
/// execution modes produce helpful hint text.
///
/// # Examples
///
/// ```rust
/// use bashkit::{TypeScriptConfig, TypeScriptLimits};
/// use std::time::Duration;
///
/// // Default: all aliases + hints enabled
/// let config = TypeScriptConfig::default();
/// assert!(config.enable_compat_aliases);
/// assert!(config.enable_unsupported_mode_hint);
///
/// // Only ts/typescript, no node/deno/bun aliases
/// let config = TypeScriptConfig::default().compat_aliases(false);
/// assert!(!config.enable_compat_aliases);
///
/// // Custom limits + selective config
/// let config = TypeScriptConfig::default()
///     .limits(TypeScriptLimits::default().max_duration(Duration::from_secs(5)))
///     .compat_aliases(false)
///     .unsupported_mode_hint(false);
/// assert_eq!(config.limits.common.max_duration, Duration::from_secs(5));
/// assert!(!config.enable_compat_aliases);
/// assert!(!config.enable_unsupported_mode_hint);
/// ```
///
/// Use with the builder:
///
/// ```rust,no_run
/// use bashkit::{Bash, TypeScriptConfig};
///
/// # fn main() {
/// let bash = Bash::builder()
///     .typescript_with_config(TypeScriptConfig::default().compat_aliases(false))
///     .build();
/// # }
#[derive(Debug, Clone)]
pub struct TypeScriptConfig {
    /// Resource limits for the ZapCode interpreter.
    pub limits: TypeScriptLimits,
    /// Register `node`, `deno`, `bun` aliases in addition to `ts`/`typescript`.
    /// Default: true.
    pub enable_compat_aliases: bool,
    /// Show helpful hint text when unsupported execution modes are used
    /// (e.g. `node --inspect`, `deno run`, `bun install`).
    /// Default: true.
    pub enable_unsupported_mode_hint: bool,
}

impl Default for TypeScriptConfig {
    fn default() -> Self {
        Self {
            limits: TypeScriptLimits::default(),
            enable_compat_aliases: true,
            enable_unsupported_mode_hint: true,
        }
    }
}

impl TypeScriptConfig {
    /// Set resource limits.
    #[must_use]
    pub fn limits(mut self, limits: TypeScriptLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Enable or disable `node`/`deno`/`bun` compat aliases (default: true).
    #[must_use]
    pub fn compat_aliases(mut self, enable: bool) -> Self {
        self.enable_compat_aliases = enable;
        self
    }

    /// Enable or disable hint text for unsupported execution modes (default: true).
    #[must_use]
    pub fn unsupported_mode_hint(mut self, enable: bool) -> Self {
        self.enable_unsupported_mode_hint = enable;
        self
    }
}

/// Extension that registers embedded TypeScript/JavaScript builtins.
///
/// Registers `ts` and `typescript`, plus `node`, `deno`, and `bun` when
/// [`TypeScriptConfig::compat_aliases`] is enabled.
#[derive(Debug, Clone, Default)]
pub struct TypeScriptExtension {
    config: TypeScriptConfig,
    external_fns: Option<TypeScriptExternalFns>,
}

impl TypeScriptExtension {
    /// Create a TypeScript extension with default configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a TypeScript extension with custom configuration.
    pub fn with_config(config: TypeScriptConfig) -> Self {
        Self {
            config,
            external_fns: None,
        }
    }

    /// Create a TypeScript extension with custom resource limits.
    pub fn with_limits(limits: TypeScriptLimits) -> Self {
        Self::with_config(TypeScriptConfig::default().limits(limits))
    }

    /// Create a TypeScript extension with external function handlers.
    pub fn with_external_handler(
        limits: TypeScriptLimits,
        external_fns: Vec<String>,
        handler: TypeScriptExternalFnHandler,
    ) -> Self {
        Self {
            config: TypeScriptConfig::default().limits(limits),
            external_fns: Some(TypeScriptExternalFns {
                names: external_fns,
                handler,
                prelude: None,
                rewrites: Vec::new(),
            }),
        }
    }

    /// Like [`Self::with_external_handler`], plus a source prelude evaluated
    /// before user code and `(from, to)` call rewrites (e.g. `tools.get_user`
    /// to an external function name). Lets embedders expose namespaced host
    /// APIs without core knowing their shape.
    pub fn with_external_handler_and_prelude(
        limits: TypeScriptLimits,
        external_fns: Vec<String>,
        handler: TypeScriptExternalFnHandler,
        prelude: String,
        rewrites: Vec<(String, String)>,
    ) -> Self {
        Self {
            config: TypeScriptConfig::default().limits(limits),
            external_fns: Some(TypeScriptExternalFns {
                names: external_fns,
                handler,
                prelude: Some(prelude),
                rewrites,
            }),
        }
    }

    fn make_builtin(&self, cmd_name: &str) -> TypeScript {
        let builtin = TypeScript::from_config(&self.config, cmd_name);
        if let Some(external_fns) = &self.external_fns {
            if let Some(prelude) = &external_fns.prelude {
                builtin.with_external_handler_and_prelude(
                    external_fns.names.clone(),
                    external_fns.handler.clone(),
                    prelude.clone(),
                    external_fns.rewrites.clone(),
                )
            } else {
                builtin
                    .with_external_handler(external_fns.names.clone(), external_fns.handler.clone())
            }
        } else {
            builtin
        }
    }
}

impl Extension for TypeScriptExtension {
    fn builtins(&self) -> Vec<(String, Box<dyn Builtin>)> {
        let mut builtins: Vec<(String, Box<dyn Builtin>)> = vec![
            (
                "ts".to_string(),
                Box::new(self.make_builtin("ts")) as Box<dyn Builtin>,
            ),
            (
                "typescript".to_string(),
                Box::new(self.make_builtin("typescript")) as Box<dyn Builtin>,
            ),
        ];

        if self.config.enable_compat_aliases {
            builtins.extend([
                (
                    "node".to_string(),
                    Box::new(self.make_builtin("node")) as Box<dyn Builtin>,
                ),
                (
                    "deno".to_string(),
                    Box::new(self.make_builtin("deno")) as Box<dyn Builtin>,
                ),
                (
                    "bun".to_string(),
                    Box::new(self.make_builtin("bun")) as Box<dyn Builtin>,
                ),
            ]);
        }

        builtins
    }
}

/// The ts/node/deno/bun builtin command.
///
/// Executes TypeScript/JavaScript code using the embedded ZapCode interpreter.
/// VFS operations are bridged via external function suspend/resume — files
/// created by bash are readable from TypeScript, and vice versa.
///
/// # Usage
///
/// ```bash
/// ts -c "console.log('hello')"
/// node -e "console.log('hello')"
/// ts script.ts
/// echo "console.log('hello')" | ts
/// ts -c "1 + 2 * 3"              # expression result printed
/// ts --version
/// ts -c "const s = await readFile('/tmp/f.txt'); console.log(s)"
/// ```
pub struct TypeScript {
    /// Resource limits for the ZapCode interpreter.
    pub limits: TypeScriptLimits,
    /// Optional user-provided external function configuration.
    external_fns: Option<TypeScriptExternalFns>,
    /// Show hint text for unsupported execution modes.
    unsupported_mode_hint: bool,
    /// The command name this builtin was registered as (e.g. "ts", "node").
    cmd_name: String,
}

impl TypeScript {
    /// Create with default limits, registered as "ts".
    pub fn new() -> Self {
        Self {
            limits: TypeScriptLimits::default(),
            external_fns: None,
            unsupported_mode_hint: true,
            cmd_name: "ts".to_string(),
        }
    }

    /// Create from a config, with a specific command name.
    pub fn from_config(config: &TypeScriptConfig, cmd_name: &str) -> Self {
        Self {
            limits: config.limits.clone(),
            external_fns: None,
            unsupported_mode_hint: config.enable_unsupported_mode_hint,
            cmd_name: cmd_name.to_string(),
        }
    }

    /// Set external function names and handler.
    ///
    /// External functions are callable from TypeScript by name.
    /// When called, execution suspends and the handler is invoked with the args.
    pub fn with_external_handler(
        mut self,
        names: Vec<String>,
        handler: TypeScriptExternalFnHandler,
    ) -> Self {
        self.external_fns = Some(TypeScriptExternalFns {
            names,
            handler,
            prelude: None,
            rewrites: Vec::new(),
        });
        self
    }

    pub(crate) fn with_external_handler_and_prelude(
        mut self,
        names: Vec<String>,
        handler: TypeScriptExternalFnHandler,
        prelude: String,
        rewrites: Vec<(String, String)>,
    ) -> Self {
        self.external_fns = Some(TypeScriptExternalFns {
            names,
            handler,
            prelude: Some(prelude),
            rewrites,
        });
        self
    }

    fn effective_limits(&self, remaining: Option<std::time::Duration>) -> TypeScriptLimits {
        let mut limits = self.limits.clone();
        if let Some(remaining) = remaining {
            limits.common.max_duration = limits.common.max_duration.min(remaining);
        }
        limits
    }
}

impl Default for TypeScript {
    fn default() -> Self {
        Self::new()
    }
}

// Registry accessors are rewritten to standalone functions because ZapCode
// snapshots cannot serialize function values nested inside the `tools` object
// while execution is suspended at an external call. Skip quoted/comment text
// so source data is never changed into executable registry calls.
fn rewrite_typescript_access(code: &str, rewrites: &[(String, String)]) -> String {
    rewrite_typescript_access_depth(code, rewrites, 0)
}

fn rewrite_typescript_access_depth(
    code: &str,
    rewrites: &[(String, String)],
    depth: usize,
) -> String {
    // THREAT[TM-DOS-155]: Bound recursion depth on the Tokio worker stack
    // before `typescript_nesting::estimate` inspects the source.
    const MAX_REWRITE_DEPTH: usize = 64;
    if rewrites.is_empty() || depth >= MAX_REWRITE_DEPTH {
        return code.to_string();
    }
    let bytes = code.as_bytes();
    let mut output = String::with_capacity(code.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\'' || byte == b'"' || byte == b'`' {
            let quote = byte;
            let start = index;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(bytes.len());
                } else {
                    let current = bytes[index];
                    index += 1;
                    if current == quote {
                        break;
                    }
                }
            }
            output.push_str(&code[start..index]);
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            let start = index;
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            output.push_str(&code[start..index]);
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            let start = index;
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            output.push_str(&code[start..index]);
            continue;
        }
        if let Some((source, target)) = rewrites.iter().find(|(source, _)| {
            code[index..].starts_with(source)
                && code.as_bytes().get(index + source.len()) == Some(&b'(')
        }) {
            let open = index + source.len();
            if let Some(close) = matching_call_paren(code, open) {
                output.push_str(target);
                output.push_str("(JSON.stringify(");
                output.push_str(&rewrite_typescript_access_depth(
                    &code[open + 1..close],
                    rewrites,
                    depth + 1,
                ));
                output.push_str("))");
                index = close + 1;
                continue;
            }
        }
        let ch = code[index..].chars().next().expect("valid UTF-8");
        output.push(ch);
        index += ch.len_utf8();
    }
    output
}

fn matching_call_paren(code: &str, open: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => {
                let quote = bytes[index];
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index = (index + 2).min(bytes.len());
                    } else {
                        let current = bytes[index];
                        index += 1;
                        if current == quote {
                            break;
                        }
                    }
                }
            }
            b'(' => {
                depth += 1;
                index += 1;
            }
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
                index += 1;
            }
            _ => index += code[index..].chars().next()?.len_utf8(),
        }
    }
    None
}

/// Known flags/subcommands from Node.js, Deno, and Bun that are not supported.
const UNSUPPORTED_NODE_FLAGS: &[&str] = &[
    "--inspect",
    "--inspect-brk",
    "--prof",
    "--watch",
    "--experimental-modules",
    "--loader",
    "--require",
    "--preserve-symlinks",
    "--max-old-space-size",
    "--expose-gc",
    "--harmony",
    "--trace-warnings",
    "--no-warnings",
    "--pending-deprecation",
];

const UNSUPPORTED_DENO_SUBCOMMANDS: &[&str] = &[
    "run",
    "compile",
    "install",
    "uninstall",
    "lint",
    "fmt",
    "test",
    "bench",
    "check",
    "serve",
    "task",
    "repl",
    "upgrade",
    "doc",
    "publish",
    "add",
    "remove",
    "init",
    "info",
    "cache",
    "eval",
    "coverage",
    "types",
    "completions",
];

const UNSUPPORTED_BUN_SUBCOMMANDS: &[&str] = &[
    "run", "install", "add", "remove", "update", "link", "unlink", "pm", "build", "init", "test",
    "x", "create",
];

/// Format a hint message for unsupported execution modes.
fn unsupported_mode_message(cmd: &str, arg: &str) -> String {
    let base = format!("{cmd}: unsupported option or subcommand: {arg}\n");
    let runtime = match cmd {
        "node" => "Node.js",
        "deno" => "Deno",
        "bun" => "Bun",
        _ => "a full runtime",
    };
    let flag = if cmd == "ts" || cmd == "typescript" {
        "-c"
    } else {
        "-e"
    };
    format!(
        "{base}\
         hint: This is an embedded TypeScript interpreter (ZapCode), not {runtime}.\n\
         hint: Only inline execution is supported:\n\
         hint:   {cmd} {flag} \"console.log('hello')\"   # run inline code\n\
         hint:   {cmd} script.ts                       # run file from VFS\n\
         hint:   echo \"code\" | {cmd}                    # pipe code via stdin\n"
    )
}

/// Check if an argument is a known unsupported flag/subcommand for the given command.
fn is_unsupported_mode(cmd: &str, arg: &str) -> bool {
    // Node.js unsupported flags
    if UNSUPPORTED_NODE_FLAGS.iter().any(|f| arg.starts_with(f)) {
        return true;
    }
    // Deno subcommands
    if cmd == "deno" && UNSUPPORTED_DENO_SUBCOMMANDS.contains(&arg) {
        return true;
    }
    // Bun subcommands
    if cmd == "bun" && UNSUPPORTED_BUN_SUBCOMMANDS.contains(&arg) {
        return true;
    }
    false
}

#[async_trait]
impl Builtin for TypeScript {
    fn llm_hint(&self) -> Option<&'static str> {
        Some(
            "ts/node/deno/bun: Embedded TypeScript (ZapCode). \
             Supports ES2024 subset: let/const, arrow fns, async/await, \
             template literals, destructuring, array methods. \
             File I/O via readFile()/writeFile() async functions. \
             No npm/import/require. No HTTP/network. No eval().",
        )
    }

    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let args = ctx.args;
        let cmd = &self.cmd_name;

        // ts --version / ts -V / node --version / etc.
        if args.first().map(|s| s.as_str()) == Some("--version")
            || args.first().map(|s| s.as_str()) == Some("-V")
        {
            return Ok(ExecResult::ok("TypeScript 5.0.0 (zapcode)\n".to_string()));
        }

        // ts --help / ts -h
        if args.first().map(|s| s.as_str()) == Some("--help")
            || args.first().map(|s| s.as_str()) == Some("-h")
        {
            return Ok(ExecResult::ok(format!(
                "usage: {cmd} [-c cmd | -e cmd | file | -] [arg ...]\n\
                 Options:\n  \
                 -c cmd : execute code from string\n  \
                 -e cmd : execute code from string (Node.js compat)\n  \
                 file   : execute code from file (VFS)\n  \
                 -      : read code from stdin\n  \
                 -V     : print version\n"
            )));
        }

        let (code, _filename) = if let Some(first) = args.first() {
            match first.as_str() {
                "-c" | "-e" => {
                    // ts -c "code" / node -e "code"
                    let code = args.get(1).map(|s| s.as_str()).unwrap_or("");
                    if code.is_empty() {
                        return Ok(ExecResult::err(
                            format!("{cmd}: option {} requires argument\n", first),
                            2,
                        ));
                    }
                    (code.to_string(), "<string>".to_string())
                }
                "-" => {
                    // ts - : read from stdin
                    match ctx.stdin {
                        Some(input) if !input.is_empty() => {
                            (input.to_string(), "<stdin>".to_string())
                        }
                        _ => {
                            return Ok(ExecResult::err(format!("{cmd}: no input from stdin\n"), 1));
                        }
                    }
                }
                arg if arg.starts_with('-') => {
                    // Check for known unsupported flags from Node/Deno/Bun
                    if self.unsupported_mode_hint && is_unsupported_mode(cmd, arg) {
                        return Ok(ExecResult::err(unsupported_mode_message(cmd, arg), 2));
                    }
                    return Ok(ExecResult::err(
                        format!("{cmd}: unknown option: {arg}\n"),
                        2,
                    ));
                }
                arg if !arg.contains('.')
                    && self.unsupported_mode_hint
                    && is_unsupported_mode(cmd, arg) =>
                {
                    // Check for known unsupported subcommands (e.g. "deno run", "bun install")
                    return Ok(ExecResult::err(unsupported_mode_message(cmd, arg), 2));
                }
                script_path => {
                    // ts script.ts / node script.js
                    let path = resolve_path(ctx.cwd, script_path);
                    match ctx.fs.read_file(&path).await {
                        Ok(bytes) => match String::from_utf8(bytes) {
                            Ok(code) => (code, script_path.to_string()),
                            Err(_) => {
                                return Ok(ExecResult::err(
                                    format!(
                                        "{cmd}: can't decode file '{script_path}': not UTF-8\n"
                                    ),
                                    1,
                                ));
                            }
                        },
                        Err(_) => {
                            return Ok(ExecResult::err(
                                format!(
                                    "{cmd}: can't open file '{script_path}': No such file or directory\n"
                                ),
                                2,
                            ));
                        }
                    }
                }
            }
        } else if let Some(input) = ctx.stdin {
            // Piped input without arguments
            if input.is_empty() {
                return Ok(ExecResult::ok(String::new()));
            }
            (input.to_string(), "<stdin>".to_string())
        } else {
            // No args, no stdin — interactive mode not supported
            if self.unsupported_mode_hint {
                return Ok(ExecResult::err(
                    format!(
                        "{cmd}: interactive mode not supported\n\
                         hint: Use inline execution instead:\n\
                         hint:   {cmd} -c \"console.log('hello')\"   # run inline code\n\
                         hint:   {cmd} script.ts                    # run file from VFS\n\
                         hint:   echo \"code\" | {cmd}                # pipe code via stdin\n"
                    ),
                    1,
                ));
            }
            return Ok(ExecResult::err(
                format!("{cmd}: interactive mode not supported in virtual mode\n"),
                1,
            ));
        };

        let remaining = ctx
            .execution_extension::<ExecutionDeadline>()
            .and_then(|deadline| deadline.try_with(ExecutionDeadline::remaining).ok());
        let limits = self.effective_limits(remaining);
        ctx.consume_budget_input(code.len())?;
        ctx.consume_budget_work(u64::try_from(code.len().div_ceil(64)).unwrap_or(u64::MAX))?;
        // THREAT[TM-DOS-167]: the heap limit does not see parsing and compiling,
        // measured at 180 bytes for each token.
        let _memory = match ctx.work_memory("ts", crate::limits::count_tokens(&code) * 192) {
            Ok(memory) => memory,
            Err(crate::Error::Execution(message)) => {
                return Ok(ExecResult::err(format!("{message}\n"), 1));
            }
            Err(e) => return Err(e),
        };
        // Important security decision: each entry pays a fixed admission cost
        // here plus the wall-clock time its VM steps actually run (see
        // `charge_vm_time`), so repeated entries share one budget without the
        // old flat `max_allocations` reservation (1M units), which capped a
        // default script at ~95 `ts` calls. ZapCode exposes no allocation count.
        ctx.consume_budget_work(TS_CALL_WORK_UNITS)?;

        let code = self.external_fns.as_ref().map_or(code.clone(), |external| {
            rewrite_typescript_access(&code, &external.rewrites)
        });
        let code = if let Some(prelude) = self
            .external_fns
            .as_ref()
            .and_then(|external| external.prelude.as_ref())
        {
            format!("{prelude}\n{code}")
        } else {
            code
        };
        let execution_budget = ctx
            .execution_budget()
            .and_then(|budget| budget.try_with(Clone::clone).ok());
        let future = run_typescript(
            &code,
            ctx.fs.clone(),
            ctx.cwd,
            &limits,
            self.external_fns.as_ref(),
            ctx.execution_budget()
                .and_then(|budget| budget.try_with(Clone::clone).ok()),
            ctx.timer(),
        );
        // Host functions read the request through RuntimeCallContext::current().
        let future = crate::runtime_call::scope(&ctx, future);
        match execution_budget {
            Some(budget) => budget.run(future).await?,
            None => future.await,
        }
    }
}

/// Execute TypeScript code via ZapCode with resource limits and VFS bridging.
///
/// Uses ZapCode's start/resume API: execution suspends at external function calls
/// (VFS operations), we bridge them to Bashkit's VFS, then resume.
async fn run_typescript(
    code: &str,
    fs: Arc<dyn FileSystem>,
    cwd: &Path,
    ts_limits: &TypeScriptLimits,
    external_fns: Option<&TypeScriptExternalFns>,
    execution_budget: Option<crate::limits::ExecutionBudget>,
    timer: crate::time_compat::InstanceTimer,
) -> Result<ExecResult> {
    // Strip shebang if present
    let code = if code.starts_with("#!") {
        match code.find('\n') {
            Some(pos) => &code[pos + 1..],
            None => "",
        }
    } else {
        code
    };

    // Collect all external function names: VFS builtins + user-registered
    let mut ext_fn_names: Vec<String> = VFS_FUNCTIONS.iter().map(|s| (*s).to_string()).collect();
    if let Some(ef) = external_fns {
        ext_fn_names.extend(ef.names.iter().cloned());
    }

    let time_limit = ts_limits.common.max_duration;
    let nesting = super::typescript_nesting::estimate(code);
    if nesting > super::typescript_nesting::MAX_TS_NESTING {
        return Ok(ExecResult::err(
            format!(
                "ts: source is too deeply nested (estimated depth {nesting}, limit {})\n",
                super::typescript_nesting::MAX_TS_NESTING
            ),
            1,
        ));
    }

    // Per-run heap meter (vm_meter.rs); ZapCode itself never enforces
    // max_memory, so without the metered allocator `ts` fails closed.
    #[cfg(not(target_family = "wasm"))]
    if !crate::vm_meter::allocator_installed() {
        return Ok(ExecResult::err(METER_MISSING_ERROR.to_string(), 1));
    }
    let meter = Arc::new(crate::vm_meter::VmMeter::with_limit(
        ts_limits.common.max_memory,
    ));

    let started = Instant::now();
    // Important security decision (TM-TS-027): ZapCode's clock restarts at
    // every resume, so `max_duration` alone bounds one VM step and a loop of
    // cheap host calls ran until the shell timeout. The host-call loop checks
    // this wall-clock deadline at every call.
    let deadline = started.checked_add(time_limit);
    let runner = match ZapcodeRun::new(
        code.to_string(),
        Vec::new(),
        ext_fn_names,
        ts_limits.to_zapcode_limits(),
    ) {
        Ok(r) => r,
        Err(e) => {
            charge_vm_time(execution_budget.as_ref(), started)?;
            return Ok(format_error_with_output(e, "", time_limit));
        }
    };

    let result = run_vm_step(Arc::clone(&meter), deadline, &timer, move || {
        runner.run(Vec::new())
    })
    .await;
    charge_vm_time(execution_budget.as_ref(), started)?;
    let result = match result {
        VmStepResult::Complete(Ok(r)) => r,
        VmStepResult::Complete(Err(e)) => {
            return Ok(format_error_with_output(e, "", time_limit));
        }
        VmStepResult::TimedOut => {
            return Ok(format_error_with_output(
                zapcode_core::ZapcodeError::TimeLimitExceeded,
                "",
                time_limit,
            ));
        }
        VmStepResult::ThreadUnavailable => {
            return Ok(ExecResult::err(VM_THREAD_ERROR.to_string(), 1));
        }
    };

    // Process the result through the suspend/resume loop for VFS bridging
    process_vm_result(
        result,
        &fs,
        cwd,
        external_fns,
        execution_budget.as_ref(),
        RunClock {
            limit: time_limit,
            deadline,
            timer,
        },
        &meter,
    )
    .await
}

/// Message when no VM thread could be started (resource exhaustion).
const VM_THREAD_ERROR: &str = "ts: cannot start execution thread\n";

/// Message when `MeteredAllocator` is not the global allocator.
#[cfg(not(target_family = "wasm"))]
const METER_MISSING_ERROR: &str = "ts: TypeScript memory limits need bashkit::MeteredAllocator (around any allocator) or a vm_meter::charge_current/refund_current wrapper as the global allocator\n";

#[cfg_attr(target_family = "wasm", allow(dead_code))]
enum VmStepResult<T> {
    Complete(T),
    TimedOut,
    ThreadUnavailable,
}

/// Run one synchronous ZapCode step without blocking a Tokio worker.
///
/// Native callers first wait asynchronously for the process-wide admission
/// slot, then move the blocking thread creation/join onto Tokio's managed
/// blocking pool. The permit lives inside that blocking task, so a caller
/// whose deadline expires cannot release the slot while its abandoned VM
/// thread is still winding down.
#[cfg(not(target_family = "wasm"))]
async fn run_vm_step<T: Send + 'static>(
    meter: Arc<crate::vm_meter::VmMeter>,
    deadline: Option<Instant>,
    timer: &crate::time_compat::InstanceTimer,
    step: impl FnOnce() -> T + Send + 'static,
) -> VmStepResult<T> {
    run_vm_step_with_admission(vm_admission().clone(), meter, deadline, timer, step).await
}

#[cfg(not(target_family = "wasm"))]
async fn run_vm_step_with_admission<T: Send + 'static>(
    admission: VmAdmission,
    meter: Arc<crate::vm_meter::VmMeter>,
    deadline: Option<Instant>,
    timer: &crate::time_compat::InstanceTimer,
    step: impl FnOnce() -> T + Send + 'static,
) -> VmStepResult<T> {
    let Some(permit) = admission.acquire(deadline, timer).await else {
        return VmStepResult::TimedOut;
    };
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        // The blocking pool has its own queue after semaphore admission. Do
        // not start a stale VM if that queue consumed the caller's deadline.
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return VmStepResult::TimedOut;
        }
        match on_vm_stack(&meter, step) {
            Some(result) => VmStepResult::Complete(result),
            None => VmStepResult::ThreadUnavailable,
        }
    });
    let joined = match deadline {
        Some(deadline) => {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return VmStepResult::TimedOut;
            };
            match timer.timeout(remaining, task).await {
                Ok(joined) => joined,
                Err(_) => return VmStepResult::TimedOut,
            }
        }
        None => task.await,
    };
    match joined {
        Ok(result) => result,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => VmStepResult::ThreadUnavailable,
    }
}

/// Run one synchronous ZapCode step (parse/compile/run, or a resume) inside
/// `meter`'s window on a dedicated [`TS_VM_STACK_BYTES`] stack. `None` means
/// no thread could be started.
#[cfg(not(target_family = "wasm"))]
fn on_vm_stack<T: Send + 'static>(
    meter: &crate::vm_meter::VmMeter,
    step: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("bashkit-ts".into())
            .stack_size(TS_VM_STACK_BYTES)
            .spawn_scoped(scope, move || {
                let _window = crate::vm_meter::VmWindow::enter(meter);
                step()
            })
            .ok()?;
        match handle.join() {
            Ok(result) => Some(result),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// wasm32 has no threads: run on the current stack. The nesting cap still
/// applies; see the zapcode-runtime knowledge page for the residual risk.
#[cfg(target_family = "wasm")]
async fn run_vm_step<T>(
    meter: Arc<crate::vm_meter::VmMeter>,
    _deadline: Option<Instant>,
    _timer: &crate::time_compat::InstanceTimer,
    step: impl FnOnce() -> T,
) -> VmStepResult<T> {
    let _window = crate::vm_meter::VmWindow::enter(&meter);
    VmStepResult::Complete(step())
}

/// Charge the wall-clock time a synchronous VM step ran to the shared work
/// budget, one unit per microsecond.
fn charge_vm_time(budget: Option<&crate::limits::ExecutionBudget>, started: Instant) -> Result<()> {
    if let Some(budget) = budget {
        let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        budget.consume_work(micros)?;
    }
    Ok(())
}

/// Time limit of one `ts` run, its wall-clock deadline (TM-TS-027), and the
/// timer that deadline waits on.
struct RunClock {
    limit: std::time::Duration,
    deadline: Option<Instant>,
    timer: crate::time_compat::InstanceTimer,
}

/// Process a VmState, handling suspension for external function calls.
async fn process_vm_result(
    result: RunResult,
    fs: &Arc<dyn FileSystem>,
    cwd: &Path,
    external_fns: Option<&TypeScriptExternalFns>,
    execution_budget: Option<&crate::limits::ExecutionBudget>,
    clock: RunClock,
    meter: &Arc<crate::vm_meter::VmMeter>,
) -> Result<ExecResult> {
    let RunClock {
        limit: time_limit,
        deadline,
        timer,
    } = clock;
    let stdout = result.stdout;
    let mut state = result.state;

    loop {
        if let Some(budget) = execution_budget {
            budget.consume_work(1)?;
        }
        match state {
            VmState::Complete(value) => {
                let mut out = stdout;
                // If the result is not undefined and there was no print output,
                // display the result (like Node REPL behavior for expressions)
                if !matches!(value, Value::Undefined) && out.is_empty() {
                    // Format inside the run's meter: a result array can share
                    // one large string many times (zapcode_guard.rs).
                    let _window = crate::vm_meter::VmWindow::enter(meter);
                    let text = value.to_js_string();
                    if crate::zapcode_guard::over_limit() {
                        let error = crate::zapcode_guard::limit_error();
                        return Ok(format_error_with_output(error, &out, time_limit));
                    }
                    out = format!("{text}\n");
                }
                return Ok(ExecResult::ok(out));
            }
            VmState::Suspended {
                function_name,
                args,
                snapshot,
            } => {
                if let Some(budget) = execution_budget {
                    budget.consume_work(100)?;
                }
                // A refused reservation is sticky; never hand a host call the
                // placeholder it produced (TM-TS-026).
                if meter.is_over_limit() {
                    return Ok(format_error_with_output(
                        crate::zapcode_guard::limit_error(),
                        &stdout,
                        time_limit,
                    ));
                }
                // Wall-clock bound (TM-TS-027), then yield: the VM never yields
                // on its own, so without this a caller-side timeout cannot
                // cancel the call and co-tenants on the worker thread starve.
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    return Ok(format_error_with_output(
                        zapcode_core::ZapcodeError::TimeLimitExceeded,
                        &stdout,
                        time_limit,
                    ));
                }
                tokio::task::yield_now().await;
                // Host callbacks share the same deadline, so a slow external
                // function cannot pin the run between VM steps.
                let read = super::vfs_read::VfsRead::new(
                    meter.memory_remaining(),
                    execution_budget.cloned(),
                );
                let outcome = {
                    let call = handle_external_call(
                        &function_name,
                        args,
                        fs,
                        cwd,
                        external_fns,
                        &read,
                        meter,
                    );
                    match deadline.and_then(|d| d.checked_duration_since(Instant::now())) {
                        Some(remaining) => timer.timeout(remaining, call).await.ok(),
                        // No representable deadline (huge max_duration): run uncapped.
                        None if deadline.is_none() => Some(call.await),
                        None => None,
                    }
                };
                if let Some(budget) = execution_budget {
                    budget.check()?;
                }
                let return_value = match outcome {
                    Some(Ok(value)) => value,
                    Some(Err(error)) => return Ok(ExecResult::err(format!("{error}\n"), 1)),
                    None => {
                        return Ok(format_error_with_output(
                            zapcode_core::ZapcodeError::TimeLimitExceeded,
                            &stdout,
                            time_limit,
                        ));
                    }
                };

                let started = Instant::now();
                let resumed = run_vm_step(Arc::clone(meter), deadline, &timer, move || {
                    let _read = read;
                    snapshot.resume(return_value)
                })
                .await;
                charge_vm_time(execution_budget, started)?;
                state = match resumed {
                    VmStepResult::Complete(Ok(s)) => s,
                    VmStepResult::Complete(Err(e)) => {
                        return Ok(format_error_with_output(e, &stdout, time_limit));
                    }
                    VmStepResult::TimedOut => {
                        return Ok(format_error_with_output(
                            zapcode_core::ZapcodeError::TimeLimitExceeded,
                            &stdout,
                            time_limit,
                        ));
                    }
                    VmStepResult::ThreadUnavailable => {
                        let mut result = ExecResult::err(VM_THREAD_ERROR.to_string(), 1);
                        result.stdout = stdout.into();
                        return Ok(result);
                    }
                };
            }
        }
    }
}

/// Handle an external function call — either VFS operation or user-registered function.
async fn handle_external_call(
    function_name: &str,
    args: Vec<Value>,
    fs: &Arc<dyn FileSystem>,
    cwd: &Path,
    external_fns: Option<&TypeScriptExternalFns>,
    read: &super::vfs_read::VfsRead,
    meter: &crate::vm_meter::VmMeter,
) -> std::result::Result<Value, String> {
    // Try VFS functions first
    match function_name {
        "readFile" => Ok(handle_read_file(&args, fs, cwd, read, meter).await),
        "writeFile" => Ok(handle_write_file(&args, fs, cwd, meter).await),
        "exists" => Ok(handle_exists(&args, fs, cwd).await),
        "readDir" => Ok(handle_read_dir(&args, fs, cwd, read, meter).await),
        "mkdir" => Ok(handle_mkdir(&args, fs, cwd).await),
        "remove" => Ok(handle_remove(&args, fs, cwd).await),
        "stat" => Ok(handle_stat(&args, fs, cwd).await),
        _ => {
            // Try user-registered external functions
            if let Some(ef) = external_fns {
                if ef.names.contains(&function_name.to_string()) {
                    check_external_arguments(&args)?;
                    (ef.handler)(function_name.to_string(), args).await
                } else {
                    Err(format!("unknown external function '{function_name}'"))
                }
            } else {
                Err(format!("unknown external function '{function_name}'"))
            }
        }
    }
}

// THREAT[TM-TS-029]: Foreign bindings materialize each array or object entry
// outside the VM meter. Charge every occurrence of a string, including keys,
// because separate entries may share the same Arc-backed text in the VM.
fn check_external_arguments(args: &[Value]) -> std::result::Result<(), &'static str> {
    const MAX_VALUES: usize = 100_000;
    const MAX_STRING_BYTES: usize = 10_000_000;

    fn charge_bytes(remaining: &mut usize, bytes: usize) -> std::result::Result<(), &'static str> {
        *remaining = remaining
            .checked_sub(bytes)
            .ok_or("TypeScript external call arguments exceed 10000000 string bytes")?;
        Ok(())
    }

    fn visit(
        value: &Value,
        depth: usize,
        values: &mut usize,
        bytes: &mut usize,
    ) -> std::result::Result<(), &'static str> {
        if depth > crate::runtime_value::MAX_DEPTH {
            return Err("TypeScript external call arguments exceed nesting depth of 64");
        }
        *values = values
            .checked_sub(1)
            .ok_or("TypeScript external call arguments exceed 100000 values")?;
        match value {
            Value::String(text) => charge_bytes(bytes, text.len())?,
            Value::Array(items) => {
                for item in items {
                    visit(item, depth + 1, values, bytes)?;
                }
            }
            Value::Object(entries) => {
                for (key, item) in entries {
                    charge_bytes(bytes, key.len())?;
                    visit(item, depth + 1, values, bytes)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    let mut values = MAX_VALUES;
    let mut bytes = MAX_STRING_BYTES;
    for arg in args {
        // The binding's argument array is the root of the document.
        visit(arg, 1, &mut values, &mut bytes)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// VFS bridging: ZapCode external functions → Bashkit FileSystem
// ---------------------------------------------------------------------------

/// Extract a path string from the first arg, resolve relative to cwd.
fn extract_path(args: &[Value], cwd: &Path) -> Option<PathBuf> {
    match args.first()? {
        Value::String(s) if !s.is_empty() => {
            let p = Path::new(s.as_ref());
            if p.has_root() {
                Some(p.to_owned())
            } else {
                Some(vfs_join(cwd, p))
            }
        }
        _ => None,
    }
}

/// readFile(path: string): string
async fn handle_read_file(
    args: &[Value],
    fs: &Arc<dyn FileSystem>,
    cwd: &Path,
    read: &super::vfs_read::VfsRead,
    meter: &crate::vm_meter::VmMeter,
) -> Value {
    let Some(path) = extract_path(args, cwd) else {
        return Value::String(Arc::from("Error: readFile requires a path argument"));
    };
    let charge = |bytes| read.reserve(bytes);
    match fs.read_file_bounded(&path, Some(&charge)).await {
        Ok(bytes) => match std::str::from_utf8(&bytes) {
            Ok(s) => {
                if let Err(error) = read.reserve(s.len().saturating_add(64)) {
                    return Value::String(Arc::from(format!("Error: {error}")));
                }
                let _window = crate::vm_meter::VmWindow::enter(meter);
                Value::String(Arc::from(s))
            }
            Err(_) => Value::String(Arc::from(format!(
                "Error: can't decode '{}': not valid UTF-8",
                path.display()
            ))),
        },
        Err(e) => Value::String(Arc::from(format!("Error: {e}"))),
    }
}

/// writeFile(path: string, content: string): void
async fn handle_write_file(
    args: &[Value],
    fs: &Arc<dyn FileSystem>,
    cwd: &Path,
    meter: &crate::vm_meter::VmMeter,
) -> Value {
    let Some(path) = extract_path(args, cwd) else {
        return Value::String(Arc::from("Error: writeFile requires a path argument"));
    };
    let content = match args.get(1) {
        Some(Value::String(s)) => s.as_ref().as_bytes().to_vec(),
        Some(Value::Array(a)) => {
            let fits = {
                let _window = crate::vm_meter::VmWindow::enter(meter);
                crate::zapcode_guard::fits_js_string(a)
            };
            if !fits {
                return Value::String(Arc::from(
                    "Error: writeFile content exceeds the memory limit",
                ));
            }
            Value::Array(a.clone()).to_js_string().into_bytes()
        }
        Some(v) => v.to_js_string().into_bytes(),
        None => {
            return Value::String(Arc::from("Error: writeFile requires a content argument"));
        }
    };
    match fs.write_file(&path, &content).await {
        Ok(()) => Value::Undefined,
        Err(e) => Value::String(Arc::from(format!("Error: {e}"))),
    }
}

/// exists(path: string): boolean
async fn handle_exists(args: &[Value], fs: &Arc<dyn FileSystem>, cwd: &Path) -> Value {
    let Some(path) = extract_path(args, cwd) else {
        return Value::Bool(false);
    };
    Value::Bool(fs.exists(&path).await.unwrap_or(false))
}

/// readDir(path: string): string[]
async fn handle_read_dir(
    args: &[Value],
    fs: &Arc<dyn FileSystem>,
    cwd: &Path,
    read: &super::vfs_read::VfsRead,
    meter: &crate::vm_meter::VmMeter,
) -> Value {
    let Some(path) = extract_path(args, cwd) else {
        return Value::String(Arc::from("Error: readDir requires a path argument"));
    };
    let charge = |bytes| read.reserve(bytes);
    match fs.read_dir_bounded(&path, Some(&charge)).await {
        Ok(entries) => {
            for entry in &entries {
                if let Err(error) = read.reserve(
                    entry
                        .name
                        .len()
                        .saturating_add(std::mem::size_of::<Value>() + 64),
                ) {
                    return Value::String(Arc::from(format!("Error: {error}")));
                }
            }
            let _window = crate::vm_meter::VmWindow::enter(meter);
            let items: Vec<Value> = entries
                .iter()
                .map(|e| Value::String(Arc::from(e.name.as_str())))
                .collect();
            Value::Array(items)
        }
        Err(e) => Value::String(Arc::from(format!("Error: {e}"))),
    }
}

/// mkdir(path: string): void
async fn handle_mkdir(args: &[Value], fs: &Arc<dyn FileSystem>, cwd: &Path) -> Value {
    let Some(path) = extract_path(args, cwd) else {
        return Value::String(Arc::from("Error: mkdir requires a path argument"));
    };
    match fs.mkdir(&path, true).await {
        Ok(()) => Value::Undefined,
        Err(e) => Value::String(Arc::from(format!("Error: {e}"))),
    }
}

/// remove(path: string): void
async fn handle_remove(args: &[Value], fs: &Arc<dyn FileSystem>, cwd: &Path) -> Value {
    let Some(path) = extract_path(args, cwd) else {
        return Value::String(Arc::from("Error: remove requires a path argument"));
    };
    match fs.remove(&path, false).await {
        Ok(()) => Value::Undefined,
        Err(e) => Value::String(Arc::from(format!("Error: {e}"))),
    }
}

/// stat(path: string): { size: number, isFile: boolean, isDir: boolean }
///
/// Returns a JSON string that TypeScript code can parse. We avoid constructing
/// a `Value::Object` directly to avoid pulling in `indexmap` as a dependency.
async fn handle_stat(args: &[Value], fs: &Arc<dyn FileSystem>, cwd: &Path) -> Value {
    let Some(path) = extract_path(args, cwd) else {
        return Value::String(Arc::from("Error: stat requires a path argument"));
    };
    match fs.stat(&path).await {
        Ok(meta) => {
            // Return a JSON string — callers use JSON.parse() or we return
            // structured data via an array convention:
            // [size, isFile, isDir]
            let json = format!(
                r#"{{"size":{},"isFile":{},"isDir":{}}}"#,
                meta.size,
                meta.file_type.is_file(),
                meta.file_type.is_dir(),
            );
            Value::String(Arc::from(json.as_str()))
        }
        Err(e) => Value::String(Arc::from(format!("Error: {e}"))),
    }
}

/// Format a ZapCode error with any stdout already produced.
///
/// Decision: ZapCode's time limit reports like the Python runtimes and
/// coreutils `timeout` (exit 124, `ts: execution timed out after Ns`). It is a
/// distinct error variant, so a script's own `throw` cannot fake it.
fn format_error_with_output(
    e: zapcode_core::ZapcodeError,
    stdout: &str,
    time_limit: std::time::Duration,
) -> ExecResult {
    if matches!(e, zapcode_core::ZapcodeError::TimeLimitExceeded) {
        let mut result = ExecResult::with_code(stdout.to_string(), 124);
        result.stderr = format!(
            "ts: execution timed out after {:.1}s\n",
            time_limit.as_secs_f64()
        )
        .into();
        return result;
    }
    let mut result = ExecResult::err(format!("{e}\n"), 1);
    result.stdout = stdout.to_string().into();
    result
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::Context;
    use crate::builtins::typescript_nesting;
    use crate::fs::InMemoryFs;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    #[tokio::test]
    async fn external_call_enforces_aggregate_argument_limits() {
        let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
        let cwd = Path::new("/");
        let external_fns = TypeScriptExternalFns {
            names: vec!["inspect".into()],
            handler: Arc::new(|_, args| Box::pin(async move { Ok(Value::Int(args.len() as i64)) })),
            prelude: None,
            rewrites: Vec::new(),
        };

        let meter = crate::vm_meter::VmMeter::new(None);
        let read = super::super::vfs_read::VfsRead::new(meter.memory_remaining(), None);
        let call = async |args: Vec<Value>| {
            handle_external_call(
                "inspect",
                args,
                &fs,
                cwd,
                Some(&external_fns),
                &read,
                &meter,
            )
            .await
        };
        let short = vec![Value::String(Arc::from("ok")), Value::Null];
        assert!(matches!(call(short).await, Ok(Value::Int(2))));

        let wide = vec![Value::Array(vec![Value::Null; 100_000])];
        assert_eq!(
            call(wide).await.err().as_deref(),
            Some("TypeScript external call arguments exceed 100000 values")
        );

        let text = "x".repeat(5_000_001);
        let large = vec![
            Value::String(Arc::from(text.as_str())),
            Value::Object(
                [(Arc::from(text.as_str()), Value::Null)]
                    .into_iter()
                    .collect(),
            ),
        ];
        assert_eq!(
            call(large).await.err().as_deref(),
            Some("TypeScript external call arguments exceed 10000000 string bytes")
        );

        let nested = (0..crate::runtime_value::MAX_DEPTH)
            .fold(Value::Null, |item, _| Value::Array(vec![item]));
        assert_eq!(
            call(vec![nested]).await.err().as_deref(),
            Some("TypeScript external call arguments exceed nesting depth of 64")
        );
    }

    #[test]
    fn registry_rewrite_encodes_call_argument() {
        let rewrites = vec![("tools.orders.list".into(), "__bashkit_orders_list".into())];
        assert_eq!(
            rewrite_typescript_access("await tools.orders.list({customer: nested(1)})", &rewrites,),
            "await __bashkit_orders_list(JSON.stringify({customer: nested(1)}))"
        );
    }

    #[test]
    fn registry_rewrite_skips_strings_and_comments() {
        let rewrites = vec![("tools.orders.list".into(), "__bashkit_orders_list".into())];
        let code = "const s = 'tools.orders.list({})'; // tools.orders.list({})\n/* tools.orders.list({}) */";
        assert_eq!(rewrite_typescript_access(code, &rewrites), code);
    }

    async fn run(args: &[&str], stdin: Option<&str>) -> ExecResult {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, stdin);
        TypeScript::new().execute(ctx).await.unwrap()
    }

    async fn run_with_file(args: &[&str], file_path: &str, content: &str) -> ExecResult {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        fs.write_file(std::path::Path::new(file_path), content.as_bytes())
            .await
            .unwrap();
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        TypeScript::new().execute(ctx).await.unwrap()
    }

    async fn run_with_vfs(args: &[&str], files: &[(&str, &str)]) -> ExecResult {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        for (path, content) in files {
            let p = std::path::Path::new(path);
            if let Some(parent) = p.parent() {
                let _ = fs.mkdir(parent, true).await;
            }
            fs.write_file(p, content.as_bytes()).await.unwrap();
        }
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        TypeScript::new().execute(ctx).await.unwrap()
    }

    // --- Basic functionality ---

    #[tokio::test]
    async fn test_version() {
        let r = run(&["--version"], None).await;
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("TypeScript"));
        assert!(r.stdout.contains("zapcode"));
    }

    #[tokio::test]
    async fn test_version_short() {
        let r = run(&["-V"], None).await;
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("TypeScript"));
    }

    #[tokio::test]
    async fn test_help() {
        let r = run(&["--help"], None).await;
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("usage:"));
    }

    #[tokio::test]
    async fn test_inline_console_log() {
        let r = run(&["-c", "console.log('hello world')"], None).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "hello world\n");
    }

    #[tokio::test]
    async fn test_inline_expression() {
        let r = run(&["-c", "1 + 2 * 3"], None).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "7\n");
    }

    #[tokio::test]
    async fn test_eval_flag() {
        // -e flag (Node.js compat)
        let r = run(&["-e", "console.log('hi')"], None).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "hi\n");
    }

    #[tokio::test]
    async fn test_inline_missing_code() {
        let r = run(&["-c", ""], None).await;
        assert_eq!(r.exit_code, 2);
        assert!(r.stderr.contains("requires argument"));
    }

    #[tokio::test]
    async fn test_unknown_option() {
        let r = run(&["-x"], None).await;
        assert_eq!(r.exit_code, 2);
        assert!(r.stderr.contains("unknown option"));
    }

    #[tokio::test]
    async fn test_no_args_no_stdin() {
        let r = run(&[], None).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("interactive mode"));
    }

    // --- Stdin ---

    #[tokio::test]
    async fn test_stdin_pipe() {
        let r = run(&[], Some("console.log('piped')")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "piped\n");
    }

    #[tokio::test]
    async fn test_stdin_explicit_dash() {
        let r = run(&["-"], Some("console.log('from stdin')")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "from stdin\n");
    }

    #[tokio::test]
    async fn test_stdin_empty() {
        let r = run(&[], Some("")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "");
    }

    // --- Script file ---

    #[tokio::test]
    async fn test_script_file() {
        let r = run_with_file(
            &["script.ts"],
            "/home/user/script.ts",
            "console.log('from file')",
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "from file\n");
    }

    #[tokio::test]
    async fn test_script_file_not_found() {
        let r = run(&["missing.ts"], None).await;
        assert_eq!(r.exit_code, 2);
        assert!(r.stderr.contains("No such file"));
    }

    #[tokio::test]
    async fn test_shebang_stripped() {
        let r = run_with_file(
            &["script.ts"],
            "/home/user/script.ts",
            "#!/usr/bin/env ts\nconsole.log('shebang')",
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "shebang\n");
    }

    // --- TypeScript features ---

    #[tokio::test]
    async fn test_let_const() {
        let r = run(
            &["-c", "let x = 10; const y = 20; console.log(x + y)"],
            None,
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "30\n");
    }

    #[tokio::test]
    async fn test_arrow_function() {
        let r = run(
            &[
                "-c",
                "const add = (a: number, b: number) => a + b; console.log(add(3, 4))",
            ],
            None,
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "7\n");
    }

    #[tokio::test]
    async fn test_template_literal() {
        let r = run(
            &["-c", "const name = 'world'; console.log(`hello ${name}`)"],
            None,
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "hello world\n");
    }

    #[tokio::test]
    async fn test_array_methods() {
        let r = run(
            &[
                "-c",
                "const arr = [1, 2, 3]; console.log(arr.map(x => x * 2).join(','))",
            ],
            None,
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "2,4,6\n");
    }

    #[tokio::test]
    async fn test_for_loop() {
        let r = run(
            &[
                "-c",
                "let sum = 0; for (let i = 0; i < 5; i++) { sum += i; } console.log(sum)",
            ],
            None,
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "10\n");
    }

    #[tokio::test]
    async fn test_syntax_error() {
        let r = run(&["-c", "const x = {"], None).await;
        assert_eq!(r.exit_code, 1);
        assert!(!r.stderr.is_empty());
    }

    #[tokio::test]
    async fn test_runtime_error() {
        let r = run(&["-c", "const x: any = null; x.foo()"], None).await;
        assert_eq!(r.exit_code, 1);
        assert!(!r.stderr.is_empty());
    }

    // --- VFS bridging ---
    //
    // NOTE: ZapCode's snapshot.resume() does not expose vm.stdout, so
    // console.log() after an external function call (VFS op) loses output.
    // Use return-value pattern instead: the last expression is printed.

    #[tokio::test]
    async fn test_vfs_read_file() {
        let r = run_with_vfs(
            &["-c", "await readFile('/tmp/test.txt')"],
            &[("/tmp/test.txt", "hello from vfs")],
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "hello from vfs\n");
    }

    #[tokio::test]
    async fn test_vfs_write_and_read() {
        let args: Vec<String> = vec![
            "-c".to_string(),
            "await writeFile('/tmp/out.txt', 'written by ts'); await readFile('/tmp/out.txt')"
                .to_string(),
        ];
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        let _ = fs.mkdir(std::path::Path::new("/tmp"), true).await;
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        let r = TypeScript::new().execute(ctx).await.unwrap();
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "written by ts\n");
    }

    #[tokio::test]
    async fn test_vfs_exists() {
        let r = run_with_vfs(
            &["-c", "await exists('/tmp/test.txt')"],
            &[("/tmp/test.txt", "data")],
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "true\n");
    }

    #[tokio::test]
    async fn test_vfs_exists_false() {
        let r = run(&["-c", "await exists('/tmp/nope.txt')"], None).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "false\n");
    }

    #[tokio::test]
    async fn test_vfs_empty_path_does_not_select_cwd() {
        let result = run_with_vfs(
            &["-c", "await exists('')"],
            &[("/home/user/sentinel", "data")],
        )
        .await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "false\n");
    }

    #[tokio::test]
    async fn test_console_log_before_vfs() {
        // console.log output BEFORE a VFS call is captured
        let r = run_with_vfs(
            &["-c", "console.log('before'); await readFile('/tmp/f.txt')"],
            &[("/tmp/f.txt", "data")],
        )
        .await;
        assert_eq!(r.exit_code, 0);
        // stdout has pre-suspension output
        assert!(r.stdout.contains("before"));
    }

    // --- Limits ---

    #[test]
    fn test_limits_default() {
        let limits = TypeScriptLimits::default();
        assert_eq!(limits.common.max_duration, Duration::from_secs(30));
        assert_eq!(limits.common.max_memory, 64 * 1024 * 1024);
        assert_eq!(limits.common.max_call_depth, 512);
        assert_eq!(limits.max_allocations, 1_000_000);
    }

    #[test]
    fn test_limits_builder() {
        let limits = TypeScriptLimits::default()
            .max_duration(Duration::from_secs(5))
            .max_memory(1024)
            .max_stack_depth(100)
            .max_allocations(500);
        assert_eq!(limits.common.max_duration, Duration::from_secs(5));
        assert_eq!(limits.common.max_memory, 1024);
        assert_eq!(limits.common.max_call_depth, 100);
        assert_eq!(limits.max_allocations, 500);
    }

    #[test]
    fn test_llm_hint() {
        let ts = TypeScript::new();
        let hint = ts.llm_hint().unwrap();
        assert!(hint.contains("TypeScript"));
        assert!(hint.contains("ZapCode"));
    }

    // --- Config tests ---

    #[test]
    fn test_config_defaults() {
        let config = TypeScriptConfig::default();
        assert!(config.enable_compat_aliases);
        assert!(config.enable_unsupported_mode_hint);
    }

    #[test]
    fn test_config_builder() {
        let config = TypeScriptConfig::default()
            .compat_aliases(false)
            .unsupported_mode_hint(false)
            .limits(TypeScriptLimits::default().max_duration(Duration::from_secs(5)));
        assert!(!config.enable_compat_aliases);
        assert!(!config.enable_unsupported_mode_hint);
        assert_eq!(config.limits.common.max_duration, Duration::from_secs(5));
    }

    #[test]
    fn vm_concurrency_rejects_zero() {
        assert_eq!(
            configure_typescript_vm_concurrency(0),
            Err(TypeScriptVmConcurrencyError::Zero)
        );
        assert!(matches!(
            configure_typescript_vm_concurrency(usize::MAX),
            Err(TypeScriptVmConcurrencyError::TooLarge { .. })
        ));
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vm_admission_caps_active_threads_and_times_out_queued_steps() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let admission = VmAdmission::new(2);
        let active = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(AtomicUsize::new(0));
        let mut calls = Vec::new();

        for _ in 0..8 {
            let admission = admission.clone();
            let active = Arc::clone(&active);
            let maximum = Arc::clone(&maximum);
            let started = Arc::clone(&started);
            calls.push(tokio::spawn(async move {
                let meter = Arc::new(crate::vm_meter::VmMeter::with_limit(1024));
                let deadline = Instant::now().checked_add(Duration::from_millis(100));
                let timer = crate::time_compat::InstanceTimer::default();
                run_vm_step_with_admission(admission, meter, deadline, &timer, move || {
                    started.fetch_add(1, Ordering::SeqCst);
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    maximum.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(200));
                    active.fetch_sub(1, Ordering::SeqCst);
                })
                .await
            }));
        }

        for call in calls {
            assert!(matches!(call.await.unwrap(), VmStepResult::TimedOut));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(started.load(Ordering::SeqCst), 2);
        assert_eq!(maximum.load(Ordering::SeqCst), 2);
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    // --- Unsupported mode hint tests ---

    #[tokio::test]
    async fn test_unsupported_node_inspect() {
        let ts = TypeScript::from_config(&TypeScriptConfig::default(), "node");
        let args = vec!["--inspect".to_string()];
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        let r = ts.execute(ctx).await.unwrap();
        assert_eq!(r.exit_code, 2);
        assert!(r.stderr.contains("hint:"), "should contain hint text");
        assert!(r.stderr.contains("Node.js"), "should mention Node.js");
        assert!(r.stderr.contains("node -e"), "should suggest -e flag");
    }

    #[tokio::test]
    async fn test_unsupported_deno_run() {
        let ts = TypeScript::from_config(&TypeScriptConfig::default(), "deno");
        let args = vec!["run".to_string()];
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        let r = ts.execute(ctx).await.unwrap();
        assert_eq!(r.exit_code, 2);
        assert!(r.stderr.contains("hint:"));
        assert!(r.stderr.contains("Deno"));
    }

    #[tokio::test]
    async fn test_unsupported_bun_install() {
        let ts = TypeScript::from_config(&TypeScriptConfig::default(), "bun");
        let args = vec!["install".to_string()];
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        let r = ts.execute(ctx).await.unwrap();
        assert_eq!(r.exit_code, 2);
        assert!(r.stderr.contains("hint:"));
        assert!(r.stderr.contains("Bun"));
    }

    #[tokio::test]
    async fn test_hint_disabled() {
        let config = TypeScriptConfig::default().unsupported_mode_hint(false);
        let ts = TypeScript::from_config(&config, "node");
        let args = vec!["--inspect".to_string()];
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        let r = ts.execute(ctx).await.unwrap();
        assert_eq!(r.exit_code, 2);
        // When hints disabled, just get the basic error
        assert!(!r.stderr.contains("hint:"), "should not contain hint text");
        assert!(r.stderr.contains("unknown option"));
    }

    #[tokio::test]
    async fn test_interactive_mode_hint() {
        let ts = TypeScript::from_config(&TypeScriptConfig::default(), "ts");
        let args: Vec<String> = vec![];
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        let r = ts.execute(ctx).await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("hint:"), "should contain hint text");
        assert!(r.stderr.contains("ts -c"), "should suggest -c flag");
    }

    #[tokio::test]
    async fn test_interactive_mode_hint_disabled() {
        let config = TypeScriptConfig::default().unsupported_mode_hint(false);
        let ts = TypeScript::from_config(&config, "ts");
        let args: Vec<String> = vec![];
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
        let fs = Arc::new(InMemoryFs::new());
        let ctx = Context::new_for_test(&args, &env, &mut variables, &mut cwd, fs, None);
        let r = ts.execute(ctx).await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert!(!r.stderr.contains("hint:"), "should not contain hint text");
    }

    type MakeSource = Box<dyn Fn(usize) -> String>;

    /// Named generators of `n`-deep nesting, one per AST shape.
    fn nesting_shapes() -> Vec<(&'static str, MakeSource)> {
        fn wrap(open: &'static str, close: &'static str) -> MakeSource {
            Box::new(move |n| format!("let x = {}1{};", open.repeat(n), close.repeat(n)))
        }
        fn chain(head: &'static str, step: &'static str) -> MakeSource {
            Box::new(move |n| format!("let x = {head}{};", step.repeat(n)))
        }
        fn prefix(step: &'static str) -> MakeSource {
            Box::new(move |n| format!("let x = {}1;", step.repeat(n)))
        }
        vec![
            ("array", wrap("[", "]")),
            ("paren", wrap("(", ")")),
            ("object", wrap("{a:", "}")),
            ("template", wrap("`${", "}`")),
            ("call-arg", wrap("String(", ")")),
            ("arrow-block", wrap("(()=>{return ", "})()")),
            ("function", wrap("(function(){return ", "})()")),
            ("binary", chain("1", "+1")),
            ("member", chain("Math", ".constructor")),
            ("call", chain("(()=>()=>1)", "()")),
            ("not", prefix("!")),
            ("neg", prefix("- ")),
            ("typeof", prefix("typeof ")),
            ("arrow", prefix("a=>")),
            ("ternary", prefix("1?1:")),
            (
                "block",
                Box::new(|n| format!("{}let x = 1;{}", "{".repeat(n), "}".repeat(n))),
            ),
            (
                "if",
                Box::new(|n| format!("{}console.log(1);", "if(1)".repeat(n))),
            ),
            (
                "else-if",
                Box::new(|n| format!("if(0){{}}{}else{{}}", "else if(0){}".repeat(n))),
            ),
        ]
    }

    /// Largest `n` whose source the nesting estimate still accepts.
    fn largest_accepted(make: &dyn Fn(usize) -> String) -> usize {
        let (mut lo, mut hi) = (0, typescript_nesting::MAX_TS_NESTING + 1);
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if typescript_nesting::estimate(&make(mid)) <= typescript_nesting::MAX_TS_NESTING {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Every shape at the deepest accepted size must run without overflowing
    /// the VM thread's stack. Debug builds use the most stack per level, so
    /// this is the margin check for `TS_VM_STACK_BYTES`.
    #[tokio::test]
    async fn deep_nesting_at_the_limit_does_not_overflow() {
        for (name, make) in nesting_shapes() {
            let n = largest_accepted(make.as_ref());
            assert!(n >= 30, "{name}: only {n} levels accepted");
            let src = make(n);
            let r = run(&["-c", &src], None).await;
            assert!(
                !r.stderr.contains("too deeply nested"),
                "{name} at {n} was rejected: {}",
                r.stderr
            );
        }
    }

    #[tokio::test]
    async fn deep_nesting_past_the_limit_is_rejected() {
        for (name, make) in nesting_shapes() {
            let src = make(5_000);
            let r = run(&["-c", &src], None).await;
            assert_eq!(r.exit_code, 1, "{name}");
            assert!(
                r.stderr.starts_with("ts: source is too deeply nested"),
                "{name}: {}",
                r.stderr
            );
            assert!(r.stdout.is_empty(), "{name}");
        }
    }
}
