---
type: Interface Contract
title: Script Analysis
description: Static pre-execution introspection of a script for host permission gating and audit.
tags:
  - bashkit
  - api
  - security
  - permissions
---

# Script Analysis

## Status
Implemented

## Summary

`analyze()` parses a script and reports what it *statically* refers to,
command names, arguments, redirect targets, function definitions, and whether
the script hides work behind expansions. Hosts use it to decide, **before
executing anything**, whether a script needs user approval.

Available as `Bash::analyze` (Rust), `bash.analyze()` (Node), and
`Bash.analyze()` (Python). The same walker backs all three.

## Motivation

Embedders that put bashkit behind an LLM need a permission prompt: "the agent
wants to run `rm -rf /data`, allow?". Answering that requires knowing which
commands a script invokes before it runs. Without a first-class API, hosts
either regex the script text (wrong on quoting, pipelines, substitutions) or
depend on parser internals.

Observed in the wild: `mayneyao/eidos` forked the npm package to expose a raw
AST and reimplemented a walker (`extractCommandNames`, `findFirstCommand`,
`wordText`) to derive permission keys like `eidos:record:update`. That walker
is the API this contract replaces.

Deliberately **not** solved here: exposing the AST itself. The AST is an
internal parser type that changes with parser work; `ScriptAnalysis` is a
narrow, stable projection of it.

## Security posture

**`analyze()` is advisory. It is not a sandbox boundary.**

A script's effective behavior is only knowable at runtime. The contract
analysis does keep is **completeness**: every command the interpreter can
dispatch from a script is either reported in `commands` or makes the script
opaque (`is_opaque()`). It cannot name what a script computes, so it flags:

- dynamic dispatch, `$cmd foo`, `${arr[0]} foo`, `$(echo rm) -rf /`
- interpreter re-entry, `eval`, `source`, `.`, any nested `bash`/`sh` (inline
  `-c` text, a script file, or stdin), a script run by path (`./x.sh`), `make`
  recipes, `watch`, and `awk` programs that run commands (`system()`, pipes to
  or from a command, an indirect call `@f()`, `-f progfile`), as awk's own
  option and program parsers read them
- code stored as data: `trap ACTION SIG` (any action but `-`/empty), `alias
  NAME=…`, writes to prompt variables (`PS0`/`PS1`/`PS2`/`PS4`/`PROMPT_COMMAND`
  by assignment, `declare`, `read`, `printf -v`, `env PS4=… cmd`, `for`/`select`, `${PS4:=…}`,
  `declare -n ref=PS4`, …), `${x@P}`, and
  `compgen`/`complete -C`/`-F`, `mapfile -C` callbacks, a `compgen`/`complete`
  `-W` list that holds a substitution or is computed, and `fc -s`/`-e` (runs
  history)
- text the interpreter reparses: parameter-expansion operands
  (`${x:-$(cmd)}`, `${x/a/$(cmd)}`), read as they expand
  (`Interpreter::operand_as_expanded`) because their quotes change before they
  are parsed, and the subscript of an array read
  (`${m[$(cmd)]:-d}`, `${#m[$(cmd)]}`) are parsed and walked like any word;
  substitutions in arithmetic (`$(( ))`, `(( ))`, `for (( ))`, array
  subscripts in assignments, `declare 'a[$(cmd)]=1'`) and computed
  declaration names (`declare "$x"`, `declare a[$i]=1`) make the script
  dynamic, because the subscript is evaluated arithmetically and bashkit runs
  `$(…)` in it
- (`Bash::analyze` only) state from an earlier call on the same instance: a
  function or an alias defined before (an alias if `expand_aliases` is on or the
  script calls `shopt`; one of a keyword always counts then), a nameref, a
  prompt variable holding `$(…)`, a pending trap, or a command name that is no
  builtin and so can only resolve to a script file through `PATH`. A function
  of this name in the script explains the call only if it is surely defined by
  then (`Walker::reached_functions`): not for `command f`, `exec f`, or
  `f; f() { …; }`, a definition in an `if`, a subshell or another function,
  after a command on the same line for calls on later lines (an error abandons the line), or if
  the script has `unset f`
