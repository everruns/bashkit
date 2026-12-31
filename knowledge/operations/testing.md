---
type: Test Strategy
title: Testing Strategy
description: Test organization, patterns, fixtures, differential testing, and CI expectations.
tags:
  - bashkit
  - testing
  - ci
---

# Testing Strategy

## Status
Implemented

## Decision

Multi-layer testing strategy:

1. **Unit tests** - Component-level tests in each module
2. **Spec tests** - Compatibility tests against bash behavior
3. **Security tests** - Threat model and failpoint tests
4. **Comparison tests** - Direct comparison with real bash
5. **Differential fuzzing** - Property-based testing against real bash

For current test counts and pass rates, see CI (`spec_tests::bash_spec_tests`).

## Local test commands

`just pre-pr` runs `just check` and `cargo vet --locked`. Run `just test`
separately for the HTTP-enabled workspace and single-threaded failpoint suites.
The separate all-feature Clippy gate is documented in the [ship skill](../../.agents/skills/ship/SKILL.md).

Run tests in feature slices as [CI](../../.github/workflows/ci.yml) does.
A single `cargo test --all-features` run can exhaust runner memory by linking
every interpreter at once. Failpoints use process-global state and require one
test thread.

```bash
cargo test --workspace --lib --bins --tests --features http_client,ssh,sqlite
cargo test --workspace --doc --features http_client,ssh,sqlite
cargo test --features realfs -p bashkit --test realfs_tests -p bashkit-cli
just test-failpoints
cargo test --test proptest_security -- --test-threads=1
cargo test --features ssh -p bashkit --test ssh_builtin_tests
```

