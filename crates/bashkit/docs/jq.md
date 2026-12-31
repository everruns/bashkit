# jq builtin

Bashkit ships an embedded `jq` JSON processor backed by [jaq] with a thin
compatibility shim layered on top. This guide documents which jq features
are supported so callers (and LLM agents that generate jq filters against
bashkit) can avoid surprises.

[jaq]: https://github.com/01mf02/jaq

## Experimental owned containers

Build with `--features experimental_jq` to opt into Bashkit's owned jq
container/resource boundary. This Cargo feature enables `jq`; it is disabled
by default and forwarded by the CLI, C API, Python, JavaScript, browser,
scripted-tool, benchmark and evaluation crates. It applies to both `jq` and
`yq`, which share the value runtime.

The experiment retains jaq's parser, evaluator, standard library and Bashkit's
jq compatibility shim. Array/object construction and mutation use an API that
checks nesting before attachment, admits storage before growth or copy-on-write,
and updates memory accounting and cached depth together. Collection builders
charge storage incrementally. The same memory, depth, output, timeout and
cancellation limits apply; conservative storage admission can reject a value
earlier than the existing implementation. Performance improvement is not
assumed. Untrusted filters still require unwinding builds or process isolation,
as described below. Disable the feature to return to the existing implementation.

Both backends poll the execution stop check during comparison, hashing,
containment, byte conversion and formatting, including shared generated trees.
That safety fix also applies when the experimental feature is disabled.

Native Linux, macOS and Windows CI runs both backends with both shell execution
modes against pinned jq 1.8.1. `just test-jq` runs the same local conformance
matrix, `just fuzz-jq` runs bounded fuzz smoke coverage, and `just bench-jq`
saves alternating benchmark comparisons and their raw estimates. The feature
also has property tests, sanitizer and Miri coverage. Package/browser test
artifacts exercise it in their instrumented configuration; release defaults
remain unchanged.

## Reported version

`jq --version` prints `jq-1.8`. Filters generated for stedfan/jq 1.7 and 1.8
are the intended target.

## Command-line flags

Implemented:

| Flag | Description |
|------|-------------|
| `-r`, `--raw-output` | Strings are written without quotes |
| `-R`, `--raw-input` | Each line of input becomes a JSON string |
| `-s`, `--slurp` | Read every input value into one array |
| `-n`, `--null-input` | Use `null` as the (single) input value |
| `-c`, `--compact-output` | One JSON value per line, no pretty-printing |
| `-S`, `--sort-keys` | Sort object keys recursively |
| `-e`, `--exit-status` | Set exit code based on the output |
| `-j` | Like `-r` but suppresses trailing newlines |
| `--tab` | Use tabs for indentation |
| `--indent N` | Indent with N spaces, 0..7 (default 2). `0` still pretty-prints — newlines, no leading spaces — so `-c` is the only way to get compact output |
| `-a`, `--ascii-output` | Escape non-ASCII characters as `\uXXXX` (strings stay quoted even with `-r`) |
| `--raw-output0` | Like `-r` with a NUL after each output; a string containing NUL is an error |
| `--seq` | Write RS (0x1e) before each output; RS separates input values |
| `--stream` | Feed each input as path events (`[path, leaf]`, `[path]`), as `tostream` does |
| `--arg name value` | Bind `$name` to a string |
| `--argjson name json` | Bind `$name` to a parsed JSON value |
| `-f FILE`, `--from-file FILE` | Read the filter from FILE (VFS); all positionals become input files |
| `-V`, `--version` | Print the version |
| `-h`, `--help` | Print help |
| Combined flags like `-snr` | Treated as the union of the individual flags |

`-c`, `--tab` and `--indent N` all choose the same thing — the output shape —
so the last one on the command line wins. `jq --indent 4 -c` is compact and
`jq -c --indent 4` is indented four spaces.

## Variables

