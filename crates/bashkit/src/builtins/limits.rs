//! Centralized DoS / resource caps for individual builtins.
//!
//! These constants are referenced by the threat model (TM-DOS-*).
//! Keeping them in one place makes auditing easier: every adjustment
//! lands in a single file, so a reviewer can read all per-builtin
//! limits without grepping the tree.
//!
//! Tunable runtime limits that are part of a public config surface
//! (e.g. `PythonLimits`, `TypeScriptLimits`, `SqliteLimits`, ssh
//! defaults) live on their own config types and are intentionally
//! NOT mirrored here. So do caps that hosts may raise: `seq` and awk output
//! are `ExecutionLimits::{max_seq_lines, max_seq_output_bytes,
//! max_awk_output_bytes}`.

/// Max width/precision for printf-style format specifiers to prevent
/// memory exhaustion. Shared by `printf` and `awk`.
pub(crate) const MAX_FORMAT_WIDTH: usize = 10_000;

/// archive: cap on decompression expansion ratio (zip-bomb guard).
pub(crate) const ARCHIVE_MAX_DECOMPRESSION_RATIO: usize = 100;

/// expr, find, test: how deep parentheses and negations may nest. Their
/// evaluators recurse once per level.
pub(crate) const MAX_OPERAND_DEPTH: usize = 200;

/// awk: max parser recursion depth.
pub(crate) const AWK_MAX_PARSER_DEPTH: usize = 100;
/// awk: max comma-separated subscripts in one array key.
pub(crate) const AWK_MAX_MULTI_SUBSCRIPTS: usize = 100;
/// awk: max user-function call depth at runtime.
pub(crate) const AWK_MAX_CALL_DEPTH: usize = 64;
/// awk: max distinct output redirection targets per invocation.
pub(crate) const AWK_MAX_OUTPUT_TARGETS: usize = 1_024;
/// awk: max distinct files held open by `getline < file`.
pub(crate) const AWK_MAX_GETLINE_CACHED_FILES: usize = 100;
/// awk: max bytes read from one `getline < file` input.
pub(crate) const AWK_MAX_GETLINE_FILE_BYTES: usize = 10_000_000;
/// awk: max total bytes retained by all `getline < file` inputs.
pub(crate) const AWK_MAX_GETLINE_CACHE_BYTES: usize = 10_000_000;
/// awk: max bytes in one string value (concat, sub/gsub/gensub, sprintf,
/// rebuilt `$0`). THREAT[TM-DOS-110].
pub(crate) const AWK_MAX_STRING_BYTES: usize = 16 * 1024 * 1024;
/// awk: max field index for `$N = ...`. THREAT[TM-DOS-110].
pub(crate) const AWK_MAX_FIELD_INDEX: usize = 100_000;
/// awk: accounted per-entry overhead for a variable or array element.
pub(crate) const AWK_VARIABLE_OVERHEAD_BYTES: usize = 48;
/// Max compiled runtime regexes retained by one evaluator.
pub(crate) const RUNTIME_REGEX_CACHE_ENTRIES: usize = 64;
/// Max search-scratch heap retained between conditional regex queries.
/// Larger searches use the normal engine limits, then release their scratch.
pub(crate) const RUNTIME_REGEX_RETAINED_SCRATCH_BYTES: usize = 64 * 1024;

/// bc: largest `scale`, bounding what one short division can print.
pub(crate) const BC_MAX_SCALE: usize = 1024;
/// bc: max digits of a number, also inside a calculation. THREAT[TM-DOS-162].
pub(crate) const BC_MAX_DIGITS: usize = 100_000;
/// bc: max nesting of parentheses, unary signs and `^`. THREAT[TM-DOS-162].
pub(crate) const BC_MAX_NESTING: usize = 100;
/// bc: max bytes held by variables. THREAT[TM-DOS-162].
pub(crate) const BC_MAX_VARIABLE_BYTES: usize = 10_000_000;
/// bc: max output bytes per invocation. THREAT[TM-DOS-162].
pub(crate) const BC_MAX_OUTPUT_BYTES: usize = 10_000_000;

