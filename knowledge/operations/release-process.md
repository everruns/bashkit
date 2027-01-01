---
type: Playbook
title: Release Process
description: Versioning, validation, tagging, and publication to crates.io, PyPI, and npm.
tags:
  - bashkit
  - release
  - operations
---

# Release Process

## Status

Implemented

## Abstract

Releases are initiated by asking a coding agent to prepare the release; CI automation handles the rest.

## Versioning

[Semantic Versioning](https://semver.org/): MAJOR = breaking API changes, MINOR = new features/builtins, PATCH = bug fixes/docs.

## Release Workflow

Flow: **prepare → verify-can-publish → merge → monitor-published**.
Skipping the verify step risks tagging a release that fails to publish to
crates.io / PyPI / npm (as v0.4.0 did, requiring the v0.4.1 hotfix);
skipping the monitor step risks declaring "shipped" while a registry
silently failed.

### Human Steps

1. Ask the agent to create a release ("Create release v0.2.0").
2. Review the PR, including the agent's publish-readiness report.
3. Merge to main, CI creates the GitHub Release and publishes.
4. Ask the agent to monitor publishing until all registries show the new version.

### Agent Steps (automated)

0. **Ensure full git history**: cloud sandboxes are commonly shallow-cloned
   (depth ≈ 50), silently hiding commits and yielding a wrong changelog. Run
   `git fetch --unshallow origin main 2>/dev/null || git fetch origin main`
   and cross-check with the GitHub compare API
   (`/repos/everruns/bashkit/compare/v<prev>...main` → `total_commits`); if
   local `git log v<prev>..HEAD | wc -l` disagrees, the clone is still shallow.
1. **Determine version**: human-specified, or suggest from changes.
2. **Update CHANGELOG.md** (format below).
3. **Update version across all manifests** (must match the workspace version):
   workspace `Cargo.toml`, the `bashkit` path-dep pins in
   `crates/bashkit-cli/Cargo.toml` (with those of `bashkit-git`, `bashkit-markkit`
   and `bashkit-fetchkit`), `contrib/git/Cargo.toml` and
   `crates/bashkit-scripted-tool/Cargo.toml`,
   `package.version` and the `bashkit` requirement in
   `contrib/markkit/Cargo.toml` and `contrib/fetchkit/Cargo.toml`,
   `contrib/{markkit,fetchkit,git,llm}/{python,node}/Cargo.toml` and
   `contrib/{markkit,fetchkit,git,llm}/node/package.json`,
   `crates/bashkit-js/package.json`,
   `crates/bashkit-wasm/package.json`, and `Cargo.lock`
   (`cargo update -p bashkit -p bashkit-cli -p bashkit-scripted-tool ...`).
   - Refresh the **auxiliary lockfiles** too. `crates/bashkit/fuzz`,
     `contrib/llm`, `contrib/markkit`, `contrib/fetchkit`, `examples/hyperlight`, `examples/hyperlight/host` and the two
     `test-fixtures/random-fs` workspaces are separate
     workspaces whose lockfiles pin `bashkit` through a path dependency, so a
     workspace version bump leaves each one stale:
     `for m in contrib/llm contrib/markkit contrib/fetchkit crates/bashkit/fuzz examples/hyperlight examples/hyperlight/host
     crates/bashkit-js/test-fixtures/random-fs crates/bashkit-python/test-fixtures/random-fs;
     do cargo metadata --manifest-path "$m/Cargo.toml" --format-version 1
     >/dev/null; done`, then commit the result.
     Nothing fails when they rot. CI builds them without `--locked`
     (`cargo +nightly fuzz build`), so a stale lockfile is silently updated in
     the runner and the job still passes, while `scripts/audit-lockfiles.sh`
     keeps scanning the stale dependency set — an advisory scan of crates that
     are no longer what builds. They drifted to 0.18.0 and 0.18.1 against a
     0.18.2 workspace this way, still resolving a `jaq-json` registry crate
     that had been vendored into the tree. Verify with
     `cargo metadata --locked --manifest-path <m>/Cargo.toml`, which fails
     whenever a lockfile no longer matches its manifests.
   - Bump the `bashkit = { version = "X.Y.Z", ... }` snippets in docs
     (`README.md`, `docs/`, `crates/bashkit/docs/`, `crates/bashkit/src/lib.rs`);
     `python3 scripts/check_doc_links.py` (CI Lint) lists every stale pin.
   - Refresh the self-hosted API references: `just apidocs` and commit any
     changes. The `apidocs-drift` workflow only checks TypeScript weekly (its
     regen needs a Rust build), so a release is the reliable point to catch TS
     drift. See [Documentation Architecture](documentation.md) ("API reference hosting").
4. **Run local verification**: `cargo fmt --check`, `cargo clippy
   --all-targets --all-features -- -D warnings`, `cargo test`.
5. **Verify publish-readiness** (catches what local tests don't, the
   `cargo publish` packaging step, missing files, version drift):
   - `cargo publish --dry-run -p bashkit-cpython-wasm` must succeed and the
     `.crate` must stay under crates.io's 10 MiB limit (it embeds the CPython
     snapshot as xz; ~7.8 MiB with requests/httpx and urllib.request preloaded). `bashkit` depends on the same version
     of it, so `publish.yml` publishes it first and the `bashkit` dry-run only
     resolves once that version is live. Cargo 1.95 leaves publish dry-run
     archives under temporary staging directories. Run `cargo package -p
     bashkit-cpython-wasm` to finalize the verified `.crate` under
     `target/package/` before the size check; measuring the old publish output
     path stopped 0.19.0 before any Rust crate upload. Regression coverage
     exercises both sides of the 10 MiB boundary without registry credentials.
   - Verify the six release packages that Cargo can stage together with the pinned Cargo:
     `cargo publish --dry-run -p bashkit-cpython-wasm -p bashkit-monty-types -p bashkit-monty -p bashkit -p bashkit-git -p bashkit-scripted-tool`
     (`--allow-dirty` during preparation). Cargo stages selected workspace
     packages in a temporary registry and builds the packaged dependency graph,
     including new internal crates that do not exist on crates.io yet. A lone
     core dry-run cannot resolve the unpublished CPython dependency; a proxy
     against an older published core would miss the new package graph. No
     manifest rewriting or `--no-verify` is needed. `just release-check` runs
     this exact preflight, and checks only the archives of `bashkit-markkit`,
     `bashkit-fetchkit` and `bashkit-cli`, which depends on both. Individual dry-runs in `publish.yml` still follow
     dependency order after each prerequisite reaches crates.io. Packaging
     caught the v0.4.0 → v0.4.1 incident: a rustdoc guide outside the crate
     directory built locally but was absent from the archive.
   - PyPI / npm: confirm the feeding pipelines still build (`maturin build
     --release`, `napi build`, browser WASM build smokes) when changes touch
     packaging.
   - Version sync: all manifests read the same `X.Y.Z`, and it is greater
     than the latest published version on every registry (`cargo search
     bashkit`, `pip index versions bashkit`, `npm view @everruns/bashkit
     version`, `npm view @everruns/bashkit-wasm version`). A missing registry
     entry is valid only for a package's first release.
   - On any failure, fix root cause and re-run before opening the PR, do
     **not** merge a release PR with a known-broken publish path.
