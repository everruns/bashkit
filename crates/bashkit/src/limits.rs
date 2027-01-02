//! Resource limits for virtual execution.
//!
//! These limits prevent runaway scripts from consuming excessive resources.
//!
//! # Security Mitigations
//!
//! This module mitigates the following threats (see `knowledge/security/threat-model.md`):
//!
//! - **TM-DOS-001**: Large script input → `max_input_bytes`
//! - **TM-DOS-002, TM-DOS-004, TM-DOS-019**: Command flooding → `max_commands`
//! - **TM-DOS-016, TM-DOS-017**: Infinite loops → `max_loop_iterations`
//! - **TM-DOS-018**: Nested loop multiplication → `max_total_loop_iterations`
//! - **TM-DOS-020, TM-DOS-021**: Function recursion → `max_function_depth`
//! - **TM-DOS-022**: Parser recursion → `max_ast_depth`
//! - **TM-DOS-023**: CPU exhaustion → `timeout`
//! - **TM-DOS-024**: Parser hang → `parser_timeout`, `max_parser_operations`
//! - **TM-DOS-027**: Builtin parser recursion → `MAX_AWK_PARSER_DEPTH`, `MAX_JQ_JSON_DEPTH` (in builtins)
//! - **TM-DOS-063**: Persistent file descriptor exhaustion → `max_file_descriptors`
//! - **TM-DOS-096**: Mixed/nested aggregate budget refresh → `ExecutionBudget`
//! - **TM-DOS-103**: Post-allocation charging → budget-aware owning buffers
//!
//! # Fail Points (enabled with `failpoints` feature)
//!
//! - `limits::tick_command` - Inject failures in command counting
//! - `limits::tick_loop` - Inject failures in loop iteration counting
//! - `limits::push_function` - Inject failures in function depth tracking

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::time_compat::{Instant, RunTime};

/// Default `max_function_depth`.
const DEFAULT_MAX_FUNCTION_DEPTH: usize = 16;

// THREAT[TM-DOS-020]: nested interpreter frames can overflow the native stack
// before the configurable counter fires, so a hard ceiling applies even when
// embedders ask for more. Natively the stack grows on demand
// (`interpreter/grow_stack.rs`), which makes 100 levels safe on a 2 MiB
// stack; wasm cannot grow it and keeps the default as its ceiling.
#[cfg(not(target_family = "wasm"))]
const HARD_MAX_FUNCTION_DEPTH: usize = 100;
#[cfg(target_family = "wasm")]
const HARD_MAX_FUNCTION_DEPTH: usize = DEFAULT_MAX_FUNCTION_DEPTH;

// Self-delivered trap handlers re-enter the interpreter synchronously, so a
// small dedicated nesting cap trips before native frames can exhaust small
// host stacks, independent of the shared function/source budget below.
pub(crate) const HARD_MAX_TRAP_NESTING: usize = 3;

// Prompt reparses poll recursively on the host stack, even with shallow ASTs.
// THREAT[TM-DOS-133]: No configurable AST limit may remove this stack ceiling.
const HARD_MAX_PROMPT_DEPTH: usize = 8;

#[cfg(feature = "failpoints")]
use fail::fail_point;

/// Resource limits for script execution
#[derive(Debug, Clone)]
pub struct ExecutionLimits {
    /// Aggregate work units shared by the parser, interpreter, builtins, and
    /// embedded runtimes for one host execution request.
    /// Default: 100,000,000
    pub max_work_units: u64,

    /// Aggregate bytes accepted by request-scoped consumers. Unlike
    /// `max_input_bytes`, repeated pipeline/runtime inputs accumulate.
    /// Default: 100MB
    pub max_aggregate_input_bytes: u64,

    /// Maximum bytes held by explicitly leased buffers and command hash entries at once.
    /// Persistent hash entries count against each new execution budget.
    /// Running commands may take four times this together for what they build
    /// from their input: parsed programs, compiled patterns, lists of lines.
    /// Default: 32MB
    pub max_live_intermediate_bytes: u64,

    /// Maximum number of commands that can be executed (fuel model)
    /// Default: 10,000
    pub max_commands: usize,

    /// Maximum iterations for a single loop
    /// Default: 10,000
    pub max_loop_iterations: usize,

    // THREAT[TM-DOS-018]: Nested loops each reset their per-loop counter,
    // allowing 10K^depth total iterations. This global cap prevents that.
    /// Maximum total loop iterations across all loops (nested and sequential).
    /// Prevents nested loop multiplication attack (TM-DOS-018).
    /// Default: 1,000,000
    pub max_total_loop_iterations: usize,

    /// Maximum shared function, source, child-shell, and trap-handler depth
    /// Default: 16; values above 100 (16 on wasm) are capped for host stack safety.
    pub max_function_depth: usize,

    /// Execution timeout
    /// Default: 30 seconds
    pub timeout: Duration,

    /// Parser timeout (separate from execution timeout)
    /// Default: 5 seconds
    /// This limits how long the parser can spend parsing a script before giving up.
    /// Protects against parser hang attacks (V3 in threat model).
    pub parser_timeout: Duration,

    /// Maximum input script size in bytes
    /// Default: 10MB (10,000,000 bytes)
    /// Protects against memory exhaustion from large scripts (V1 in threat model).
    pub max_input_bytes: usize,

    /// Maximum AST nesting depth during parsing
    /// Default: 100
    /// Protects against stack overflow from deeply nested scripts (V4 in threat model).
    /// Also bounds cumulative prompt expansion depth, with a hard ceiling of 8.
    pub max_ast_depth: usize,

    /// Maximum parser operations (fuel model for parsing)
    /// Default: 100,000
    /// Protects against parser DoS attacks that could otherwise cause CPU exhaustion.
    pub max_parser_operations: usize,

    /// Maximum stdout capture size in bytes
    /// Default: 1MB (1,048,576 bytes)
    /// Caps the stdout `execute()` returns; a cut sets `stdout_truncated`.
    /// Output on its way to a redirect or a variable (`{ cmd; } > file`,
    /// `x=$(cmd)`) is bounded by `max_live_intermediate_bytes` instead.
    pub max_stdout_bytes: usize,

    /// Maximum stderr capture size in bytes
    /// Default: 1MB (1,048,576 bytes)
    /// Caps the stderr `execute()` returns; a cut sets `stderr_truncated`.
    pub max_stderr_bytes: usize,

    // THREAT[TM-DOS-088]: Command substitutions clone the entire interpreter
    // state (variables, arrays, functions, etc.) per nesting level. At depth N,
    // memory ≈ N × state_size. A separate, tighter limit than max_function_depth
    // prevents OOM from deeply nested $(...) chains.
    /// Maximum command substitution nesting depth.
    /// Default: 32
    pub max_subst_depth: usize,

    // THREAT[TM-DOS-092]: Nested `( ... )` subshells keep saved call-stack
    // clones and CoW state snapshots alive until unwind. Bound nesting so large
    // positional parameters/state cannot be multiplied up to max_ast_depth.
    /// Maximum explicit subshell nesting depth.
    /// Default: 32
    pub max_subshell_depth: usize,

    /// Maximum persistent custom file descriptors opened via `exec N>file`,
    /// `exec N<file`, or fd duplication. Standard fds 0/1/2 do not count.
    /// Default: 1024
    pub max_file_descriptors: usize,

    /// Maximum command history entries retained per Bash instance.
    /// Default: 1,000
    pub max_history_entries: usize,

    /// Maximum retained command history bytes per Bash instance.
    /// Counts command and cwd strings, including loaded persisted history.
    /// Default: 1MB (1,048,576 bytes)
    pub max_history_bytes: usize,

    /// Maximum bytes formatted by the `history` builtin in one call.
    /// Default: 1MB (1,048,576 bytes)
    pub max_history_output_bytes: usize,

    /// Maximum fields produced by one IFS word-splitting operation.
    /// Default: 100,000
    pub max_word_split_fields: usize,

    /// Maximum total bytes copied into fields by one IFS word-splitting operation.
    /// Default: 10MB (10,000,000 bytes)
    pub max_word_split_bytes: usize,

    // THREAT[TM-DOS-122]: each `&` job holds a forked shell state and a
    // pending future until it finishes or is killed.
    /// Maximum concurrent background jobs and retained pipeline producers.
    /// Past it `&` fails or a streaming pipeline returns a resource-limit error.
    /// Default: 64
    pub max_background_jobs: usize,

    // THREAT[TM-DOS-058]: `seq 1 999999999` is a tiny script with huge output.
    /// Maximum lines one `seq` prints. Reaching it is an error, status 1.
    /// Default: 100,000
    pub max_seq_lines: usize,

    /// Maximum bytes one `seq` prints; raise it together with `max_seq_lines`.
    /// Default: 1MB (1,048,576 bytes)
    pub max_seq_output_bytes: usize,

    /// Maximum bytes one `awk` prints, to stdout, files and commands together.
    /// awk holds its output in memory until it ends. Reaching the limit is a
    /// fatal awk error, status 2.
    /// Default: 10MB (10,000,000 bytes)
    pub max_awk_output_bytes: usize,

    /// Whether to capture the final environment state in ExecResult.
    /// Default: false (opt-in to avoid cloning cost when not needed)
    pub capture_final_env: bool,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            max_work_units: 100_000_000,
            max_aggregate_input_bytes: 100_000_000,
            max_live_intermediate_bytes: 32_000_000,
            max_commands: 10_000,
            max_loop_iterations: 10_000,
            max_total_loop_iterations: 1_000_000,
            max_function_depth: DEFAULT_MAX_FUNCTION_DEPTH,
            timeout: Duration::from_secs(30),
            parser_timeout: Duration::from_secs(5),
            max_input_bytes: 10_000_000, // 10MB
            max_ast_depth: 100,
            max_parser_operations: 100_000,
            max_stdout_bytes: 1_048_576, // 1MB
            max_stderr_bytes: 1_048_576, // 1MB
            max_subst_depth: 32,
            max_subshell_depth: 32,
            max_file_descriptors: 1024,
            max_history_entries: 1_000,
            max_history_bytes: 1_048_576,        // 1MB
            max_history_output_bytes: 1_048_576, // 1MB
            max_word_split_fields: 100_000,
            max_word_split_bytes: 10_000_000,
            max_background_jobs: 64,
            max_seq_lines: 100_000,
            max_seq_output_bytes: 1_048_576, // 1MB
            max_awk_output_bytes: 10_000_000,
            capture_final_env: false,
        }
    }
}

impl ExecutionLimits {
    /// Create new limits with defaults
    pub fn new() -> Self {
        Self::default()
    }

    /// Set aggregate request work units.
    pub fn max_work_units(mut self, units: u64) -> Self {
        self.max_work_units = units;
        self
    }

    /// Set aggregate request input bytes.
    pub fn max_aggregate_input_bytes(mut self, bytes: u64) -> Self {
        self.max_aggregate_input_bytes = bytes;
        self
    }

    /// Set maximum simultaneously leased intermediate bytes.
    pub fn max_live_intermediate_bytes(mut self, bytes: u64) -> Self {
        self.max_live_intermediate_bytes = bytes;
        self
    }

    /// Relaxed limits for CLI / interactive use.
    ///
    /// Command/loop counters are effectively unlimited — the user chose to run
    /// the script, so counting-based limits are unhelpful. Timeout is removed
    /// (user has Ctrl-C). Stdout/stderr caps are raised to 10 MB.
    ///
    /// Limits that guard against crashes are kept: function depth, AST depth,
    /// parser fuel, parser timeout, input size.
    pub fn cli() -> Self {
        Self {
            max_commands: usize::MAX,
            max_loop_iterations: usize::MAX,
            max_total_loop_iterations: usize::MAX,
            timeout: Duration::from_secs(u64::MAX / 2), // effectively no timeout
            max_stdout_bytes: 10_485_760,               // 10 MB
            max_stderr_bytes: 10_485_760,               // 10 MB
            max_history_output_bytes: 10_485_760,       // 10 MB
            max_seq_lines: usize::MAX,
            max_seq_output_bytes: 10_485_760, // 10 MB
            ..Self::default()
        }
    }