Use [Python package validation](../runtimes/python-package.md#local-development)
for the Python binding. Smoke-test the TypeScript callback example with
`cargo run --example typescript_external_functions --features typescript`.

## CI time

Target: under 15 minutes, 20 at most (2026-12-28; it took 37 to 55 before). Keep to
this when adding a step or a job:

- **Compiling is the cost, not testing.** Each cargo command with a feature set
  of its own rebuilds bashkit and its test binaries, 1 to 5 minutes. `Test` had
  about 25 of them in one job. A step now names its `suite`, and suites are
  parallel jobs; put a new feature set in a short suite or a new one. `Examples`
  has three parts and `Fuzz build and smoke` has the `SHARDS` of
  `scripts/fuzz-smoke.py`. A runner can be 1.5 times slower than the last one.
- **Large types behind a trait object.** For every async function rustc proves
  anew that its future is `Send`, and walks each field type to its end. With
  `reqwest::Client` in `HttpClient` and russh sessions in trait methods this was
  half of a bashkit build (94 to 44 seconds without it, 4 cores). Keep a client
  of a large library behind a `dyn` trait, as `PooledClient` does, or make its
  future in a function that borrows nothing, as `exec_owned` does. To look for the
  next one: `-Zself-profile -Zself-profile-events=default,args` and the time of
  `evaluate_obligation`.
- **What does not help here** (measured 2026-12-28): no debug info at all in
  place of line tables. rustc's parallel front end takes another 40 % off, but
  needs a nightly compiler, and the pinned stable is what CI has to test.
- **Caches share 10 GB.** One round took 18 GB, so four of five jobs found
  nothing, and pull requests pushed out what main had saved. Only main saves,
  and a job has a cache only where a cold build would be long. Nightly jobs
  have none, and release workflows must have none (TM-INF-038): a release would
  ship what any earlier job on main had put there.
- **rust-cache keys use the job id, not the workflow.** `test` in `ci.yml` read
  the small cache of `test` in `python.yml`. Give such a job a `shared-key`.
- The macOS and Windows jobs of `js.yml` build without LTO. Its Linux jobs and
  `publish-js.yml` build the real release profile.

`test_execution_plan_ci.py` checks that every step belongs to a suite, that the
suites run every test target, and that pull requests save no caches.

## Rust toolchain and consumer compatibility

Development and build workflows pin Rust 1.100.0. The toolchain pin does not
change the compiler selected by an application depending on Bashkit. Keep
compiler upgrades separate from dependency or runtime upgrades.
Bump `rust-toolchain.toml` and the matching `dtolnay/rust-toolchain` refs in
the workflows together. Run `just check-workflow-parity` to check alignment.

The required `msrv` CI job resolves a fresh external consumer on Rust 1.96.0,
without borrowing this repository's Cargo.lock. It runs lean/default smoke
programs, checks all native features, and checks the supported browser/WASI
feature sets, including slim browser runtime features and custom-backend
non-JS compilation. These path consumers test checkout sources, not published
crate contents; publication validation remains in the release workflow. Run `python3 scripts/check-msrv-consumer.py --profile default`
locally; profiles are `lean`, `default`, `all`, `wasm`, `wasi`, `browser`, and `component`.
Fresh consumer resolution is a compatibility probe, not a supply-chain audit.
It may execute build scripts from newer registry versions outside the workspace
Cargo.lock audit set. Keep these jobs on disposable hosted runners, with read-only
repository permissions, no persisted checkout credentials, no project secrets,
and no publication artifacts. Workspace `cargo vet --locked` and release/package
checks retain their separate locked-dependency trust boundary. Do not promote a
consumer-generated lockfile or cache into a release build.

The optional-runtime profile is compile-only to avoid linking all interpreters
at once. Runtime/packaging suites remain separate and run on the development
compiler; the consumer check is not a replacement for those suites.

Internal file-reading helpers box shell-result errors to keep the large diagnostic
payload off their success paths; command boundaries unwrap the original result,
preserving exit status, output, and control state. Compiler upgrades must not
suppress lints or change shell behavior to pass the new compiler.

Use distinct Cargo target directories for 1.96 and 1.100. Cargo 1.100 changes
intermediate-artifact layout; scripts must not depend on internal build/deps
paths. The consumer's own lockfile is used after fresh resolution, so this
check catches dependency-floor drift hidden by the workspace's locked graph.

## Native jq backend coverage

`experimental_jq` remains off by default and is forwarded by every embedding
crate. Required CI runs jq/yq compatibility, lifecycle and shared-budget tests
plus serialized security failpoints on Linux, macOS and Windows with independent
storage-backend and execution-plan axes. The Windows oracle uses pinned native
jq with binary output, preserving Bashkit's platform-independent LF streams.
Generated-depth and exponential-traversal regressions run in supervised 2 MiB
children on all three hosts; Unix adds CPU/RSS caps to the wall/output watchdog.

Binding/browser instrumented rows enable both experiments together to test the
actual language artifacts without doubling every version/architecture matrix;
the independent native matrix isolates each flag. Native release defaults do
not enable either experiment. Rust coverage retains independent axes, nightly
ASan executes jq/yq under the owned feature, and Miri exercises storage/refund
and iterator-lifetime invariants. `scripts/tests/test_experimental_jq_ci.py`
guards those gates and feature forwarding against silent omissions.

`just test-jq` runs the four native mode combinations. `just fuzz-jq` runs all
three jq/yq targets across both independent axes. Discovery adds owned rows
only to jq/yq targets, preserving other runtime fuzz coverage without duplicating
unrelated interpreters. Scheduled fuzzing consumes that same matrix.
`jq_lifecycle_fuzz` supplies structured construction, updates, COW, merge,
comparison, byte conversion, formatting, resource failures and session recovery;
the two native-model property tests check container semantics and full storage
refunds against independent `Vec`/`BTreeMap` models.

See [Vendored jaq-json](../runtimes/jaq-json-vendor.md) and
[Performance Results](performance-results.md) for the owned boundary and paired
benchmark commands.

## Experimental execution-plan coverage

The normal CI test job has interpreter and execution-plan matrix rows. The latter
adds `bashkit/experimental_execution_plan` to every existing feature slice;
required `Check` waits for both rows. Binding wheels/binaries use separate matrix
artifacts, so a feature-on test cannot accidentally load the default build.
Windows, browser, host-Bash oracle and nightly sanitizer/soak suites retain both
rows as well. `scripts/tests/test_execution_plan_ci.py` guards the critical gates.

Run `just test-execution-plan` for the broad workspace/doc and serialized
fault-injection slices, or add `--features experimental_execution_plan` to
individual commands above. `just fuzz-execution-plan` runs all fuzz smoke targets. For native failpoint proof, run:

```bash
cargo test -p bashkit --features experimental_execution_plan,failpoints --lib script_plan::tests -- --test-threads=1
python3 scripts/fuzz-smoke.py --execution-plan
```

The smoke runner discovers targets and required runtime features from the fuzz
manifest; it runs 256 inputs or 15 seconds per target. Scheduled fuzzing uses the
same discovered matrix with a longer duration. The compiler/AST differential
target additionally enables the diagnostic selector, without shared switch
state. See [Execution Plans](../foundations/script-execution-plan.md).

## Spec Test Framework

### Test File Format

```sh
### test_name
# Optional description
script_to_execute
### expect
expected_output
### end
```

### Directives
- `### test_name` - Start a new test
- `### expect` - Expected stdout follows
- `### end` - End of test case
- `### exit_code: N` - Expected exit code (optional)
- `### skip: reason` - Skip this test with reason
- `### bash_diff: reason` - Test has known difference from real bash (still runs in spec tests, excluded from bash comparison)
- `### paused_time` - Run with tokio paused time for deterministic timing tests

Spec tests live inside the consolidated `integration` binary:
`cargo test --test integration -- spec_tests::` (or a category like
`spec_tests::bash_spec_tests`). `just check-bash-compat` verifies expectations
against real bash; `just compat-report` generates the compatibility report;
`./scripts/update-spec-expected.sh [--verbose]` updates expected outputs.

## Integration Test Binary Layout

Cargo treats every file in `crates/bashkit/tests/*.rs` as its own
integration-test binary, statically linking the whole interpreter (monty,
zapcode, turso, russh, jaq, reqwest+rustls, ed25519-dalek) into each.
With ~80 such files the link step alone exceeded the CI runner's disk
(`rustc-LLVM ERROR: IO failure on output stream: No space left on
device`). Bashkit consolidates those into one binary:

- `tests/integration/main.rs`, declares every default integration test
  as a `mod`. Built once, linked once. New behavioral tests go here.
- `tests/integration/<name>.rs`, one module per concern area.
- `tests/<name>.rs`, **only** for tests that genuinely need their own
  binary. Today that list is:
  - `realfs_tests.rs`, `realfs` feature, runs in a dedicated CI job.
  - `security_failpoint_tests.rs`, `failpoints` global state, requires
    `--test-threads=1`.
  - `proptest_security.rs`, `--test-threads=1` and custom
    `PROPTEST_CASES` env.
  - `ssh_builtin_tests.rs`, `ssh_supabase_tests.rs`, feature-isolation
    sweeps that build bashkit with `--features ssh` only.
  - `logging_security_tests.rs`, mutates `BASHKIT_UNSAFE_LOGGING` in
    the process env; cannot share a binary with other tests.
  - `headtail_allocation_tests.rs`, installs a counting
    `#[global_allocator]` to assert a memory bound (TM-DOS-117); the
    allocator is process-wide, so unrelated tests sharing the binary
    would land in the measurement.

When adding a new test file, default to placing it under
`tests/integration/` and adding a `pub mod foo;` line to
`tests/integration/main.rs`. Only promote to a top-level
`tests/<name>.rs` if the test trips one of the criteria above; document
the reason in the file's module docstring.

`cdpath_allocation_tests.rs` also needs its own binary: its process-wide
counting allocator proves CDPATH peak heap usage stays below 256 KiB for a
bounded 1,024-entry / 1,024-byte-target request that previously retained over
1 MiB of candidate paths. It complements the shared-budget integration tests
rather than substituting budget counters for an actual allocation measurement.

`custom_allocator_tests.rs` and `manual_meter_hook_tests.rs` each need their
own binary because their subject is the global allocator: one installs
`MeteredAllocator<TaggedAlloc>` (a non-`System` inner allocator), the other a
hand-written `GlobalAlloc` calling `vm_meter::charge_current`/`refund_current`.
Both run the shared Monty and ZapCode checks in
`tests/support/metered_runtime_checks.rs`.

`tar_files_from_allocation_tests.rs` also needs its own binary for its
process-wide counting allocator. It uses a 40 KB newline-dense list and a
64 KB live budget through `Bash::exec`, rejecting the former >1 MB eager
collector peak while asserting bounded rejection and subsequent session use.
The consolidated `tar_files_from_budget_tests` covers live/input/work limits,
stdin, repeated lists, blank/CRLF/lossy names, and GNU tar differential behavior.

`large_tree_stress_tests.rs` also needs its own binary for its counting
allocator (TM-DOS-140). It mounts a procedural `SyntheticFs` (names, sizes
and contents computed from the path, so the tree costs no memory) with ~200k
files plus a hidden `.git`, and asserts that `find`, `du`, `tree`, `grep -r`
stay under an 8 MiB heap peak and list each directory once, that `ls -R`
adds only its output, and that `rg` stops at the aggregate-input budget
(~5 MiB peak at a 1 MiB budget; ~70 MB candidate list, then ~14 MB of held
text before) and stays under 8 MiB within budget, also over several roots
(it held ~160 B per searched file before searching moved into the walk). Scale it with
`BASHKIT_STRESS_FILES=2000000 cargo test --release -p bashkit --test
large_tree_stress_tests -- --nocapture` (or `just stress`).

`pr_allocation_tests.rs` also needs its own binary: its counting allocator
proves repeated headers stay within three times a 128 KiB live budget,
including transient reallocation overlap and interpreter dispatch storage.
The bounded production request uses a 1 KiB header and 256 empty lines.
It also checks 256 empty file operands with a 4 KiB date format: no pages
means no retained per-file date strings.

`large_file_stress_tests.rs` uses its own counting allocator and serialized
current-thread tests. `just stress-files 64` exercises 64 MiB binary and JSONL
fixtures through curl/wget, redirection/pipelines, jq reduction/slurp/stream,
giant JSON strings, cp, cat, checksums, base64, gzip, wc, grep, rg, sed, awk,
cut, head, tail, sort, and uniq.
The ordinary test uses 1 MiB; `BASHKIT_STRESS_MIB` accepts 1..=256.
Fixtures are allocated before measurement; the reported peak is incremental
command heap including retained VFS output, with conservative realloc overlap.
SHA-256 and exact counts verify results; a generous linear heap ceiling catches
gross allocation regressions, while timings are diagnostic. HTTP uses a custom
transport plus a loopback server with content-length and chunked framing,
covering reqwest as well as the host boundary without external networks or TLS.
Successful stress cases explicitly raise VFS, HTTP, work, input, and live-value
limits. Separate boundary cases reject oversized HTTP bodies while preserving
existing output files, and reject jq slurping under a small live-value budget;
both verify subsequent session use.
Five allocation regressions additionally enforce tight bounds for raw `wc -c`
file reads, jq JSONL input reduction, token-driven streaming of a large single
array, curl's body move with write-out metadata, and native wget downloads with
a known response length. They run at a fixed small scale independently of the
stress setting; a process-wide async mutex excludes concurrent measurements.

Filtering still works as usual: `cargo test --test integration -- foo`
matches `integration::*::foo*` test paths.

Filesystem implementations share a private conformance helper under
`tests/support/filesystem_security_conformance.rs`. The default adapters invoke
it from the consolidated integration binary; `realfs_tests.rs` invokes the same
contract under `--features realfs`. Keep backend-neutral invariants in the
helper and adapter-specific fault/atomicity cases in their owning test module.

For changes to file operands, path normalization, or mount routing, cover the
operation's return status and resulting filesystem state. Use a surviving file
with known contents to verify that a rejected operation leaves its target
untouched. Test an omitted operand, an explicit empty operand, and an explicit
dot when the command gives them different meanings. Run host-mount regressions
against a disposable directory in the RealFs feature suite.

The consolidation rule above covers the `bashkit` crate. `bashkit-cli`
has its own, much smaller test surface:

- `crates/bashkit-cli/src/main.rs` unit tests cover argument parsing and
  builder wiring in-process (`build_bash(&args, mode)` + `bash.exec(...)`).
- `crates/bashkit-cli/tests/cli_oneshot.rs` spawns the real binary via
  `env!("CARGO_BIN_EXE_bashkit")` and covers the parts of the CLI
  contract that only exist as a process: exit status propagation,
  stdout/stderr separation, the anyhow error path out of `main`,
  resource-limit flags, and argv shapes. Children run with
  `RUST_BACKTRACE` cleared so the anyhow output is deterministic.

Anything observable only through a subprocess belongs in
`cli_oneshot.rs`; anything about how flags configure the builder stays in
the `main.rs` unit tests, which are far cheaper.

### The `bashkit` suite spawns the CLI, and must not guess its path

One exception runs the CLI from the `bashkit` crate: the bounded-child
harness in `threat_model_tests.rs` (TM-DOS-135) spawns the `bashkit`
binary so hostile reproducers never execute in the test process, where
pre-fix they overflowed the stack and aborted the whole runner.

That binary belongs to a sibling package, so `CARGO_BIN_EXE_bashkit` is
not available there. Two rules follow.

1. The test selection must include the `bashkit-cli` package. Its own
   integration tests do get `CARGO_BIN_EXE_bashkit`, which is what makes
   cargo export the binary at all; `--tests` across the workspace is
   enough, while `-p bashkit --test integration` on its own is not.
   `--bins` is not the mechanism: on cargo 1.101-nightly it builds the
   binary only as a test harness, inside the hashed build directory, and
   exports nothing runnable.
2. The harness must locate the binary by walking up from the test binary
   until it finds it, never at a fixed depth. Where cargo puts a test
   binary is not contractual: the pinned stable uses
   `<profile>/deps/<test>`, cargo 1.101-nightly's separate build
   directory uses `<profile>/build/<package>/<hash>/out/<test>`. Only the
   export into the profile directory is guaranteed, and that directory is
   an ancestor either way. Reading it as `exe.parent().parent()` passed on
   stable and landed in the hashed build directory under nightly, so the
   nightly ASAN job went red while required CI stayed green.

The walk stops at cargo's target directory, recognised by the
`CACHEDIR.TAG` cargo writes there, so an unrelated `bashkit` file above
the build tree can never be spawned in place of the binary under test —
that would be a false pass, worse than the failure. A depth bound applies
whether or not the marker is present.

`cli_lookup_resolves_known_cargo_layouts` covers both layouts over
synthetic trees (the live tree only ever has its own toolchain's layout),
plus the package-named `build/bashkit` *directory* not being mistaken for
the binary and a decoy above the target directory being refused.
`bashkit_cli_path()` fails closed naming every path it ruled out.

## Command-local input admission

`interpreter::redirection::input_admission_tests` uses two-byte ordinary and
lazy files to check admission before loading, including the empty open for
`<>`, exact byte/text storage boundaries, failed-admission refunds, surviving
stdin storage, and injected cancellation during a read. `stream::tests` covers
lossy decoding without changing bytes and capacity-owned copy boundaries.
The ordinary `input_redirection_*` integration cases cover binary stdin/fd
copies, empty read-write creation, existing-file preservation, here inputs,
and tiny process-substitution input (including mapfile). A two-byte buffered
pipe fixture checks admission and lease release while pipe stat stays zero
and the existing substitution owner remains open. The owner exposes buffered
length without copying; admission must precede its `read_file` copy.
The cases also cover nonfatal missing-file diagnostics and enabled/disabled
symlink-following for ordinary read/read-write input. These fixtures require no
host mount: a two-byte in-memory mounted file without synthetic parent entries
covers direct read, read-write/create and refusal before lazy loading. A missing
canonical parent is not proof the backend cannot stat/read the original path.
Two-byte overlay/read-only and rebased-namespace fixtures also check successful
read, rejected read-write open with backend diagnostics, and unchanged content.
These fixtures require no
subprocess, device read, large allocation, or original resource-exhaustion shape. Selecting
them is scoped proof, not a claim that the unchanged full/coverage suites ran.

## Coverage

Rust coverage is collected in both execution-plan modes, with distinct XML
paths and artifacts, from three sources: Rust unit/integration coverage via
`cargo tarpaulin`; Rust coverage exercised through Python and Node binding
tests via `cargo llvm-cov`. Reports stay as `coverage.yml` run artifacts for
30 days. They are not uploaded to Codecov (removed 2026-12: nothing read it,
and it needed the `CODECOV_TOKEN` secret).

## Third-Party Adoption Suite

`crates/bashkit/tests/integration/thirdparty_adoption_tests.rs` covers the
"agent bash tool" embedding shape end to end: a real workspace mounted
read-write, a `CommandResolver` bridging unresolved names to host processes,
and `HostMounts` mapping the VFS cwd back to a host directory.

Decision: this shape was only ever validated downstream, and the first adopter
(crabot) shipped two defects bashkit's own tests could not see, a harness that
emptied `PATH`, and a stdin pipe to a host process that never reached EOF and
hung the suite. Both are properties of the *composition*, not of any one API,
so they need a test that composes.

Rules for this file:

- **The bridge in it is the reference.** If bridging a host command needs more
  code than what is there, that is a gap in bashkit's API, not a reason to grow
  the test. It invokes concrete executables and passes parsed arguments as
  separate argv values; never concatenate them into a `sh -c` or `cmd /C`
  script. Constant shell builtins may be used only without caller arguments.
- **Use names bashkit does not implement** (`host-cat`, `host-echo`, …). The
  resolver runs last, so a test using `cat` or `echo` silently asserts on
  builtins and never reaches the bridge, verified by injecting a defect and
  confirming the test fails.
- **Never let a defect become a hang.** The bridge bounds its wait and drains
  pipes only after a clean exit; after a timeout kill a grandchild can still
  hold the write end, and reading would block forever. A hung job reports
  nothing; a bounded one names the cause.

`host_mounts_tests.rs` covers the mapping in isolation, including the
sibling-prefix trap (`/workspace2` must not resolve inside `/workspace`).

Both are `cfg(realfs)`, so the main `Run tests` step (which does not enable
`realfs`) compiles them out. They run in the dedicated `Run realfs integration
tests` step and in the `Test (Windows adoption shape)` job.

## Windows CI

`test-windows` is the only non-ubuntu job. It runs the adoption, host-mount,
and command-resolver suites on `windows-latest` and gates `Check`.

It is deliberately scoped rather than a full workspace port: the adoption shape
exists to work on Windows without a real `bash`, and that claim needs a Windows
runner to stay true. Everything else stays ubuntu-only on PRs.

`windows-nightly.yml` (daily 05:00 UTC, manual dispatch, and PRs that edit it)
runs `bashkit`'s lib, integration and `proptest_security` suites on
`windows-latest`, because host-separator bugs (#2425, #2933) cannot show up
on Linux. It is not a `Check` gate. Two kinds of tests are ignored off unix,
with `#[cfg_attr(not(unix), ignore = ...)]` or a module `#[cfg(unix)]`:
oracles that run host bash/GNU tools (Windows `bash` is the WSL launcher), and
the Unix child-process harness in `threat_model_tests`. A new oracle test needs
the same attribute, or the nightly goes red. Spec cases that cannot
hold on Windows use `### skip_windows: reason`. `.gitattributes` forces LF
checkout, since CRLF fixtures broke skill and workflow parsers.

## Third-Party API Steps in CI

Several jobs call third-party LLM APIs: the `Examples` job in `ci.yml`
(Anthropic via `cargo run --example agent_tool`, OpenAI via
`examples/harness-openai-joke.sh`), the `js.yml` runtime matrix, and the
`publish-js.yml` package-verification jobs (`openai_tool.mjs`,
`vercel_ai_tool.mjs`, `langchain_integration.mjs`). Their credentials are
repository secrets, so they only run on pushes to `main` and on releases.

All LLM examples in CI run against OpenRouter with one capped, CI-only
`OPENROUTER_API_KEY` repository secret, read directly in the step (no Doppler,
only on push to `main` and on releases; fork PRs never get secrets). They check
SDK tool-call wiring (OpenAI Responses, Vercel AI, LangChain, the harness
provider, the Anthropic Messages API), which a cheap recent model exercises:
`openai/gpt-6-luna` for the OpenAI-API examples and
`anthropic/claude-haiku-5.5` for `agent_tool`, both $0.10/$0.50 per million
tokens. CI passes the key as `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` with
`OPENAI_BASE_URL` (`OPENAI_API_URL` for the harness) or `ANTHROPIC_BASE_URL`,
plus `OPENAI_MODEL` / `ANTHROPIC_MODEL`; unset, the examples call OpenAI
(`gpt-6.2-sol`) or Anthropic (`claude-sonnet-5-5`). The harness example
defaults to `gpt-6.1-terra`: upstream harness only speaks Chat Completions and
sends `max_tokens`, so the example patches its provider to send
`max_completion_tokens` and `reasoning_effort: "none"` (GPT-6 rejects function
tools on Chat Completions with reasoning on), and `gpt-6.2-sol` refuses `none`
there. In
`js.yml` they run on one matrix leg (node 24.22.1, interpreter) because the
wiring does not vary by runtime. `openai_tool.mjs` replays the conversation
instead of using `previous_response_id`, which stateless endpoints ignore;
`langchain_integration.mjs` uses the Responses API because GPT-6 rejects function
tools on Chat Completions; `agent_tool` keeps thinking blocks, which newer
Claude models return and require back with tool results.

Every such step must set `continue-on-error: true`. An upstream outage, quota
exhaustion, billing lapse, or a missing or revoked `OPENROUTER_API_KEY` is not a
bashkit regression, and letting it fail the `Check` gate makes main red for a
cause no commit can fix. The steps stay in CI as smoke signals: read their logs
when they fail rather than trusting the job conclusion.

The key is read only inside the step that calls the API. A preceding
`Detect OpenRouter key` step (gated on `push`, or on the release in
`publish-js.yml`) records whether the secret is set, and the API step gates on
`steps.openrouter.outputs.available == 'true'`: an unset secret expands to an
*empty* key rather than none, and running the examples with it fails on an
authentication error that reads like a code fault. The Homebrew tap token in
`cli-binaries.yml` is deliberately outside the rule: a release that cannot
read its token must fail.

History: this was prose only, and `js.yml` was copied from `ci.yml` without
the flag. When the Doppler token stopped resolving, all fourteen
`node`/`bun`/`deno` jobs went red on main at a step that only fetches an
example credential (`Doppler Error: Invalid Auth token`), and both
`publish-js.yml` test jobs carried the same gap. Every retry step was missing
it too, `ci.yml`'s included, so the one workflow that had the rule right still
had a fatal link.
`scripts/tests/test_ci_supply_chain.py::ThirdPartyApiStepTests` now enforces
the rule on every step that has an LLM key in its `env`, and
`test_no_workflow_reads_doppler` keeps every CI secret out of Doppler.

Corollary: these steps do not protect against a broken model id. Pin only model
ids that are current, and re-check them when a model is retired, a retired id
surfaces as a 404 in an already-green job.

## Adding New Tests

1. Create or edit `.test.sh` file in appropriate category, standard format
2. Run `just check-bash-compat` to verify expected output matches real bash
3. Unimplemented feature → `### skip: reason`; intentional difference →
   `### bash_diff: reason`
4. Record the limitation in [Known Limitations](limitations.md) (skip reason = evidence)

## Resource-cap tests must not race the deadline

The opt-in input-redirect helper polls its one in-flight RSS sampling future by
mutable reference across `select!` rounds. A losing branch must leave that future
in its owned slot; only observing its result clears the slot. The ordinary
`ir_helper_concurrent_schedule` fixture uses the wrapper's same
`poll_owned_sample` helper with 64 bytes of in-memory pipe data and a release-gated
future. This verifies scheduling ownership, not subprocess cleanup, effective
resource caps, platform coverage or merged security proof.

The native input-redirect runner shares one owned lifecycle for the main child
and RSS sampler: wait, both capped captures and live first-failure notices are
polled together. Ordinary errors request kill before finite reap/capture completion;
completion waits for an owned pending sample and records incomplete cleanup as a
negative verdict. Reap timeout, I/O failure and success are separate outcomes.
The process feature is a native-only Tokio dev-dependency; WASM builds keep the
workspace feature set. Drop remains a best-effort backstop, not evidence of
reap or capture completion on panic or external cancellation. Tiny in-memory
fixtures verify notice delivery before EOF, nested reap failures and pending-sample
ownership. They do not establish subprocess, Linux or full security shipping proof.

The input helper follows the shared sanitizer-compatible launcher
policy: no virtual-AS cap; its receipt explicitly marks AS unsupported and
labels resident-memory observations as sampled RSS with an unchanged 1 GiB
cutoff, not hard OS enforcement or a between-sample peak guarantee. CPU 10s,
stack 4096 KiB, file backstop 128 MiB on measured Bash units, separate artifact
acceptance below 64 MiB, wall deadlines and capped drains remain unchanged.
Backend-admission futures are boxed at the recursive redirect boundary to
avoid embedding their state in each command frame; layout-only observations
do not establish a depth-execution result.

Controlled retained-pipe fixtures keep a caller-owned reader-handoff vector
outside their cleanup guard. A bounded `Drop` returns any unfinished ORIGINAL
handle to that owner rather than recording a count and detaching it. The owner
releases the controlled writer and joins the returned handle before asserting
completion; a timeout or failed drain remains a negative verdict.

A test whose expected outcome is a **memory or output cap** must pin its own
generous execution timeout instead of inheriting the `ExecutionLimits::default()`
30 s deadline. Otherwise the asserted diagnostic becomes a function of machine
speed: whichever limit trips first wins, and instrumented builds change the
answer.

The nightly AddressSanitizer job (`-Z sanitizer=address`, roughly 15x slower)
caught this on the jq cap tests, which reported `jq: execution timed out` where
a value-size cap was expected. `memory_growth_security_tests.rs` now routes
every cap assertion through a 600 s `SLOW_BUILD_TIMEOUT`, which covers ASAN and
Miri while still failing an unbounded or quadratic regression by orders of
magnitude.

The same applies to throughput tests that assert output or a budget, not a
cap: nightly ASan went red six nights running (2026-12-16 to 12-21) when
`while_read_over_buffered_input_is_linear` (~7 s native), the `/dev/zero`
streaming-ceiling test and the 3 MB `od` cases in `matrix-devices.test.sh` hit
the 30 s default. Those tests pin 600 s, and the spec runner gives every case
`SPEC_CASE_TIMEOUT` (600 s) through `spec_bash()`; a hung case still fails.

ASan has to know which stack the code is on. The parser and evaluators such as
jq switch to stacks of their own (`grow_stack.rs`), and a panic that unwinds
there leaves marks that ASan clears only within the bounds it knows. The same
memory then reports valid writes as `stack-buffer-overflow`, next to the warning
`ASan is ignoring requested __asan_handle_no_return`. Build with
`--cfg bashkit_asan`, as `nightly.yml` does: it announces each switch.

The ASan job runs in three parts per engine (`main`, `sweeps`, `engines`). Once
all tests passed, one job took longer than its 90 minutes. `ASAN_SWEEPS` in
`nightly.yml` names the slow integration modules: `sweeps` runs them and `main`
skips the same list, so nothing falls between the two.

A hermetic test must not wait on the host either. A `NetworkAllowlist` blocks
private IPs by default, and that precheck resolves the host with real DNS even
when an in-process `HttpTransport` answers the request. The mcpfs HTTP tests
spent ~2 s per run on that lookup and timed out at mcpfs's 5 s request limit
on Coverage; they now build their allowlist with `.block_private_ips(false)`.

Only a test that asserts a timeout sets a short deadline, and it sets it
explicitly. Before adding a cap test, confirm the cap is the sole limit that can
stop the script.

A deadline that exists only to notice a **deadlock** is the inverse case, and it
is sized to never be the thing that fails. What it detects does not finish late,
it does not finish, so waiting longer delays a verdict it cannot change, and the
only thing a tight number buys is a race with the machine.
`async_runtime_regression` in `realfs_tests.rs` is the example: a blocked
`RealFs` leaves the spawned waker task unpolled, so the `touch` on the FIFO
waits forever. Its `recv_timeout` was 500 ms against a 54-58 ms pipeline --
~9x, almost all of it one deliberate 50 ms sleep -- and it lost that race under
`cargo tarpaulin`, turning `Coverage` red on #3071, a Dependabot bump that
touched one npm lockfile and no Rust. `PIPELINE_DEADLINE` is now 60 s, ~1000x
the native cost, and a genuine block still reports within the minute.

Two refinements came from the same class recurring in the multi-tenant stress
suites (`python_tenant_stress_tests.rs`, `ts_tenant_stress_tests.rs`), which had
pinned a 10 s budget rather than inheriting the default:

- **Size the budget from a measurement, not from a number that looks roomy.**
  10 s reads generous until the load is timed. The slowest python tenant
  (`ManySmall`, 20 tenants on 4 worker threads) costs 455-710 ms natively, so
  10 s was ~14x headroom against a build documented right here as ~15x slower,
  and nightly #46806775136 lost that race on the `execution-plan` leg --
  `python3: execution timed out after 10.0s` where `MemoryError` was expected,
  required CI green on the same commit. Its TypeScript twin measured 420 ms
  against the same 10 s, ~1.6x margin once instrumented, and had simply not
  tripped yet. Both now pin the same 600 s `SLOW_BUILD_TIMEOUT`, ~850x the
  native cost.
- **A runtime's own `max_duration` is not the only clock.** Pushing out the
  python or ts limit alone leaves `ExecutionLimits::default()`'s 30 s shell
  deadline as the next thing that can preempt a cap, which is the identical
  race one layer up. A cap test clears *every* deadline above the cap; these
  files do it in their shared `tenant` helper.

`cap_loads_do_not_race_the_clock` and `ts_cap_loads_do_not_race_the_clock` pin
the split between the loads that assert a cap and the ones whose assertion *is*
the clock (the `Spin` load and the host-call-loop tests, which keep short
explicit deadlines).
They are plain `#[test]`s over the budget function, so re-tightening a budget
fails in milliseconds on any build instead of surfacing days later on an
instrumented nightly leg.

A third refinement: **a limit copied from a fuzz target changes meaning in a
replay.** `fuzz_crash_regressions.rs` rebuilds each libFuzzer crash unit the way
its target does, and copied the targets' 200 ms `ExecutionLimits::timeout` with
the rest of the limit set. In a target that timeout is a legitimate outcome --
libFuzzer moves on, and `fuzz_exec` folds the error into a synthetic result. In
a replay it is the inverse case above: every row asserts on a *diagnostic*, so a
trip either fails the row outright, as
`a_bare_banned_shape_framed_only_by_template_text_is_an_echo` does on the
`exec(..).expect("printf runs")` that establishes its precondition, or passes it
vacuously, because the invariants then run against the timeout's own error text
rather than the builtin's. The whole suite costs 0.02 s natively; under `cargo
tarpaulin` one `printf '%d' 'internal error:'` passed 200 ms and turned `Rust
coverage (plan=true, owned-jq=false)` red on #3093, a change to one awk helper
and this file. `HANG_BOUND` is now 10 s, three orders of magnitude of room, with
`hang_bound_is_not_a_latency_budget` pinning it. The stdout and stderr caps and
`max_commands` stay exactly as the target sets them: those are what the
invariants are about.

## A process-wide RSS budget is a per-build number

A test that asserts on a `/proc/self/status` RSS delta is measuring the
allocator as much as the code, so its ceiling belongs to the build, not to the
assertion. The three measuring tests in `adversarial_redteam_stress_tests.rs`
read `rss_budget_mib()`: 256 MiB uninstrumented, 1 GiB when a sanitizer's
shadow map is present.

AddressSanitizer inflates the same workload roughly sevenfold -- redzones
around every allocation, plus a 256 MiB default free-list quarantine that
holds freed blocks resident on purpose. `blackbox_builtin_adversarial_attacks`
costs a 49 MiB delta natively and 326-339 MiB under ASan, so it reddened both
nightly ASan legs in run 47263332281 against the flat 256 MiB budget while
required CI passed on the same commit. Nothing had leaked; the budget was
measuring instrumentation.

Two rules follow, and they are the same pair the bounded-child launchers below
already follow:

- **Scale the ceiling, do not skip the assertion.** A sanitized run keeps a
  real bound -- 1 GiB is ~3x the measured instrumented delta, while the
  runaway growth these tests exist to catch is multi-gigabyte against
  `tight_limits()` and a 512 KiB filesystem. Deleting the check on
  instrumented builds would retire the coverage on the build most likely to
  expose a leak.
- **Detect the build at runtime.** `cfg(sanitize)` is still unstable and this
  suite builds on the pinned stable toolchain, so `sanitizer_shadow_present`
  reads virtual size instead: a sanitizer reserves ~14 TiB of address space for
  its shadow map at startup (the same reservation that makes `RLIMIT_AS` fatal,
  below), three orders of magnitude above anything an uninstrumented test
  binary maps. `rss_budget_for` takes that measurement as an argument so both
  branches are reachable from a test -- measuring the live process can only
  exercise the branch the build is on -- and
  `rss_budget_follows_the_shadow_map` pins the threshold and both ceilings as a
  plain `#[test]`.
- **Read `/proc/self/status`, not `/proc/self/statm`.** `status` reports
  `VmRSS` and `VmSize` in kB; `statm` counts pages, and converting those needs
  the host page size. A hardcoded 4 KiB divides every number by 4 on a
  16 KiB-page aarch64 kernel and by 16 on 64 KiB-page ppc64, which loosens a
  ceiling instead of breaking it and so goes unnoticed.

A process-wide measurement also needs the process to itself, which is what the
`#[serial_test::serial]` / `#[serial_test::parallel]` split in that file is
for: without it a sibling test's allocations land inside the measurement and
the same assertion fails on unrelated pull requests.

## Bounded-child launchers cap CPU and stack, never address space

A supervised-child harness bounds its child with `ulimit -t` (CPU) and
`ulimit -s` (stack), plus parent-side wall, output-drain and peak-RSS
watchdogs. It must **not** set an address-space cap (`ulimit -v`,
`RLIMIT_AS`).

AddressSanitizer reserves roughly 14 TiB of *virtual* address space for its
shadow map during startup, so any `RLIMIT_AS` makes an instrumented child die
in `ReserveShadowMemoryRange` before it executes a line of test code. The
child's failure is then the launcher's cap, not the bound under test, and the
test fails for a reason unrelated to what it asserts. This reddened the
nightly ASAN job on run 257 (`awk_field_depth_bounded`, the only harness that
still used `ulimit -v`) while required CI, which is not instrumented, stayed
green on the same commit -- the same divergence shape as the CLI-path bug in
run 252.

Cap resident memory instead: sample the live child's RSS from the parent
(`ps -o rss=`) each poll, keep the maximum, kill on breach and assert the
peak afterwards so growth fails closed even when the child exits between
polls. RSS is also the better proxy for the runaway *allocation* such a bound
exists to catch, and it costs nothing in virtual space, so it holds on
instrumented and native builds alike. Size the ceiling from a measured native
peak with room for instrumentation: `awk_field_depth_bounded` peaks near
29 MiB natively against a 2 GiB ceiling, which an ASAN build fits comfortably
while multi-gigabyte growth still trips it.

`BOUNDED_CLI_LIMITS` in `threat_model_tests.rs` and the probe harness in
`bashkit-cli/tests/cli_oneshot.rs` are the reference launchers. For a test
that re-runs one of its own integration tests in a child (a crash regression
that would otherwise abort the shared binary, such as a native stack
overflow), use `tests/integration/bounded_child.rs`: `run` launches and
supervises the child, `is_child` gates the child body, and `on_small_stack`
runs it on a 2 MiB embedding stack. `awk_field_depth_tests` and
`jq_value_depth_tests` use it.

The same file holds one test whose guard is **throughput**, not a cap
(`ordinary_workloads_still_fit`), and it has the opposite constraint: its
budget has to sit *between* the linear cost and the quadratic one on the
slowest build, so it must be loose enough for ASAN and tight enough to still
fail. That interval is real and it found a real bug -- a quadratic `join`
(68 s for 300k elements unoptimized) passed against 600 s natively and only
overran it under ASAN, which is how nightly #247 surfaced it. Two rules follow:

- Size a throughput guard from the quadratic penalty, not from convenience.
  Shrinking the workload to buy headroom shrinks the penalty with it, and a
  small enough array fits the budget whether the code is linear or not.
- Make the linear path fast rather than the budget generous. Raising the
  budget to fit a slow linear run also lets a quadratic run through.

## Spawned CLI children get their own coverage profile path

A test that spawns the instrumented `bashkit` binary must point the child's
`LLVM_PROFILE_FILE` somewhere `cargo tarpaulin` does not merge.

A child inherits the *parent's* profile-path template, so it writes a profraw
named after the parent test binary into `target/tarpaulin/profraws/` -- the
directory tarpaulin merges. Supervised children are killed by design, and a
SIGKILLed process never flushes its profraw, so the merge step panics inside
`llvm_profparser` (`unreachable!("llvm_profparsers works on complete data")`)
and the Coverage job fails. It is a race on whether the victim flushed, so it
is intermittent: main Coverage runs 4588 and 4600 failed two days apart on
unrelated commits, each after all 2,441 tests had passed, while required CI --
which is not instrumented -- stayed green on the same trees. The same
divergence shape as the ASAN address-space bug above.

`bashkit::testing::child_profile_path()` supplies the path: one directory per
process, a unique file per call, removal left to the OS. Cleanup is
deliberately not guarded, because a killed child's foreign descendant can
still be writing there and a per-call remove could fail for reasons unrelated
to the test. A test that instead *asserts* on the child's profraw, as
`run_input_shape_bounded` does for its bounded-artifact receipt, sets
`LLVM_PROFILE_FILE` to its own path; the rule is only that the child never
writes into the merge set.

Two layers enforce it. `bounded_child_launcher_scan_tests` scans every crate
and fails any file that reaches the binary (`bashkit_cli_path()`,
`CARGO_BIN_EXE_bashkit`) without setting a profile path, and it fails closed
when the scan finds no spawners at all. The scan cannot prove the variable
survives the `bash -c` launcher and its `exec`, so
`bounded_cli_child_profile_points_outside_the_merge_set` has a real bounded
child print its own `LLVM_PROFILE_FILE` back.

Redirecting also fixes attribution: without it the CLI's counters land in a
file tarpaulin credits to the parent test binary.

## Public capability parity contract

[`contracts/capability-parity.json`](../../contracts/capability-parity.json) is the
canonical matrix for Rust `BashBuilder`, `BashTool`, and `ScriptedTool`, plus the CLI,
Python, NAPI JavaScript, browser WASM, and C ABI. Every capability/surface cell is
either supported with a `path#test-selector` that the owning package test job executes,
or unsupported with a concrete reason. This keeps intentionally narrow wrappers honest
without implying that every core capability belongs on every surface.

`just check-capability-parity` rejects incomplete cells, stale selectors, and generated
inventory drift. `just regen-capability-parity` updates the generated
[Public Capability Parity](../status/capability-parity.md) inventory. A wrapper option
change must update the executable surface test and manifest in the same change.

## Comparison Testing

Three gates compare a spec category against the real host tool:
`bash_comparison_tests`, `sed_comparison_tests` and `grep_comparison_tests`.
All are `#[ignore]`d for local `cargo test` runs because they need the host
tool; CI runs them together with `spec_tests:: --ignored`, which selects
exactly the gates because they are the only ignored tests in the module.
`scripts/update-spec-expected.sh` (`just check-bash-compat`) runs the same
set. Tests marked `### bash_diff` are excluded from comparison; `### skip`
excludes from both spec tests and comparison.

**A spec category without a gate is unverified, not verified.** Its
expectations are only a record of what Bashkit printed when they were written.
Pointing the gate at `grep` for the first time turned up seven expectations
that had captured Bashkit's own bugs — the `(stdin)` label, `-z` output
terminators, `-a` deleting NUL bytes, the binary-match diagnostic on stdout,
`-L`'s inverted exit status, and `-s` reporting exit 1 where GNU grep exits 2.
Wiring only `bash_comparison_tests` into CI had the same effect on `sed`: the
gate added with the GNU-sed work existed but never ran there.

Categories still without a gate: `awk`, `jq`, `yq`, `python`, `typescript`.
`awk` is not a straightforward candidate — the usual host `awk` is mawk, while
Bashkit targets gawk, so a gate would need `### bash_diff` on every gawk
extension (`**`, `gensub`, 3-argument `match`, `\u` escapes) and on `for (k in
arr)`, whose iteration order awk leaves unspecified.

### yq compatibility and fuzzing

The yq suite keeps a portable locked corpus for the jq-compatible mikefarah/yq
surface and replays the same cases against a real mikefarah/yq binary when one
is available. Set `MIKEFARAH_YQ=/path/to/yq` to make the live oracle explicit;
the locked cases always run, so CI does not silently lose all compatibility
coverage when the external tool is absent.

`yq_fuzz` varies YAML/JSON input, output format, jq expressions, and stdin versus
in-place execution. It must invoke `yq` directly, the removed legacy `yaml`
helper is not a valid fuzz oracle. The proptest layer pairs arbitrary YAML and
arbitrary filter text to enforce panic, diagnostic, host-path, and Debug-shape
invariants at the parser/evaluator boundary.

## Quarterly Competitor Regressions

Behavior fixes imported from peer shell interpreters live as checked-in JSON
under `crates/bashkit/tests/fixtures/competitor-regressions/`. Each quarterly
corpus records its source repository, inclusive review window, and expected
case count. Every case must include a stable kebab-case ID, full upstream
commit hash, commit date, script, locked stdout/stderr/status, oracle, optional
required Cargo features, and one classification:

- `pass`: Bashkit already matched the behavior when imported.
- `bug`: the import exposed a Bashkit defect; `resolution` must be `fixed` and
  the same corpus remains the regression test.
- `intentional_divergence`: `limitation_id` must resolve to a canonical `L-*`
  row in [Known Limitations](limitations.md).

Use `oracle: real_bash` only for portable shell behavior. The runner executes
those cases with the first `bash` on `PATH`, a cleared environment, and a fresh
temporary working directory. A case whose syntax requires a newer shell may
set `minimum_bash_major`; older host oracles skip only that comparison. Use
`locked` for platform-specific utilities, embedded runtimes, or HTTP; the
expected value must be established during review. HTTP fixtures use an injected
`HttpTransport`, never the network.

Quarterly import process:

1. Review upstream fixes since the prior corpus window; copy the smallest
   behavior reproducer and pin the full commit hash.
2. Add a new dated JSON corpus. Do not add a fetch step or generated executable
   source: fixture review is the trust boundary (TM-INF-032).
3. Run `just competitor-regressions`. Confirm every `real_bash` oracle and the
   Bashkit lane; fix tight regressions or classify a canonical limitation.
4. CI runs the same feature-complete, network-free lane. Schema, provenance,
   unique IDs, classifications, and limitation references are test-enforced.

## Imported BashBox Corpus

`spec_cases/bash/bashbox-*.test.sh` holds bash-parity cases copied from the
test suite of [BashBox](https://github.com/shipfastlabs/bashbox) (MIT, PHP port
of just-bash; attribution in `NOTICE`). One file per BashBox test file.
Imported 2026-10-07: 1,753 (script, stdout) pairs extracted, kept only those
whose recorded stdout matched host bash 5.2 under `LANG=C.UTF-8`, and whose
expectation is representable in the spec format (1,044 cases).

The original 420 compatibility skips have been retired. Four cases still
carry explicit skips for control characters in filenames, non-UTF-8 word
data and the printf width limit. Check the current directives in
`spec_cases/bash/bashbox-*.test.sh` for the exact cases.

Do not re-import over existing files; fix cases in place. If an intentional
divergence is found, switch the case to `### bash_diff` with a canonical `L-*`
row in [Known Limitations](limitations.md).

## Debian-Oracle Scoreboard

`scripts/debian-oracle/run.sh` (`just debian-oracle`) runs the
[pseudo-linus](https://github.com/JoaoHenriqueBarbosa/pseudo-linus) test bench
(MIT) against Bashkit: about 9,600 command cases across 45 tools (awk, jq,
sed, grep, coreutils, ...) whose stdout, stderr, exit status and final file
tree were recorded on real Debian. The adapter in
`scripts/debian-oracle/adapter/` loads each fixture into the in-memory
filesystem and compares with the bench's own `harness::compare_outcome`.

- **Fetched, not vendored.** Parts of the bench corpus derive from GPL test
  suites (GNU grep/sed), so the script clones it at a pinned commit
  (`PSEUDO_LINUS_REV`) into `target/debian-oracle/` at run time. Bump the pin
  deliberately and refresh floors in the same change.
- **Floors.** `scripts/debian-oracle/floors.tsv` holds each tool's minimum
  lenient pass count. The run fails when a tool drops more than one case below
  its floor (one case of slack for wall-clock timeouts). After a fix raises a
  score, run `scripts/debian-oracle/run.sh --update-floors` and commit the
  floors so the gain is locked in.
- **CI.** `.github/workflows/debian-oracle.yml` runs on PRs touching
  builtins, the interpreter or the scoreboard, weekly, and on demand. The
  table goes to the job summary; failing cases are uploaded as an artifact.
- Goldens come from Debian's tool versions (jq 1.7.1, GNU grep 3.11, gawk);
  version-specific gaps (Bashkit targets jq 1.8) stay as failures rather than
  being special-cased.

## Bash-Oracle Scoreboard

`scripts/bash-oracle/run.py` (`just bash-oracle`) replays 106 whole-script
cases through the bashkit CLI and diffs each with output recorded from real
bash 5.2 in `scripts/bash-oracle/expected/`. Where the Debian-oracle
scoreboard scores individual coreutils tools, this one scores shell behavior:
redirection, traps, arithmetic, globbing, `set -euo pipefail`, xtrace,
process substitution, parameter expansion errors.

- **Recorded, not live.** The recordings are the oracle, so a run needs no bash
  on the machine and does not drift with the runner's bash version.
  `record.py` re-records; it keeps a case only when two runs in different empty
  directories agree and the output carries neither a host path nor the working
  directory, which keeps clock-, pid- and cwd-dependent cases out of the
  corpus. The cwd rule also excludes sandbox identity: bashkit's virtual
  filesystem starts in `/home/user` whatever the process cwd is, by design.
  For the same reason the recordings are made with bashkit's sandbox identity
  (`HOME=/home/sandbox`, `USER=sandbox`), so a gap is behavior, not identity.
- **Two scores.** `match` is status plus stdout, what a script observes, and the
  number the bash-parity work tracks (90/106 at the time of writing). `strict`
  also requires bash's stderr text (69/106); it trails behind because most
  builtin diagnostics still lack bash's `SCRIPT: line N:` prefix. `floor.txt` holds both as `<match> <strict>` and the
  run fails when either drops.
- **CI.** `.github/workflows/bash-oracle.yml` runs on PRs touching the
  interpreter, parser, builtins or the scoreboard, and on pushes to main.
- A case that newly matches raises the floor in the same change; a case
  representing a documented gap stays a gap rather than being deleted, so the
  corpus keeps measuring it (see [limitations](limitations.md)).

## Compatibility Matrices

`scripts/compat-matrix/run.py` (`just compat-matrix`) is matrix differential
testing: one behaviour, swept across every context it can meet, run live
through the bashkit CLI and the host bash with GNU coreutils. It is the
technique that found #3141-#3145 and #3157-#3159 from outside, kept in the
repo so the next class is found first. See `scripts/compat-matrix/README.md`.

- **Matrices.** `matrices/*.toml` name a template and its axes (stage kinds,
  operand positions, readers, sizes); `@commands` expands to the commands
  bashkit provides that `commands.txt` lists and the host has. The list is
  pinned to the reference runner so extra tools on a runner image do not move
  the gate; covering a new command is a deliberate edit to it. Current matrices: `exit-trap` (EXIT trap in every forked
  context), `output-contexts` (producers in every redirection and stage),
  `devices` (endless devices in every reader), `operands` (every command with
  missing, unreadable, directory, empty, `--` and unknown-option operands) and
  `edges` (every command's `--help`, `--version`, unknown options, empty and
  closed stdin; compared by status and stream shape), `subshell-nesting` (a
  shell inside each kind of forked shell: `$BASHPID`, EXIT trap ownership),
  `shared-stdin` (what every command leaves of a loop's stdin, by its place in a
  pipeline and by what feeds the loop, including `find -exec`),
  `process-substitution` (a `<( )` or `>( )` list as a shell: `$?`, `set -e`,
  `set -u`, traps, stderr), `special-chars` (characters an implementation might
  reserve for itself, as data in every construct: #3231), `named-files` (a file
  named by an option or a script rather than as an operand: #3230),
  `nested-expansion` (every kind of expansion inside every place that holds
  one) and `nested-expansion-deep` (two levels, and values that look like
  syntax: #3221), `quoted-glob-words` (quoted text next to an unquoted glob, brace
  or extglob group, in commands and every kind of assignment: #3275),
  `transformations` (`${v@op}` and `${!ref@op}` for every operator and kind of
  parameter: #3281),
  `operand-escapes` (quotes, backslashes and `&` in every operand:
  #3246), `partial-output` (an error in the middle of the input: earlier results stay
  and the status says so), `numbered-input`, `job-stdin` and `script-on-stdin`
  (who shares a read position: #3217, #3213), `job-ids` (`$!` and `wait`: #3216),
  `expansion-errors` (`set -u`, `${x?m}` and arithmetic errors in every place that
  holds a word), `redirect-errexit` (`set -e` in a substitution outside a simple
  command) and `err-trap` (control flow in a handler) (#3268),
  `errexit-nested-eval` (`eval` and `source` that turn `set -e` off for all they
  run), `string-errors` (the status of a fatal error in `bash -c` with and
  without `set -e`) and `early-readers` (what `head`, `sed` and `grep` leave of
  a file, a pipe and a here-document) (#3302),
  `errexit` (#3220), `exit-trap-redirect` and `shell-start` (#3213),
  `exec-output`, `saved-output`, `late-jobs` and `exec-substitution` (where
  output goes once fd 1 or 2 is changed or copied: #3250). An axis of *nesting* belongs in every
  matrix about shell state: #3199 and #3200 both hid one level below a context
  that was already covered.
- **Compared:** status, stdout, and whether stderr is empty. stderr text is
  locale-dependent (GNU quotes `'x'` in C and `‘x’` in UTF-8), so it is only
  listed by `--wording` for triage.
- **Two gates.** `--emit crates/bashkit/tests/spec_cases/bash` records every
  matching case as `matrix-<name>.test.sh`, so the spec suite keeps them green
  with no bash on the runner (stderr text is merged in only when it is
  quote-free, alone, and already matched). `gaps.txt` caps the differing cases
  per matrix for the live run in `.github/workflows/bash-oracle.yml`
  (`compat-matrix` job, pinned to Ubuntu 24.04: bash 5.2.21, coreutils 9.4).
  Gaps rather than matches are counted so a runner missing a tool (its cases
  are skipped) cannot fail the gate. Lower a gap count in the change that
  earns it; regenerate emitted files rather than editing them.
- Commands whose host program is a different implementation from the one
  bashkit follows (Info-ZIP zip, mawk, ripgrep and Perl `shasum` wording) and
  host-layout commands are excluded per matrix, with the reason beside them.

A host run can be unlucky too: nothing orders `cat` and the substitution in
`cat <(echo a; echo b >&3)`. `run.py` asks bash again, up to four times, before
it counts a difference.

## Generated Security Guards

Each of these covers a class of reports instead of the reported scripts:

- `host_state_isolation_tests.rs` (TM-INF-013, TM-INF-018) runs the spec cases
  and extra probes on two simulated hosts whose clock, zone and environment
  differ, and fails on any difference. A scan of the source fails on a new read
  of the host's clock or environment; a line that may do so says why in
  `// host-state-ok: <reason>`. A new builtin is covered by its spec cases.
- `self_reference_tests.rs` (TM-DOS-026, TM-DOS-110) combines every kind of
  reference that can lead back to itself with every way to use it, and calls
  each embedded language recursively, in a child process on a 2 MiB stack.
  `deep_programs_end` (TM-DOS-027) feeds text nested 900 and 9,000 levels deep
  to every language and format that a builtin parses.
- `analysis_differential_tests.rs` (TM-ESC-032) compares what `analyze()` says
  with what ran. `drawn_scripts_hide_nothing` nests quotes, operands, places and
  commands at random. `drawn_programs_hide_nothing` draws programs in which one
  command changes what another means: functions that are defined, called and
  unset in any order, declarations whose value splits, runners inside runners.
  CI uses a fixed seed;
  `BASHKIT_ANALYSIS_DRAWS=200000 BASHKIT_ANALYSIS_SEED=7` searches further, and
  the `Analysis` job of `compat-search.yml` does so nightly with the run id as
  the seed. That job fails on a finding: a hidden command is a security bug, not
  an entry for the findings issue.

## Limit, Budget and Growth Sweeps

The matrices compare small inputs. Five sweeps cover size, with no bash needed
(#3201-#3203 were all size bugs no small case could show):

- `limit_sweep_tests.rs`, limits: each construct runs under each configurable
  limit at several values; it must give the unlimited result or an error naming
  the limit. Pattern matching must answer the same at any length.
- `limit_sweep_tests.rs`, budget: each construct that collects output must carry
  about the whole `max_live_intermediate_bytes`, so output copied or charged
  twice fails.
- `array_growth_allocation_tests.rs`, growth: four times the steps may allocate
  about four times the bytes. It counts allocations instead of time, so it does
  not depend on the machine.
- `limit_sweep_tests.rs`, commands: 80 commands print more than 1 MiB under the
  library's **default** limits; each gives all of it or fails. The CLI raises the
  limits, so a check through the CLI alone misses a library default (#3229).
- `growth_sweep_tests.rs`, time: filters and builders at one size and at four
  times that size, failing when the time grows like the square (`head -n` on a
  pipe did).

A new construct, limit or loop shape is one more row in the matching list.

## Nightly Differential Search

Two security sweeps use library fixtures. `concurrent_writes_share_combined_quota`
checks nested overlay writes at the combined byte limit and at four times the
payload size. `retained_http_client_expires_with_execution` checks HTTP access
after a direct call, nested subshells and four calls in one execution.

The matrices and sweeps cover combinations somebody thought of.
`scripts/compat-matrix/search.py` (`just compat-search`) draws random ones: a
behaviour, up to four nested contexts, a size and a locale from `search.toml`,
compared live with bash and reduced to the smallest script that still differs.

- `.github/workflows/compat-search.yml` runs it nightly for 30 minutes on
  Ubuntu 24.04. The run id is the seed, so each night draws other scripts and a
  finding can be replayed.
- **It never gates.** It is a workflow of its own because a release needs green
  Nightly runs. Findings go to one GitHub issue, edited in place by
  `scripts/compat-matrix/issue.sh`; only that job has `issues: write`.
- **A finding ends in a matrix.** Fix the class and add it to a matrix, which
  does gate. One that stays gets an issue and an entry in `known.toml`.
- Check of the search itself: against the 0.25.0 code it finds all of
  #3199-#3203 again. A report from outside that it could not have drawn means
  `search.toml` lacks a line.
- Scripts run without a setup `$(...)`: one consumes the first subshell id and
  hides EXIT trap inheritance (#3199).

## Oils Spec Pass Rate

`scripts/oils-spec/run.py` (`just oils-spec`) runs the whole upstream Oils
spec suite (bash column, ~2,760 cases) through bashkit and real bash and
publishes one headline number, bashkit passes over real-bash passes. It is a
measurement, not a gate: no floor, no CI job. See
[Oils Spec Pass Rate](oils-spec.md).

## Pinned External Oracles

A differential test that asserts byte-for-byte parity against a tool on
`PATH` is only as reproducible as that tool's version. Leave it unpinned and
the suite becomes a function of the runner image, which changes on GitHub's
schedule rather than ours. `ripgrep` (`scripts/install-ripgrep-ci.sh`,
`RG_VERSION`) and `jq` (`scripts/install-jq-ci.sh`, `JQ_VERSION`) are both
installed from a digest-pinned release in every job that runs their
differential tests — today `ci.yml`'s `test` job, `coverage.yml`, and
nightly's `asan` job. Both scripts verify a SHA-256 before the binary reaches
`PATH`, so a compromised release asset cannot become CI code execution, and
both prepend their install directory via `GITHUB_PATH` so the pin wins over
an image-preinstalled copy.

The jq pin was added after the cost was paid: when `ubuntu-latest` began
rolling from 24.04 to 26.04 the two images shipped jq 1.7 and jq 1.8, which
disagree on `--indent 0` (1.7 implied `--compact-output`, 1.8 emits newlines
without indentation, jqlang/jq#3232). One parity case went red on whichever
half of the fleet disagreed with the implementation, with no change on our
side, and the two halves could not both be satisfied.

**GNU coreutils is pinned by image, not by tool, and that is a stopgap.** The
`*_match_gnu` differential tests (`dd`, `join`, `od`, `pr`) require real GNU
coreutils and fail closed on Linux CI rather than skipping, which is why they
caught this. Ubuntu 26.04 installs uutils as the `coreutils` binary package,
so `dd --version` no longer says "GNU coreutils" and all four failed at once.
The jobs that run them — `ci.yml`'s `test`, `coverage.yml`'s `coverage`,
nightly's `asan` — are therefore pinned to `ubuntu-24.04`, the last image
shipping GNU coreutils as the default. That keeps the oracle at the 9.4 these
expectations were written against, but it is borrowed time: 24.04 runners
retire, and the pin stops those jobs exercising newer images. The durable fix
is to install the GNU oracle explicitly, as `rg` and `jq` are, so the image
stops deciding; it is deliberately not bundled with the unbreak-CI change
because moving the oracle's version can move the expectations with it, and
that deserves its own differential review. Note the tests already probe a
`g`-prefixed binary first (`gdd`, `god`, `gpr`) for Homebrew GNU on macOS —
`join` probes only `/opt/homebrew/bin/gjoin`, so it needs normalising before a
PATH-based GNU install would cover all four.

Pinning the oracle in CI does not help a developer whose distro ships an
older build, so a case whose expectation only holds from some version upwards
is gated rather than asserted unconditionally:
`assert_matches_from_jq((1, 8), …)` skips just that case on an older host
oracle and prints why. This is the same bargain `minimum_bash_major` strikes
for the competitor corpus. Gate the individual case, never the whole suite —
a skipped suite is indistinguishable from a passing one.

## SQLite CLI Differential Tests

CSV comparisons explicitly set the host CLI row separator to LF. SQLite
shell releases differ in their default CSV row endings (LF versus CRLF);
field contents, including embedded newlines, remain compared byte-for-byte.

## Differential Fuzzing

Grammar-based property testing using proptest generates random valid bash
scripts and compares Bashkit output against real bash. `just fuzz-diff`
(50 cases), `just fuzz-diff-deep` (1000). Part of the consolidated binary:
`cargo test --test integration -- proptest_differential::`.

Known exclusions: `pwd` (path differs), `wc` (formatting), filesystem ops (VFS).

## JavaScript Runtime Compatibility Tests

The NAPI-RS JS bindings must work across Node.js, Bun, and Deno. A separate
**runtime-compat** test suite using only `node:test` and `node:assert` validates
cross-runtime compatibility.

| Runtime | Versions | ava tests | runtime-compat | Examples |
|---------|----------|-----------|----------------|----------|
| Node    | 20, 22, 24, latest | Yes | Yes | Yes |
| Bun     | latest, canary | No | Yes | Yes |
| Deno    | 2.x | No | Yes | Yes |

### Maintenance Rules

1. New ava tests covering new API surface → add runtime-compat counterpart
2. runtime-compat tests use only `node:test`, `node:assert`, `node:module`
3. Files are plain `.mjs` (no TypeScript)
4. Keep files focused, one file per concern area
5. A test that needs something to have *happened* before it acts waits on the
   event that says so, never on a fixed delay. The ava suite runs on
   `windows-latest` as well as ubuntu (the `Runtime callbacks` lane of
   `js.yml`, which gates `JS Check`), and builtin dispatch there can take
   1.3-1.5s, so a sleep tuned on Linux loses the race about half the time.
   This cost two red runs on main (45816668178, 45980836967): a cancellation
   test slept 200ms assuming its `ctx.fetch` was in flight, then cancelled.
   When dispatch had not finished, no request was ever sent, so the server
   handler never ran and no amount of waiting afterwards could observe the
   disconnect the test asserted — the failure looked like a slow platform and
   was really a request that did not exist. Reproduce the shape with
   `bash.cancel()` before dispatch: exit 130, zero requests, zero closes.
   Gate on the real signal (`requestArrived`), and resolve the outcome from
   every event that could report it, raced against one generous timeout, so a
   pass is immediate and only a genuine failure fails