6. **Commit and push**: `chore(release): prepare vX.Y.Z` on a feature branch.
7. **Create PR**: same title, changelog excerpt + publish-readiness report in description.
8. **Monitor post-merge publishing**: watch `release.yml` create the
   Release + tag, watch `publish.yml`, `publish-python.yml`, `publish-js.yml`,
   `publish-wasm.yml`, `cli-binaries.yml`, `c-api-binaries.yml`, and
   `wasi-binaries.yml` to completion, run the
   post-release verification commands, and only declare "shipped" when all
   published artifacts (all nine crates on crates.io: `bashkit-cpython-wasm`,
   `bashkit-monty-types`, `bashkit-monty`, `bashkit`, `bashkit-scripted-tool`,
   `bashkit-git`, `bashkit-cli`, `bashkit-markkit`, `bashkit-fetchkit`; `bashkit`
   on PyPI, both npm packages, Homebrew, the C ABI archives, and `bashkit_wasi.wasm`) report the new
   version. If one fails, open a hotfix PR rather than leaving the release
   half-shipped.
   Three days after publishing (the `minimum-release-age` of `site/.npmrc`), raise
   `@everruns/bashkit-wasm` in `site/package.json`: the pin is exact and
   Dependabot skips `@everruns/*`, so the playground stayed on 0.17.1 until 0.26.0.

### Release example dependency boundary