    /// Set the maximum concurrent background jobs and retained pipeline producers.
    pub fn max_background_jobs(mut self, count: usize) -> Self {
        self.max_background_jobs = count;
        self
    }

    /// Set maximum command count.
    /// A value of 0 is a valid strict limit that disables command execution.
    pub fn max_commands(mut self, count: usize) -> Self {
        self.max_commands = count;
        self
    }

    /// Set maximum loop iterations (per-loop).
    /// A value of 0 is a valid strict limit that prevents loop iteration.
    pub fn max_loop_iterations(mut self, count: usize) -> Self {
        self.max_loop_iterations = count;
        self
    }

    /// Set maximum total loop iterations (across all nested/sequential loops).
    /// Prevents TM-DOS-018 nested loop multiplication.
    /// A value of 0 is a valid strict limit that prevents loop iteration.
    pub fn max_total_loop_iterations(mut self, count: usize) -> Self {
        self.max_total_loop_iterations = count;
        self
    }

    /// Set the shared function, source, child-shell, and trap-handler depth.
    /// A value of 0 prevents entry into any of these execution frames.
    ///
    /// The default is 16. Values above 100 (16 on wasm, where the native
    /// stack cannot grow) act as that ceiling. Nested child shells, `eval` and
    /// trap handlers have lower fixed ceilings of their own.
    pub fn max_function_depth(mut self, depth: usize) -> Self {
        self.max_function_depth = depth;
        self
    }

    /// Set the maximum lines one `seq` prints.
    pub fn max_seq_lines(mut self, count: usize) -> Self {
        self.max_seq_lines = count;
        self
    }

    /// Set the maximum bytes one `seq` prints.
    pub fn max_seq_output_bytes(mut self, bytes: usize) -> Self {
        self.max_seq_output_bytes = bytes;
        self
    }

    /// Set the maximum bytes one `awk` prints.
    pub fn max_awk_output_bytes(mut self, bytes: usize) -> Self {
        self.max_awk_output_bytes = bytes;
        self
    }

    /// Set execution timeout
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Set parser timeout
    pub fn parser_timeout(mut self, timeout: Duration) -> Self {
        self.parser_timeout = timeout;
        self
    }

    /// Set maximum input script size in bytes.
    /// A value of 0 is a valid strict limit that rejects non-empty scripts.
    pub fn max_input_bytes(mut self, bytes: usize) -> Self {
        self.max_input_bytes = bytes;
        self
    }

    /// Set maximum AST nesting depth.
    /// A value of 0 is a valid strict parser limit.
    pub fn max_ast_depth(mut self, depth: usize) -> Self {
        self.max_ast_depth = depth;
        self
    }

    /// Set maximum parser operations.
    /// A value of 0 is a valid strict parser fuel limit.
    pub fn max_parser_operations(mut self, ops: usize) -> Self {
        self.max_parser_operations = ops;
        self
    }

    /// Set maximum stdout capture size in bytes.
    /// A value of 0 is a valid strict limit that captures no stdout.
    pub fn max_stdout_bytes(mut self, bytes: usize) -> Self {
        self.max_stdout_bytes = bytes;
        self
    }

    /// Set maximum stderr capture size in bytes.
    /// A value of 0 is a valid strict limit that captures no stderr.
    pub fn max_stderr_bytes(mut self, bytes: usize) -> Self {
        self.max_stderr_bytes = bytes;
        self
    }

    /// Set maximum command substitution nesting depth.
    /// A value of 0 is a valid strict limit that prevents command substitution.
    pub fn max_subst_depth(mut self, depth: usize) -> Self {
        self.max_subst_depth = depth;
        self
    }

    /// Set maximum explicit subshell nesting depth.
    /// A value of 0 is a valid strict limit that prevents explicit subshells.
    pub fn max_subshell_depth(mut self, depth: usize) -> Self {
        self.max_subshell_depth = depth;
        self
    }

    /// Set maximum persistent custom file descriptors.
    /// A value of 0 is a valid strict limit that prevents custom descriptors.
    pub fn max_file_descriptors(mut self, count: usize) -> Self {
        self.max_file_descriptors = count;
        self
    }

    /// Set maximum retained history entries.
    /// Passing 0 disables history retention.
    pub fn max_history_entries(mut self, count: usize) -> Self {
        self.max_history_entries = count;
        self
    }

    /// Set maximum retained history bytes.
    /// Passing 0 disables history retention.
    pub fn max_history_bytes(mut self, bytes: usize) -> Self {
        self.max_history_bytes = bytes;
        self
    }

    /// Set maximum `history` builtin output bytes.
    /// Passing 0 makes `history` output empty.
    pub fn max_history_output_bytes(mut self, bytes: usize) -> Self {
        self.max_history_output_bytes = bytes;
        self
    }

    /// Set maximum fields produced by one IFS word-splitting operation.
    /// Passing 0 is treated as "use default" (no-op) to prevent misconfiguration.
    pub fn max_word_split_fields(mut self, count: usize) -> Self {
        if count > 0 {
            self.max_word_split_fields = count;
        }
        self
    }

    /// Set maximum total bytes copied by one IFS word-splitting operation.
    /// Passing 0 is treated as "use default" (no-op) to prevent misconfiguration.
    pub fn max_word_split_bytes(mut self, bytes: usize) -> Self {
        if bytes > 0 {
            self.max_word_split_bytes = bytes;
        }
        self
    }

    /// Enable capturing final environment state in ExecResult
    pub fn capture_final_env(mut self, capture: bool) -> Self {
        self.capture_final_env = capture;
        self
    }
}

// THREAT[TM-DOS-059]: Session-level cumulative resource limits.
// Per-exec limits reset every exec() call. Session limits persist across
// all exec() calls within a Bash instance, preventing a tenant from
// circumventing per-execution limits by splitting work across many calls.

/// Default max total commands across all exec() calls: 100,000
pub const DEFAULT_SESSION_MAX_COMMANDS: u64 = 100_000;

/// Default max exec() invocations per session: 1,000
pub const DEFAULT_SESSION_MAX_EXEC_CALLS: u64 = 1_000;

/// Session-level resource limits that persist across `exec()` calls.
///
/// These limits prevent tenants from circumventing per-execution limits
/// by splitting work across many small `exec()` calls.
#[derive(Debug, Clone)]
pub struct SessionLimits {
    /// Maximum total commands across all exec() calls.
    /// Default: 100,000
    pub max_total_commands: u64,

    /// Maximum number of exec() invocations per session.
    /// Default: 1,000
    pub max_exec_calls: u64,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            max_total_commands: DEFAULT_SESSION_MAX_COMMANDS,
            max_exec_calls: DEFAULT_SESSION_MAX_EXEC_CALLS,
        }
    }
}

impl SessionLimits {
    /// Create new session limits with defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set maximum total commands across all exec() calls.
    /// A value of 0 is a valid strict limit that disables command execution.
    pub fn max_total_commands(mut self, count: u64) -> Self {
        self.max_total_commands = count;
        self
    }

    /// Set maximum number of exec() invocations.
    /// A value of 0 is a valid strict limit that disables exec() calls.
    pub fn max_exec_calls(mut self, count: u64) -> Self {
        self.max_exec_calls = count;
        self
    }

    /// Create unlimited session limits (no restrictions).
    pub fn unlimited() -> Self {
        Self {
            max_total_commands: u64::MAX,
            max_exec_calls: u64::MAX,
        }
    }
}

/// Shared atomic counters so forked background jobs, coprocs, and streaming
/// pipeline stages count against the parent execution and session budgets.
///
/// THREAT[TM-DOS-018, TM-DOS-059]: Prevents bypassing `max_commands`,
/// `max_total_loop_iterations`, and `SessionLimits::max_total_commands` by
/// spawning `&` jobs, coprocs, or streaming pipelines.
#[derive(Debug, Default)]
struct SharedCounters {
    commands: std::sync::atomic::AtomicUsize,
    total_loop_iterations: std::sync::atomic::AtomicUsize,
    session_commands: AtomicU64,
}

/// Execution counters for tracking resource usage
#[derive(Debug, Default)]
pub struct ExecutionCounters {
    /// Number of commands executed
    pub commands: usize,

    /// Current function call depth
    pub function_depth: usize,

    /// Per-loop iteration counters by nesting depth (top = current loop)
    pub loop_iterations: Vec<usize>,

    // THREAT[TM-DOS-018]: Nested loop multiplication
    // This counter never resets, tracking total iterations across all loops.
    /// Total loop iterations across all loops (never reset)
    pub total_loop_iterations: usize,

    /// Current command substitution nesting depth.
    pub subst_depth: usize,

    /// Current explicit subshell nesting depth.
    pub subshell_depth: usize,

    /// Current prompt expansion nesting depth (including descendant shells).
    pub prompt_depth: usize,

    // THREAT[TM-DOS-059]: Session-level cumulative counters.
    // These persist across exec() calls (never reset by reset_for_execution).
    /// Total commands across all exec() calls in this session.
    pub session_commands: u64,

    /// Number of exec() invocations in this session.
    pub session_exec_calls: u64,

    /// Shared atomic counters for forked child interpreters.
    shared: Arc<SharedCounters>,
}

impl Clone for ExecutionCounters {
    fn clone(&self) -> Self {
        let commands = self
            .commands
            .max(self.shared.commands.load(Ordering::Relaxed));
        let total_loop_iterations = self
            .total_loop_iterations
            .max(self.shared.total_loop_iterations.load(Ordering::Relaxed));
        let session_commands = self
            .session_commands
            .max(self.shared.session_commands.load(Ordering::Relaxed));
        Self {
            commands,
            function_depth: self.function_depth,
            loop_iterations: self.loop_iterations.clone(),
            total_loop_iterations,
            subst_depth: self.subst_depth,
            subshell_depth: self.subshell_depth,
            prompt_depth: self.prompt_depth,
            session_commands,
            session_exec_calls: self.session_exec_calls,
            shared: Arc::new(SharedCounters {
                commands: std::sync::atomic::AtomicUsize::new(commands),
                total_loop_iterations: std::sync::atomic::AtomicUsize::new(total_loop_iterations),
                session_commands: AtomicU64::new(session_commands),
            }),
        }
    }
}

impl ExecutionCounters {
    /// Create new counters
    pub fn new() -> Self {
        Self::default()
    }

    /// Fork counters for a background job, coproc, or streaming pipeline stage
    /// that shares cumulative command, total-loop, and session budgets with the
    /// parent interpreter.
    pub(crate) fn fork_shared(&self) -> Self {
        Self {
            commands: self
                .commands
                .max(self.shared.commands.load(Ordering::Relaxed)),
            function_depth: self.function_depth,
            loop_iterations: self.loop_iterations.clone(),
            total_loop_iterations: self
                .total_loop_iterations
                .max(self.shared.total_loop_iterations.load(Ordering::Relaxed)),
            subst_depth: self.subst_depth,
            subshell_depth: self.subshell_depth,
            prompt_depth: self.prompt_depth,
            session_commands: self
                .session_commands
                .max(self.shared.session_commands.load(Ordering::Relaxed)),
            session_exec_calls: self.session_exec_calls,
            shared: Arc::clone(&self.shared),
        }
    }

    /// Pull latest shared atomic counts into the local fields.
    pub(crate) fn sync_from_shared(&mut self) {
        self.commands = self
            .commands
            .max(self.shared.commands.load(Ordering::Relaxed));
        self.total_loop_iterations = self
            .total_loop_iterations
            .max(self.shared.total_loop_iterations.load(Ordering::Relaxed));
        self.session_commands = self
            .session_commands
            .max(self.shared.session_commands.load(Ordering::Relaxed));
    }

    /// Raise both local and shared session command counters to at least `count`.
    pub(crate) fn raise_session_commands(&mut self, count: u64) {
        self.session_commands = self.session_commands.max(count);
        self.shared
            .session_commands
            .fetch_max(self.session_commands, Ordering::Relaxed);
    }

