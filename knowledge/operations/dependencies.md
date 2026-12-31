---
type: Playbook
title: Dependency Policy
description: Which third-party crates Bashkit keeps, which it trims, and which are deliberately not reimplemented in-house.
tags:
  - bashkit
  - dependencies
  - supply-chain
  - build
---

# Dependency Policy

## Status
Implemented

Bashkit is embedded by other people's programs, so every crate in the tree is a
crate a downstream consumer inherits, audits, and receives advisories for. The
default posture is therefore to keep the graph small — but "small" means *audit
surface*, not binary size, and the two are measured separately because they do
not move together.

## What the graph actually costs

Measured on `bashkit` at the browser feature set
(`--no-default-features --features bash_tool,jq`; the former `scripted_tool`
feature was an alias for `bash_tool`, so the numbers are unchanged):

| Configuration | Crates |
|---|---|
| `--no-default-features` | 112 → 91 after the trims below |
| `+ jq` | +21 |
| `+ http_client` | +36 |
| `+ typescript` | +47 |
| `+ python` | +67 |
| `+ ssh` | +89 |
| `+ sqlite` | +89 |

The embedded-runtime features dominate, and each is already off by default and
gated. The always-on core is where trimming is worth the effort.

## Trims in effect

Each is documented at its definition in the root `Cargo.toml`; the rationale
lives there, next to the pin, so it cannot drift away from what it explains.

- **`idna_adapter` pinned to 1.0.0** (lockfile-only). Removes the 21-crate
  ICU4X stack that `url` pulls in via `idna`. Consequence: non-ASCII domain
  names are rejected rather than normalised per UTS 46 — hardening for a
  sandbox allowlist, since it removes the homograph and punycode-confusion
  class from host matching.
- **`clap` with `default-features = false`.** Drops `color` and `suggestions`:
  7 crates whose job is to detect and paint a host TTY. Builtins write to the
  sandbox's virtual stdout, which is never a terminal.
- **`futures-util` with `default-features = false`.** Bashkit uses `StreamExt`,
  `FutureExt`, and `select`/`pin_mut!` only.
