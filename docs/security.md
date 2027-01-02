# Security in Bashkit

Bashkit is a virtual Bash interpreter designed for safe, sandboxed script
execution. Security is a first-class concern, every design decision considers
what an untrusted script could do and how to prevent it.

This article gives a high-level overview. For the full threat model with
individual threat IDs and mitigation status, see the
[rustdoc threat model guide](https://docs.rs/bashkit/latest/bashkit/threat_model/index.html).

## Core security boundaries

| Boundary | What it does |
|----------|-------------|
| **Virtual filesystem** | Scripts run against an in-memory VFS. No real filesystem access by default. Path traversal (`../../../etc/passwd`) is normalised away. Symlinks are followed inside the VFS only: a target is always a VFS path, so a link can never reach the host. |
| **No process execution** | `bash -c` and virtual `exec` execute inside the interpreter. Background jobs (`&`) run concurrently under the shared job cap. |
| **Network allowlist** | HTTP/HTTPS only, pre-validated against an explicit host allowlist. No DNS resolution, no auto-redirect, no auto-decompression. |
| **Resource limits** | Configurable caps on commands, loop iterations, recursion depth, AST depth, timeouts, and parser operations prevent denial-of-service from malicious scripts. |
| **Filesystem limits** | Total bytes, per-file size, file count, path depth, and filename length are all capped to prevent storage exhaustion (zip bombs, tar bombs, recursive copies). |

Concurrent pipeline producers share `ExecutionLimits::max_background_jobs`
with background jobs, including nested work. All producer slots are admitted
before constructing the pipeline, and remain reserved until its producers
are released. Owned fork storage and producer futures count against
`max_live_intermediate_bytes` before allocation; construction also checks the
shared work budget, cancellation and deadline. The final stage needs no extra
job slot. Exceeding a limit returns a resource-limit error. Pipelines within
these budgets keep their streaming, isolation and `PIPESTATUS` behavior;
`concurrent_jobs(false)` uses sequential stages without producer slots.

Builtin file operands for `/dev/stdout`, `/dev/stderr`, `/dev/fd/1` and
`/dev/fd/2` share the request's `max_live_intermediate_bytes` budget.
Capture reserves capacity before each write or append and obeys
`max_stdout_bytes` / `max_stderr_bytes` before growth and combined collection.
Cached text and stdin copies are also admitted; collection retains its storage
charges through redirects and hooks. Every write checks work, cancellation
and deadlines. Refused admission returns a resource-limit error even when
output would be discarded by a redirect. Ordinary aliases and append/copy
semantics remain unchanged within the configured budgets.

Command-local file-input redirections reserve reported file sizes before
opening or reading, and admit cached text and descriptor copies before growth.
Both representations count toward `max_live_intermediate_bytes` and aggregate
input consumption. Storage charges survive with stdin; replacing a numbered
descriptor releases its old storage without resetting aggregate consumption.
Admission uses the original backend path for stat/open/read, preserving mounted
namespaces, symlink policy, and read-only diagnostics; auxiliary device-path
canonicalization does not require synthetic mount-parent entries.
Budget and cancellation errors abort the request, while ordinary missing-file
errors remain shell command failures. Custom filesystems must report reliable
read sizes; backend-internal allocations are still the backend's responsibility.

`dd conv=sync` checks its padded block length against the 64 MiB copy cap
before allocating or zero-filling. Copied payload capacity also counts against
`max_live_intermediate_bytes` until output handling completes, including when
output is discarded. Stdout cached text is admitted under the same budget.
Exceeding either limit returns a resource-limit error.

`pr` checks its 16 MiB output cap before appending headers, rows, margins,
newlines or form feeds. Repeated long headers cannot grow the output buffer past that cap.
Input dates are retained as timestamps, so long date formats are not copied
for every input, including empty files.
Input, row and output storage also share `max_live_intermediate_bytes`; work,
aggregate input, cancellation and deadline checks apply during pagination.
Exceeding a limit returns a resource-limit error. A subsequent host execution
can reuse the session with a fresh execution budget.

`od -w` / `od --width` accepts at most 65,536 bytes per row. Larger widths
fail before rendering, even with empty input. Numeric fields use at most eight
bytes of stack padding; output capacity is admitted against
`ExecutionLimits::max_live_intermediate_bytes` before fallible allocation.
This memory budget applies to pipelines and redirected output too.

Shell diagnostic names (`$0` or the current source file) show at most 1,024
UTF-8 bytes; the actual `$0` value is unchanged. Repeating a prefix across
builtin errors uses the shared live-memory and work budget before allocation,
including the cached text representation. A refused reservation aborts the
request before capture, streaming, or redirection; the next host execution
can reuse the shell with a fresh budget. Capture limits remain downstream so
command-local redirected diagnostics keep their full content when they fit
the memory budget. An outer redirect on a child-shell invocation receives
that child's already capped capture.

`fmt` reserves output capacity against `max_live_intermediate_bytes` before
allocation, including repeated indentation and prefixes. Generated bytes and
optimal-fit searches consume the shared work budget and check cancellation and
deadlines. Exceeding a budget returns a resource-limit error. Output within the
budget preserves its formatting through pipelines and file redirects, even
when it exceeds the stdout capture limit.

`join` preserves matching-row Cartesian products within the execution budget.
Input rows, keys and generated output reserve live-memory capacity before
allocation. Parsing, key grouping and every emitted field consume shared work
and check cancellation and deadlines. Budget failures abort the request with a
resource-limit error; a later host execution starts with a fresh budget. Stdout
capture limits remain downstream, so pipelines and redirects receive complete
join output when it fits the execution budget.

Make's `$(subst)` checks its exact replacement length against the remaining
4 MiB expansion allowance before constructing the result. Its generated
arguments, output and parent expansion buffers reserve capacity against
`max_live_intermediate_bytes` before growth. Expanded variable values retain
their storage leases until replacement or the end of the Make run; shared
parser views share the same storage. Matching and copying consume the request's
work budget and check cancellation and deadlines. Empty patterns and ordinary
Unicode substitution keep their existing behavior.

`cd` searches `CDPATH` one candidate at a time. Temporary path and
normalization storage is reserved against `max_live_intermediate_bytes`
before allocation. Searches also consume the shared work budget and check
cancellation and deadlines, including when every candidate is missing.

Arrays share the retained-variable byte budget and the session array-entry
limit. Replacing or clearing `mapfile` arrays releases their old charges, so
repeated reads do not consume capacity cumulatively. Entry or byte exhaustion
returns a resource-limit error; earlier admitted records may remain. A later
execution can recover by unsetting arrays to free capacity. `mapfile` rejects
interpreter-owned debug-stack arrays as destinations. `FUNCNAME` remains reserved
even after unset; Bash allows it to become an ordinary array in that case.

Indexed compound-array assignments expand values before evaluating subscripts.
Pending keys, values, fields and container capacity count against
`max_live_intermediate_bytes`, including repeated writes to the same index.
Exceeding that budget returns a resource-limit error even when the final array
would fit the retained-variable budget.

Command hash entries (`hash -p FILE NAME...` and automatic PATH lookups) charge
each retained name and pathname against the same live-byte budget before copying.
Entries that survive between executions count toward the next execution's budget.
Deleting, replacing, evicting or clearing entries releases their storage; subshells
share pathname storage while maintaining independent hash state. The table also
retains its 512-entry ceiling.

`MemoryLimits::max_function_body_bytes` also includes retained function-definition
filenames and metadata keys. Filename storage is shared; each function is charged
conservatively before insertion. An oversized `source` operand therefore fails
with a resource-limit error even when redundant slashes normalize to a short VFS
path. Redefinition replaces the charge, `unset` releases it, and subshell rollback
restores filenames together with functions. Executable child scripts discard
their own metadata on return. Functions and their admitted metadata
persist across executions; shell-state restore discards previous filenames because
the serialized state carries function source without definition filenames.

`MemoryLimits` cover the whole script. Background jobs, coprocesses, pipeline
stages and subshells that are alive at the same time share the limits on
variables, arrays and functions, and a shell gives its share back when it ends.
A subshell may copy the data it inherits. These copies are capped at eight times
`max_total_variable_bytes` (at least 4 MB) for the instance. Past that, `cmd &`
fails with `fork: Cannot allocate memory` and status 1, as in Bash when a fork
fails, and a pipeline or nested subshell ends the script with a resource-limit
error.

Parsed code takes more memory than its source, so it has a cap of its own: 48
times `max_function_body_bytes` (at least 16 MB, 48 MB by default) for all
functions, `eval`, `source`, `bash -c` and background jobs that are alive.

Commands also build data from their input: a parsed `sed` or `awk` program,
compiled patterns, a list of lines. All running commands of a call share one pool
for it, four times `max_live_intermediate_bytes` (128 MB by default). A command
that does not fit fails with `memory limit (128000000 bytes) exceeded`, and the
script goes on. Raise `max_live_intermediate_bytes` for larger inputs. Patterns of
`grep`, `rg`, `sed`, `awk`, `expr` and `jq` may have up to 250 KB.

Recursive `grep -R` skips directory symlinks that resolve to an ancestor and
reports `warning: recursive directory loop` (suppressed by `-s`). Separate
aliases of a non-ancestor directory remain searchable. Traversal uses the shared
execution work and deadline budget; file contents are admitted against aggregate
input and live intermediate limits and scanned one file at a time. `-q` stops
at the first match, before further traversal.

Tilde expansion (`~`, `~+`, `~-`, including repeated assignment prefixes after
`:`) checks `ExecutionLimits::max_live_intermediate_bytes` before growing its
output and charges copied bytes to `max_work_units`. Large directory values
cannot bypass these limits by expanding before variable insertion. A refused
expansion returns a resource-limit error; the next host execution receives a
fresh execution budget.
Syntax-error reports are limited to 1 KiB during construction, including an
explicit `[diagnostic truncated]` marker when text is omitted. This prevents
multiline unexpected tokens and long `bash -c` shell names from multiplying
host-memory usage before stderr capture. Ordinary short reports retain Bash's
text, line numbers, and exit status.

## Threat model

Prompt expansion (`${x@P}` and interactive prompts) shares the execution work,
aggregate-input, cancellation and deadline budgets. Recursive prompt reparses
stop at `min(max_ast_depth, 8)` with a resource-limit error, including cycles
through command substitutions. Raising the AST limit cannot remove this host
stack protection. Finite prompt expansion and `shopt -u promptvars` retain their
normal behavior within these limits.

Bashkit maintains a living threat model in [`knowledge/security/threat-model.md`](../knowledge/security/threat-model.md)
with stable threat IDs across these categories:

| Category | ID prefix | Examples |
|----------|-----------|----------|
| Denial of Service | `TM-DOS` | Resource exhaustion, infinite loops, parser bombs |
| Sandbox Escape | `TM-ESC` | Path traversal, real FS access, privilege escalation |
| Information Disclosure | `TM-INF` | Secret leakage, host info exposure, data exfiltration |
| Injection | `TM-INJ` | Command injection, variable namespace pollution |
| Network | `TM-NET` | DNS rebinding, allowlist bypass, response flooding |
| Multi-Tenant Isolation | `TM-ISO` | Cross-tenant data leaks |
| Internal Errors | `TM-INT` | Panics, error message information leaks |
| Git | `TM-GIT` | Repo access control, remote URL injection |
| Logging | `TM-LOG` | Sensitive data in logs, log injection |
| Python Sandbox | `TM-PY` | Monty resource limits, VFS bridge escapes |
| Unicode | `TM-UNI` | Byte-boundary panics, homoglyph attacks |

The full threat model, including mitigation status for each threat, is
published in the rustdoc:
[**bashkit::threat_model**](https://docs.rs/bashkit/latest/bashkit/threat_model/index.html).

## POSIX deviations for security

Bashkit intentionally deviates from POSIX where compliance would compromise
the sandbox. Key exclusions:

- **`exec`** runs a command in the virtual interpreter and ends the current script.
  Supported redirects apply to virtual file descriptors (`TM-ESC-005`).
- **`trap`**: handles shell events and self-sent virtual signals. Nested handlers share the function/source/child-shell depth budget (hard ceiling 16) plus a dedicated trap-nesting cap of 3 that trips first on small stacks; recursive signal delivery past either limit is skipped with a diagnostic and the first trip fails the exec with a resource-limit error
- **Real process spawning**: all subprocess commands stay within the virtual interpreter (`TM-ESC-015`)
- **`sudo`** has no privilege boundary to cross: it runs its command as the one
  sandbox user, so `sudo -u root id` still prints the sandbox uid and `sudo ls`
  succeeds without granting anything (`TM-ESC-009`). An agent can read a
  successful `sudo` as "it worked", which is true, but it never had more rights
  than without it.
- **`rm -r /`** refuses like GNU rm's default `--preserve-root` failsafe. `rm -rf
  /*` empties the sandbox, as in real bash; snapshot first if an agent's files
  matter ([snapshotting](./snapshotting.md)).

These decisions are documented in [`knowledge/operations/limitations.md`](../knowledge/operations/limitations.md).

## Security testing

Bashkit uses multiple layers of security testing:

**Threat model tests** in `threat_model_tests.rs` validate mitigations against
documented `TM-*` threats.

**Fail-point tests** in `security_failpoint_tests.rs` inject failures at specific
points to verify that the interpreter handles them safely. See the
[security testing strategy](../knowledge/security/security-testing.md).

**Network security tests** cover allowlist enforcement, URL validation,
timeouts, and response limits.

**Builtin error tests** check that the interpreter keeps panic messages,
stack traces, and memory addresses out of shell output.

**Logging security tests** check credential redaction and guard against log
injection.

**Fuzz testing**: Parser and lexer fuzzing to catch panics and unexpected
behaviour on malformed input.

**Differential tests**: Compare Bashkit output against real Bash to ensure
behaviour parity where expected, and confirm intentional divergences where
security requires it.

Arithmetic limits cover textual dollar expansion inside expressions.
Nested array subscripts share the enclosing expression's recursion and work
limits, including quoted arguments to `let`. Exceeding either limit returns
an arithmetic error; subsequent executions can reuse the session.
Expanded arithmetic expressions and associative-array keys are capped at 64 KiB.
Their buffers reserve capacity against `max_live_intermediate_bytes` before
allocation, including temporary copies of variable values. Each append charges
`max_work_units` and checks cancellation and the execution deadline. Shared-budget
exhaustion returns a resource-limit error rather than continuing the script;
subsequent executions start with a fresh request budget.

## Panic safety

All builtin commands are wrapped with `catch_unwind`. If a builtin panics, the
error is caught and converted to a sanitised error message, no stack traces, no
memory addresses, no real filesystem paths leak to the caller (`TM-INT-001`,
`TM-INT-002`).

## Reporting security issues

**Do not open a public GitHub issue for security vulnerabilities.**

Email: **security@everruns.com**

Please include a description of the vulnerability, steps to reproduce, and
potential impact. We acknowledge reports within 48 hours, provide an initial
assessment within 7 days, and target 30-day resolution for critical issues.

See [`SECURITY.md`](../SECURITY.md) for the full policy.

We appreciate responsible disclosure and acknowledge researchers who report
valid vulnerabilities (with permission).