    /// Reset counters for a new exec() invocation.
    /// Each exec() is a separate script and gets its own budget.
    /// This prevents a prior exec() from permanently poisoning the session.
    pub fn reset_for_execution(&mut self) {
        self.session_commands = self
            .session_commands
            .max(self.shared.session_commands.load(Ordering::Relaxed));
        self.commands = 0;
        self.shared.commands.store(0, Ordering::Relaxed);
        self.loop_iterations.clear();
        self.total_loop_iterations = 0;
        self.shared
            .total_loop_iterations
            .store(0, Ordering::Relaxed);
        // Recursion depths should already be 0 between
        // exec() calls, but reset defensively to avoid stuck state.
        self.function_depth = 0;
        self.subst_depth = 0;
        self.subshell_depth = 0;
        self.prompt_depth = 0;
    }

    /// Increment command counter, returns error if limit exceeded
    pub fn tick_command(&mut self, limits: &ExecutionLimits) -> Result<(), LimitExceeded> {
        // Fail point: test behavior when counter increment is corrupted
        #[cfg(feature = "failpoints")]
        fail_point!("limits::tick_command", |action| {
            match action.as_deref() {
                Some("skip_increment") => {
                    // Simulate counter not incrementing (potential bypass)
                    return Ok(());
                }
                Some("force_overflow") => {
                    // Simulate counter overflow
                    self.commands = usize::MAX;
                    self.shared.commands.store(usize::MAX, Ordering::Relaxed);
                    return Err(LimitExceeded::MaxCommands(limits.max_commands));
                }
                Some("corrupt_high") => {
                    // Simulate counter corruption to a high value
                    self.commands = limits.max_commands + 1;
                    self.shared
                        .commands
                        .store(limits.max_commands + 1, Ordering::Relaxed);
                }
                _ => {}
            }
            Ok(())
        });

        let shared_commands = self
            .shared
            .commands
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let shared_session_commands = self
            .shared
            .session_commands
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        self.commands = self.commands.saturating_add(1).max(shared_commands);
        self.session_commands = self
            .session_commands
            .saturating_add(1)
            .max(shared_session_commands);
        if self.commands > limits.max_commands {
            return Err(LimitExceeded::MaxCommands(limits.max_commands));
        }
        Ok(())
    }

    /// Check session-level limits. Called at exec() entry and during execution.
    pub fn check_session_limits(
        &self,
        session_limits: &SessionLimits,
    ) -> Result<(), LimitExceeded> {
        if self.session_exec_calls > session_limits.max_exec_calls {
            return Err(LimitExceeded::SessionMaxExecCalls(
                session_limits.max_exec_calls,
            ));
        }
        let session_commands = self
            .session_commands
            .max(self.shared.session_commands.load(Ordering::Relaxed));
        if session_commands > session_limits.max_total_commands {
            return Err(LimitExceeded::SessionMaxCommands(
                session_limits.max_total_commands,
            ));
        }
        Ok(())
    }

    /// Increment exec call counter for session tracking.
    pub fn tick_exec_call(&mut self) {
        self.session_exec_calls = self.session_exec_calls.saturating_add(1);
    }

    /// Increment loop iteration counter, returns error if limit exceeded
    pub fn tick_loop(&mut self, limits: &ExecutionLimits) -> Result<(), LimitExceeded> {
        // Fail point: test behavior when loop counter is corrupted
        #[cfg(feature = "failpoints")]
        fail_point!("limits::tick_loop", |action| {
            match action.as_deref() {
                Some("skip_check") => {
                    // Simulate limit check being bypassed
                    if let Some(current) = self.loop_iterations.last_mut() {
                        *current += 1;
                    }
                    return Ok(());
                }
                Some("reset_counter") => {
                    // Simulate counter being reset (infinite loop potential)
                    if let Some(current) = self.loop_iterations.last_mut() {
                        *current = 0;
                    }
                    return Ok(());
                }
                _ => {}
            }
            Ok(())
        });

        if self.loop_iterations.is_empty() {
            // Defensive fallback for direct tick_loop() calls outside loop helpers.
            self.loop_iterations.push(0);
        }
        let current = self
            .loop_iterations
            .last_mut()
            .expect("loop stack initialized above");
        *current += 1;
        let shared_total = self
            .shared
            .total_loop_iterations
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        self.total_loop_iterations = self
            .total_loop_iterations
            .saturating_add(1)
            .max(shared_total);
        if *current > limits.max_loop_iterations {
            return Err(LimitExceeded::MaxLoopIterations(limits.max_loop_iterations));
        }
        // THREAT[TM-DOS-018]: Check global cap to prevent nested loop multiplication
        if self.total_loop_iterations > limits.max_total_loop_iterations {
            return Err(LimitExceeded::MaxTotalLoopIterations(
                limits.max_total_loop_iterations,
            ));
        }
        Ok(())
    }

    /// Enter a new loop scope.
    pub fn enter_loop(&mut self) {
        self.loop_iterations.push(0);
    }

    /// Exit the current loop scope.
    pub fn exit_loop(&mut self) {
        self.loop_iterations.pop();
    }

    /// Push function call, returns error if depth exceeded
    pub fn push_function(&mut self, limits: &ExecutionLimits) -> Result<(), LimitExceeded> {
        // Fail point: test behavior when function depth tracking fails
        #[cfg(feature = "failpoints")]
        fail_point!("limits::push_function", |action| {
            match action.as_deref() {
                Some("skip_check") => {
                    // Simulate depth check being bypassed (stack overflow potential)
                    self.function_depth += 1;
                    return Ok(());
                }
                Some("corrupt_depth") => {
                    // Simulate depth counter corruption
                    self.function_depth = 0;
                    return Ok(());
                }
                _ => {}
            }
            Ok(())
        });

        // Check before incrementing so we don't leave invalid state on failure
        let max_depth = limits.max_function_depth.min(HARD_MAX_FUNCTION_DEPTH);
        if self.function_depth >= max_depth {
            return Err(LimitExceeded::MaxFunctionDepth(max_depth));
        }
        self.function_depth += 1;
        Ok(())
    }

    /// Pop function call
    pub fn pop_function(&mut self) {
        if self.function_depth > 0 {
            self.function_depth -= 1;
        }
    }

    /// Push command substitution, returns error if depth exceeded.
    /// THREAT[TM-DOS-088]: Command substitutions clone interpreter state,
    /// so their nesting depth must be bounded more tightly than functions.
    pub fn push_subst(&mut self, limits: &ExecutionLimits) -> Result<(), LimitExceeded> {
        if self.subst_depth >= limits.max_subst_depth {
            return Err(LimitExceeded::MaxSubstDepth(limits.max_subst_depth));
        }
        self.subst_depth += 1;
        Ok(())
    }

    /// Pop command substitution
    pub fn pop_subst(&mut self) {
        self.subst_depth = self.subst_depth.saturating_sub(1);
    }

    /// Push explicit subshell, returns error if depth exceeded.
    /// THREAT[TM-DOS-092]: Explicit subshells keep parent snapshots alive, so
    /// nesting must be bounded separately from parser AST depth.
    pub fn push_subshell(&mut self, limits: &ExecutionLimits) -> Result<(), LimitExceeded> {
        if self.subshell_depth >= limits.max_subshell_depth {
            return Err(LimitExceeded::MaxSubshellDepth(limits.max_subshell_depth));
        }
        self.subshell_depth += 1;
        Ok(())
    }

    /// Pop explicit subshell.
    pub fn pop_subshell(&mut self) {
        self.subshell_depth = self.subshell_depth.saturating_sub(1);
    }

    /// Enter a prompt reparse under the AST policy and native stack ceiling.
    pub(crate) fn push_prompt(&mut self, limits: &ExecutionLimits) -> Result<(), LimitExceeded> {
        let max_depth = limits.max_ast_depth.min(HARD_MAX_PROMPT_DEPTH);
        if self.prompt_depth >= max_depth {
            return Err(LimitExceeded::MaxPromptDepth(max_depth));
        }
        self.prompt_depth += 1;
        Ok(())
    }

    pub(crate) fn pop_prompt(&mut self) {
        self.prompt_depth = self.prompt_depth.saturating_sub(1);
    }
}

/// Error returned when a resource limit is exceeded
#[derive(Debug, Clone, thiserror::Error)]
pub enum LimitExceeded {
    #[error("execution budget exhausted: {0}")]
    ExecutionBudget(ExecutionBudgetExceeded),

    #[error("maximum command count exceeded ({0})")]
    MaxCommands(usize),

    #[error("maximum loop iterations exceeded ({0})")]
    MaxLoopIterations(usize),

    #[error("maximum total loop iterations exceeded ({0})")]
    MaxTotalLoopIterations(usize),

    #[error("maximum function depth exceeded ({0})")]
    MaxFunctionDepth(usize),

    #[error("maximum command substitution depth exceeded ({0})")]
    MaxSubstDepth(usize),

    #[error("maximum subshell depth exceeded ({0})")]
    MaxSubshellDepth(usize),

    #[error("maximum prompt expansion depth exceeded ({0})")]
    MaxPromptDepth(usize),
    #[error("maximum trap nesting depth exceeded ({0})")]
    MaxTrapDepth(usize),

    #[error("maximum concurrent jobs exceeded ({0})")]
    MaxConcurrentJobs(usize),

    #[error("maximum file descriptors exceeded ({0})")]
    MaxFileDescriptors(usize),

    #[error("execution timeout ({0:?})")]
    Timeout(Duration),

    #[error("parser timeout ({0:?})")]
    ParserTimeout(Duration),

    #[error("input too large ({0} bytes, max {1} bytes)")]
    InputTooLarge(usize, usize),

    #[error("AST nesting too deep ({0} levels, max {1})")]
    AstTooDeep(usize, usize),

    #[error("parser fuel exhausted ({0} operations, max {1})")]
    ParserExhausted(usize, usize),

    // Decision: name the host knob in the message. The cap spans the whole
    // Bash instance, so only the embedding host can lift it (new instance,
    // reset, or a higher `SessionLimits`); the script cannot.
    #[error(
        "session command limit exceeded ({0} total commands); raise the session limit (host setting) or start a new session"
    )]
    SessionMaxCommands(u64),

    #[error(
        "session exec() call limit exceeded ({0} calls); raise the session limit (host setting) or start a new session"
    )]
    SessionMaxExecCalls(u64),

    #[error("memory limit exceeded: {0}")]
    Memory(String),
}

/// The aggregate request resource that exhausted the shared budget.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecutionBudgetExceeded {
    #[error("work units ({used} used, max {limit})")]
    WorkUnits { used: u64, limit: u64 },
    #[error("aggregate input bytes ({used} used, max {limit})")]
    InputBytes { used: u64, limit: u64 },
    #[error("live intermediate bytes ({used} requested, max {limit})")]
    LiveBytes { used: u64, limit: u64 },
    #[error("deadline exceeded ({limit:?})")]
    Deadline { limit: Duration },
    #[error("cancelled")]
    Cancelled,
    #[error("request closed")]
    RequestClosed,
}

impl ExecutionBudgetExceeded {
    #[cfg(feature = "interop")]
    fn used(&self) -> u64 {
        match self {
            Self::WorkUnits { used, .. }
            | Self::InputBytes { used, .. }
            | Self::LiveBytes { used, .. } => *used,
            _ => 0,
        }
    }
}

/// Amounts of an [`ExecutionBudget`], used or left.
#[cfg(feature = "interop")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(C)]
pub struct BudgetUsage {
    /// Units of work, a total that only grows.
    pub work_units: u64,
    /// Bytes read, a total that only grows.
    pub input_bytes: u64,
    /// Bytes held in memory now.
    pub live_bytes: u64,
}

#[derive(Debug)]
struct ExecutionBudgetInner {
    max_work_units: u64,
    max_input_bytes: u64,
    max_live_bytes: u64,
    timeout: Duration,
    work_units: AtomicU64,
    input_bytes: AtomicU64,
    live_bytes: AtomicU64,
    work_bytes: AtomicU64,
    deadline: Option<Instant>,
    run_time: RunTime,
    cancelled: Arc<AtomicBool>,
    poisoned: Mutex<Option<ExecutionBudgetExceeded>>,
    closed: AtomicBool,
}