- a script that may trace (`set -x`, `set $opts`) and also writes a variable it
  does not name (a nameref, `read "$v"`, `printf "$opt" …`, `dotenv`): it could be `PS4`.
  Without tracing such a write runs nothing, so `local -n out=$1` alone stays
  transparent. `read -p "$prompt" a` and `printf "$fmt"` count as such writes.
  For `BuiltinContext::analyze` a shell that is tracing already may trace
- `~` as a whole word where an option, a name or a command could be: it is
  `$HOME`, which the script can set
- arguments built from variables, `rm "$target"` (reported as `null`)

Wrappers are **resolved**, not flagged. `builtin`, `command`, `exec`, `env`,
`timeout`, `nohup`, `nice`, `flock`, `sudo`, `busybox`, `stdbuf`, `xargs`, `find
-exec`/`-execdir`/`-ok`/`-okdir`, and `man` (which runs `NAME --help`) report
the command they run as its own `AnalyzedCommand` (same `context`, no
assignments), so an allowlist over `commands` covers `sudo rm`, and
`builtin eval` sets `has_interpreter_reentry`. The prefix wrappers use the
builtins' own argument parsers (`env_wrapped_command`,
`timeout_wrapped_command`, `runner_wrapped_command`, `xargs_wrapped_command`),
and `find` its own expression parser (`find::exec_commands`),
so analysis cannot drift from execution. A computed argument at or before the
wrapped command's name (`env $opt rm`, `timeout $t rm`, `xargs -I{} {}`)
makes the script dynamic: it could be an option, or split into several words.
`xargs` and `find` inner commands get a trailing/substituted `null` argument
for what stdin or the walk supplies, also where `-I` or `{}` replaces a word
that itself names a command (`xargs -I ls env ls`). `command_wrappers()` and
`COMMAND_WRAPPERS` stay published for hosts that inspect wrappers themselves;
`time` is absent by design (a keyword, so the timed command is already the
reported name).

Decision (2026-12, external report, TM-ESC-032): the earlier contract let
wrappers, traps and aliases analyze as ordinary commands and documented them
as a gap. `builtin eval …`, `command eval …`, `trap '…' EXIT`, aliases and
`${x@P}` then reported `isOpaque = false` while running arbitrary commands,
and `${x@P}` passed the documented `READ_ONLY` gate verbatim. Completeness is
now the contract, pinned by a differential test that records every dispatched
command (`analysis_opacity_security_tests`) and a proptest over wrapper ×
carrier × context combinations (`no_hidden_dispatch_through_wrappers`).
Erring toward opaque costs a host one prompt; erring the other way is a
bypass.

Two later reports needed three things at once (a quote, in an operand, in an
assignment), which lists that combine two things never drew.
`analysis_differential_tests::drawn_scripts_hide_nothing` composes them at
random, several levels deep.

