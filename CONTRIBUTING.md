# Contributing to Bashkit

Thanks for your interest in contributing to Bashkit!

## How to Contribute

The easiest and most valuable way to contribute is to
[create an issue](https://github.com/everruns/bashkit/issues/new/choose). Bug
reports (especially a minimal script that behaves differently from real `bash`),
feature requests, compatibility gaps, and questions all help prioritize and
improve Bashkit.

If you'd like to contribute code, read on. If you use a coding agent (Claude
Code, Codex, Cursor, etc.), see [AGENTS.md](AGENTS.md) as well.

## Prerequisites

- **Rust toolchain**: `rustup` automatically selects the pinned development
  compiler in [rust-toolchain.toml](rust-toolchain.toml) (with `rustfmt` and
  `clippy`). Keep code compatible with the independent consumer Rust floor
  (Rust 1.96 — see
  [Testing Strategy](knowledge/operations/testing.md#rust-toolchain-and-consumer-compatibility)).
- **`just`** (task runner): `cargo install just`, `brew install just`, or your
  OS package manager.
- **Python 3.11+** (plus `PyYAML` — `pip install pyyaml` or `python3-yaml` —
  for `just check-workflow-parity` and workflow unit tests): used by `just check`
  validation scripts (`check_okf.py`, `check_doc_links.py`,
  `check_monty_fork.py`, etc.).
- **Optional CI tools** (install only when needed):
  - `cargo-vet`: `just install-vet` (required by `just pre-pr` and CI `Audit`)
  - `okf-lint`: `just install-okf-lint` (validates `knowledge/` in CI `Lint`)
  - `cargo-deny`: `cargo install cargo-deny --locked` (license/source policy)
  - `ruff`: linting Python bindings (`just python-lint`)
  - `pnpm` + Node.js 22+: JS/WASM bindings and docs site

## Setup

```bash
# Fork on GitHub, then clone your fork
git clone https://github.com/<your-username>/bashkit.git
cd bashkit
git remote add upstream https://github.com/everruns/bashkit.git

# Build
just build

# Run core tests (HTTP + single-threaded failpoints)
just test
```

## Development Workflow

1. Sync your branch with `upstream/main`
2. Create a feature branch
3. Write a failing regression test (for bugs) or spec/unit tests (for features)
4. Implement the change and update affected docs / `knowledge/`
5. Run local checks: `just check`, `just test`, and `just pre-pr`
6. Open a pull request using the
   [PR template](.github/pull_request_template.md)

## Commands

```bash
just --list       # Show all commands
just build        # Build default workspace crates
just test         # Run HTTP-enabled tests + single-threaded failpoint tests
just fmt          # Format code (auto-fix)
just check        # fmt + clippy + cargo test + script & doc/OKF checks
just vet          # Run cargo-vet supply chain audit (install via: just install-vet)
just pre-pr       # just check + just vet
```

> **Never run `cargo test --all-features` in a single invocation.** Linking
> every embedded runtime (Monty, ZapCode, Turso, CPython WASM, russh, reqwest)
> at once can exhaust memory, and failpoint tests use process-global state that
> requires `--test-threads=1`. Run feature slices instead — see
> [Local test commands](knowledge/operations/testing.md#local-test-commands).

## Code Style & Policy

- Format with `cargo fmt --all`
- Lint with `cargo clippy --all-targets -- -D warnings` (CI also runs
  `--all-features` and `--no-default-features`, plus
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features`)
- Dependency policy: avoid adding new crates unless clearly justified. Changes
  to `Cargo.toml` / `Cargo.lock` must pass `cargo deny check`,
  `cargo vet --locked` ([.cargo/supply-chain/config.toml](.cargo/supply-chain/config.toml)),
  and the consumer MSRV check (`python3 scripts/check-msrv-consumer.py --profile default`).
  See [Dependency Policy](knowledge/operations/dependencies.md).

## Commits & Attribution

Follow [Conventional Commits](https://www.conventionalcommits.org) (use `chore`
for updates to `knowledge/` and `AGENTS.md`):

```text
feat(parser): add brace expansion support
fix(awk): handle regex in gsub correctly
docs: update compatibility scorecard
test: add array edge case tests
```

Commit under your real identity and omit AI co-author trailers.

## Adding Features & Writing Tests

1. Read the relevant design docs in [knowledge/index.md](knowledge/index.md)
2. Add spec tests in `crates/bashkit/tests/spec_cases/` for shell/builtin
   behavior
3. Add new Rust integration test modules under
   `crates/bashkit/tests/integration/` (wired into `main.rs`) rather than adding
   new top-level `crates/bashkit/tests/*.rs` binaries, unless the test needs
   process isolation (see
   [Integration Test Binary Layout](knowledge/operations/testing.md#integration-test-binary-layout))
4. Implement the feature
5. Update affected documentation:
   - [crates/bashkit/docs/compatibility.md](crates/bashkit/docs/compatibility.md)
     if shell compatibility changed
   - [knowledge/operations/limitations.md](knowledge/operations/limitations.md)
     if adding or removing a limitation
   - Run `just regen-builtins` if registered builtins changed
   - Update affected `knowledge/` concepts following the
     [Knowledge Maintenance Contract](knowledge/knowledge-contract.md) (YAML
     frontmatter `type`/`title`/`description`, directory `index.md` entry, and
     relative cross-links; validated by `just check-okf`)

### Spec Test Format

Spec tests live in `.test.sh` files under `crates/bashkit/tests/spec_cases/`:

```sh
### test_name
# Optional description
echo hello world
### expect
hello world
### end

### skipped_test
### skip: reason for skipping
command
### expect
expected
### end
```

Verify spec expectations against host `bash` with `just check-bash-compat`.

## Language Bindings & Sub-packages

| Area | Path | Guide / Local check |
|---|---|---|
| Python (PyO3) | `crates/bashkit-python/` | `just python-lint`, [Python Package](knowledge/runtimes/python-package.md) |
| Node / Bun / Deno (NAPI-RS) | `crates/bashkit-js/` | [Node Package](knowledge/runtimes/node-package.md) |
| Browser / Edge (WASM) | `crates/bashkit-wasm/` | `just build-wasm`, [Browser Package](knowledge/runtimes/browser-package.md) |
| WASI module | `crates/bashkit-wasi/` | `just build-wasi`, [WASI Module](knowledge/runtimes/wasi-module.md) |
| C ABI | `crates/bashkit-capi/` | `./scripts/build-c-api.sh`, [C API](knowledge/runtimes/c-api.md) |
| Docs site | `site/` | [Documentation Architecture](knowledge/operations/documentation.md) |

## Reproducing CI Checks Locally

CI runs a broad set of checks on pull requests (fork PRs run without secrets).
If a CI job fails, use this map to reproduce it locally:

| CI Job / Workflow | Local command |
|---|---|
| `Lint` (format, clippy, rustdoc) | `cargo fmt --all -- --check && cargo clippy --all-targets --all-features -- -D warnings && RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` |
| `Lint` (OKF, doc links, scripts, Monty fork) | `just check-okf && just check-doc-links && python3 -m unittest discover -s scripts/tests -p 'test_*.py' && just check-monty-fork` |
| `Test (…)` (one job per suite) | `just test` (plus slices in [Testing Strategy](knowledge/operations/testing.md#local-test-commands)) |
| `Native jq` | `just test-jq` |
| `Audit` | `cargo deny check licenses sources && just vet` (full lockfile scan: `./scripts/audit-lockfiles.sh`) |
| `Rust 1.96 consumer (msrv)` | `python3 scripts/check-msrv-consumer.py --profile default` |
| `WASM web` | `just build-wasm` |
| `Builtins drift` | `just regen-builtins` and check `git diff` |
| `Bash / Debian oracle` | `just bash-oracle` / `just debian-oracle` |
| `Fuzz build and smoke` | `python3 scripts/fuzz-smoke.py`, `--shard NAME` for one job (requires pinned nightly + `cargo-fuzz`) |

## Pull Request Checklist

- [ ] `just check` and `just test` pass, plus `just install-vet && just vet` (required by `just pre-pr`)
- [ ] Rebased on latest `main`
- [ ] Affected `knowledge/` and docs updated (`just check-okf` and `just check-doc-links` pass)
- [ ] CI green

## Architecture & Knowledge Base

Start at [knowledge/index.md](knowledge/index.md) for persistent design and
engineering docs, including:

- [Architecture](knowledge/foundations/architecture.md) — overall design
- [Parser](knowledge/foundations/parser.md) — lexer/parser details
- [Virtual Filesystem](knowledge/foundations/vfs.md) — VFS implementations and limits
- [Testing Strategy](knowledge/operations/testing.md) — test suites, slices, and CI expectations
- [Threat Model](knowledge/security/threat-model.md) — security invariants and mitigations

## Questions?

Open an issue at https://github.com/everruns/bashkit/issues or ask on
[Discord](https://everruns.com/discord/bashkit).