// THREAT[TM-DOS-096]: Nested and mixed subsystems must not receive fresh fuel.
// Mitigation: clones share monotonic counters and the first failure poisons all.
/// Non-resettable aggregate budget shared by every descendant of one request.
///
/// Cloning this value shares counters. Exceeding any ceiling poisons the whole
/// request so later pipeline stages, substitutions, and callbacks fail closed.
#[derive(Debug, Clone)]
pub struct ExecutionBudget {
    inner: Arc<ExecutionBudgetInner>,
}

impl ExecutionBudget {
    // Let established subsystem/top-level timers report their public error
    // first; this shared deadline is the fail-closed fallback for synchronous
    // work that cannot be pre-empted by Tokio.
    const DEADLINE_GRACE: Duration = Duration::from_millis(100);

    /// Create a request budget from configured limits and the interpreter's
    /// shared cancellation token.
    pub fn new(limits: &ExecutionLimits, cancelled: Arc<AtomicBool>) -> Self {
        Self::timed(limits, cancelled, RunTime::start())
    }

    /// [`new`](Self::new) for a request whose time is counted by `run_time`.
    pub(crate) fn timed(
        limits: &ExecutionLimits,
        cancelled: Arc<AtomicBool>,
        run_time: RunTime,
    ) -> Self {
        Self {
            inner: Arc::new(ExecutionBudgetInner {
                max_work_units: limits.max_work_units,
                max_input_bytes: limits.max_aggregate_input_bytes,
                max_live_bytes: limits.max_live_intermediate_bytes,
                timeout: limits.timeout,
                work_units: AtomicU64::new(0),
                input_bytes: AtomicU64::new(0),
                live_bytes: AtomicU64::new(0),
                work_bytes: AtomicU64::new(0),
                deadline: Instant::now()
                    .checked_add(limits.timeout)
                    .and_then(|deadline| deadline.checked_add(Self::DEADLINE_GRACE)),
                run_time,
                cancelled,
                poisoned: Mutex::new(None),
                closed: AtomicBool::new(false),
            }),
        }
    }

    fn failure(&self) -> Option<LimitExceeded> {
        self.inner
            .poisoned
            .lock()
            .expect("execution budget poison lock")
            .clone()
            .map(LimitExceeded::ExecutionBudget)
    }

    fn poison(&self, reason: ExecutionBudgetExceeded) -> LimitExceeded {
        let mut poisoned = self
            .inner
            .poisoned
            .lock()
            .expect("execution budget poison lock");
        let reason = poisoned.get_or_insert(reason).clone();
        LimitExceeded::ExecutionBudget(reason)
    }

    /// Fail if cancellation, deadline, or an earlier ceiling exhausted the request.
    pub fn check(&self) -> Result<(), LimitExceeded> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(LimitExceeded::ExecutionBudget(
                ExecutionBudgetExceeded::RequestClosed,
            ));
        }
        if let Some(err) = self.failure() {
            return Err(err);
        }
        if self.inner.cancelled.load(Ordering::Relaxed) {
            return Err(self.poison(ExecutionBudgetExceeded::Cancelled));
        }
        // The run time is asked only past the deadline: this check is hot.
        if self
            .inner
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            && self.inner.run_time.elapsed() >= self.inner.timeout
        {
            return Err(self.poison(ExecutionBudgetExceeded::Deadline {
                limit: self.inner.timeout,
            }));
        }
        Ok(())
    }

    /// Close this request on every return, cancellation, timeout, or unwind path.
    pub(crate) fn completion_guard(&self) -> ExecutionBudgetCompletionGuard {
        ExecutionBudgetCompletionGuard {
            budget: self.clone(),
        }
    }

    fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
    }

    /// Await request-owned async work while polling cancellation and rejecting
    /// results that arrive after the request boundary has closed.
    #[cfg(not(target_family = "wasm"))]
    pub async fn run<F>(&self, future: F) -> Result<F::Output, LimitExceeded>
    where
        F: std::future::Future,
    {
        self.check()?;
        tokio::pin!(future);
        let mut cancellation_poll = tokio::time::interval(Duration::from_millis(10));
        cancellation_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                output = &mut future => {
                    self.check()?;
                    return Ok(output);
                }
                _ = cancellation_poll.tick() => self.check()?,
            }
        }
    }

    /// wasm has no reliable timer driver; synchronous checkpoints still reject
    /// closed/cancelled work before and after the awaited operation.
    #[cfg(target_family = "wasm")]
    pub async fn run<F>(&self, future: F) -> Result<F::Output, LimitExceeded>
    where
        F: std::future::Future,
    {
        self.check()?;
        let output = future.await;
        self.check()?;
        Ok(output)
    }

    /// Consume aggregate work without wrapping or resetting.
    pub fn consume_work(&self, units: u64) -> Result<(), LimitExceeded> {
        self.check()?;
        if let Err(used) = reserve_atomic(&self.inner.work_units, units, self.inner.max_work_units)
        {
            return Err(self.poison(ExecutionBudgetExceeded::WorkUnits {
                used,
                limit: self.inner.max_work_units,
            }));
        }
        Ok(())
    }

    /// Monotonic work charged to this request so execution wrappers can report
    /// deltas without exposing host process metrics.
    pub(crate) fn work_units(&self) -> u64 {
        self.inner.work_units.load(Ordering::Relaxed)
    }

    /// The part of another binary's budget that is left for a command here.
    /// `None` counts without a limit.
    #[cfg(feature = "interop")]
    pub(crate) fn left(left: Option<BudgetUsage>, cancelled: Arc<AtomicBool>) -> Self {
        let left = left.unwrap_or(BudgetUsage {
            work_units: u64::MAX,
            input_bytes: u64::MAX,
            live_bytes: u64::MAX,
        });
        let limits = ExecutionLimits {
            max_work_units: left.work_units,
            max_aggregate_input_bytes: left.input_bytes,
            max_live_intermediate_bytes: left.live_bytes,
            timeout: Duration::MAX,
            ..Default::default()
        };
        Self::new(&limits, cancelled)
    }

    /// What was used so far, and is held now.
    #[cfg(feature = "interop")]
    pub(crate) fn usage(&self) -> BudgetUsage {
        // What broke a limit is not in the counters: say it, so that the
        // same limit breaks where this is reported.
        let broken = |of: fn(&ExecutionBudgetExceeded) -> Option<u64>| match self.failure() {
            Some(LimitExceeded::ExecutionBudget(e)) => of(&e).unwrap_or(0),
            _ => 0,
        };
        use ExecutionBudgetExceeded::{InputBytes, LiveBytes, WorkUnits};
        let count = |counter: &AtomicU64, broken: u64| counter.load(Ordering::Relaxed).max(broken);
        BudgetUsage {
            work_units: count(
                &self.inner.work_units,
                broken(|e| matches!(e, WorkUnits { .. }).then(|| e.used())),
            ),
            input_bytes: count(
                &self.inner.input_bytes,
                broken(|e| matches!(e, InputBytes { .. }).then(|| e.used())),
            ),
            live_bytes: count(
                &self.inner.live_bytes,
                broken(|e| matches!(e, LiveBytes { .. }).then(|| e.used())),
            ),
        }
    }

    /// What is left of each limit.
    #[cfg(feature = "interop")]
    pub(crate) fn remaining(&self) -> BudgetUsage {
        let used = self.usage();
        BudgetUsage {
            work_units: self.inner.max_work_units.saturating_sub(used.work_units),
            input_bytes: self.inner.max_input_bytes.saturating_sub(used.input_bytes),
            live_bytes: self.live_room(),
        }
    }

    /// Consume bytes read or materialized by a request consumer.
    pub fn consume_input(&self, bytes: usize) -> Result<(), LimitExceeded> {
        self.check()?;
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        if let Err(used) =
            reserve_atomic(&self.inner.input_bytes, bytes, self.inner.max_input_bytes)
        {
            return Err(self.poison(ExecutionBudgetExceeded::InputBytes {
                used,
                limit: self.inner.max_input_bytes,
            }));
        }
        Ok(())
    }

    /// Reserve live intermediate storage until the returned lease drops.
    pub fn lease_bytes(&self, bytes: usize) -> Result<ExecutionBudgetLease, LimitExceeded> {
        self.check()?;
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        if let Err(used) = self.reserve_live_bytes(bytes) {
            return Err(self.poison(ExecutionBudgetExceeded::LiveBytes {
                used,
                limit: self.inner.max_live_bytes,
            }));
        }
        Ok(ExecutionBudgetLease {
            budget: self.clone(),
            bytes,
        })
    }

    /// Live bytes still free under the ceiling (a snapshot; other leases
    /// may take them first, so a reservation can still fail).
    fn live_room(&self) -> u64 {
        self.inner
            .max_live_bytes
            .saturating_sub(self.inner.live_bytes.load(Ordering::Relaxed))
    }

    /// Geometric growth target `grown`, clipped to what the budget can still
    /// admit for a buffer already holding `held` leased bytes, but never
    /// below `required`. Doubling a buffer near the ceiling used to fail
    /// although the bytes themselves fit, halving what a collected input
    /// could hold (#3164). Spare capacity takes at most half of what is left:
    /// a loop's collected output that took all of it left its next command
    /// nothing to run with (#3203).
    pub(crate) fn affordable_growth(&self, held: u64, required: u64, grown: u64) -> u64 {
        let ceiling = held.saturating_add(self.live_room());
        grown.min(required.saturating_add(ceiling.saturating_sub(required) / 2))
    }

    fn reserve_live_bytes(&self, bytes: u64) -> Result<(), u64> {
        reserve_atomic(&self.inner.live_bytes, bytes, self.inner.max_live_bytes).map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn live_bytes_for_test(&self) -> u64 {
        self.inner.live_bytes.load(Ordering::Relaxed)
    }
}

fn reserve_atomic(counter: &AtomicU64, amount: u64, limit: u64) -> Result<u64, u64> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let Some(next) = current.checked_add(amount) else {
            return Err(u64::MAX);
        };
        if next > limit {
            return Err(next);
        }
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Ok(next),
            Err(observed) => current = observed,
        }
    }
}

/// How many times `max_live_intermediate_bytes` all [`WorkMemory`] may take.
const WORK_MEMORY_FACTOR: u64 = 4;

/// THREAT[TM-DOS-167]: what commands build from their input: parsed programs,
/// compiled regexes, lists of lines and words. These take many times the size
/// of the text, so a limit on the text does not bound them, and a limit per
/// command does not bound commands that run at the same time.
///
/// Unlike [`ExecutionBudgetLease`], running out fails one command and leaves
/// the request alive. Charge before building, from a count of the text
/// ([`count_lines`], [`count_tokens`]): afterwards the memory has been used.
#[derive(Debug, Default)]
pub(crate) struct WorkMemory {
    budget: Option<ExecutionBudget>,
    bytes: u64,
}

/// [`WorkMemory`] is full; holds the limit in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("memory limit ({0} bytes) exceeded")]
pub(crate) struct WorkMemoryExceeded(pub(crate) u64);

impl WorkMemory {
    /// Empty. Without a budget (outside an interpreter) it has no limit.
    pub(crate) fn new(budget: Option<ExecutionBudget>) -> Self {
        Self { budget, bytes: 0 }
    }

