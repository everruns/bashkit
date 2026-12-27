---
type: Subsystem Design
title: Coreutils Argument Port
description: Code generation design for porting uutils clap arguments and uucore modules.
tags:
  - bashkit
  - builtins
  - codegen
---

# Coreutils argument-surface port

## Status
Active (`cat`, `ls`, `mktemp`, `od`, `readlink`, `realpath`, `shuf`, `stat`, `tac`, `tee`, `truncate`)

## Decision

Reuse uutils/coreutils' clap argument definitions in bashkit by **port-time
codegen**, not by depending on `uu_*` crates at runtime.

`crates/bashkit-coreutils-port/` is a small standalone binary that:

1. Parses `<uutils>/src/uu/<util>/src/<util>.rs` with `syn`, falling back to
   sibling `.rs` files (e.g. `ls/src/config.rs`) when `mod options` lives
   next to `<util>.rs`.
   Module-level `const`/`static` declarations are emitted at file scope so
   `uu_app()`'s bare-name references resolve (see "Bare-name constants").
2. Reads `<uutils>/src/uu/<util>/locales/en-US.ftl` for help/about strings.
3. Rewrites the `uu_app()` AST in place:
   - `translate!("k")` → `String::from("<value from ftl>")`
   - `[uucore::]<m>::<sub>::<item>` for a registered uucore clap-helper
     module → the item is inlined and the path flattened to bare
     `<item>` (see "Shared uucore clap helpers" below)
   - `uucore::crate_version!()` → `env!("CARGO_PKG_VERSION")`
   - `uucore::format_usage(x)` → local `format_usage` shim
   - `.help_template(uucore::localized_help_template(...))` and
     `uucore::clap_localization::configure_localized_command(cmd)` → elided
   - `ShortcutValueParser::new([…])` → `clap::builder::PossibleValuesParser::new([…])`
     (loses uucore's unambiguous-abbreviation behaviour; documented divergence)
   - `Arg::…env("FOO")…` → chain step elided AND harvested into a sidecar
     table (TM-INF-024). uutils attaches `.env(...)` to options like
     `TABSIZE`/`TIME_STYLE` so they pick up host process state; bashkit
     sandboxes scripts inside `ctx.env`, so the generated `<util>_command()`
     only consults argv. To preserve uutils' UX, codegen records each
     stripped `.env(...)` into `pub static <UTIL>_ENV_DEFAULTS:
     &[clap_env::EnvDefault]` next to the command builder, rows of
     `(arg_id, long, env_var, kind ∈ {Single, Bool, Multi})`. The shim
     `crate::builtins::clap_env::apply_env_defaults` reads the table plus
     the caller's `ctx.env` and synthesises `--<long> <value>` (or
     `--<long>` for `Bool`) into argv before `try_get_matches_from`,
     emulating clap's "argv > env > default" precedence, sourced from the
     sandbox, never `std::env`. Defence-in-depth: the workspace `clap` dep
     drops the `env` cargo feature,
     `builtins::tests::no_clap_env_in_generated_parsers` statically forbids
     runtime `.env(` calls in `generated/*.rs`, and
     `every_generated_parser_emits_env_defaults_table` enforces the uniform
     sidecar surface (every util emits the table, possibly empty).
     Per-builtin opt-in: a builtin chooses whether to wire through the shim,
     if it does, every uutils env-default auto-lights as that option's
     bashkit support lands.
4. Validates the rewritten `uu_app()` before emission: args mode accepts
   either a single tail clap `Command` builder expression, or the
   two-statement shape `let <ident> = Command::new(...)<chain>;
   <ident>.<method>(...)<chain>` where the `let` initializer is itself a
   Command::new chain and the tail's innermost receiver is the let-bound
   identifier (the shape that emerges after folding
   `configure_localized_command(cmd)` to `cmd`). Anything else, additional
   prefix statements, block expressions, loops, matches, async blocks,
   unsafe blocks, or a destructuring/let-else binding, is rejected before
   any generated Rust is written. This keeps third-party uutils source from
   smuggling arbitrary executable statements into `<util>_command()`
   (TM-INF-025). One rewrite runs first: a `let` behind
   `#[cfg(feature = "json")]`, as in upstream `ls` and `stat` since late 2026,
   is dropped, because bashkit does not port that feature. The list
   (`UNPORTED_FEATURES` in `args.rs`) names features one by one, so an unknown
   gate still aborts.
5. Emits `crates/bashkit/src/builtins/generated/<util>_args.rs` with a clean
   `pub fn <util>_command() -> clap::Command`.