| Variable | Behaviour |
|----------|-----------|
| `$ENV` | Bound to the shell environment as an object, same map as the `env` filter. (#1486) |
| `$name` | Variables defined with `--arg` / `--argjson` are passed through. |

## Notable filters

The full [jq stdlib] is mostly available via `jaq-std`. The compatibility
shim adds or overrides:

[jq stdlib]: https://jqlang.github.io/jq/manual/

| Filter | Notes |
|--------|-------|
| `env` | Reads from the shell env map (not the host process env), avoiding the unsafe `std::env::set_var` path. |
| `setpath(p; v)` | Bashkit ships a recursive definition because jaq's stdlib doesn't expose one. |
| `leaf_paths` | Defined as `paths(scalars)` since jaq's stdlib lacks it. |
| `match(re; flags)` / `match(re)` | Overridden to add `"name": null` to unnamed captures, matching jq output. |
| `scan(re; flags)` / `scan(re)` | Overridden so `scan` defaults to global ("g") matching, matching jq. |
| `input_filename` | Name of the file the current value came from (`null` for stdin). |
| `input_line_number` | Lines read so far, as jq counts them (jq reads a line at a time). |
| `input` / `inputs` | Pull from the same stream as the main loop; with `-n` the whole stream is theirs. `input` fails with `No more inputs` at the end. |
| Most other 1.7/1.8 stdlib filters | Forwarded from `jaq-std` (`getpath`, `paths`, `to_entries`, `group_by`, `ltrimstr`/`rtrimstr`, `splits`, `test`, `now`, `debug`, `limit`, etc.). |

## Numbers

Computed numbers print like jq: `pow(2;10)` is `1024`, `1e17*1` is `1e+17`,
`0.00001*1` is `1e-05`, NaN is `null` and infinities print as the largest
double. Input literals print as read until arithmetic changes them (`1.0`
stays `1.0`). Division by zero is an error, `%` truncates its operands to
integers, a fractional array index is truncated, and `gamma` is the log-gamma
function, all as in jq. Math and index errors use jq's wording, so
`try ("a"+1) catch .` gives `string ("a") and number (1) cannot be added`.

## Errors

Filter compile failures exit `3`. A runtime error is reported as
`jq: error (at FILE:LINE): ...` (`<stdin>`, or `<unknown>` under `-n`) and jq
moves on to the next input; the exit status follows the last input (`5` if
it failed). `error("msg")` prints `msg` unquoted, other values get jq's
`(not a string)` marker. Values before a JSON syntax error are processed,
then the error exits `5`. A file that cannot be opened prints
`Could not open file F: reason`, is skipped, and makes the exit status `2`.
With `-e` the last output decides: `1` for `null`/`false`, `4` when nothing
was output. Long error operands are summarised so failures
do not blow up an LLM context window, see
[#1485](https://github.com/everruns/bashkit/issues/1485).

## Resource limits

A filter cannot allocate without bound. Every live string, array and object
counts against `ExecutionLimits::max_live_intermediate_bytes` (32 MB by
default); growing past it fails before allocating with
`jq: error: value size limit (N bytes) exceeded` and exit 5, and `try` cannot
catch its way around it. Output is capped by `max_stdout_bytes`, and a filter
that loops without emitting (`until(false; .)`) stops at the execution timeout
with `jq: execution timed out`.

Values are limited to 100 nested arrays/objects, including values generated
inside a filter or parsed by `fromjson`. Exceeding this limit reports
`jq: error: value nesting depth limit (100) exceeded` with exit 5, even inside
`try ... catch`. This bounds native-stack use during traversal and cleanup;
raising the live-memory limit does not raise the nesting limit.

A program nests at most 2,000 levels (200 on WebAssembly); a longer one ends with
`jq: error: filter nesting limit (2000) exceeded` and exit 3. Each operator in a
chain is a level, so `[1, 2, 3, ...]` written out holds about 2,000 elements;
pass larger data as input or with `--argjson`. Recursion goes about 2,000 calls
deep (64 on WebAssembly) and then reports `jq: error: recursion limit (2000) exceeded`
with exit 5. A recursive call in tail position has no such limit, unless it
passes itself a filter that changes with each call, as `f(g | g)` does.

`--stream` produces path events directly from tokens without building a JSON
tree, sharing ancestor keys. Path, event and container storage obey the same
memory limit, and scanning checks work, cancellation and timeout limits even
with an `empty` filter. Ordinary `input`/`inputs` parse one top-level value at
a time. Input source text remains buffered by the filesystem interface.
`--slurp` retains values or events and can hit the memory limit on otherwise
small JSON input.

The limit counts real in-memory size, which is several times the JSON text:
a 5.6 MB array of 100,000 small objects fits the default, much larger inputs
need a larger `max_live_intermediate_bytes`.

## Location

`$__loc__` is `{"file":"<top-level>","line":N}`, N being the filter line it
appears on.

## Destructuring alternatives

`. as [$a, $b] ?// {a: $a} | ...` tries each pattern in turn, as in jq:
every variable named in any pattern is bound (null when its pattern did not
set it), and an error moves on to the next pattern.

## Messages and halt

`stderr`, `debug` and `halt_error` write to the jq command's stderr.
`halt` and `halt_error` end the jq command (not the shell or host) with
their exit code, skipping any remaining input.

## Known gaps

Bashkit's jq is intentionally minimal in places where the host model differs
from upstream jq:

- `paths |= empty` deletes one path after the other, so with several indices
  of one array use `del(paths)`, which finds all of them first.
- `--seq` reads RS as whitespace; jq's rules for abandoned text between
  separators are not reproduced.
- Exotic numeric formatting modes (`@base32`, `@base64d`, etc.) follow
  whatever `jaq-json` ships.

If you hit a missing builtin, please open an issue with the failing filter.

## See also

- [`compatibility_scorecard`](crate::compatibility_scorecard), overall
  builtin coverage table.
- [`threat_model`](crate::threat_model), security model for `jq` against
  malicious input.