    pub(crate) fn grow(&mut self, bytes: usize) -> Result<(), WorkMemoryExceeded> {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        if let Some(budget) = &self.budget {
            let limit = budget
                .inner
                .max_live_bytes
                .saturating_mul(WORK_MEMORY_FACTOR);
            reserve_atomic(&budget.inner.work_bytes, bytes, limit)
                .map_err(|_| WorkMemoryExceeded(limit))?;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        Ok(())
    }

    /// Hold `bytes` in all, for storage that grows in small steps. Less than
    /// one step is not charged, which keeps ordinary commands off the counter.
    pub(crate) fn cover(&mut self, bytes: usize) -> Result<(), WorkMemoryExceeded> {
        const STEP: usize = 64 * 1024;
        let held = usize::try_from(self.bytes).unwrap_or(usize::MAX);
        if bytes <= held.max(STEP) {
            return Ok(());
        }
        self.grow((bytes - held).saturating_add(STEP))
    }
}

impl Drop for WorkMemory {
    fn drop(&mut self) {
        if let Some(budget) = &self.budget {
            budget
                .inner
                .work_bytes
                .fetch_sub(self.bytes, Ordering::Relaxed);
        }
    }
}

/// Lines of `text`, counting an unfinished last one.
pub(crate) fn count_lines(text: impl AsRef<[u8]>) -> usize {
    let newlines = text.as_ref().iter().filter(|b| **b == b'\n').count();
    newlines + 1
}

/// Words of `text` between blanks and newlines, at least one.
pub(crate) fn count_words(text: impl AsRef<[u8]>) -> usize {
    let text = text.as_ref();
    let starts = |at: usize| {
        !text[at].is_ascii_whitespace() && (at == 0 || text[at - 1].is_ascii_whitespace())
    };
    (0..text.len()).filter(|at| starts(*at)).count().max(1)
}

/// Upper bound on the tokens a parser can find in `text`: runs of word
/// characters, and every other character that is not a blank. Long literals
/// therefore cost little, and dense code is charged for each of its parts.
pub(crate) fn count_tokens(text: impl AsRef<[u8]>) -> usize {
    let mut in_word = false;
    let mut tokens = 1;
    for &byte in text.as_ref() {
        let word = byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80;
        tokens += usize::from(!matches!(byte, b' ' | b'\t' | b'\r') && !(word && in_word));
        in_word = word;
    }
    tokens
}

/// RAII lease for bytes held in a live/intermediate request buffer.
#[derive(Debug)]
pub struct ExecutionBudgetLease {
    budget: ExecutionBudget,
    bytes: u64,
}

impl ExecutionBudgetLease {
    /// Increase this live-storage reservation before growing its buffer.
    #[cfg(any(
        feature = "jq",
        feature = "python",
        feature = "typescript",
        feature = "interop"
    ))]
    pub(crate) fn grow(&mut self, additional: usize) -> Result<(), LimitExceeded> {
        self.budget.check()?;
        let additional = u64::try_from(additional).unwrap_or(u64::MAX);
        if let Err(used) = self.budget.reserve_live_bytes(additional) {
            return Err(self.budget.poison(ExecutionBudgetExceeded::LiveBytes {
                used,
                limit: self.budget.inner.max_live_bytes,
            }));
        }
        self.bytes = self.bytes.saturating_add(additional);
        Ok(())
    }
}

/// RAII request terminator. Its drop path is intentionally infallible.
pub(crate) struct ExecutionBudgetCompletionGuard {
    budget: ExecutionBudget,
}

impl Drop for ExecutionBudgetCompletionGuard {
    fn drop(&mut self) {
        self.budget.close();
    }
}

impl ExecutionBudgetLease {
    fn try_grow_to(&mut self, bytes: u64) -> Result<(), LimitExceeded> {
        self.budget.check()?;
        if bytes <= self.bytes {
            return Ok(());
        }
        let additional = bytes - self.bytes;
        if let Err(used) = self.budget.reserve_live_bytes(additional) {
            return Err(self.budget.poison(ExecutionBudgetExceeded::LiveBytes {
                used,
                limit: self.budget.inner.max_live_bytes,
            }));
        }
        self.bytes = bytes;
        Ok(())
    }

    /// Take over what `other` holds.
    pub(crate) fn merge(&mut self, mut other: Self) {
        self.bytes = self.bytes.saturating_add(std::mem::take(&mut other.bytes));
    }

    /// Give back `bytes` of it.
    pub(crate) fn release(&mut self, bytes: usize) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        self.shrink_to(self.bytes.saturating_sub(bytes));
    }

    /// Give back all but `bytes`, after part of the buffer was freed.
    pub(crate) fn release_down_to(&mut self, bytes: usize) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        self.shrink_to(bytes.min(self.bytes));
    }

    fn shrink_to(&mut self, bytes: u64) {
        debug_assert!(bytes <= self.bytes);
        let released = self.bytes - bytes;
        self.budget
            .inner
            .live_bytes
            .fetch_sub(released, Ordering::Relaxed);
        self.bytes = bytes;
    }
}