## Bare-name constants

Utils with no `mod options` (mktemp, od, readlink, realpath) declare option
keys as module-level `const`/`static` and reference them bare from
`uu_app()` (`Arg::new(OPT_FOO)`). Those declarations are re-emitted at file
scope in the generated module so the bare names resolve unchanged.

Selection is the union of two rules:

- **Convention** — names beginning `OPT_` / `ARG_`, emitted whether or not
  `uu_app()` names them, so a key only a consumer reaches for still
  resolves.
- **Reachability** — any constant the ported clap definition actually
  references, under any name. Transitive (a constant defined in terms of
  another brings that one along) and it runs through the helpers inlined by
  `collect_referenced_items`, because a spliced function or `impl` body can
  name a constant too. Scoped to the same single level of helper inlining
  that actually reaches the output, so no constant is emitted for a helper
  that does not land in the generated file.

The convention rule alone was the original implementation, and it is only a
proxy for the reachability rule. Upstream outgrew it: od extracted its
`--strings` / `--width` defaults into
`const DEFAULT_MISSING_STRING_LENGTH` / `const DEFAULT_MISSING_WIDTH` and
used them as `.default_missing_value(...)`. Neither name matches the prefix
filter, so both were dropped, the generated file failed to compile with
E0425, and the weekly drift workflow (since removed) went red with no PR to show for it.
A constant the clap definition references is emitted because it is
referenced, not because of how it is spelled.

## Shared uucore clap helpers

Upstream factors options that several utilities agree on into
`uucore::<module>::<submodule>`. `--quoting-style` moved into
`uucore::quoting_style::parser` in uutils 6a7d199ed, which took `ls`
with it: `mod options` stopped defining `QUOTING_STYLE` and started
re-exporting it (`pub use quoting_style::parser::QUOTING_STYLE;`), and
the arg chain began calling
`quoting_style::parser::clap_quoting_argument()`. Generated `ls_args.rs`
then referenced `uucore`, which bashkit does not link, and the
2026-11-09 drift run went red.

Nothing in those helper bodies is uucore-specific — plain clap builders
plus `translate!()` help text — so they are **inlined at port time**
under the same rewrite rules as `uu_app()` itself:

- `const`/`static` items are spliced in where `mod options` re-exported
  them, keeping the re-export's visibility, so `options::QUOTING_STYLE`
  and the `use options::*` glob both keep resolving.
- Clap-builder functions are emitted at file root and call sites are
  flattened from `[uucore::]<m>::<sub>::<item>` to bare `<item>`.
  Flattening matches that shape **exactly**: a deeper path names
  something inside an inlinable item, which resolution refuses, and
  half-flattening it would leave a `<mid>::<item>` nothing resolved.
- The bare `use uucore::<module>;` that brought the module into scope is
  dropped.
- `translate!()` keys in helper bodies resolve against **uucore's**
  locales (`src/uucore/locales/en-US.ftl`), not the utility's.

Inlining rather than vendoring the whole uucore module keeps the
generated parser standalone and leaves the emitted arg equivalent to the
hand-rolled one it replaced upstream. The only user-visible change from
the `ls` move was the help text losing its trailing period, which is
upstream's own wording.

`CLAP_HELPER_MODULES` in `args.rs` is an **allowlist**, for the same
reason `uu_app()` has a shape validator (TM-INF-025): third-party uutils
source must not be able to pull arbitrary uucore code into a generated
parser just by naming it. An unregistered path is left untouched and
surfaces as a bashkit compile error. Within a registered module, only
these shapes inline, and anything else aborts the port:

- a `const`/`static` whose value is a literal, and not `static mut`;
- a non-generic, nullary, non-`async` function with no safety qualifier,
  returning clap `Arg` or `Command`, whose body is a single tail
  expression.

A `#[cfg]` on a candidate item also aborts: resolving it would need
cargo feature evaluation the port does not do, so taking the body
unconditionally could silently port the wrong one.

Because a definition is spliced in under **its own** ident, only a plain
`use path::ITEM;` can be inlined. A rename (`use path::ITEM as ALIAS;`)
or a glob (`use path::*;`) binds call sites to a name the port never
defines, so both abort rather than emit a generated parser that
references an undefined ident.

Adding a module is one `CLAP_HELPER_MODULES` entry naming its source
file and ftl sources.

## Per-invocation cost: cache a *built* `Command`