- **The zone database (`jiff-tzdb`) behind the `tzdata` feature** (on by
  default). See
  [Gate rather than reimplement](#gate-rather-than-reimplement).
- **`encoding_rs` behind the `iconv_charsets` feature** (on by default, listed
  by `bashkit-cli` and `bashkit-capi`, absent from `bashkit-wasm`). Gives
  `iconv` the WHATWG code pages (windows-125x, iso-8859-x, koi8, CJK).
  `for_label` reaches every table, so LTO keeps them all; same gate-don't-
  reimplement reasoning as `tzdata`. Without it, other charsets are refused
  with exit 1.
- **`anyhow` moved out of `bashkit` `[dependencies]` to `[dev-dependencies]`.**
  `bashkit` used `anyhow` only as a private error string wrapper inside the
  `jq`-gated `yq` builtin (`DataResult<T>`), which now returns `Result<T, String>`.
  Downstream consumers no longer inherit `anyhow` unconditionally and Rust 1.100's
  `unused_dependencies` lint is clean under `--no-default-features`.

## Monty forks

Monty is not taken from crates.io. Upstream 1.x replaced the custom tracker
trait with a concrete tracker and per-VM memory accounting with a process-global
allocator probe, which breaks bashkit's in-process multi-tenant contract. Bashkit
embeds Monty 1.7.0 as two workspace forks, `bashkit-monty` and
`bashkit-monty-types` (lib names `monty`/`monty_types`), that add a memory probe
and a checkpoint hook. They are published with each release before `bashkit`.
Upgrade by re-copying upstream source and re-applying the `bashkit fork:`
edits. See [Python Builtin](../runtimes/python-builtin.md#monty-17-embedding-forks-per-vm-metering-checkpoint-hook).

Upstream declares Rust 1.98 since 1.6.0. The forks keep Bashkit's floor of 1.96
with three groups of marked edits: ten calls of newer std helpers written out,
the `ruff_*` crates at 0.0.15 (the last release for Rust 1.96), and
`monty-macros` at 1.5.0 without its new `explicit_discriminants` attribute, a
compile-time lint. `scripts/check-msrv-consumer.py` proves the floor. Monty 1.8,
in beta in December 2026, needs new macros (`pyattrs`), so that move takes a
third fork or a higher floor.

`scripts/check_monty_fork.py` (CI lint job, `just check-monty-fork`) diffs both
forks against the SHA-256-pinned upstream 1.7.0 `.crate` files and fails on any
changed region without a `bashkit fork:` marker in it, in the comment or
attribute block attached to it (however long), or up to three lines above it,
on fork-only files without a marker header, on upstream files missing from
the fork (upstream tests excepted), and on any dependency or feature in a fork
`Cargo.toml` that differs from upstream's (the `monty-types` rename aside). Dependabot does not bump
crates only the forks declare, so upstream security fixes arrive by re-sync:

1. `scripts/check_monty_upstream.py` fails when crates.io has a newer stable
   `monty`/`monty-types` than the fork base, or when OSV (RustSec + GitHub
   advisories) lists a vulnerability for crates.io `monty`/`monty-types` or
   PyPI `pydantic-monty` at the base version. Name-matching tools (cargo
   audit/deny, Dependabot) miss both because the fork crates are renamed.
   A triaged advisory that does not affect bashkit goes in the script's
   `ACKNOWLEDGED` with its reason. `cargo deny` still covers advisories
   against the fork's own dependency versions (the Audit job).

   Its two halves run on different cadences, because they have opposite
   noise profiles:

   - **Advisories**, daily in `monty-upstream.yml` via `--no-release`. Green
     by default, and nothing else in the toolchain can match an upstream
     `monty` CVE by name, so a day is the right detection latency.
   - **Release drift**, in every maintenance pass as the full
     `just check-monty-upstream`. It goes red the moment upstream releases
     and stays red until a re-sync lands (1.4.0 to 1.5.0 moved ~9k lines),
     so on a schedule it reported a known state rather than news.

   The workflow calls the script directly: the `just` recipe takes no
   arguments and therefore cannot pass `--no-release`.
2. For a fix: re-copy the new upstream release into both forks, re-apply every
   `bashkit fork:` edit (the drift check lists what moved), bump `VERSION` and
   the two hashes in `check_monty_fork.py`, and copy upstream's new
   dependencies and features into each fork `Cargo.toml` (the check compares
   them with upstream's normalized manifest).
3. Run `python_fuzz` and the tenant stress soak (`BASHKIT_STRESS_ROUNDS=300`,
   as nightly runs it) before shipping, as the fork's own regression net.

What the 1.4.0 -> 1.5.0 re-sync (the first one) took, beyond that list:

- **Re-apply the edits with a 3-way merge, not by hand.** Upstream moved ~9k
  lines and touched every one of the 14 fork-edited files. Committing upstream
  1.4.0, the fork, and upstream 1.5.0 as three trees and merging left only 9
  conflicts, all in the repr helpers and the `fancy-regex` plumbing.
- **Prefer upstream's spelling for a renamed item.** 1.5.0 renamed the repr
  helper to `repr_should_truncate`; keeping that name let every *call site* go
  back to upstream verbatim, so the fork's semantics now live in the one
  helper body instead of in a marker at each call. Fewer markers is less to
  re-apply next time.
- **A changed region needs its own marker.** The marker window is the comment
  block attached to the item, so a second changed region lower in the same
  function (there, the two inverted `match` arms) needs a marker of its own.
- **Features and added dependencies are not markable**, so the fork has to
  take them: 1.5.0 put upstream's Linux thread-CPU clock behind `cpu-clock`,
  which `monty` enables on `monty-types`, pulling in `nix` (already exempt in
  `supply-chain/config.toml`). Update the `monty-macros` exemption too -- it is
  pinned `=<version>` by upstream and keyed per exact version.
- **Vendor the test files `src/` includes.** `#[cfg(test)]` modules inside
  `src/` `#[path]`-include files under `tests/`, and CI's
  `cargo test --workspace --lib` builds the fork lib test target even though
  `[lib] test = false` excludes it by default. 1.5.0 added two such modules and
  an `include_str!` fixture; missing files fail the build, and the `#[cfg(test)]`
  code may also need a dev-dependency (`serde_json`).
- **Expect Python-visible behavior to move.** 1.5.0 refuses
  `'ab' * (2**62)` with `OverflowError` (CPython's own error for a length that
  is not representable) rather than letting it reach the memory meter, so
  `huge_single_allocations_are_refused_up_front` accepts either that or
  `MemoryError`. 1.5.0 also passes an `ImportArgs` (module plus search path)
  where the host import callback took a bare name; bashkit offers host modules
  only and answers `NotFound` on the name, which keeps file imports out.

What the 1.5.0 -> 1.7.0 re-sync added to that:

- **Try the declared Rust version before believing it.** Building pure upstream
  on 1.96 showed ten small errors, not a real need for 1.98.
- **Probe the time limit again.** New types bring new walks. Nested shared
  objects through `==`, `hash`, `repr`, `copy`, `isinstance` and class lookup
  found three that ran past the limit, so the check moved into the recursion
  counter.
- **Compare new features with CPython, not only run them.** Dataclass
  inheritance ran without an error and printed wrong values.
- **jiff is linked once.** `monty-types` and bashkit must be on one major.

### A fork dependency may be marked ahead of upstream

A dependency's *version* or its *feature selection* (including
`default-features`) may diverge when the fork's `Cargo.toml` line carries a
`bashkit fork: <why>` marker, in the comment block directly above it or at the
end of the line. The check compares the whole dependency spec, so either kind
of drift is markable. What a marker does **not** cover:

- **Adding or dropping** a dependency. Re-sync cannot reconcile a crate
  upstream does not have.
- **Where the crate comes from** — `package`, `path`, `git`, `branch`, `rev`,
  `tag`, `registry`. These decide *which* crate is built rather than which
  version of it, so they are compared separately and are never markable. An
  edit keeping version and features identical while adding `path = "../evil"`
  or swapping `package` would otherwise read as upstream's dependency; only the
  declared renames (`monty-types`) carry `package` and `path`, and the rename
  check validates those on their own.
- **The same crate in another table.** A marker is scoped to the table it sits
  in, so a note on `[dependencies] serde` does not silence a
  `[build-dependencies] serde` drift — the second runs at compile time.
- **A `[patch]` or `[replace]` table.** These redirect a source without
  touching the dependency line the per-dependency check reads, so they are
  rejected on sight rather than compared; upstream has neither. `[patch]` in a
  non-root manifest is inert today, but the forks are published crates and a
  consumer may build one as its own workspace root.

A marker on a dependency that matches upstream is itself an error, so a note
left behind by a re-sync cannot silently excuse the next bump. Unlike source
edits there is no few-plain-lines fallback: a dependency table is one entry per
line, so the comment block is the whole window, and one note cannot cover the
entries around it.

This exists for the ten crates the forks share with bashkit's own crates
(`chrono`, `fancy-regex`, `getrandom`, `indexmap`, `jiff`, `num-bigint`,
`num-traits`, `serde`, `sha1`, `sha2`). They are declared twice, once in a fork and once in
the workspace, and Dependabot deliberately does not ignore them — bashkit has
to be able to move them and to receive their advisories. But a proposal for one
edits the fork manifest as well, so a strict fork-equals-upstream rule made
every such bump unmergeable: #2860 (fancy-regex 0.17 -> 0.20, getrandom
0.3 -> 0.4) is the shape, and it would have come back every week. Holding the
fork at upstream's version instead put two majors of fancy-regex in the graph.

`fancy-regex` and `nix` are marked ahead today, `monty-macros` and `ruff_*`
behind (the Rust floor above). Taking a shared bump therefore
means moving the fork line too, marking it, and re-applying whatever source
adaptation the new major needs. `fancy-regex` was unmarked briefly at the 1.5.0
re-sync when upstream Monty reached 0.20 (retiring the old `Captures<'_, str>`
adaptation in `re_match.rs`/`re_pattern.rs`, which upstream replaced with span
buffers), then marked again at 0.21 to stay aligned with the workspace. Because the `re` module is reachable from untrusted
Python, a major there can move Python-visible behavior:
`python_integration_tests::regex_semantics` pins the cases 0.20 changed
(`\xHH` above 0x7F matching the codepoint, word-boundary alternation) against
what CPython prints. fancy-regex's subroutine calls, whose compile-time
inlining 0.20's `max_prog_size` exists to bound, are not enabled by the fork's
default feature set, so no new compile-time blowup is reachable (TM-PY-033
still covers runtime backtracking).

Moving off 0.0.19 dropped the `jiter` Git patch (Monty 1.4 uses published
jiter 0.17 with pyo3 0.29), the `get-size2 =0.10.1` hold (Monty's ruff AST
moved to `compact_str` 0.10), and the `ruff_python_*` direct dependencies (the
`re` import gate is gone). The new third-party crates entered cargo-vet as
exemptions. `deny.toml` still bans `jiter/python`: its optional ASCII Python
string allocator dereferences `PyUnicode_New` without checking allocation
failure, and the feature stays out of the graph. The Python binding's
`num-bigint` must still match Monty's 0.4 line.

A workspace crate that is published to crates.io needs the same `policy.*`
entry from the other direction: `audit-as-crates-io = false`. cargo-vet calls a
member first-party by provenance -- it was not fetched from crates.io -- so once
the same name and version is also published, the two descriptions collide and
`cargo vet` refuses to run until an entry says which to believe. The gap is
quiet where it matters: CI runs `cargo vet --locked`, which never reaches that
check, so the Audit job stays green while the command is broken for every
developer and for refreshing `supply-chain/imports.lock` -- the non-locked run
is the only way to record publisher facts, which `[[trusted.*]]` crates such as
`tokio` need on every bump. `bashkit-scripted-tool` went public in 0.20.0 with
no entry and nothing failed until #2792 needed that refresh.
`scripts/tests/test_ci_supply_chain.py` derives the published set from the
`release-check` recipe (staged and packaged crates) and fails when one of those crates has no entry; a new
published crate must be added in both places.

## JavaScript test-tool audit boundary

The native JavaScript package constrains AVA's transitive file-tracing tools to
patched `glob` and `minimatch` versions. The minimatch floor is 11.0.10 after
GHSA-3924-r96c-gp9w exposed a shared matcher-cache key bypass in 11.0.9 and
earlier. The upstream `@vercel/nft` constraint
still selects vulnerable glob 13, so the package's pnpm overrides carry the
security floor until upstream catches up. These dependencies belong to test
instrumentation, not the published runtime. Keep the normal release cooldown
and audit gate; never suppress the cancellation-bypass or pattern-amplification
advisories. See [package overrides](../../crates/bashkit-js/package.json).

## YAML maintenance boundary

The `jq` feature's `yq` builtin uses `serde_norway` and
`unsafe-libyaml-norway`, replacing `serde_yaml_ng` and the archived
`unsafe-libyaml` (RUSTSEC-2024-0449). This changes maintenance ownership rather
than the YAML contract: Serde values, multi-document iteration and YAML
serialization remain, as does the parser's recursion ceiling of 128.
Bashkit still rejects alias tokens before deserialization, limits conversion
depth to 100, and shares the jq evaluator's existing limits (TM-DOS-101).

The initial fork review compared the published `unsafe-libyaml` 0.2.11 library
with `unsafe-libyaml-norway` 0.2.15: implementation files are identical; the
library delta adds one lint allowance, while test executables also rename
imports and simplify one loop. Dependency vet exemptions retain the prior
criteria at exact replacement versions; no audit advisory was suppressed.
Future version bumps still require source and contract review.

## Feature-unification edges

`branches` is a direct dependency of `bashkit` under the `sqlite` feature and is
never referenced by any Bashkit code. It exists only to turn its `std` feature on
for the whole graph. `turso_core` depends on `branches` with
`default-features = false`, and the resulting `no_std` body of `branches::abort()`
is `core::intrinsics::abort()`, an unstable intrinsic rustc removed in
1.101.0-nightly. Stable CI stayed green; the nightly AddressSanitizer job went red
on an unchanged tree (nightly run #242, 2026-10-04), because that job is the only
one that both tracks floating nightly and builds `turso_core` — `bashkit-cli`
enables `sqlite` by default, and Miri only builds `bashkit --lib` without it.

There is no version to bump to: `branches` 0.5.0, its latest release, carries the
same line, and `turso_core` requires `^0.4.3` regardless. Cargo has no way to add
a feature to a transitive dependency other than a direct edge, so the edge is the
fix. Enabling `std` is also the behaviour this build wants on its own terms —
`abort()` becomes `std::process::abort()`, which raises `SIGABRT` and honours
registered abort handlers, instead of a bare trap — and it drops the unstable
intrinsic from the graph entirely. The edge adds no crate to the tree and enables
no runtime surface by itself.

Remove it when `branches` compiles on nightly without `std`.

## The rustls backend is `aws-lc-rs`, for post-quantum key exchange

`bashkit` pairs reqwest's `rustls-no-provider` with an explicit
`install_default`, so the crypto backend is Bashkit's choice and exactly one
provider ever races for the process-wide slot. The backend comes from the
`aws-lc-rs` (default) / `ring` features, and `aws-lc-rs` wins when both are on.

`aws-lc-rs` offers the hybrid X25519MLKEM768 key exchange first. *ring* offers
P-384, X25519 and P-256 only, which is why rustls 0.23.48 deprecated its
provider. The US [statement of 2026-12-30](https://www.nist.gov/news-events/news/2026/12/usg-follow-joint-statement-post-quantum-cryptography)
asks for a quick move off prime-field curves other than P-384 and P-521, and
traffic recorded today can be decrypted later (TM-NET-040).

*ring* was the default from 0.2.1 to 0.26.0, only because of one build:

- 0.2.0 cross-compiled the aarch64 manylinux wheel on x86_64, and aws-lc-sys
  0.39.1 failed there: `AT_HWCAP2` is missing from glibc 2.17 headers. #1493
  moved to *ring*.
- 0.2.1 then failed in the same cross build with *ring* (`ARM assembler must
  define __ARM_ARCH`). #1495 fixed the cause by building on an arm64 runner.
- aws-lc-sys now defines `AT_HWCAP2` itself where the headers omit it.

WASM was not a reason. reqwest and rustls are native-only dependencies, so no
wasm target builds either backend. HTTP was left out there because wasm has no
sockets (#1811, #2141).

`ring` stays as an opt-in for toolchains that cannot build aws-lc-sys. Both
compile C and assembly; aws-lc-sys is larger, and some targets need CMake. Its deprecation is allowed at those call sites
(`bashkit`'s network client and its test, the `agent_tool` example). A
rustls 0.24 may remove the provider.

## oxc is held at 0.117.x by the vendored ZapCode parser

`bashkit` declares `oxc_parser`, `oxc_ast`, `oxc_allocator`, and `oxc_span`
for the TypeScript builtin. The parser brings in `oxc_syntax` transitively.
The vendored `zapcode_vendor/parser` from ZapCode 1.5.1 walks the oxc AST
directly on every target.
The versions match what upstream ZapCode 1.5.1 was written against.

History: while `zapcode-core` was still a native dependency it required
`oxc ^0.117`, so #2758's bump to 0.154.0 resolved a **second** copy of all 13
oxc crates, 37 minor versions apart, needed rustc 1.97.0 against the pinned
toolchain (the `WASM web package` job failed at resolution, the same shape as
the wasmtime 49.x failure in #2708), and added 19 unvetted crates, including
`compact_str` 0.10, `phf` 0.14 and `oxc_index` 5.0.

`oxc_*` stays in dependabot's `ignore` list outright: any oxc release past
0.117.x changes the AST the vendored parser walks. Moving it means porting the
vendored parser (or re-vendoring a newer ZapCode release) and bumping the
pinned toolchain in one deliberate change, not inside an aggregated
`chore(deps)` PR.

## markkit builds without email for the consumer Rust floor

markkit's `email` feature pulls `mail-parser ^1.0` (since markkit 0.3.2), and
every mail-parser 1.x declares `rust-version = 1.98`. `bashkit-markkit`
keeps bashkit's 1.96 floor, checked by its CI job. So
`contrib/markkit/Cargo.toml` lists markkit's
formats explicitly (`html`, `pdf`, `docx`, `pptx`, `spreadsheet`, `markdown`,
`odt`, `epub`, plus `email-body` on markkit) instead of `all_formats`, and the
`markkit` command does not read `.eml` input.

This replaced a version cap (`>=0.3.1, <0.3.2`) that held markkit on calamine
0.38 after RUSTSEC-2026-0628 (crafted .xls/.xlsb/.ods panics and unbounded
allocation) landed in calamine 0.39 via markkit 0.3.4. The cap also needed a
Dependabot `ignore` entry because Dependabot kept widening it (#3034, #3036);
dropping the feature instead of the version lets markkit track normal releases.

`markkit` and `markkit-cli` still move in lockstep: markkit-cli 0.3.x requires
the matching markkit patch release.
`test_dependabot_coverage.py::test_markkit_never_enables_mail_parser` fails if
`email` or `all_formats` returns or mail-parser reappears in `contrib/markkit/Cargo.lock`.
Add `email` back only with a deliberate floor raise to 1.98 or later. See
[Testing](testing.md#rust-toolchain-and-consumer-compatibility).

## Dependabot rules that keep its jobs runnable

- No prerelease requirement over a stable lock: `turso_core = "0.8.0-pre.1"`
  with 0.8.3 locked made Dependabot treat 0.9.0-pre.2 as in range and fail the
  whole "/" job. Require the stable version; bump to a prerelease by hand.
- Directories that path-depend on `crates/bashkit` (hyperlight guest,
  the `contrib/` crates, the two random-fs fixtures) see bashkit's workspace deps as their own. Their entry
  `allow`s only the crates their manifests declare, with
  committed lockfiles (cargo accepts only `auto`/`lockfile-only` as
  `versioning-strategy`; `increase` made the whole config fail to parse).
- Crates only the Monty forks declare are ignored in the "/" entry: the forks
  keep Monty 1.7.0's versions until upstream source is re-copied. Shared deps
  stay bumpable.
- Explicit 3-day release cooldowns on every entry (`cooldown.default-days: 3`,
  without `semver-*-days` on `github-actions`), mirrored by Cargo
  (`.cargo/config.toml` `global-min-publish-age = "3 days"`), pnpm (`.npmrc`
  `minimum-release-age=4320`), and uv (`pyproject.toml` `exclude-newer = "3 days"`
  with `uv.lock` `exclude-newer-span = "P3D"`). See
  [Maintenance](maintenance.md#release-cooldown-across-ecosystems).

`scripts/tests/test_dependabot_coverage.py` enforces all four, and
`scripts/tests/test_ci_supply_chain.py` enforces full 40-char SHA pinning on
third-party GitHub Actions plus `--frozen-lockfile` on every CI `pnpm install`.

## A source-built CI tool rides the toolchain of the step that installs it

`taiki-e/cache-cargo-install-action` and a bare `cargo install` both build from
source, so the tool version they can resolve is bounded by the toolchain active
*in that step*. On the pinned toolchain an unpinned tool resolves to the newest
release, and an upstream MSRV bump then breaks a tree that has not changed:
cargo-geiger 0.14.0 shipped requiring rustc 1.97 and nightly run 259 went red
the next morning with the unsafe-code audit skipped.

Two ways out, and the choice is per step: pin the version (`tool: name@version`
where the action reads it, or `--version`), or build on a nightly, which
outruns any released MSRV.

Which toolchain a step gets changed with the `dtolnay/rust-toolchain` schema.
The action dropped its `toolchain:` input and now always installs the
`rust-toolchain.toml` toolchain, so a job wanting nightly installs it
*alongside* the stable default (`rustup toolchain install nightly-<date>`) and
selects it per command (`cargo +nightly-<date> fuzz build`). A `cargo install`
in such a job therefore gets **stable**, not nightly, unless it says otherwise
— via `RUSTUP_TOOLCHAIN` on the step or `cargo +nightly-<date>` in its `run`.
Both cargo-fuzz installs needed that opt-in when the jobs migrated; reading the
exemption per job instead of per step would have reopened the geiger hole.

`scripts/tests/test_pinned_ci_tools.py` enforces this, and also rejects an
input the action silently drops — a pin that looks right and does nothing is
worse than no pin, because the job keeps reporting the failure it was meant to
fix.

## Measure size and audit surface separately

The `idna_adapter` pin removes 21 crates but only **15 KB (0.16%)** from the
release `wasm32-unknown-unknown` browser build, because LTO already dead-strips
the ICU tables — they sit behind lazy statics the linker proves unreachable.
Source-tree size is not a proxy for shipped bytes: `icu_properties_data` is
1.9 MB of source and near-zero shipped weight.

So: justify a dependency trim by audit surface, cold build time, and build
output size — and measure the binary before claiming anything about it. The
same pin is worth ~10% off a cold `cargo check` and ~70 MB of build output.

A trim also may not apply to every configuration. `turso_core` pulls
`icu_collator`, so any build with the `sqlite` feature keeps the ICU stack
regardless of the `idna_adapter` pin.

## Deliberately not reimplemented

Re-implementing a dependency in-house is occasionally right — the vendored
uucore argument surfaces in [Coreutils Args Port](../runtimes/coreutils-args-port.md)
are the precedent — but for the current tree it is not, and the reasons are
worth keeping so the question does not get re-litigated from scratch.

- **`url`** — the strongest-looking candidate and the wrong one. `reqwest`
  depends on `url` regardless, so under `http_client` a hand-rolled parser
  does not leave the tree; it only introduces a **parser differential between
  the URL Bashkit validates against the allowlist and the URL that actually
  gets fetched**, which is an SSRF allowlist bypass. `network/allowlist.rs`
  carries no `cfg(http_client)` gate — it is always compiled and always public
  API. After the `idna_adapter` pin `url` costs 6 crates. Keep it.
- **`flate2`, `bzip2`** — already pure Rust (`miniz_oxide`, `libbz2-rs-sys`),
  4 and 1 unique crates. Reimplementing DEFLATE or bzip2 is weeks of work
  against a compatibility surface with no margin for error.
- **`clap`** — used across ~25 files and emitted against by the coreutils port
  codegen. Trim its features; do not replace it.
- **`bigdecimal` / `num-bigint`** — back `printf`'s arbitrary precision. Three
  unique crates is a poor trade against bignum decimal correctness.
- **`md-5`, `sha1`, `sha2`, `hmac`** — zero unique crates each; they share the
  RustCrypto `digest` core. Reimplementing saves nothing and it is crypto.
- **`os_display`, `unit-prefix`** — genuinely trivial (3 crates, and
  `shell_quote` in `builtins/generated/format_support.rs` already covers most
  of `Quotable`), but they are imported by *generated* coreutils-port files, so
  removal means carrying rewrite rules in the porter. Low return.

## Build-only dependencies of `bashkit-cpython-wasm`

- `lzma-rs` (pure Rust, MIT) decodes the xz-compressed CPython snapshot in
  `build.rs`. Never linked into a binary. xz keeps the crate under the
  crates.io 10 MiB cap with more modules preloaded (see
  [CPython WebAssembly Runtime](../runtimes/cpython-wasm.md)).

## Vendored crates

- **`jaq-json`** is vendored into the jq builtin so its value operations can
  enforce memory limits (TM-DOS-110); `[patch.crates-io]` would not reach
  crates.io users. Its own dependencies (`bstr`, `bytes`, `foldhash`,
  `hifijson`, `indexmap`, `num-bigint`, `ryu`, `self_cell`) became direct
  optional deps of the `jq` feature, with upstream's version ranges — except
  `foldhash`, held at `0.2` against upstream's `^0.1` so the build links one
  copy instead of two (`hashbrown` requires 0.2). See
  [Vendored jaq-json](../runtimes/jaq-json-vendor.md) for the sync procedure.
  `experimental_jq` opts into Bashkit-owned checked array/object containers
  around the shared memory meter. jaq-core and jaq-std remain dependencies;
  ownership of this value/resource boundary is independent of language parsing
  and evaluation. The established `jq` feature keeps its current storage path.

## Gate rather than reimplement

Where a dependency is large but its domain is not something to reimplement, the
lever is a feature gate rather than an in-house rewrite.

The IANA zone database is the worked example. It backs `TZ=` in
`builtins/date.rs`. As `chrono-tz` it was the largest single artifact in the
tree, an 18.6 MB rlib of compiled tables that cost **911 KB (9.7%)** of the
release `wasm32-unknown-unknown` browser binary, 9,361,014 → 8,450,035 bytes.

That number is the contrast with the `idna_adapter` pin above, and the reason
the two are justified differently: ICU's tables are reachable only through code
paths LTO can prove dead, so they cost 15 KB; chrono-tz's were reached from a
`FromStr` over the whole zone table, so the linker had to keep them. Whether a
large data dependency actually ships depends on how it is reached, which is why
the rule is to measure rather than reason from source size. Timezone rules are emphatically not a
reimplementation target, so it sits behind the **`tzdata`** feature, on by
default and listed explicitly by `bashkit-cli` and `bashkit-capi`, and
deliberately absent from `bashkit-wasm`.

`jiff-tzdb` and `jiff` replaced `chrono-tz` (archived, RUSTSEC-2026-0555).
`jiff-tzdb` is the database as one block of TZif bytes, 0.2 MB, and jiff parses
a zone when a script names it. chrono-tz's tables held about 28,500 pointers,
which the dynamic linker had to correct at every start of a
position-independent binary, for scripts without `TZ` as well. Two rules come
with it:

- `date` hands the bytes from `jiff_tzdb::get` to `TimeZone::tzif` and never
  asks a jiff `TimeZoneDatabase` (`TM-INF-018`; `host_zoneinfo_is_never_read`
  covers it).
- bashkit depends on `jiff-tzdb` 1 itself. So `jiff` can stay on the major
  version of monty-types while Dependabot moves the zone rules. jaq-std is built without its
  `time` feature, which brought a second database; see
  [jq](../foundations/jq.md#time-and-time-zone).

Turning it off narrows the closed timezone set of `TM-INF-018` to UTC alone.
`date` then **reports that it cannot honour a named zone and exits 1**, rather
than formatting in UTC and returning a timestamp that looks right. Degrading
silently is the tempting choice and the wrong one: the caller cannot tell a
correct answer from a wrong one, and the failure surfaces later as bad data.
Unset, empty, `TZ=UTC`, and path-style values are unaffected — path-style forms
are a rejected request for a host zoneinfo file, not a request for a named
zone, so they resolve to UTC in every build and must not diverge with the
feature.

POSIX rules (`CET-1CEST`) need no database, but jiff reads them, so they are
refused in the same way without the feature.

The diagnostic never echoes the `TZ` value. A `TZ` can be path-shaped, and
reflecting it back is exactly how host state leaks into output; the existing
`invalid_timezone_fails_closed_without_echoing_host_state` guards the same
property on the other side of the gate.

`tests/integration/date_timezone_no_tzdata_tests.rs` pins the off side; the
`tzdata`-on modules beside it pin the other, and `main.rs` selects between them
so both configurations have coverage rather than one silently losing it.

The generalisable rule: when a dependency is large, narrow in use, and wraps a
domain with real correctness stakes (timezones, compression, crypto, Unicode),
gate it and give both sides of the gate tests. Do not reimplement it, and do not
leave the gated-off configuration untested.

## See also

* [Maintenance](maintenance.md) - Pre-release dependency and security maintenance requirements.
* [Coreutils Args Port](../runtimes/coreutils-args-port.md) - The in-house vendoring precedent, and its rewrite-rule machinery.
* [Browser Package](../runtimes/browser-package.md) - The slim wasm build whose feature set the trims are measured against.