impl Drop for ExecutionBudgetLease {
    fn drop(&mut self) {
        self.budget
            .inner
            .live_bytes
            .fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

// THREAT[TM-DOS-103]: Untrusted lengths must be charged before heap growth.
// Mitigation: these owning builders acquire a live-byte lease before reserve,
// roll it back if allocation fails, and release it with the allocation owner.
/// A `Vec` whose capacity growth is admitted by an execution budget first.
#[derive(Debug)]
pub(crate) struct BudgetedVec<T> {
    inner: Vec<T>,
    lease: Option<ExecutionBudgetLease>,
}

/// Budget-aware byte buffer used by archive and compression streams.
pub(crate) type BudgetedBytes = BudgetedVec<u8>;

impl<T> BudgetedVec<T> {
    pub(crate) fn adopt(
        inner: Vec<T>,
        lease: Option<ExecutionBudgetLease>,
        budget: &ExecutionBudget,
    ) -> Result<Self, LimitExceeded> {
        let lease = match lease {
            Some(lease) => lease,
            None => {
                budget.lease_bytes(inner.capacity().saturating_mul(std::mem::size_of::<T>()))?
            }
        };
        Ok(Self {
            inner,
            lease: Some(lease),
        })
    }

    pub(crate) fn new(budget: Option<&ExecutionBudget>) -> Result<Self, LimitExceeded> {
        Ok(Self {
            inner: Vec::new(),
            lease: budget.map(|budget| budget.lease_bytes(0)).transpose()?,
        })
    }

    pub(crate) fn try_with_capacity(
        budget: Option<&ExecutionBudget>,
        capacity: usize,
    ) -> Result<Self, LimitExceeded> {
        let mut value = Self::new(budget)?;
        value.try_reserve_capacity(capacity)?;
        Ok(value)
    }

    fn capacity_bytes(capacity: usize) -> Result<u64, LimitExceeded> {
        capacity
            .checked_mul(std::mem::size_of::<T>())
            .and_then(|bytes| u64::try_from(bytes).ok())
            .ok_or_else(|| LimitExceeded::Memory("intermediate buffer size overflow".into()))
    }

    fn growth_capacity(&self, required: usize) -> Result<usize, LimitExceeded> {
        if required <= self.inner.capacity() {
            return Ok(self.inner.capacity());
        }
        self.inner
            .capacity()
            .checked_mul(2)
            .map(|grown| grown.max(required))
            .map(|grown| self.affordable(required, grown))
            .ok_or_else(|| LimitExceeded::Memory("intermediate buffer size overflow".into()))
    }

    /// Clip a growth target (in elements) to the budget's free room.
    fn affordable(&self, required: usize, grown: usize) -> usize {
        let Some(lease) = &self.lease else {
            return grown;
        };
        let size = std::mem::size_of::<T>().max(1) as u64;
        let bytes = lease.budget.affordable_growth(
            lease.bytes,
            (required as u64).saturating_mul(size),
            (grown as u64).saturating_mul(size),
        );
        usize::try_from(bytes / size).map_or(grown, |n| n.max(required))
    }

    fn try_reserve_capacity(&mut self, capacity: usize) -> Result<(), LimitExceeded> {
        if capacity <= self.inner.capacity() {
            if let Some(lease) = &self.lease {
                lease.budget.check()?;
            }
            return Ok(());
        }

        let previous_bytes = self.lease.as_ref().map_or(0, |lease| lease.bytes);
        let capacity_bytes = Self::capacity_bytes(capacity)?;
        if let Some(lease) = &mut self.lease {
            lease.try_grow_to(capacity_bytes)?;
        }

        let additional = capacity - self.inner.len();
        if self.inner.try_reserve_exact(additional).is_err() {
            if let Some(lease) = &mut self.lease {
                lease.shrink_to(previous_bytes);
            }
            return Err(LimitExceeded::Memory(
                "intermediate buffer allocation failed".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn try_push(&mut self, value: T) -> Result<(), LimitExceeded> {
        let required = self
            .inner
            .len()
            .checked_add(1)
            .ok_or_else(|| LimitExceeded::Memory("intermediate buffer size overflow".into()))?;
        let capacity = self.growth_capacity(required)?;
        self.try_reserve_capacity(capacity)?;
        self.inner.push(value);
        Ok(())
    }

    pub(crate) fn pop(&mut self) -> Option<T> {
        self.inner.pop()
    }

    pub(crate) fn truncate(&mut self, len: usize) {
        self.inner.truncate(len);
    }

    pub(crate) fn into_parts(self) -> (Vec<T>, Option<ExecutionBudgetLease>) {
        (self.inner, self.lease)
    }
}

impl<T: Clone> BudgetedVec<T> {
    pub(crate) fn try_extend_from_slice(&mut self, values: &[T]) -> Result<(), LimitExceeded> {
        self.try_extend_from_slice_with_limit(values, usize::MAX)
    }

    /// Bound logical length and geometric capacity before allocation.
    pub(crate) fn try_extend_from_slice_with_limit(
        &mut self,
        values: &[T],
        limit: usize,
    ) -> Result<(), LimitExceeded> {
        let required = self
            .inner
            .len()
            .checked_add(values.len())
            .ok_or_else(|| LimitExceeded::Memory("intermediate buffer size overflow".into()))?;
        if required > limit {
            return Err(LimitExceeded::Memory(
                "intermediate buffer size limit exceeded".into(),
            ));
        }
        let capacity = self.growth_capacity(required)?.min(limit);
        self.try_reserve_capacity(capacity)?;
        self.inner.extend_from_slice(values);
        Ok(())
    }
}

impl<T> std::ops::Deref for BudgetedVec<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T> std::ops::DerefMut for BudgetedVec<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl std::io::Write for BudgetedVec<u8> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.try_extend_from_slice(buf)
            .map_err(std::io::Error::other)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A `String` whose capacity growth is admitted by an execution budget first.
#[derive(Debug)]
pub(crate) struct BudgetedString {
    inner: String,
    lease: Option<ExecutionBudgetLease>,
}

impl BudgetedString {
    pub(crate) fn adopt(
        inner: String,
        lease: Option<ExecutionBudgetLease>,
        budget: &ExecutionBudget,
    ) -> Result<Self, LimitExceeded> {
        let lease = match lease {
            Some(lease) => lease,
            None => budget.lease_bytes(inner.capacity())?,
        };
        Ok(Self {
            inner,
            lease: Some(lease),
        })
    }

    /// Adopt existing storage without copying, retaining its capacity charge.
    pub(crate) fn try_from_string(
        inner: String,
        budget: Option<&ExecutionBudget>,
    ) -> Result<Self, LimitExceeded> {
        let lease = budget
            .map(|budget| budget.lease_bytes(inner.capacity()))
            .transpose()?;
        Ok(Self { inner, lease })
    }

    pub(crate) fn new(budget: Option<&ExecutionBudget>) -> Result<Self, LimitExceeded> {
        Ok(Self {
            inner: String::new(),
            lease: budget.map(|budget| budget.lease_bytes(0)).transpose()?,
        })
    }

    fn growth_capacity(&self, required: usize) -> Result<usize, LimitExceeded> {
        if required <= self.inner.capacity() {
            return Ok(self.inner.capacity());
        }
        self.inner
            .capacity()
            .checked_mul(2)
            .map(|grown| grown.max(required))
            .map(|grown| match &self.lease {
                Some(lease) => usize::try_from(lease.budget.affordable_growth(
                    lease.bytes,
                    required as u64,
                    grown as u64,
                ))
                .map_or(grown, |n| n.max(required)),
                None => grown,
            })
            .ok_or_else(|| LimitExceeded::Memory("intermediate string size overflow".into()))
    }

    fn try_reserve_capacity(&mut self, capacity: usize) -> Result<(), LimitExceeded> {
        if capacity <= self.inner.capacity() {
            if let Some(lease) = &self.lease {
                lease.budget.check()?;
            }
            return Ok(());
        }
        let capacity_bytes = u64::try_from(capacity)
            .map_err(|_| LimitExceeded::Memory("intermediate string size overflow".into()))?;
        let previous_bytes = self.lease.as_ref().map_or(0, |lease| lease.bytes);
        if let Some(lease) = &mut self.lease {
            lease.try_grow_to(capacity_bytes)?;
        }
        let additional = capacity - self.inner.len();
        if self.inner.try_reserve_exact(additional).is_err() {
            if let Some(lease) = &mut self.lease {
                lease.shrink_to(previous_bytes);
            }
            return Err(LimitExceeded::Memory(
                "intermediate string allocation failed".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn try_push_str(&mut self, value: &str) -> Result<(), LimitExceeded> {
        self.try_push_str_with_limit(value, usize::MAX)
    }

    /// Bound both logical size and geometric capacity growth before allocation.
    pub(crate) fn try_push_str_with_limit(
        &mut self,
        value: &str,
        limit: usize,
    ) -> Result<(), LimitExceeded> {
        let required = self
            .inner
            .len()
            .checked_add(value.len())
            .ok_or_else(|| LimitExceeded::Memory("intermediate string size overflow".into()))?;
        if required > limit {
            return Err(LimitExceeded::Memory(
                "intermediate string size limit exceeded".into(),
            ));
        }
        let capacity = self.growth_capacity(required)?.min(limit);
        self.try_reserve_capacity(capacity)?;
        self.inner.push_str(value);
        Ok(())
    }

    /// Append `value` as the last thing this string will hold: grows by
    /// exactly that, so no spare capacity stays charged.
    pub(crate) fn try_push_last(&mut self, value: char) -> Result<(), LimitExceeded> {
        let required = self.inner.len().saturating_add(value.len_utf8());
        self.try_reserve_capacity(required)?;
        self.inner.push(value);
        Ok(())
    }

    /// Append `value`, taking over its storage when this string is empty.
    pub(crate) fn try_push_owned(&mut self, value: String) -> Result<(), LimitExceeded> {
        if self.inner.is_empty() && value.capacity() > self.inner.capacity() {
            if let Some(lease) = &mut self.lease {
                lease.try_grow_to(u64::try_from(value.capacity()).unwrap_or(u64::MAX))?;
            }
            self.inner = value;
            return Ok(());
        }
        self.try_push_str(&value)
    }

    /// Put `head` in front of what is held, growing by exactly that.
    pub(crate) fn try_prepend(&mut self, head: &str) -> Result<(), LimitExceeded> {
        self.try_reserve_capacity(self.inner.len().saturating_add(head.len()))?;
        self.inner.insert_str(0, head);
        Ok(())
    }

    pub(crate) fn try_push(&mut self, value: char) -> Result<(), LimitExceeded> {
        let required = self
            .inner
            .len()
            .checked_add(value.len_utf8())
            .ok_or_else(|| LimitExceeded::Memory("intermediate string size overflow".into()))?;
        let capacity = self.growth_capacity(required)?;
        self.try_reserve_capacity(capacity)?;
        self.inner.push(value);
        Ok(())
    }

    pub(crate) fn into_parts(self) -> (String, Option<ExecutionBudgetLease>) {
        (self.inner, self.lease)
    }

    pub(crate) fn into_inner(self) -> String {
        self.inner
    }
}

impl std::ops::Deref for BudgetedString {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

// THREAT[TM-DOS-060]: Per-instance memory budget.
// Without limits, a script can create unbounded variables, arrays, and
// functions, consuming arbitrary heap memory and OOMing a multi-tenant process.

/// Default max variable count (scalar variables).
pub const DEFAULT_MAX_VARIABLE_COUNT: usize = 10_000;
/// Default max total variable bytes (keys + values).
pub const DEFAULT_MAX_TOTAL_VARIABLE_BYTES: usize = 10_000_000; // 10MB
/// Default max array entries (total across all indexed + associative arrays).
pub const DEFAULT_MAX_ARRAY_ENTRIES: usize = 100_000;
/// Default max function definitions.
pub const DEFAULT_MAX_FUNCTION_COUNT: usize = 1_000;
/// Default max total function body bytes (source text).
pub const DEFAULT_MAX_FUNCTION_BODY_BYTES: usize = 1_000_000; // 1MB

/// Memory limits for a Bash instance.
///
/// Controls the maximum amount of interpreter-level memory
/// (variables, arrays, functions) a single instance can consume. All shells of
/// a script that are alive at the same time share the limits: background jobs,
/// coprocs, pipeline stages and subshells. What a subshell inherits counts once;
/// the copies it may make of that data are capped at eight times
/// `max_total_variable_bytes` (at least 4 MB) for the instance. When the cap is
/// reached, `cmd &` fails with `fork: Cannot allocate memory`.
#[derive(Debug, Clone)]
pub struct MemoryLimits {
    /// Maximum number of scalar variables.
    pub max_variable_count: usize,
    /// Maximum total bytes across all variable keys + values.
    pub max_total_variable_bytes: usize,
    /// Maximum total entries across all indexed and associative arrays.
    pub max_array_entries: usize,
    /// Maximum number of function definitions.
    pub max_function_count: usize,
    /// Maximum total bytes of function body source text and retained definition
    /// filenames/metadata keys (charged per function, even for shared filenames).
    pub max_function_body_bytes: usize,
}

impl Default for MemoryLimits {
    fn default() -> Self {
        Self {
            max_variable_count: DEFAULT_MAX_VARIABLE_COUNT,
            max_total_variable_bytes: DEFAULT_MAX_TOTAL_VARIABLE_BYTES,
            max_array_entries: DEFAULT_MAX_ARRAY_ENTRIES,
            max_function_count: DEFAULT_MAX_FUNCTION_COUNT,
            max_function_body_bytes: DEFAULT_MAX_FUNCTION_BODY_BYTES,
        }
    }
}

impl MemoryLimits {
    /// Create new memory limits with defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set maximum variable count.
    /// A value of 0 is a valid strict limit that prevents variables.
    pub fn max_variable_count(mut self, count: usize) -> Self {
        self.max_variable_count = count;
        self
    }

    /// Set maximum total variable bytes.
    /// A value of 0 is a valid strict limit that prevents variable storage.
    pub fn max_total_variable_bytes(mut self, bytes: usize) -> Self {
        self.max_total_variable_bytes = bytes;
        self
    }

    /// Set maximum array entries.
    /// A value of 0 is a valid strict limit that prevents array entries.
    pub fn max_array_entries(mut self, count: usize) -> Self {
        self.max_array_entries = count;
        self
    }

    /// Set maximum function count.
    /// A value of 0 is a valid strict limit that prevents function definitions.
    pub fn max_function_count(mut self, count: usize) -> Self {
        self.max_function_count = count;
        self
    }

    /// Set maximum function source and definition-metadata bytes.
    /// A value of 0 is a valid strict limit that prevents function bodies.
    pub fn max_function_body_bytes(mut self, bytes: usize) -> Self {
        self.max_function_body_bytes = bytes;
        self
    }

    /// Create unlimited memory limits.
    pub fn unlimited() -> Self {
        Self {
            max_variable_count: usize::MAX,
            max_total_variable_bytes: usize::MAX,
            max_array_entries: usize::MAX,
            max_function_count: usize::MAX,
            max_function_body_bytes: usize::MAX,
        }
    }
}

/// Tracks approximate memory usage for budget enforcement.
#[derive(Debug, Clone, Default)]
pub struct MemoryBudget {
    /// Number of scalar variables (excluding internal markers).
    pub variable_count: usize,
    /// Total bytes in variable keys + values.
    pub variable_bytes: usize,
    /// Total entries across all arrays (indexed + associative).
    pub array_entries: usize,
    /// Total bytes in array keys + values (indexed + associative).
    ///
    /// THREAT[TM-DOS-114]: entries alone let a script park a few multi-megabyte
    /// values in an array and keep the host memory it wanted (#2462). Array
    /// contents are retained interpreter state exactly like scalars, so they
    /// share the `max_total_variable_bytes` ceiling with `variable_bytes`.
    pub array_bytes: usize,
    /// Number of function definitions.
    pub function_count: usize,
    /// Total bytes in function bodies and retained definition metadata.
    pub function_body_bytes: usize,
}

impl MemoryBudget {
    /// Check if adding a variable would exceed limits.
    pub fn check_variable_insert(
        &self,
        key_len: usize,
        value_len: usize,
        is_new: bool,
        old_key_len: usize,
        old_value_len: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        if is_new && self.variable_count >= limits.max_variable_count {
            return Err(LimitExceeded::Memory(format!(
                "variable count limit ({}) exceeded",
                limits.max_variable_count
            )));
        }
        let new_bytes = (self.retained_bytes() + key_len + value_len)
            .saturating_sub(old_key_len + old_value_len);
        if new_bytes > limits.max_total_variable_bytes {
            return Err(LimitExceeded::Memory(format!(
                "variable byte limit ({}) exceeded",
                limits.max_total_variable_bytes
            )));
        }
        Ok(())
    }

    /// Retained variable state: scalar keys/values plus array keys/values.
    /// Both share `max_total_variable_bytes`; see [`MemoryBudget::array_bytes`].
    fn retained_bytes(&self) -> usize {
        self.variable_bytes.saturating_add(self.array_bytes)
    }

    /// Check whether an array write fits the shared retained-byte ceiling.
    /// `removed_bytes` is what the write replaces, so a same-size overwrite is
    /// always admitted.
    pub fn check_array_bytes(
        &self,
        added_bytes: usize,
        removed_bytes: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        let new_bytes = self
            .retained_bytes()
            .saturating_add(added_bytes)
            .saturating_sub(removed_bytes);
        if new_bytes > limits.max_total_variable_bytes {
            return Err(LimitExceeded::Memory(format!(
                "variable byte limit ({}) exceeded",
                limits.max_total_variable_bytes
            )));
        }
        Ok(())
    }

    /// Record an array byte delta (call after a successful write).
    pub fn record_array_bytes(&mut self, added: usize, removed: usize) {
        self.array_bytes = self
            .array_bytes
            .saturating_add(added)
            .saturating_sub(removed);
    }

    /// Release array bytes on unset, replacement, or scope pop.
    pub fn release_array_bytes(&mut self, removed: usize) {
        self.array_bytes = self.array_bytes.saturating_sub(removed);
    }

    /// Record a variable insert (call after successful insert).
    pub fn record_variable_insert(
        &mut self,
        key_len: usize,
        value_len: usize,
        is_new: bool,
        old_key_len: usize,
        old_value_len: usize,
    ) {
        if is_new {
            self.variable_count += 1;
        }
        self.variable_bytes =
            (self.variable_bytes + key_len + value_len).saturating_sub(old_key_len + old_value_len);
    }

    /// Record a variable removal.
    pub fn record_variable_remove(&mut self, key_len: usize, value_len: usize) {
        self.variable_count = self.variable_count.saturating_sub(1);
        self.variable_bytes = self.variable_bytes.saturating_sub(key_len + value_len);
    }

    /// Check if adding array entries would exceed limits.
    pub fn check_array_entries(
        &self,
        additional: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        if self.array_entries + additional > limits.max_array_entries {
            return Err(LimitExceeded::Memory(format!(
                "array entry limit ({}) exceeded",
                limits.max_array_entries
            )));
        }
        Ok(())
    }

    /// Record array entry changes.
    pub fn record_array_insert(&mut self, added: usize) {
        self.array_entries += added;
    }

    /// Record array entry removal.
    pub fn record_array_remove(&mut self, removed: usize) {
        self.array_entries = self.array_entries.saturating_sub(removed);
    }

    /// Check if adding a function would exceed limits.
    pub fn check_function_insert(
        &self,
        body_bytes: usize,
        is_new: bool,
        old_body_bytes: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        if is_new && self.function_count >= limits.max_function_count {
            return Err(LimitExceeded::Memory(format!(
                "function count limit ({}) exceeded",
                limits.max_function_count
            )));
        }
        // saturating_sub mirrors record_function_insert: if accounting ever
        // drifts so old_body_bytes exceeds the running total (e.g. after a
        // snapshot restore recomputes sizes differently), the check must not
        // underflow-panic.
        let new_bytes = self
            .function_body_bytes
            .saturating_sub(old_body_bytes)
            .checked_add(body_bytes);
        let Some(new_bytes) = new_bytes else {
            return Err(LimitExceeded::Memory(
                "function byte accounting overflow".into(),
            ));
        };
        if new_bytes > limits.max_function_body_bytes {
            return Err(LimitExceeded::Memory(format!(
                "function body byte limit ({}) exceeded",
                limits.max_function_body_bytes
            )));
        }
        Ok(())
    }

    /// Record a function insert.
    pub fn record_function_insert(
        &mut self,
        body_bytes: usize,
        is_new: bool,
        old_body_bytes: usize,
    ) {
        if is_new {
            self.function_count += 1;
        }
        self.function_body_bytes = self
            .function_body_bytes
            .saturating_sub(old_body_bytes)
            .saturating_add(body_bytes);
    }

    /// Record a function removal.
    pub fn record_function_remove(&mut self, body_bytes: usize) {
        self.function_count = self.function_count.saturating_sub(1);
        self.function_body_bytes = self.function_body_bytes.saturating_sub(body_bytes);
    }

    /// Recompute budget from actual variable/array state.
    ///
    /// Used after `restore_shell_state` where the budget was not serialized
    /// alongside the snapshot. `is_internal` should return true for variable
    /// names that are internal markers (not user-visible).
    pub fn recompute_from_state<F>(
        variables: &std::collections::HashMap<String, String>,
        arrays: &std::collections::HashMap<String, std::collections::HashMap<usize, String>>,
        assoc_arrays: &std::collections::HashMap<String, std::collections::HashMap<String, String>>,
        function_count: usize,
        function_body_bytes: usize,
        is_internal: F,
    ) -> Self
    where
        F: Fn(&str) -> bool,
    {
        let mut budget = Self::default();
        for (k, v) in variables {
            if !is_internal(k) {
                budget.variable_count += 1;
                budget.variable_bytes += k.len() + v.len();
            }
        }
        for arr in arrays.values() {
            budget.array_entries += arr.len();
            budget.array_bytes += arr.values().map(String::len).sum::<usize>();
        }
        for arr in assoc_arrays.values() {
            budget.array_entries += arr.len();
            budget.array_bytes += arr.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>();
        }
        budget.function_count = function_count;
        budget.function_body_bytes = function_body_bytes;
        budget
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_memory_is_shared_and_given_back() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(250_000);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));
        let mut first = WorkMemory::new(Some(budget.clone()));
        let mut second = WorkMemory::new(Some(budget.clone()));
        first.grow(600_000).unwrap();
        assert_eq!(second.grow(400_001), Err(WorkMemoryExceeded(1_000_000)));
        // A refused charge takes nothing, and the request goes on.
        second.grow(400_000).unwrap();
        budget.check().unwrap();
        assert!(first.grow(usize::MAX).is_err());
        drop(first);
        second.grow(600_000).unwrap();
        drop(second);
        WorkMemory::new(Some(budget)).grow(1_000_000).unwrap();
        WorkMemory::new(None).grow(usize::MAX).unwrap();
    }

    #[test]
    fn work_memory_covers_a_growing_total() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(250_000);
        let mut memory = WorkMemory::new(Some(ExecutionBudget::new(
            &limits,
            Arc::new(AtomicBool::new(false)),
        )));
        memory.cover(60_000).unwrap();
        assert_eq!(memory.bytes, 0);
        memory.cover(100_000).unwrap();
        let held = memory.bytes;
        assert!(held >= 100_000);
        memory.cover(100_001).unwrap();
        assert_eq!(memory.bytes, held);
        assert!(memory.cover(1_000_001).is_err());
    }

    #[test]
    fn counts_of_text() {
        assert_eq!(count_lines(""), 1);
        assert_eq!(count_lines("a\nb\n"), 3);
        assert_eq!(count_words(""), 1);
        assert_eq!(count_words(" a  bc\nd "), 3);
        assert_eq!(count_tokens("long_name_1 = 'text'"), 1 + 5);
        assert_eq!(count_tokens("x=1;".repeat(100)), 1 + 400);
    }

    #[test]
    fn test_default_limits() {
        let limits = ExecutionLimits::default();
        assert_eq!(limits.max_work_units, 100_000_000);
        assert_eq!(limits.max_aggregate_input_bytes, 100_000_000);
        assert_eq!(limits.max_live_intermediate_bytes, 32_000_000);
        assert_eq!(limits.max_commands, 10_000);
        assert_eq!(limits.max_loop_iterations, 10_000);
        assert_eq!(limits.max_total_loop_iterations, 1_000_000);
        assert_eq!(limits.max_function_depth, DEFAULT_MAX_FUNCTION_DEPTH);
        assert_eq!(limits.timeout, Duration::from_secs(30));
        assert_eq!(limits.parser_timeout, Duration::from_secs(5));
        assert_eq!(limits.max_input_bytes, 10_000_000);
        assert_eq!(limits.max_ast_depth, 100);
        assert_eq!(limits.max_parser_operations, 100_000);
        assert_eq!(limits.max_stdout_bytes, 1_048_576);
        assert_eq!(limits.max_stderr_bytes, 1_048_576);
        assert_eq!(limits.max_subst_depth, 32);
        assert_eq!(limits.max_subshell_depth, 32);
        assert_eq!(limits.max_history_entries, 1_000);
        assert_eq!(limits.max_history_bytes, 1_048_576);
        assert_eq!(limits.max_history_output_bytes, 1_048_576);
        assert!(!limits.capture_final_env);
    }

    #[test]
    fn test_builder_pattern() {
        let limits = ExecutionLimits::new()
            .max_commands(100)
            .max_loop_iterations(50)
            .max_function_depth(10)
            .timeout(Duration::from_secs(5));

        assert_eq!(limits.max_commands, 100);
        assert_eq!(limits.max_loop_iterations, 50);
        assert_eq!(limits.max_function_depth, 10);
        assert_eq!(limits.timeout, Duration::from_secs(5));
    }

    #[test]
    fn test_command_counter() {
        let limits = ExecutionLimits::new().max_commands(5);
        let mut counters = ExecutionCounters::new();

        for _ in 0..5 {
            assert!(counters.tick_command(&limits).is_ok());
        }

        // 6th command should fail
        assert!(matches!(
            counters.tick_command(&limits),
            Err(LimitExceeded::MaxCommands(5))
        ));
    }

    #[test]
    fn test_command_counter_saturates_on_overflow() {
        let limits = ExecutionLimits::new().max_commands(5);
        let mut counters = ExecutionCounters::new();
        counters.commands = usize::MAX;
        counters.session_commands = u64::MAX;

        assert!(matches!(
            counters.tick_command(&limits),
            Err(LimitExceeded::MaxCommands(5))
        ));
        assert_eq!(counters.commands, usize::MAX);
        assert_eq!(counters.session_commands, u64::MAX);
    }

    #[test]
    fn test_exec_counter_saturates_on_overflow() {
        let mut counters = ExecutionCounters::new();
        counters.session_exec_calls = u64::MAX;

        counters.tick_exec_call();

        assert_eq!(counters.session_exec_calls, u64::MAX);
    }

    #[test]
    fn test_loop_counter() {
        let limits = ExecutionLimits::new().max_loop_iterations(3);
        let mut counters = ExecutionCounters::new();
        counters.enter_loop();

        for _ in 0..3 {
            assert!(counters.tick_loop(&limits).is_ok());
        }

        // 4th iteration should fail
        assert!(matches!(
            counters.tick_loop(&limits),
            Err(LimitExceeded::MaxLoopIterations(3))
        ));

        // New loop scope should reset current-loop count
        counters.exit_loop();
        counters.enter_loop();
        assert!(counters.tick_loop(&limits).is_ok());
    }

    #[test]
    fn test_total_loop_counter_accumulates() {
        let limits = ExecutionLimits::new()
            .max_loop_iterations(5)
            .max_total_loop_iterations(8);
        let mut counters = ExecutionCounters::new();
        counters.enter_loop();

        // First loop: 5 iterations (per-loop limit)
        for _ in 0..5 {
            assert!(counters.tick_loop(&limits).is_ok());
        }
        assert_eq!(counters.total_loop_iterations, 5);

        // New loop should reset current-loop counter
        counters.exit_loop();
        counters.enter_loop();
        assert_eq!(counters.loop_iterations.last().copied(), Some(0));
        // total_loop_iterations should NOT reset
        assert_eq!(counters.total_loop_iterations, 5);

        // Second loop: should fail after 3 more (total = 8 cap)
        assert!(counters.tick_loop(&limits).is_ok()); // total=6
        assert!(counters.tick_loop(&limits).is_ok()); // total=7
        assert!(counters.tick_loop(&limits).is_ok()); // total=8

        // 9th total iteration should fail
        assert!(matches!(
            counters.tick_loop(&limits),
            Err(LimitExceeded::MaxTotalLoopIterations(8))
        ));
    }

    #[test]
    fn test_nested_loops_track_independently() {
        let limits = ExecutionLimits::new().max_loop_iterations(2);
        let mut counters = ExecutionCounters::new();

        counters.enter_loop();
        assert!(counters.tick_loop(&limits).is_ok()); // outer=1

        counters.enter_loop();
        assert!(counters.tick_loop(&limits).is_ok()); // inner=1
        assert!(counters.tick_loop(&limits).is_ok()); // inner=2
        counters.exit_loop();

        assert!(counters.tick_loop(&limits).is_ok()); // outer=2 (still tracked)
        assert!(matches!(
            counters.tick_loop(&limits),
            Err(LimitExceeded::MaxLoopIterations(2))
        )); // outer=3 -> fail
    }

    #[test]
    fn function_depth_has_a_hard_stack_safety_ceiling() {
        let limits = ExecutionLimits::new().max_function_depth(1_000);
        let mut counters = ExecutionCounters::new();
        for _ in 0..HARD_MAX_FUNCTION_DEPTH {
            assert!(counters.push_function(&limits).is_ok());
        }
        assert!(matches!(
            counters.push_function(&limits),
            Err(LimitExceeded::MaxFunctionDepth(HARD_MAX_FUNCTION_DEPTH))
        ));
    }

    #[test]
    fn test_function_depth() {
        let limits = ExecutionLimits::new().max_function_depth(2);
        let mut counters = ExecutionCounters::new();

        assert!(counters.push_function(&limits).is_ok());
        assert!(counters.push_function(&limits).is_ok());

        // 3rd call should fail
        assert!(matches!(
            counters.push_function(&limits),
            Err(LimitExceeded::MaxFunctionDepth(2))
        ));

        // Pop and try again
        counters.pop_function();
        assert!(counters.push_function(&limits).is_ok());
    }

    #[test]
    fn test_subshell_depth() {
        let limits = ExecutionLimits::new().max_subshell_depth(2);
        let mut counters = ExecutionCounters::new();

        assert!(counters.push_subshell(&limits).is_ok());
        assert!(counters.push_subshell(&limits).is_ok());
        assert!(matches!(
            counters.push_subshell(&limits),
            Err(LimitExceeded::MaxSubshellDepth(2))
        ));

        counters.pop_subshell();
        assert!(counters.push_subshell(&limits).is_ok());
    }

    #[test]
    fn test_reset_for_execution() {
        let limits = ExecutionLimits::new().max_commands(5);
        let mut counters = ExecutionCounters::new();

        // Exhaust command budget
        for _ in 0..5 {
            counters.tick_command(&limits).unwrap();
        }
        assert!(counters.tick_command(&limits).is_err());

        // Also accumulate some loop/function state
        counters.loop_iterations = vec![42];
        counters.total_loop_iterations = 999;
        counters.function_depth = 3;
        counters.subst_depth = 2;
        counters.subshell_depth = 2;
        counters.prompt_depth = 2;

        // Reset should restore all counters
        counters.reset_for_execution();
        assert_eq!(counters.commands, 0);
        assert!(counters.loop_iterations.is_empty());
        assert_eq!(counters.total_loop_iterations, 0);
        assert_eq!(counters.function_depth, 0);
        assert_eq!(counters.subst_depth, 0);
        assert_eq!(counters.subshell_depth, 0);
        assert_eq!(counters.prompt_depth, 0);

        // Should be able to tick commands again
        assert!(counters.tick_command(&limits).is_ok());
    }

    #[test]
    fn test_zero_limit_is_strict_policy() {
        let limits = ExecutionLimits::cli()
            .max_work_units(0)
            .max_aggregate_input_bytes(0)
            .max_live_intermediate_bytes(0)
            .max_commands(0)
            .max_loop_iterations(0)
            .max_total_loop_iterations(0)
            .max_function_depth(0)
            .max_input_bytes(0)
            .max_ast_depth(0)
            .max_parser_operations(0)
            .max_stdout_bytes(0)
            .max_stderr_bytes(0)
            .max_subst_depth(0)
            .max_subshell_depth(0)
            .max_file_descriptors(0)
            .max_word_split_fields(0)
            .max_word_split_bytes(0);

        let defaults = ExecutionLimits::default();
        assert_eq!(limits.max_work_units, 0);
        assert_eq!(limits.max_aggregate_input_bytes, 0);
        assert_eq!(limits.max_live_intermediate_bytes, 0);
        assert_eq!(limits.max_commands, 0);
        assert_eq!(limits.max_loop_iterations, 0);
        assert_eq!(limits.max_total_loop_iterations, 0);
        assert_eq!(limits.max_function_depth, 0);
        assert_eq!(limits.max_input_bytes, 0);
        assert_eq!(limits.max_ast_depth, 0);
        assert_eq!(limits.max_parser_operations, 0);
        assert_eq!(limits.max_stdout_bytes, 0);
        assert_eq!(limits.max_stderr_bytes, 0);
        assert_eq!(limits.max_subst_depth, 0);
        assert_eq!(limits.max_subshell_depth, 0);
        assert_eq!(limits.max_file_descriptors, 0);
        assert_eq!(limits.max_word_split_fields, defaults.max_word_split_fields);
        assert_eq!(limits.max_word_split_bytes, defaults.max_word_split_bytes);
    }

    #[test]
    fn test_nonzero_limit_works() {
        let limits = ExecutionLimits::default()
            .max_work_units(11)
            .max_aggregate_input_bytes(12)
            .max_live_intermediate_bytes(13)
            .max_commands(5)
            .max_loop_iterations(7)
            .max_total_loop_iterations(42)
            .max_function_depth(3)
            .max_input_bytes(1024)
            .max_ast_depth(10)
            .max_parser_operations(500)
            .max_stdout_bytes(2048)
            .max_stderr_bytes(4096)
            .max_subst_depth(8)
            .max_subshell_depth(6)
            .max_file_descriptors(16)
            .max_word_split_fields(17)
            .max_word_split_bytes(18);

        assert_eq!(limits.max_work_units, 11);
        assert_eq!(limits.max_aggregate_input_bytes, 12);
        assert_eq!(limits.max_live_intermediate_bytes, 13);
        assert_eq!(limits.max_commands, 5);
        assert_eq!(limits.max_loop_iterations, 7);
        assert_eq!(limits.max_total_loop_iterations, 42);
        assert_eq!(limits.max_function_depth, 3);
        assert_eq!(limits.max_input_bytes, 1024);
        assert_eq!(limits.max_ast_depth, 10);
        assert_eq!(limits.max_parser_operations, 500);
        assert_eq!(limits.max_stdout_bytes, 2048);
        assert_eq!(limits.max_stderr_bytes, 4096);
        assert_eq!(limits.max_subst_depth, 8);
        assert_eq!(limits.max_subshell_depth, 6);
        assert_eq!(limits.max_file_descriptors, 16);
        assert_eq!(limits.max_word_split_fields, 17);
        assert_eq!(limits.max_word_split_bytes, 18);
    }

    #[test]
    fn test_session_limits_zero_is_strict_policy() {
        let limits = SessionLimits::unlimited()
            .max_total_commands(0)
            .max_exec_calls(0);

        assert_eq!(limits.max_total_commands, 0);
        assert_eq!(limits.max_exec_calls, 0);
    }

    #[test]
    fn test_memory_limits_zero_is_strict_policy() {
        let limits = MemoryLimits::unlimited()
            .max_variable_count(0)
            .max_total_variable_bytes(0)
            .max_array_entries(0)
            .max_function_count(0)
            .max_function_body_bytes(0);

        assert_eq!(limits.max_variable_count, 0);
        assert_eq!(limits.max_total_variable_bytes, 0);
        assert_eq!(limits.max_array_entries, 0);
        assert_eq!(limits.max_function_count, 0);
        assert_eq!(limits.max_function_body_bytes, 0);
    }

    #[test]
    fn execution_budget_poison_is_shared_and_non_resettable() {
        let limits = ExecutionLimits::new()
            .max_work_units(2)
            .max_aggregate_input_bytes(4);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));
        let descendant = budget.clone();

        budget.consume_work(2).unwrap();
        let first = descendant.consume_work(1).unwrap_err();
        assert!(matches!(
            first,
            LimitExceeded::ExecutionBudget(ExecutionBudgetExceeded::WorkUnits { .. })
        ));
        assert_eq!(
            budget.consume_input(1).unwrap_err().to_string(),
            first.to_string()
        );
    }

    #[test]
    fn function_budget_replacement_checks_final_size_without_overflow() {
        let mut budget = MemoryBudget {
            function_count: 1,
            function_body_bytes: usize::MAX,
            ..Default::default()
        };
        let limits = MemoryLimits::unlimited();
        assert!(budget.check_function_insert(1, true, 0, &limits).is_err());
        budget
            .check_function_insert(1, false, usize::MAX, &limits)
            .unwrap();
        budget.record_function_insert(1, false, usize::MAX);
        assert_eq!(budget.function_body_bytes, 1);
        assert_eq!(budget.function_count, 1);
    }

    #[test]
    fn execution_budget_live_leases_release_but_exhaustion_poisons() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(4);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));

        let lease = budget.lease_bytes(4).unwrap();
        let err = budget.lease_bytes(1).unwrap_err();
        assert!(matches!(
            err,
            LimitExceeded::ExecutionBudget(ExecutionBudgetExceeded::LiveBytes { .. })
        ));
        drop(lease);
        assert!(
            budget.lease_bytes(1).is_err(),
            "poison must survive lease release"
        );
    }

    #[test]
    fn execution_budget_observes_shared_cancellation() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let budget = ExecutionBudget::new(&ExecutionLimits::new(), cancelled.clone());
        cancelled.store(true, Ordering::Relaxed);

        assert!(matches!(
            budget.check(),
            Err(LimitExceeded::ExecutionBudget(
                ExecutionBudgetExceeded::Cancelled
            ))
        ));
    }

    #[test]
    fn request_completion_guard_closes_during_unwind() {
        let budget =
            ExecutionBudget::new(&ExecutionLimits::new(), Arc::new(AtomicBool::new(false)));
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _completion = budget.completion_guard();
            panic!("adversarial teardown");
        }));