`<util>_command()` is codegen output, so calling it per invocation rebuilt the
whole arg tree on every `cat`/`ls`/`stat` in a script loop. Benchmarked
(`cargo bench --bench builtin_args`, results under
`crates/bashkit/benches/results/`): clap accounts for ~10 µs of a 14 µs `cat`
invocation and ~73% of a 60 µs `ls` invocation.

The naive fix does not work. Construction is only ~1.1 µs of `cat`'s 7.3 µs
clap round trip, and `Command::clone()` (0.83 µs) is not meaningfully cheaper
than rebuilding — a `LazyLock<Command>` + clone prototype measured as a
regression. **Parsing dominates**, and most of it is clap's `_build_self`
(group resolution, setting propagation, arg indexing), which clap skips when
the `Built` flag is already set.

So `builtins::clap_cache::cached_command!` caches a `Command` that has had
`GNU_HELP_TEMPLATE` applied and `Command::build()` called on it, and hands out
clones. Clones inherit `Built`, so each invocation pays only matching: −11% for
`cat`, −20% for `ls` on the clap portion; −15% end-to-end for `ls`.

Constraints this encodes:

- `help_template` must be applied **before** `build()`, so the macro owns both
  steps rather than leaving the template to callers. `GNU_HELP_TEMPLATE` is
  therefore defined once in `clap_cache`, not repeated per builtin.
- The gain scales with arg-surface size. Small surfaces (`cat`, `tac`) gain
  little; the cache is uniform across all 11 ports for consistency, not because
  each one needs it.
- `apply_env_defaults` (TM-INF-024) rewrites argv, never the `Command`, so it
  composes with the cache unchanged.

`builtins::clap_cache::tests` guards the shortcut: a cached command must parse
identically to a fresh one, stay reusable after a parse error, and still render
the GNU help layout. `benches/builtin_args.rs` is the perf guard.

bashkit's `Builtin::execute` calls `<util>_command().try_get_matches_from(...)`
and implements behaviour against the VFS. `clap` is an unconditional
dependency, no feature flag for the ported path or the `ClapBuiltin` trait.
Help template is overridden in the calling builtin (e.g. `cat.rs`) to put the
`Usage:` line first, matching GNU layout.

## Rationale

The uu_* crates expose `uu_app()` as their canonical clap definition, but
they hardcode `std::fs` / `io::stdin()` / `io::stdout()` (incompatible with
VFS), are sync (incompatible with tokio-async builtins), resolve help
strings through Fluent at runtime, and pull `rustix` / `winapi-util`
(hostile to WASM).

A runtime dep would force Fluent init and locale bundles into bashkit. A
`build.rs` would either vendor uutils as a submodule or fetch during every
clean build, both violate bashkit norms (build does not fetch; generated
artifacts are not in `target/`). Codegen via a binary, with output
committed, gives reviewability, grep-ability, and predictable build times,
at the cost of re-running the recipe on every uutils bump (drift sync below).

## Verification

Regenerate with `just regen-coreutils-args` (clones/updates the uutils
checkout, checks out the pin, regenerates every ported util). Spec tests:
`tests/spec_cases/bash/cat.test.sh`, `textrev.test.sh`, `help-flag.test.sh`.

## Scaling

Per new utility:

1. `just regen-coreutils-args` (extend the recipe's for-loop with the util).
2. Add `pub mod <util>_args;` to `crates/bashkit/src/builtins/generated/mod.rs`.
3. In the matching builtin, replace handwritten parsing with
   `<util>_command().try_get_matches_from(...)`.

The tool handles every uutils utility whose `uu_app()` follows the common
shape (`Command::new(...)` chain, `mod options`, flat `en-US.ftl`). Ports
needing bespoke transforms (no `mod options`, Fluent placables/selectors)
fail with an `unresolved translate!()` error rather than emitting
silently-wrong code.

## Verification, Differential tests

The args workflow only catches **flag-signature drift**; it cannot see
**body drift** (semantic divergence inside `cat.rs` / `textrev.rs` vs
GNU/uutils). `crates/bashkit/tests/integration/coreutils_differential_tests.rs`
closes that gap: per fixture row it runs the same `<util> <args>` (same
stdin, same input files) through bashkit and the matching uutils binary,
asserting byte-equal stdout + exit-code parity. The corpus also covers consumers
of vendored uucore modules, such as `printf`'s integer-formatting edge cases.
Key properties:

- **Opt-in**: skips unless `BASHKIT_RUN_COREUTILS_DIFF=1`, body divergences
  are *expected*; the harness surfaces them, it does not gate the regular
  workspace test run. Also skips gracefully when neither `uu_<util>` nor a
  `coreutils` multicall binary is on `$PATH`.
- One `DiffFixture` per row (util, argv, stdin, files, optional
  `diff_reason` for documented divergences); adding a port is ~10 lines.
- Files materialize to a host tempdir for uutils and mount at the same
  virtual path in bashkit; `LC_ALL=C` on the host side (bashkit does not
  localize).

CI: `.github/workflows/ci.yml`'s `Test` job pre-installs the uutils
multicall (cached, `continue-on-error`) but does **not** set the env gate,
install is purely caching. `just sync-coreutils` (below) builds the multicall
from the *pinned* clone and runs the harness with the gate set, so body
drift surfaces in the same sync as flag drift.

## Module mode

Args mode rewrites a single function (`uu_app()`). For library code worth
reusing wholesale, e.g. uucore's `format/` parser, which `printf.rs` would
otherwise reimplement, a second mode vendors entire uucore modules at port
time.

### When to use module mode vs args mode

| Need | Mode | Tool invocation |
|---|---|---|
| Reuse a uutils utility's flag surface (`uu_app()`) | args | `bashkit-coreutils-port <UUTILS_DIR> <UTIL> [<REV>]` |
| Reuse a platform-clean uucore library (e.g. `format/`) | module | `bashkit-coreutils-port port-module <UUTILS_DIR> <MODULE> [<REV>]` |

Module mode fits small, platform-clean modules whose imports are mostly
`std` + a few published crates, plus a bounded set of uucore-internal types.
A runtime dependency on `uucore` was rejected, ~98 s of cold build time,
breaks the WASM target (`uucore → rustix → errno`), and forces Fluent into
bashkit's runtime.

### Manifest

Vendored modules are declared in
`crates/bashkit-coreutils-port/vendored.toml` (the tool owns the manifest,
`just sync-coreutils` reads it). Each `[[modules]]` stanza declares one target:

```toml
[[modules]]
name = "format"                                # CLI lookup id
source = "src/uucore/src/lib/features/format"  # under <UUTILS_DIR>
out = "format"                                 # under generated/

[[modules.substitutions]]
prefix = "uucore::error::UError"
action = "error"
```

`out` is relative to `crates/bashkit/src/builtins/generated/`. `source` may
be a single `.rs` file or a directory (walked recursively, structure
mirrored).

### Substitution model

`port-module` walks every top-level `use` in each ported file, flattens
nested groups (`use a::{b, c}`), and classifies each path:

- **External or module-local** (not rooted at `uucore`/`crate`) passes
  through, `std`, `bigdecimal`, etc. resolve at bashkit compile time;
  `self::`/`super::` stay inside the vendored tree.
- **Fluent boundary**: `use fluent::*;`, `use uucore::translate;`,
  `uucore::i18n::*` are hard errors *unless* a `fluent` substitution opts
  that specific macro into port-time resolution (below). Importing the
  Fluent crate itself is always rejected: that is a runtime dependency,
  not a message lookup, and no manifest stanza can permit it.
- **uucore-internal** must match a `[[modules.substitutions]]` prefix.
  Unmatched internal references abort the port, silent emission of a broken
  `use uucore::...` is rejected since it would not compile against bashkit's
  dep graph.

Substitution `action`s (all implemented):

| Action | Behaviour |
|---|---|
| `error` | Abort the port at this import (uucore type that should not be vendored). |
| `replace_with` | Rewrite the matched prefix in every `use` path to `target`; if the final segment changes, insert `as <orig>` so call sites compile unchanged. |
| `inline` | Vendor the file at `inline_source` next to the module's output dir (`<out_base>/<leaf>.rs`, `<leaf>` = prefix's final segment) and rewrite matching `use` paths to `crate::builtins::generated::<leaf>::…` so imports work from any nesting depth. The inlined file goes through the same enforce + rewrite pipeline, so transitive uucore references either substitute or surface explicitly. |
| `fluent` | Resolve one uucore i18n macro (named by the prefix's leaf, e.g. `translate` / `translate_text`) at port time against the `ftl_sources` message files. The `use` item is dropped and every invocation folds to a literal. See below. |

### Port-time Fluent resolution (`fluent` action)

Args mode has always folded `translate!("k")` into a string literal from
the utility's `en-US.ftl`. Module mode does the same for vendored uucore
libraries, so a module that only reads *flat* messages stays vendorable
without dragging Fluent into bashkit's runtime.

Given `ftl_sources` (merged in declaration order, mirroring uucore
resolving every key against one bundle), each invocation folds to:

- `String::from("…")` when the message has no placeables;
- `format!("…", …)` when it has `{ $var }` slots, with arguments bound
  **by name**, since a message may interpolate its slots in a different
  order than the call lists them.

`translate!` and `translate_text!` fold identically. Upstream splits them
only so Fluent can wrap interpolated user text in Unicode bidi isolate
characters; rendering literally at port time skips that and yields the
plain byte-for-byte GNU text the differential harness compares against.

Hard errors (never silently-wrong generated text): a key absent from
every `ftl_sources` file; a message slot with no matching call argument;
a call argument the message does not interpolate (the text would drop
it); a non-literal key; and any construct whose rendering depends on
runtime locale data, meaning selectors, plurals, and term references.
The rewriter also rejects a `translate*!` invocation that no stanza opted
in, so a fully-qualified call cannot side-step the import-level gate.

Folding reaches **attribute token streams**, not only expressions.
Upstream renders `uucore::format`'s `FormatError` through
`#[derive(thiserror::Error)]` with the message in
`#[error("{}", translate!("k"))]`, so an expression-only walk left every
arm unfolded and the vendored module stopped compiling (the 2026-11-09
drift run). Two consequences shape the implementation:

- Attribute tokens are opaque to `syn`'s visitor, so the pass walks token
  trees directly, recursing through delimited groups.
- A macro argument there may use thiserror's `.0` field shorthand, which
  tokenizes but is **not** valid expression syntax. Call arguments are
  therefore carried as raw `TokenStream`, not `Expr`, and interpolated
  verbatim so thiserror still binds them to the field. In expression
  position the rendered tokens are parsed back to an `Expr`.

Because only the macro's leaf ident is replaced, a *qualified*
`uucore::translate!(…)` in attribute position is a hard error rather than
an emitted `uucore :: "literal"`.

`.ftl` parsing (flat `key = value` + indented continuations) and pattern
splitting live in `crates/bashkit-coreutils-port/src/ftl.rs`, shared by
both modes. It is deliberately not a Fluent implementation.

Output goes through `prettyplease::unparse` whenever any `replace_with` or
`inline` substitution is in scope, so use-groups may flatten into individual
`use` items. `use module::{self, Item}` normalizes to `use module;` +
`use module::Item;` so flattened relative imports remain valid Rust.
Top-level upstream `#[cfg(test)]` items and rustdoc attributes are stripped:
bashkit tests/docs cover the integrated behavior; upstream tests assume the
original uucore topology.

### Host env reads in vendored bodies (TM-INF-024, module half)

Args mode strips `Arg::env(...)` so clap cannot resolve defaults from the
host process. Module mode has the same hole one level down: a vendored
uucore *body* can call `std::env::var*` directly. Such a body is a plain
library with no `ctx`, so it cannot consult bashkit's virtual env — the
call would read the **host** process environment, letting an embedder's
environment change what a sandboxed script does.

`fold_host_env` (in `module.rs`) runs on every ported file, after Fluent
folding and before emission:

- A name listed in the module's `host_env` manifest key folds to "unset"
  (`var_os(...)` → `Option::<OsString>::None`, `var(...)` →
  `Err(VarError::NotPresent)`) — the answer a sandbox with no host
  environment should give.
- Anything else aborts the port: an unlisted name, a non-literal key,
  the enumerating `env::vars()`/`env::args()` forms (no single name to
  allow-list), and `use std::env::var_os;`-style imports that would
  unqualify the call past the AST match.

So an upstream env read surfaces as a loud drift failure, never a silent
boundary regression. This is not hypothetical: uutils added a
`POSIXLY_CORRECT` probe to `format/argument.rs` (gating printf's
"character(s) following character constant have been ignored" warning),
which is why `format` carries `host_env = ["POSIXLY_CORRECT"]`. Folding
it to unset means bashkit always warns — GNU's default, and what the
module did before the probe landed.

Static backstop: `builtins::tests::no_host_env_reads_in_generated_code`
scans `generated/**` recursively (the args-mode guard only reads the top
level, so it cannot see vendored subdirectories).

### Vendored Modules

| Module | uutils source | Output | Substitution decisions |
|---|---|---|---|
| `format` | `src/uucore/src/lib/features/format` | `crates/bashkit/src/builtins/generated/format/` plus `extendedbigdecimal.rs` and `num_parser.rs` siblings | `crate::format` self-refs rewrite to `crate::builtins::generated::format`; `extendedbigdecimal` and `parser::num_parser` are inlined; `NonUtf8OsStrError`, `os_str_as_bytes`, `UError`, `set_exit_code`, `strip_errno`, `quoting_style`, `show_error`, and `show_warning` rewrite to bashkit-local `format_support` shims; `translate` / `translate_text` resolve at port time from `src/uucore/locales/{,errors/}en-US.ftl`; `host_env = ["POSIXLY_CORRECT"]` folds upstream's host-env probe to unset; `expr_rewrites` replaces one integer comparison whose type inference breaks next to `wasm-bindgen` 0.2.131. |

#### Shim must straddle an upstream rename

The `format_support` shim is handwritten, so a renamed uucore symbol
breaks the drift run and nothing else: the pinned `generated/format/`
still compiles while the regeneration against upstream HEAD does not.
The run fails at *Verify build still passes*, after regeneration, so the
patch is never uploaded and no PR opens — the weekly job simply stays
red until someone reads the log.

Rule: when upstream renames a symbol the shim provides, add the new
spelling **without removing the old one**, in its own PR, before the
drift PR lands. The shim then builds against both the current pin and
upstream HEAD, which is the only state in which the drift run can get
past the build step. Drop the old spelling once the pin has moved.

Worked example (2026-10): upstream renamed
`QuotingStyle::C_NO_QUOTES` to an `Escape` variant and extracted
`locale_aware_shell_escape` as a `%q` shorthand. Both are pure renames —
`Escape` and `C_NO_QUOTES` both select `CQuoter` with
`CQuotesEnforce::None`, and both are what `--quoting-style=escape`
resolves to — so the shim mapped them to one arm. `C_NO_QUOTES` was
dropped on 2026-12-27, once the pin (`14beb1ecb`) had moved past it.

#### Shim refuses upstream behaviour bash does not have

A new uucore API is not always a rename to mirror. When upstream adds
one that encodes *GNU coreutils* behaviour, the shim must provide the
**name** so the vendored call site compiles, and deliberately drop the
**behaviour** when bash disagrees — bashkit's builtins are bash's, and
the drift PR may only touch generated files, so a shim that forwarded
the semantics would silently change a builtin's output.

Worked example (2026-11): upstream's `%q` arm in
`format/spec.rs` became
`QuotingStyle::SHELL_ESCAPE.always_quote(has_brace)`, so GNU
`printf %q` wraps a brace-bearing argument in single quotes (`'a{b'`).
bash backslash-escapes braces instead: `printf %q 'a{b'` is `a\{b` in
bash 5.2. `format_support::QuotingStyle::always_quote` therefore returns
`self` unchanged, which is sound because
`locale_aware_escape_name` routes every shell style to the
bash-faithful `shell_quote` and never consults the flags carried on the
style. The shim's variants stay unit-only for the same reason: it
carries the names the vendored module uses, not uucore's quoting
behaviour.

Two tests pin it:
`format_support::tests::always_quote_does_not_change_how_braces_are_escaped`
(the flag is inert) and
`printf::tests::quoted_string_escapes_braces_the_way_bash_does`
(the resulting `%q` output is bash's).

#### The drift PR cannot fix its own consumers

The `open-pr` job enforces a generated-only diff, so an upstream change
that invalidates handwritten code **outside** `generated/` can never be
repaired by the drift PR itself. The live instance is `printf`:
`numeric_argument_diagnostics` recovers a rejected argument by
re-quoting each candidate with the same `QuotingStyle` the vendored
module used and prefix-matching the diagnostic. A mismatch drops
`printf: <arg>: invalid number` silently, and only for arguments the two
styles escape differently — plain `abc` escapes to itself under every
style, so `printf_invalid_number_stderr` cannot catch it.

Two guards: the style is named once as
`format_support::DIAGNOSTIC_QUOTING_STYLE`, and
`format_support::tests::generated_module_quotes_diagnostics_with_the_style_printf_expects`
scans `generated/format/argument.rs` for the styles it actually names
and fails if any escapes differently from that constant. A printf unit
test covers a control-character argument, the case the spec suite misses.

#### Consumers must not name a generated arg's value type

Args mode has the same straddle requirement as module mode, through
clap's value types. Whether a generated arg carries clap's default
`String` parser or an explicit `OsStringValueParser` is upstream's
choice and flips across revisions, and `ArgMatches::get_many::<T>` /
`get_one::<T>` **panic** on a type mismatch. A consumer that names one
type therefore turns an upstream parser change into a panic that only
the weekly drift run sees, and that the drift PR cannot repair.

Rule: read generated args through `builtins::helpers::string_values` /
`string_value`, which try `OsString` then `String` via `try_get_many` /
`try_get_one` (these return `Err` instead of panicking) and so stay
valid against the current pin and upstream HEAD at once. Reading one
type directly is only safe where bashkit owns the surface.

Trying two types and giving up would turn clap's loud panic into a
silent "no value", quietly dropping a flag the user did pass. Only
`String` and `OsString` are expected, so both helpers
`debug_assert!` that an arg which is present is readable as one of them:
loud under `cargo test` — and so in the drift run's own test steps —
while an embedder's release build degrades instead of aborting. Covered
by `helpers::tests::string_value_rejects_an_unhandled_value_type`.

Known exposure: `cat`, `ls`, `truncate`, `shuf`, `tac` (`textrev`),
`realpath` (`path`), `tee` (`pipeline`), `stat` (`inspect`) and `mktemp`
(`fileops`) still name `OsString` directly. All of them only want text
(`to_string_lossy().into_owned()`), so they are mechanically
convertible, and each would panic the same way if upstream moved that
arg back to a `String` parser. Convert on touch.

Worked example (2026-10, #2751): upstream gave `od`'s `FILENAME`
positional an `OsStringValueParser`. `od_options_from_matches` read
`get_many::<String>("FILENAME")`, so the regenerated surface panicked
with "Mismatch between definition and access of `FILENAME`". bashkit
catches builtin panics, so `od` merely produced no output and the only
symptom was the `dd_zero_device_and_seek` spec case losing its `od -An
-c` line — drift run 39202465007 stayed red at *Run cat/tac spec
tests*, after regeneration, so no patch uploaded and no PR opened.
Guard: `hextools::tests::od_options_read_either_value_parser` parses the
real generated surface twice, once with `OsStringValueParser` forced
onto every flippable arg via `Command::mut_arg`, and asserts both yield
the same options.

The rule is not limited to the `String`/`OsString` pair. Upstream may
also **add or drop a value parser that yields a non-string type**, which
moves an arg between "clap pre-parsed it" and "clap handed back the raw
text". `string_value` covers only the second state, so an arg in the
first needs its own tolerant read.

Worked example (2026-10, drift run 39753862402): upstream dropped
`.value_parser(parse_range)` from `shuf`'s `input-range` and moved range
parsing into its own `uumain`, so the regenerated surface stores a plain
`String` where the pin stores a `RangeInclusive<u64>`. `shuf.rs` read
only the pre-parsed type, so `shuf -i 1-5` produced no output and
`shuf_input_range` failed — that run stayed red at *Run cat/tac spec
tests*, again after regeneration, so no patch uploaded and no PR
opened. Fix: `shuf::read_input_range` tries
`try_get_one::<RangeInclusive<u64>>` first and falls back to
`helpers::string_value` plus a local `parse_input_range`; an `Err` from
the typed read means the other surface, not a bad value. Guards:
`shuf::tests::reads_input_range_under_both_value_types` and
`absent_input_range_reads_none_under_both_value_types` build both arg
shapes by hand, so they hold without a live upstream checkout.

Behaviour note: a malformed `-i` exits 2 with clap's rendering under the
pinned surface, because clap rejects the value before `shuf` sees it.
On the regenerated surface `parse_input_range` reports it instead, so it
exits 1 with GNU's `shuf: invalid input range: '<range>'` — the GNU
behaviour. The pin bump therefore moves this diagnostic closer to GNU
rather than away from it; no spec case pins the old shape.

Note the asymmetry with the rename rule above: a value-type flip passes
*Verify build still passes* and fails later, in the spec-test or
differential step, because it is a runtime type check rather than a
compile error.

### Output banner

Module-mode files carry the same banner shape as args mode: `GENERATED by
bashkit-coreutils-port. DO NOT EDIT.`, source `uutils/coreutils@<rev>` +
relative path, regenerate command, MIT license pointer
(`THIRD_PARTY_LICENSES`).

## Source-of-truth uutils revision pin

`crates/bashkit/src/builtins/generated/mod.rs` declares
`pub const UUTILS_REVISION: &str = "<short-rev>"`, single source of truth
shared by the codegen tool, the body-drift harness (multicall built from the
same rev), and `just regen-coreutils-args` (checks out the local clone at
the pin). A static test
(`builtins/mod.rs::tests::generated_args_headers_match_pinned_uutils_revision`)
asserts every `<util>_args.rs` header references the same rev as the
constant, so partial regenerations that forget or mis-bump the pin fail in
CI. `just sync-coreutils` always resolves upstream HEAD to a concrete commit,
checks it out detached, and bumps `UUTILS_REVISION` together with the
regenerated files, so the two never diverge in one change.

## Drift sync

A weekly workflow detects drift; a maintainer pulls it in.
`just sync-coreutils` (`scripts/sync-coreutils.sh`) regenerates every
`pub mod <util>_args;` entry and every `vendored.toml` module against uutils
upstream HEAD (or a given rev), bumps `UUTILS_REVISION`, verifies bashkit
builds and the cat/tac spec tests pass, builds the uutils multicall from the
same tree and runs the differential harness with
`BASHKIT_RUN_COREUTILS_DIFF=1`. It leaves the diff under `generated/` for
review and commits nothing. Module diffs and args diffs land in the same
change; adding a vendored module is one TOML stanza and the next sync picks
it up.

`.github/workflows/coreutils-drift.yml` runs the same script weekly (Mondays
05:00 UTC) and on `workflow_dispatch`, and fails when `generated/` changes.
The failed scheduled run is the signal; the step summary lists the changed
files. It never commits or opens a PR.

Important decision (2026-12): detect only. The previous
`coreutils-args-drift.yml` opened 11 drift PRs between July and November
2026, but its PR job needed a long-lived PAT from CI secrets only because the
Actions job token cannot create pull requests, and keeping it running took 9
fix PRs of its own. Cutting CI secrets before opening the repo to outside
contributors outweighed auto-PR convenience. The check job holds no secrets
and only `contents: read`, so running third-party uutils code there reaches
no credential; `workflow_security_tests::uutils_workflows_hold_no_secrets`
pins that. See [Maintenance](../operations/maintenance.md) § Coreutils
Argument-Surface Drift.

The sync builds and executes third-party uutils code (TM-INF-025). Run it in
a sandbox that holds no credentials, such as a cloud agent container, and
review the generated diff before committing: it should only touch
`crates/bashkit/src/builtins/generated/`, plus consumer fixes when an upstream
rename needs them (see § The drift PR cannot fix its own consumers, which
still applies to a sync commit that only touches generated files).

### Upstream may reach for a std type the preamble does not import

Args mode emits a fixed clap + std import list ahead of the inlined
helpers, because `#![allow(unused_imports)]` makes an unused entry free
while a missing one is a hard `E0433`. An upstream commit that adds an
inlined free function referencing a std type outside that list therefore
fails the sync at *Verify build still passes*, before the spec tests, and
the fix belongs in the codegen's list rather than in the generated file.

Worked example (2026-12, drift run 47754498487): upstream gave `shuf`'s
`--head-count` a `parse_head_count` value parser that maps
`IntErrorKind::PosOverflow` to `u64::MAX`, so a count too large for `u64`
means "no limit" as in GNU. The helper inlines fine, but
`std::num::IntErrorKind` was not imported and the regenerated
`shuf_args.rs` did not compile. Fix: add it to the preamble in
`crates/bashkit-coreutils-port/src/args.rs`. The new parser keeps
yielding `u64`, so `shuf.rs`'s `get_many::<u64>` read is unaffected (the
value-type rule in § Consumers must not name a generated arg's value type
would apply if it had not), and `shuf_head_count_overflow_is_no_limit`
pins the GNU behaviour the bump brings in.

Module mode has no such blanket allow, so the mirror case there is a
vendored module **re-exporting** more of upstream's surface than bashkit
consumes: upstream added `pub use spec::ArgumentLocation;` to `format`,
which `-D warnings` rejects as an unused import. The allow belongs on the
`pub mod` line in `generated/mod.rs`, next to the `clippy::` allows the
vendored bodies already need, not on a `pub use` the next sync rewrites.

## Alternatives considered

- **Direct dep on `uu_*` crates**: rejected: forces Fluent init, drags `rustix`/`winapi-util`, breaks WASM, locks bashkit to uutils' clap major.
- **`build.rs` regenerating every build**: rejected: hides generated code from PR diffs, slows clean builds, bashkit avoids fetching at build time.
- **Manual port of each `uu_app()`**: rejected: ~100 utilities is too many for hand-translation, and uutils tracks GNU upstream changes we want to pull in.

## See also

- [Builtin Commands](../foundations/builtins.md), `Builtin` trait, `ClapBuiltin`, command dispatch.
- `crates/bashkit-coreutils-port/src/main.rs`, codegen entry point; `args.rs` / `module.rs` host the two modes, `manifest.rs` the `vendored.toml` schema.
- `crates/bashkit-coreutils-port/vendored.toml`, vendored-module manifest.
- `crates/bashkit/src/builtins/cat.rs`, `textrev.rs`, port consumers.