The npm release tests install `examples/pnpm-lock.yaml` with
`pnpm install --frozen-lockfile --ignore-scripts`, then replace only the generated
`@everruns/bashkit` link with the downloaded release artifact. Both native and
Docker test jobs use this graph. Fresh `pnpm add` resolution during publication
would bypass the dependency review and security overrides used by CI, and must
not be used. Scoped API keys are fetched only after installation; the credential
fetch process exits before examples execute. See the
[Threat Model](../security/threat-model.md).

### CI Automation

- On merge to main, `release.yml` detects the `chore(release): prepare vX.Y.Z` commit, extracts notes from CHANGELOG.md, creates the GitHub Release + tag.
- On Release published, `publish.yml` / `publish-js.yml` /
  `publish-wasm.yml` / `publish-python.yml` publish to crates.io, npm, PyPI;
  each includes a published-version verification step.

## crates.io trusted publishing

The publishing workflow uses GitHub OIDC instead of a stored registry token.
Each publish job obtains a masked, short-lived token only after the package has
been verified without registry credentials. The pinned official authentication
action revokes the token when the job finishes; only the upload step receives it.
Token issuance alone does not prove a crate was published: retain the existing
registry verification and record the first successful OIDC release separately.

Before enabling the workflow, configure every published crate on crates.io to
trust this repository, the publishing workflow filename, and the `release`
environment. The workflow is [`publish.yml`](../../.github/workflows/publish.yml).
The GitHub `release` environment must allow only the `main` branch and `v*`
tags, preserving the existing main-based recovery path. The validated immutable
release source and dependency order remain mandatory. Check all nine crates:
`bashkit-cpython-wasm`, `bashkit-monty-types`, `bashkit-monty`, `bashkit`,
`bashkit-git`, `bashkit-cli`, `bashkit-scripted-tool`, `bashkit-markkit`, and
`bashkit-fetchkit`.

The repository's three-day registry age floor still protects normal dependency
updates. Only the seven `publish.yml` jobs with same-release crate dependencies
allow newly published versions while building the validated, immutable tag.
The preflight reads the crates.io sparse index for each exact tagged version.
If the version exists, it packages the tag source and checks the archive SHA-256
against the index checksum before skipping token issuance and upload. A missing
version is verified without credentials before obtaining an OIDC token. An
absent index entry is a missing version; other lookup or parse errors fail the
job. This makes a partially published release recoverable without retagging:
merge a workflow fix to `main`, then dispatch `publish.yml` from `main` with the
existing `vX.Y.Z` tag. The workflow still publishes the original tag commit.

`bashkit-markkit` and `bashkit-fetchkit` (`contrib/`) are workspaces of their own,
so their jobs run in their folders, with their lockfiles. An owner published
their first version, 0.26.0, by hand. `release-check` can't dry-run them, since
Cargo stages new packages only within one workspace: it checks their archives,
and `publish.yml` verifies them once the new `bashkit` is live. The same goes for
`bashkit-cli`: its features `markkit` and `fetchkit` are optional dependencies on
both crates, and crates.io refuses a crate whose dependencies are not there. So
`publish-bashkit-cli` needs both of their jobs.

`bashkit-git` (`contrib/git`) is a member of the root workspace, since
`bashkit-cli` depends on it: its job runs between those of `bashkit` and
`bashkit-cli`. It is not on crates.io yet. It needs `bashkit` 0.27.0, so its first
real version can't be published earlier. Before that release an owner publishes a
placeholder (an empty crate `bashkit-git` 0.0.0) and sets up the trusted publisher.
Without it, the job fails and `bashkit-cli` waits; publishing 0.27.0 of the tag by
hand and running the failed jobs again also works.

A new crate needs its first version published by an owner with a suitably scoped
API token before crates.io permits a trusted publisher. Complete that bootstrap
and configure trust before adding a new name to automated publication. Trusted
publishing cannot yank versions. Preserve any token needed for separate yank or
bootstrap operations; remove obsolete publishing credentials only after a real
OIDC publication succeeds and their other consumers have been checked.

## Add-on packages

`publish-add-ons.yml` publishes `bashkit-markkit`, `bashkit-fetchkit`, `bashkit-git`
and `bashkit-llm` to PyPI, and `@everruns/bashkit-{markkit,fetchkit,git,llm}` with five
platform packages each to npm. `release.yml` starts it with every release.
`publish-python.yml` uploads bashkit only when PyPI has all four in the same
version, because its extras name them and a stranger could claim a free name
(TM-INF-037). If an add-on failed, fix that first, then re-run the failed job.
Before the first release of an add-on, a person does this once:

1. On PyPI, add four pending publishers (account, Publishing), all with owner
   `everruns`, repository `bashkit` and workflow `publish-add-ons.yml`:
   `bashkit-markkit`, `bashkit-fetchkit`, `bashkit-git` and `bashkit-llm`, with
   environment `release-python-markkit`, `release-python-fetchkit`,
   `release-python-git` and `release-python-llm`.
   PyPI rejects a second pending publisher with the same settings, hence an
   environment for each. A pending publisher does not reserve the name, so do it
   shortly before the release. In the repository settings, create the four
   environments with the protection rules of `release-python`: GitHub creates a
   missing one on first use, without rules.
   PyPI allows an account three pending publishers at a time. `bashkit-git` has
   none yet for that reason. In the first release with add-ons, its PyPI job fails
   and `publish-python.yml` stops before the upload. Once one of the other three is
   public, add the publisher of `bashkit-git`, then re-run the failed jobs of
   `publish-add-ons.yml` and after them those of `publish-python.yml`.
2. As a member of the npm organization:
   `scripts/claim_npm_package.sh @everruns/bashkit-{markkit,fetchkit,git,llm}{,-darwin-x64,-darwin-arm64,-linux-x64-gnu,-linux-arm64-gnu,-win32-x64-msvc}`.

The workflow runs only at a release tag, because Windows signing requires one. If
a job fails, use "Re-run failed jobs": the binaries are kept, so what is public
already passes. `add-ons.yml` builds and tests the same packages on pull requests.

## Pre-Release Checklist

Apply the [ship checklist](../../.agents/skills/ship/SKILL.md). For a release,
also verify green CI on main, changelog entries since the last release, a
consistent version across all manifests (step 3), successful core publish
dry run and CLI package check, and passing `just check-workflow-parity`.
The new version must exceed the latest published version on every registry.

## Release and CI Parity

Release workflows must never test what CI does not. A release-only runtime
version or an ungated suite stays invisible until the tag exists, and by then
part of the release has already shipped: v0.17.0 reached crates.io, PyPI, and
`@everruns/bashkit-wasm` while the native npm package stalled because
`publish-js.yml` still ran ava on Node 20 after `js.yml` had gated it to Node
22+ (ava >= 8 requirement).