        assert!(unwind.is_err());
        assert!(matches!(
            budget.check(),
            Err(LimitExceeded::ExecutionBudget(
                ExecutionBudgetExceeded::RequestClosed
            ))
        ));
    }

    #[test]
    fn execution_budget_counter_overflow_fails_without_wrapping() {
        let limits = ExecutionLimits::new().max_work_units(u64::MAX);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));

        budget.consume_work(u64::MAX).unwrap();
        assert!(matches!(
            budget.consume_work(1),
            Err(LimitExceeded::ExecutionBudget(
                ExecutionBudgetExceeded::WorkUnits {
                    used: u64::MAX,
                    limit: u64::MAX
                }
            ))
        ));
    }

    #[test]
    fn request_lease_releases_charge_on_drop() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(4);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));

        drop(budget.lease_bytes(4).unwrap());
        let replacement = budget.lease_bytes(4);
        assert!(replacement.is_ok(), "released charge must be reusable");
    }

    #[test]
    fn budgeted_vec_charges_before_growth_at_exact_boundary() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(4);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));
        let mut bytes = BudgetedVec::new(Some(&budget)).unwrap();

        bytes.try_extend_from_slice(b"1234").unwrap();
        assert_eq!(&*bytes, b"1234");
        // Out of room, doubling is clipped to the one byte required.
        assert!(matches!(
            bytes.try_push(b'5'),
            Err(LimitExceeded::ExecutionBudget(
                ExecutionBudgetExceeded::LiveBytes { used: 5, limit: 4 }
            ))
        ));
        assert_eq!(&*bytes, b"1234", "failed growth must not mutate");
    }

    #[test]
    fn budgeted_vec_length_cap_also_bounds_geometric_capacity() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(5);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));
        let mut bytes = BudgetedBytes::new(Some(&budget)).unwrap();
        bytes.try_extend_from_slice_with_limit(b"abc", 5).unwrap();
        bytes.try_extend_from_slice_with_limit(b"d", 5).unwrap();
        assert!((4..=5).contains(&budget.live_bytes_for_test()));
        assert!(bytes.try_extend_from_slice_with_limit(b"ef", 5).is_err());
        assert_eq!(&*bytes, b"abcd");
        assert!((4..=5).contains(&budget.live_bytes_for_test()));
        drop(bytes);
        assert_eq!(budget.live_bytes_for_test(), 0);
    }

    #[test]
    fn budgeted_vec_rejects_element_size_overflow_without_allocating() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(u64::MAX);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));

        let result = BudgetedVec::<u64>::try_with_capacity(Some(&budget), usize::MAX);
        assert!(matches!(result, Err(LimitExceeded::Memory(_))));
        assert_eq!(budget.live_bytes_for_test(), 0);
    }

    #[test]
    fn budgeted_vec_rolls_back_charge_when_allocator_rejects_reserve() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(u64::MAX);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));

        let result = BudgetedVec::<u8>::try_with_capacity(Some(&budget), usize::MAX);
        assert!(matches!(result, Err(LimitExceeded::Memory(_))));
        assert_eq!(budget.live_bytes_for_test(), 0);
        assert!(
            budget.lease_bytes(1).is_ok(),
            "allocation failure must not poison"
        );
    }

    #[test]
    fn budgeted_builders_release_on_drop_and_cancelled_growth() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(8);
        let budget = ExecutionBudget::new(&limits, cancelled.clone());
        let mut text = BudgetedString::new(Some(&budget)).unwrap();
        text.try_push_str("1234").unwrap();
        assert_eq!(budget.live_bytes_for_test(), 4);

        cancelled.store(true, Ordering::Relaxed);
        assert!(matches!(
            text.try_push_str("5"),
            Err(LimitExceeded::ExecutionBudget(
                ExecutionBudgetExceeded::Cancelled
            ))
        ));
        assert_eq!(budget.live_bytes_for_test(), 4);
        drop(text);
        assert_eq!(budget.live_bytes_for_test(), 0);
    }

    #[test]
    fn nested_budgeted_builders_share_aggregate_live_bytes() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(8);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));
        let mut outer = BudgetedVec::new(Some(&budget)).unwrap();
        let mut inner = BudgetedString::new(Some(&budget)).unwrap();

        outer.try_extend_from_slice(b"1234").unwrap();
        inner.try_push_str("5678").unwrap();
        assert_eq!(budget.live_bytes_for_test(), 8);
        assert!(inner.try_push('9').is_err());
        assert_eq!(budget.live_bytes_for_test(), 8);
        drop((outer, inner));
        assert_eq!(budget.live_bytes_for_test(), 0);
    }

    #[test]
    fn concurrent_leases_cannot_overcommit_live_budget() {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(8);
        let budget = ExecutionBudget::new(&limits, Arc::new(AtomicBool::new(false)));
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let mut handles = Vec::new();

        for _ in 0..2 {
            let budget = budget.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let lease = budget.lease_bytes(8);
                barrier.wait();
                lease
            }));
        }
        barrier.wait();
        barrier.wait();

        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        drop(results);
        assert_eq!(budget.live_bytes_for_test(), 0);
    }
}