/// curl: max number of HTTP redirects to follow.
#[cfg(feature = "http_client")]
pub(crate) const CURL_MAX_REDIRECTS: u32 = 10;
/// wget: max number of HTTP redirects to follow, which is also GNU's default.
#[cfg(feature = "http_client")]
pub(crate) const WGET_MAX_REDIRECTS: u32 = 20;
/// curl: longest that all pauses of `--retry` may take together where no
/// execution deadline ends them.
#[cfg(feature = "http_client")]
// THREAT[TM-NET-041]
pub(crate) const CURL_MAX_RETRY_WAIT_SECONDS: u64 = 60;
/// curl: max aggregate request bytes for all data variants and multipart assembly.
#[cfg(feature = "http_client")]
pub(crate) const CURL_MAX_REQUEST_BODY_BYTES: usize = 10_000_000;

/// expand/unexpand: max accepted tab stop width.
pub(crate) const EXPAND_MAX_TAB_STOP: usize = 10_000;

/// dirs/pushd/popd: max entries on the directory stack.
pub(crate) const DIRSTACK_MAX_SIZE: usize = 4096;
/// dirs/pushd/popd: max UTF-8 bytes per restored directory-stack entry.
pub(crate) const DIRSTACK_MAX_ENTRY_BYTES: usize = 4096;

/// mktemp: max name-collision retries before giving up.
pub(crate) const MKTEMP_MAX_ATTEMPTS: usize = 64;

/// numfmt: total output / padding / precision cap.
pub(crate) const NUMFMT_MAX_OUTPUT_BYTES: usize = 1_048_576;

/// parallel: cap on Cartesian product expansion.
pub(crate) const PARALLEL_MAX_CARTESIAN_PRODUCT: usize = 100_000;

/// printf: max diagnostic message length.
pub(crate) const PRINTF_MAX_DIAG_CHARS: usize = 1_024;

/// retry: max retry attempts.
pub(crate) const RETRY_MAX_ATTEMPTS: u32 = 10_000;

/// sed: max group-nesting depth in `s` replacements.
pub(crate) const SED_MAX_GROUP_NESTING_DEPTH: usize = 128;

/// sed: max instructions executed for one input line, bounding `b`/`t` loops.
/// THREAT[TM-DOS]: sed scripts are untrusted text and `:a;ba` never terminates.
/// `:a;s/x/y/;ta` takes three per replacement, so this has to clear a long
/// line by a wide margin (#3228); work and time budgets bound the cost.
pub(crate) const SED_MAX_CYCLE_STEPS: usize = 100_000;

/// sleep: max sleep duration when `exec` has no deadline to end it.
pub(crate) const SLEEP_MAX_SECONDS: f64 = 60.0;

/// template: max template-expansion recursion depth.
pub(crate) const TEMPLATE_MAX_DEPTH: usize = 100;

/// timeout: max duration in seconds (5 minutes) when `exec` has no deadline.
pub(crate) const TIMEOUT_MAX_SECONDS: u64 = 300;

/// yes: max lines and total output bytes per invocation.
pub(crate) const YES_MAX_LINES: usize = 10_000;
pub(crate) const YES_MAX_OUTPUT_BYTES: usize = 1_048_576;

/// dd: max bytes one invocation moves (THREAT[TM-DOS-003]: `/dev/zero`
/// and `/dev/urandom` are unbounded sources).
pub(crate) const DD_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Result for a builtin that stopped early at one of the caps above.
///
/// Decision (#2446): reaching a cap is never silent. The output produced so
/// far is kept, stderr names the command and the cap, and the exit status is
/// 1, so scripts and agents cannot mistake a cut result for a complete one.
pub(crate) fn cap_exceeded(
    cmd: &str,
    stdout: impl Into<crate::StreamData>,
    what: &str,
    limit: impl std::fmt::Display,
) -> crate::interpreter::ExecResult {
    let mut result = crate::interpreter::ExecResult::err(
        format!("{cmd}: {what} limit ({limit}) exceeded; output truncated\n"),
        1,
    );
    result.stdout = stdout.into();
    result
}