Operating systems count too, and the parity script does not check them.
v0.22.0 reached every registry except native npm because `publish-js.yml`
ran the whole ava suite on Windows while `js.yml` ran only one spec file
there; RealFs root handles (#3008) made two tests' temp-dir cleanup fail
with EBUSY or EPERM. The Windows lane of `js.yml` now runs the whole suite.

Images count as well. v0.25.0 stalled native npm because `publish-js.yml` runs
ava on Linux in `node:*-slim`, which has no CA certificates, and the HTTP
client could not be built without a trust store. The client now falls back to
bundled roots ([HTTP Transport](../security/http-transport.md)). The release
container stays without certificates, and `js.yml` runs the network tests with
the runner's store hidden.

`scripts/check_workflow_parity.py` (`just check-workflow-parity`, part of `just
check` and of the `scripts/tests` suite CI runs) compares each release workflow
against its CI counterpart and fails on:

- a runtime version tested at release time that CI does not test,
- a suite both workflows run, gated to more versions in the release workflow
  than in CI,
- `dtolnay/rust-toolchain` pins that disagree between workflows or with
  `rust-toolchain.toml`.

Lanes are declared in that script's `LANES`; add one whenever a new
publish workflow gains a runtime or version matrix.

Platforms are deliberately outside the check. Release workflows test macOS and
Windows that CI does not, and that extra breadth is worth keeping: it is what
caught a runtime-compat test mounting a hardcoded `/tmp`, which cannot exist on
a Windows runner.

## Post-Merge Monitoring

Confirm each target (workflow → check):

- GitHub Release (`release.yml`): `gh release view vX.Y.Z`
- crates.io (`publish.yml`): `cargo search` for `bashkit-cpython-wasm`, `bashkit-monty-types`, `bashkit-monty`, `bashkit`, `bashkit-git`, `bashkit-scripted-tool`, `bashkit-cli`, `bashkit-markkit`, `bashkit-fetchkit`
- PyPI (`publish-python.yml`): `pip index versions bashkit`
- npm Node (`publish-js.yml`): `npm view @everruns/bashkit version`;
  `npm dist-tags ls @everruns/bashkit` ("latest" points at it);
  its `optionalDependencies` name the five platform packages
- npm browser (`publish-wasm.yml`): `npm view @everruns/bashkit-wasm version`;
  `npm dist-tags ls @everruns/bashkit-wasm` ("latest" points at it)
- Homebrew (`cli-binaries.yml`): `everruns/homebrew-tap` formula bumped
- C ABI (`c-api-binaries.yml`): five target archives and SHA-256 files attached
- WASI (`wasi-binaries.yml`): `bashkit_wasi.wasm` and its SHA-256 file attached

If a workflow fails: `gh run view <run-id> --log-failed`, identify root
cause, re-run (transient) or open a hotfix PR (code/packaging bug, see
v0.4.0 → v0.4.1 for a worked example).

A red publish workflow does not by itself mean the package is missing. Check
the registry before treating it as a failed publish: the npm jobs publish and
then poll for the new version, and the poll can outlive its own success.
registry.npmjs.org serves packuments with `cache-control: public,
max-age=300`, so a CDN edge can answer with the pre-publish document for up to
five minutes, and npm's publish output says so ("may take a few minutes to
become available"). v0.18.1 published to npm at 00:45:29 and the 120s
verification poll failed at 00:47:32; the `latest` tag moved at 00:48:10. The
poll window now clears the 300s cache (`ATTEMPTS`/`SLEEP_SECONDS` in
`publish-js.yml`, guarded by `scripts/tests/test_release_workflow.py`).

Both npm lanes use `scripts/publish_npm.py`: pack once with lifecycle scripts
disabled, retain and hash those bytes, then publish that archive with provenance.
A staged-version E409 is recoverable only when the public registry reports the
same SHA-512 integrity and intended dist-tag within the bounded verification
window. Other upload failures remain errors. The helper never approves private
stages or changes credentials. The 0.19.0 browser upload returned E409 while the
exact version was already public as `latest`; treating that response alone as
failure made the workflow disagree with the registry. Unit coverage rejects
wrong bytes, wrong tags, authentication failures, and versions that stay private.

## Changelog Format

Use the latest entries in `CHANGELOG.md` as the template. Rules:

- `## [X.Y.Z] - YYYY-MM-DD` header.
- `### Highlights`, 2-5 most impactful, user-facing bullets, each with its PR link. Validate with `just check-changelog`.
- `### Breaking Changes` for MINOR/MAJOR with bold summary + before/after migration guide.
- Optional `### Contributors`: thank external contributors and security reporters by name (credit reporters only with their consent; link the GHSA from the Highlights security bullet).
- `### What's Changed` (not separate Added/Changed/Fixed), PRs in merge order (as GitHub generates them; scaffold with `python3 scripts/check_changelog.py --scaffold <prev-tag>`), format `* type(scope): description ([#N](URL)) by @author`.
- End with `**Full Changelog**: URL`.

## Package Names and Registries

- `bashkit-cpython-wasm` on crates.io (embedded CPython for the `cpython` feature; published first)
- `bashkit` on crates.io (core library)
- `bashkit-scripted-tool` on crates.io (`ScriptedTool` / `ToolDef` / `ToolRegistry`)
- `bashkit-cli` on crates.io (CLI tool)
- `bashkit` on PyPI (pre-built wheels)
- `@everruns/bashkit` on npm (native NAPI-RS bindings)
- `bashkit-markkit`, `bashkit-fetchkit`, `bashkit-llm` on PyPI and
  `@everruns/bashkit-{markkit,fetchkit,llm}` on npm ([add-ons](#add-on-packages))
- `@everruns/bashkit-wasm` on npm (single-threaded browser WebAssembly)
- `bashkit-capi` native archives containing `libbashkit` on GitHub Releases

## Publishing Order

Crates publish in dependency order: `bashkit` (no internal deps) then
`bashkit-scripted-tool`, `bashkit-git`, `bashkit-markkit` and `bashkit-fetchkit` (each
depends only on bashkit), then `bashkit-cli` (depends on bashkit and the last three). Python wheels (native matrix + the
reduced-feature Pyodide/Emscripten wheel, see [Emscripten Wheels](../runtimes/emscripten-wheels.md))
and both npm packages publish independently (no crates.io dependency). CI
workflows handle ordering automatically on GitHub Release.

## Workflows

### release.yml

Trigger: push to `main` with commit message starting `chore(release): prepare v`.
Creates the GitHub Release with tag + notes from CHANGELOG, verifies manual
runs are from `refs/heads/main`, the release source is reachable from
`origin/main`, and the tag points at the release commit, then dispatches
publish and binary-build workflows.

### cli-binaries.yml

Dispatched by release.yml after tag verification. Accepts only stable
`vX.Y.Z` tags, checks tag matches `Cargo.toml`, workflow ref resolves to the
tag, and the tag commit is reachable from `origin/main` before building.
Builds prebuilt CLI binaries (macOS aarch64/x86_64, Linux x86_64), uploads
to the Release, and pushes a Homebrew formula to `everruns/homebrew-tap`
(`brew install everruns/tap/bashkit`). The formula license matches the workspace
license. Generated tap commits use the configured human release identity.
The fine-grained tap PAT (`everruns/homebrew-tap` only, Contents read/write)
is the `HOMEBREW_TAP_GITHUB_TOKEN` secret of the `homebrew-tap` GitHub
environment, whose deployment policy admits only `v*` tags. Only the
`update-homebrew` job names that environment, and only its push step reads the
secret, which it hands to Git via askpass. The token is not in Doppler or in
repository secrets: anyone holding it can ship a formula that `brew install`
users run, so a workflow edited on a branch or pull request must not reach it.
Setup: Settings > Environments > `homebrew-tap`, deployment branches and tags
"Selected", tag rule `v*`, then add the secret there.

### publish.yml

Trigger: Release published. Publishes to crates.io in dependency order, then
verifies published versions. Each crate first passes `cargo publish --dry-run`
without registry credentials. The following `cargo publish --no-verify` upload
receives the step-scoped `CARGO_REGISTRY_TOKEN`, so dependency compilation never
inherits that credential. The `bashkit-scripted-tool` and contrib dry-runs run after the core is published, the CLI's after the contrib crates.

Rust, CLI, and C ABI release validation resolve the fetched tag once, validate the
manifest at that immutable commit, and pass its SHA to build checkouts. The tag
remains the release upload destination, never the build source after validation.
For Rust workflow-only recovery, merge the repair, then dispatch
`gh workflow run publish.yml --ref main -f tag=vMAJOR.MINOR.PATCH`.
The workflow ref must be the matching tag or current main; every crate is built
from the validated tag SHA, even when main has advanced. Registry verification
runs code from the trusted workflow revision and reads its expected version from
the validated tag rather than main's manifest. Never move an existing
release tag or rebuild already published registry versions. The CPython size gate
runs verified `cargo package` before measuring its finalized archive because
Cargo 1.95 publish dry-runs retain only a temporary archive.
Regression coverage: `scripts/tests/test_release_security.py`.

### publish-python.yml

Trigger: Release published (parallel with publish.yml). Builds wheels for
all platforms (matrix in [Python Package](../runtimes/python-package.md)), smoke-tests, publishes
to PyPI via trusted publishing (OIDC, no secrets; environment
`release-python` must exist in repo settings). Python version is read
dynamically from `Cargo.toml` via maturin (`dynamic = ["version"]`).

Windows wheels additionally require Authenticode signing in the separate
`release-windows-signing` environment. Its Azure OIDC identity has only the
Certificate Profile Signer role at the validated Public Trust profile's scope;
the environment must restrict deployment to release tags. The account, tenant,
client and profile identifiers in `scripts/windows-signing.json` are public
configuration, not secrets. Publisher identity validation is a human portal
step; do not substitute a Private Trust or test profile.

The source inspection job gates signing credentials. Unsigned Windows build
outputs use the `pypi_unsigned-*` namespace; only the signing job's verified,
repacked archive enters `pypi_files-*`. Native files require valid embedded
signatures and timestamps, and Python/metadata content cannot change during
signing. A signing/configuration/verification failure blocks publication rather
than falling back to the original wheel. The credential-free smoke jobs consume
the final archive. Unit and Windows integration coverage lives in
`scripts/tests/test_windows_signing.py`; see
[Python Package](../runtimes/python-package.md#authenticode-release-path) for
provisioning prerequisites and the remaining SAC enforcement check.

Before a new Python release, run `windows-signing-smoke.yml` from a
main-reachable `vX.Y.Z-signing-smoke-<12-hex-source-SHA>` tag. It uses the same
reusable signing job as publication and validates Azure OIDC, actual signing,
timestamps, repaired wheel metadata, pytest plugin loading and native execution.
Its artifact is a signed copy of the hash-checked historical 0.20.1 Windows wheel
for controlled comparison, never a registry release. Retain the run and artifact
digest as evidence; Windows Server success does not prove SAC-On enforcement.

### publish-js.yml

Trigger: Release published (parallel). Builds native NAPI-RS bindings
(macOS x86_64/aarch64, Linux x86_64/aarch64, Windows x86_64,
wasm32-wasip1-threads), tests on Node 20/22/24 (Node 20 runs the
runtime-compat suite, not the ava suites, since ava >= 8 needs Node 22.20+),
publishes to npm via npm trusted publishing (GitHub OIDC, `id-token: write`,
npm >= 11.5.1, provenance automatic); no `NPM_TOKEN`. JS package version is synced
from the workspace `Cargo.toml` by `build.rs` updating `package.json`.

The job publishes six packages: the five platform packages, then
`@everruns/bashkit`, which depends on them. It stops before the first one if a
name is not on npm yet, and each package is verified before the next, so nobody
gets a main package whose binding is missing. Trusted publishing cannot create a
package: `scripts/claim_npm_package.sh NAME...`, run once by a member of the npm
organization, publishes an empty 0.0.0 and adds the trusted publisher. Do this
before the release that adds a platform. If the job fails half way, use "Re-run
failed jobs": it has the same artifacts, so the packages that are public already
pass. A new dispatch builds other bytes and is refused.

Only a run whose ref is the release tag (`refs/tags/vX.Y.Z`, version matching
`package.json`) publishes as npm `latest`; every other ref, including a plain
manual dispatch from `main`, publishes under `next`. v0.17.0 landed on `next`
this way, and v0.17.1 is what put the native package back on `latest`.

To recover a release whose npm lane failed without cutting a new version,
dispatch `publish-js.yml` / `publish-wasm.yml` from `main` with the `tag`
input (`gh workflow run publish-js.yml --ref main -f tag=v0.20.1`).
`scripts/resolve_publish_source.sh` then builds the tag's exact commit and
publishes it as `latest`; the workflow definition must be the tag's or current
`main`'s, and the tag must be reachable from `main`. Package bytes come from
the tag, but `publish-js.yml` gates them with the workflow commit's
`crates/bashkit-js/__test__` (tests are not in the tarball), so a test fix
landed after the tag (v0.20.1's Rosetta timeout, #2780) still applies. Use this
when the failure was in the workflow or credentials, not in the shipped code;
a code bug still needs a patch release.

The publish job never runs `tsc`; it ships whatever the `js-stubs` artifact
carries. That artifact must list every `tsc` output (`.js` + `.d.ts` for each
`tsconfig.json` include). It once listed only `wrapper.*`, so 0.18.2 shipped
without `langchain.js`/`ai.js`/`anthropic.js`/`openai.js` while `package.json`
exported them. Guarded by `scripts/tests/test_js_publish_files.py`.

`tsconfig.json`'s `include` must name every `.ts` source in the package, even
one reached only through an import. tsc compiles a reachable import whether or
not it is listed, so an omission breaks no build: it narrows what the guard
above treats as a `tsc` output, disabling the guard for exactly the file it
left out. `runtime-functions.ts` landed that way in #2740, so v0.20.0 reached
the registry on crates.io and PyPI while all fifteen `Publish JS` test jobs
died on `ERR_MODULE_NOT_FOUND` for `runtime-functions.js`, leaving both npm
packages on 0.19.0. `include` completeness is now itself guarded by that same
test file -- treat `include`, the `js-stubs` list and `package.json` `files` as
one invariant, since each is a hand-maintained copy of the same set.

### publish-wasm.yml

Dispatched by `release.yml` from the verified release tag. Builds the
single-threaded `wasm32-unknown-unknown` browser bundle, runs the headless Node
integration suite, and publishes `@everruns/bashkit-wasm` to npm with
provenance via npm trusted publishing, same as `publish-js.yml`; the package version
is synced manually from the workspace version during release preparation.

CI and publication both use the `wasm-release` profile and run the package's
GNU Bash compatibility sample, compressed-size budgets, and npm archive tests.
The archive includes `build-info.json` with source commit and the shipped WASM
hash; inspect those fields after publication as well as npm version/dist-tags.
A current source checkout can still say `0.18.2` while containing hundreds of
commits absent from the published `0.18.2`, so version equality does not prove
artifact parity. See [Browser Package](../runtimes/browser-package.md).

### c-api-binaries.yml

Dispatched by `release.yml` from the verified release tag. Builds and attaches
the C header, examples, and shared library for macOS x86_64/Arm64, Linux
x86_64/Arm64, and Windows x86_64. Each archive has a SHA-256 sidecar; Linux and
Windows compile and run a C consumer before upload. The Windows job must enter
the Visual Studio developer environment before invoking `lib.exe` or `cl.exe`;
installing the Rust MSVC target alone does not expose those tools to later
shell steps. To recover an existing release after a workflow-only fix, dispatch
the current `main` workflow with the original tag input. Validation accepts only
the tag revision or current `main`, and still requires the tag to be reachable
from `main`; build checkout remains pinned to the tag.

### wasi-binaries.yml

Dispatched by `release.yml` from the verified release tag. Builds
`bashkit_wasi.wasm`, runs it from the Python host, and attaches it with a
SHA-256 file. The upload is a job of its own, so that the build and the test
have no token that can write. It has no tag input: it builds the commit that it is
started at, which has to be a release tag. A run on `main` that builds another commit
could write the caches of `main` (CodeQL `actions/cache-poisoning`). To repeat it, run
`gh workflow run wasi-binaries.yml --ref vX.Y.Z`. A mistake in the workflow itself needs a
patch release, or a manual upload of a build from the tag.
When `INTERFACE_VERSION` in `crates/bashkit-wasi/src/lib.rs` differs from the one
in the last release, the changelog names it under Breaking Changes: hosts have
to change. See [WASI Module](../runtimes/wasi-module.md).

## Authentication

- Add-ons: see [Add-on packages](#add-on-packages).
- `CARGO_REGISTRY_TOKEN` (crates.io token, publish scopes) in GitHub Actions secrets.
- PyPI trusted publishing: configure publisher at pypi.org for repo `everruns/bashkit`, workflow `publish-python.yml`, environment `release-python`.
- npm trusted publishing (GitHub OIDC), no npm token secret. On npmjs.com, each
  package's Settings > Trusted publisher: GitHub Actions, organization `everruns`,
  repository `bashkit`, workflow `publish-js.yml` (`@everruns/bashkit` and its
  five platform packages) or
  `publish-wasm.yml` (`@everruns/bashkit-wasm`), environment empty. Publish jobs
  need `id-token: write` and npm >= 11.5.1 (the step upgrades to a pinned npm if
  Node's bundled one is older). Do not set setup-node `registry-url`: its `.npmrc`
  carries a placeholder `NODE_AUTH_TOKEN`. The long-lived `NPM_TOKEN` was rejected
  before 0.20.1 and npm reported the auth failure as a 404 on
  `@everruns/bashkit-wasm`; an npm publish 404 on an existing package means auth,
  check the trusted publisher config first. Guarded by
  `scripts/tests/test_release_workflow.py`.

## Post-Release Verification

```bash
for c in bashkit-cpython-wasm bashkit-monty-types bashkit-monty bashkit bashkit-git bashkit-cli bashkit-scripted-tool; do cargo search "$c" --limit 1; done
npm view @everruns/bashkit version; npm dist-tags ls @everruns/bashkit
npm view @everruns/bashkit-wasm version; npm dist-tags ls @everruns/bashkit-wasm
pip index versions bashkit
gh release view --repo everruns/bashkit
```

If a registry is missing the version, check the corresponding publish workflow run.

## Hotfix Releases

Ask the agent for a patch release ("Create patch release v0.1.1 for the security fix"); same prepare/verify/merge/monitor flow.

## Rollback Procedure

`cargo yank --version X.Y.Z bashkit` (and `bashkit-cli`), use sparingly;
yanked versions still resolve for existing `Cargo.lock` files but aren't
selected for new projects.

## Release Artifacts

GitHub Release (tag, notes, source archives, prebuilt CLI and C ABI binaries),
crates.io crates, PyPI wheels, Node and browser npm bindings, Homebrew formula.