Three more (#3289, #3291, #3292) had one command change what another one means:
a function defined too late to be called, a declared value that splits into one
more name, a runner that rewrites the words it runs. They were found from
outside, because every generated script varied the words of a single command and
CI drew the same scripts each time. `drawn_programs_hide_nothing` draws whole
programs, and a nightly run draws new ones. Against the code before those three
fixes it reports about 220 of 2,800 scripts, from all three groups.

**Decision: ask the parser that runs the command.** A second reader in
`analysis.rs` drifts from the first: awk (#3285) and `find -exec` (#3292) were
both such copies. A builtin that runs commands or writes variables exposes its
own option parser to analysis (`via_parser`, `find::exec_commands`). `command`,
`exec`, `builtin`, `trap`, `printf -v` and `man` are still read by hand there;
`Draw::any_command` gives these and the other builtins hostile words.

The API reports these as *unknown*, never as *safe*: a command whose name is
not statically determined has `name == null`, and the script-level
`has_dynamic_commands` / `has_interpreter_reentry` flags are set. A host that treats "no
recognized dangerous command" as "safe" without checking those flags builds a
bypassable gate.

Enforcement primitives remain: the builtin registry (a command that does not
exist cannot run, unless a `CommandResolver` is installed, see below),
`NetworkAllowlist`, the filesystem mount policy, and the `before_tool` hook,
which fires with the **resolved** command name at execution time. Recommended
pattern: `analyze()` for the pre-execution UX decision, `before_tool` for the
enforcement backstop.

Words are expanded before they are inspected, because expansion decides where
the wrapped command starts:

- **Braces** go through the interpreter's own expander
  (`brace_expand_word_within`), so `timeout {5,rm} f` reports `rm` and
  `rm {-rf,/d}` reports the arguments `-rf` and `/d`. One analysis expands at
  most 4096 words and 1 MiB; a word past that counts as computed.
- **Globs** become file names, which the script can create
  (`: > ./-exec; find . -exe? cmd ';'`), so a glob counts as computed wherever
  an argument is inspected. It is still reported as written in `args`. For
  `find` only a pattern whose literal ends fit an action or a terminator
  counts: `find src/* … -exec` stays transparent, `find * … -exec` does not.
- A redirect target that expands to several words or holds a glob has
  `path == null`.

### `CommandResolver` and the enumerable-name assumption

`BashBuilder::command_resolver` installs a last-chance resolver, consulted only
after every other dispatch route misses and immediately before the 127 path. It
grants no new capability, a resolver is embedder-supplied host code exactly
like a builtin passed to `BashBuilder::builtin`, which could already spawn
processes. What it changes is narrower and worth stating plainly:

- **The registry stops bounding the reachable name set.** "A command that does
  not exist cannot run" holds only while every name that reaches host code is
  registered. `Bash::builtin_names()` does not enumerate resolver-provided
  names, so a gate built on that list is incomplete once a resolver exists.
- **`before_tool` is unaffected.** Resolved commands dispatch through the same
  builtin path as every other builtin, so the hook fires with the resolved name
  and can cancel the call. The recommended pattern above holds unchanged.
  `command_resolver_tests::before_tool_veto_blocks_a_resolved_command` pins this.

A resolver that gates internally (returning `None` for names it will not run)
restores a closed set; that is the recommended shape when the embedder has a
policy to enforce.

Recorded as TM-ESC-032 in [Threat Model](../security/threat-model.md).

## Contract

### Entry points

| Language | Call | Returns |
|---|---|---|
| Rust | `bash.analyze(script)` / `analysis::analyze(script)` / `analysis::analyze_with_limits(script, depth, fuel)` | `Result<ScriptAnalysis>` |
| Rust (in a builtin) | `ctx.analyze(script)` on `BuiltinContext` | `Result<ScriptAnalysis>` |
| Node | `bash.analyze(script)` | `ScriptAnalysis` (throws on parse error) |
| Python | `bash.analyze(script)` | `ScriptAnalysis` (raises `BashError` on parse error) |

`Bash::analyze` uses the instance's configured parser limits; the free
functions use defaults. Analysis never executes anything and never mutates
the instance. The free functions are pure. `Bash::analyze` additionally
*reads* the instance's shell state (functions, aliases, traps, prompt
variables, registered builtins) to flag code an earlier call left behind;
it has no VFS or network access.

`BuiltinContext::analyze` is the same analysis from inside a running
builtin, against the live shell: that shell's parser limits and input cap,
and the functions, aliases, traps and prompt variables in effect at that
moment (including ones the running script just defined). Its result equals
`Bash::analyze` on the same shell state, so a builtin that plans a script and
a host gate that checks it agree. Both call one hidden-code check
(`SessionCode::hides_code` in the interpreter), so they cannot drift. Each
call charges `1 + len/1024` work units to the request budget (TM-DOS-096).
With no live shell (a context built outside dispatch) it errors rather than
falling back to a stateless analysis that would miss session code.

Decision (2026-12): only host code could call `analyze()`, so a `tools plan`
builtin had to analyze in a fresh shell and could disagree with the host gate
on the live one. A nameref left by an earlier call is treated as hidden code in
both paths, instead of following the reference: `for ref in PS4` can point it
at a prompt variable.

### `ScriptAnalysis`

| Field | Type | Meaning |
|---|---|---|
| `commands` | `AnalyzedCommand[]` | Every simple command found, in source order |
| `redirects` | `AnalyzedRedirect[]` | File redirect targets, in source order |
| `functions` | `string[]` | Function names defined by the script |
| `has_dynamic_commands` | `bool` | Some command name is not statically known |
| `has_command_substitution` | `bool` | Script contains `$(…)`, including inside arithmetic expansion, backticks, or process substitution |
| `has_interpreter_reentry` | `bool` | Script runs code analysis cannot see: `eval`/`source`/`.`/nested shell (also behind wrappers), a script by path, `make`, command-running `awk`, `trap` actions, alias definitions, prompt variables, `${x@P}`, completion callbacks, or (instance) earlier-call functions/aliases |
| `truncated` | `bool` | Node budget hit; lists are incomplete |

### `AnalyzedCommand`

| Field | Type | Meaning |
|---|---|---|
| `name` | `string \| null` | Command name if fully literal, else `null` |
| `args` | `(string \| null)[]` | One entry per argument; `null` when not fully literal |
| `context` | `CommandPlacement` | Where the command sits |
| `assignments` | `string[]` | Names of prefix assignments (`FOO=1 cmd`) |

`CommandPlacement` is `Direct` (runs when the script runs), `Substitution`
(inside `$(…)`, backticks, or process substitution), or `FunctionBody` (inside
a function definition, so it runs only if the function is called).

Rust exposes this enum as both `bashkit::CommandPlacement` and
`bashkit::analysis::CommandPlacement`. `CommandContext` is reserved for live
command handlers. The analysis field remains `context`, and its serialized
values remain `direct`, `substitution` and `function_body`.

### `AnalyzedRedirect`

| Field | Type | Meaning |
|---|---|---|
| `path` | `string \| null` | Target path if fully literal, else `null` |
| `mode` | `Read \| Write \| Append` | Access implied by the operator |

`>`, `>|`, `&>`, and `<>` (it may create the file) are `Write`; `>>` is `Append`; `<` is `Read`. Fd
duplications (`2>&1`), here-documents, and here-strings are not file targets and
are omitted.

### `AnalyzedUpload` (`ScriptAnalysis::file_uploads()`, bindings: `uploads`)

| Field | Type | Meaning |
|---|---|---|
| `command` | `string` | `curl`, `wget`, or `scp` |
| `option` | `string \| null` | Flag naming the file (`-d`, `-F`, `-T`, `--post-file`, ...); `null` for an `scp` source operand |
| `path` | `string \| null` | Local file if fully literal, else `null` |
| `context` | `CommandPlacement` | Where the command sits |

Local files a network command would read and send: `curl -d/--data/
--data-binary/--data-ascii/--json @f`, `--data-urlencode [name]@f`, `-F k=@f`
and `k=<f`, `-T f`; `wget --post-file`/`--body-file`; `scp` sources when the
last operand is `host:path`. Bundled short flags (`-sSd@f`) and command
wrappers (`sudo`, `env`, ...) are seen through. `@-`/`-` (stdin) and
`--data-raw` are skipped. A computed value reports `path: null` ("ask").

Decision: a derived method over `commands`, not a stored field, so the Rust
serde shape of `ScriptAnalysis` is unchanged; the bindings materialize it as
an `uploads` list. Prompted by an external review (2026-11-19) whose
`curl -d @/data/weather.csv … && rm -rf /data` example listed every argument
but did not single out the file being sent. Still advisory: the network
allowlist is the boundary.

### Decisions

- **Literal-or-null.** A word yields `Some(text)` only when every part is a
  literal. Partial reconstruction (`"/tmp/$x"` → `"/tmp/"`) is deliberately not
  offered: it reads as a path but is not one, which is exactly the trap this
  API exists to remove.
- **Substitutions are walked.** Commands inside `$(…)` and `<(…)` appear in
  `commands` with `context = Substitution`. `echo $(rm -rf /)` must not look
  like a bare `echo`. The parser stores arithmetic expansion as an expression
  string, so an embedded `$()` or backtick substitution cannot be walked from the AST; analysis instead
  sets both `has_command_substitution` and `has_dynamic_commands`, making the
  script opaque before runtime reparses and executes that substitution.
- **Function bodies are walked** and tagged, not skipped: a host that only
  wants what runs now filters on `context`, and a host that wants "everything
  this script could do" does not have to re-walk.
- **Flat list, source order.** No tree. Every consumer seen so far wants "the
  set of commands"; a tree would leak AST shape back into the public API.
- **Assignment-only commands** (`FOO=1`) report `name == null` with a
  non-empty `assignments` list and do **not** set `has_dynamic_commands`,
  nothing is hidden. `AnalyzedCommand::is_assignment_only()` (Rust) /
  `isAssignmentOnly` (Node) / `is_assignment_only` (Python) tells them apart
  from a genuinely unknown name.
- **Parse failure is an error, not an empty result.** An unparseable script
  must not analyze as "no commands"; hosts are expected to deny or prompt.
- **Node budget.** The walk stops after `MAX_ANALYSIS_NODES` (4096) recorded
  commands or redirects and sets `truncated`. Depth is already bounded by the
  parser (`HARD_MAX_AST_DEPTH` = 500) and total work by parser fuel.
  `truncated` means "incomplete" and hosts must treat it like a dynamic
  command.
- **Linear source validation.** The command-name provenance check indexes source
  character positions in one pass, then performs binary searches for each
  analyzed name. It never rescans a large source prefix per command
  (TM-DOS-107).

## Verification

- `crates/bashkit/src/analysis.rs`, unit tests for word extraction, each AST
  node kind, contexts, redirect modes, budget truncation, and single-pass
  source indexing for command-name validation.
- `crates/bashkit/tests/integration/script_analysis.rs`, end-to-end behavior,
  evasion cases (dynamic dispatch, eval, nested shells, nested substitution,
  function rebinding), reserved-control-byte and malformed literal-boundary
  analysis rejection, and the
  `before_tool` backstop pairing.
- `crates/bashkit/tests/integration/analysis_differential_tests.rs`, the
  generated guard that looks for gaps nobody has reported: it analyzes and runs
  more than 18,000 scripts (random programs, every command runner with each argument respelled,
  every expansion in every word position, all bash spec cases) and fails on a
  dispatched command that is neither named nor opaque. It also fails when a
  builtin starts to return an `ExecutionPlan` without being listed. Add new
  syntax and builtins to its tables.
- `Walker::walk_word_parts` matches every `WordPart` without a wildcard, so a
  new kind of expansion does not compile until analysis handles it.
- `crates/bashkit/tests/integration/builtin_analyze_tests.rs`,
  `BuiltinContext::analyze`: parity with `Bash::analyze` across session
  state, state created by the running script, limits, budget charge, and
  isolation between instances.
- `crates/bashkit/tests/proptest_security.rs`, invariants: never panics,
  command-name characters come from the source in order, respects the node
  budget, every dispatched command is reported for a transparent script, and
  runtime-resolved scripts are opaque. Quote removal, backtick syntax, and
  escapes can legitimately join multiple source spans; ANSI-C `$'...'` can
  decode characters absent from the source and is explicitly exempt.
- `crates/bashkit/fuzz/fuzz_targets/analyze_fuzz.rs`, libFuzzer target (in the
  `fuzz.yml` matrix) asserting the same ordered-name and budget invariants;
  malformed normalization syntax has deterministic parser regressions.
- `crates/bashkit-js/__test__/analyze.spec.ts` and
  `__test__/runtime-compat/analyze.mjs`, Node/Bun/Deno surface.
- `crates/bashkit-python/tests/test_analyze.py`, Python surface.
- `analysis::tests::{curl_*, wget_*, scp_*, dynamic_upload_*}`, upload
  extraction: flags, bundling, wrappers, stdin and inline-data negatives.
- `crates/bashkit/docs/script-analysis.md`, rustdoc guide, doctested.

## See also

- [Tool Contract](tool-contract.md)
- [Threat Model](../security/threat-model.md)
- [Testing Strategy](../operations/testing.md)
