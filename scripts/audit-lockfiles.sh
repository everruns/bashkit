#!/usr/bin/env bash
#
# Run the advisory scan over every lockfile in the tree, in every ecosystem.
#
# Single source of truth for the advisory scan: both the CI `audit` job
# (.github/workflows/ci.yml, on every push and PR) and the nightly
# `advisories` job (.github/workflows/nightly.yml, on a schedule) call this.
# The suppression lists below used to live inline in ci.yml, so a second caller
# meant a second copy that could drift out of sync with deny.toml. They live
# here now; deny.toml and knowledge/security/threat-model.md must still agree
# with them.
#
# Why a scheduled caller exists at all: advisories are published against code
# that has not changed. A push-only scan leaves main unaudited for as long as
# nobody pushes, which is exactly when a fresh critical advisory is least
# likely to be noticed.
#
# Why discovery rather than a list: this repo has more than one workspace per
# ecosystem, and a `cargo audit` at the root only ever sees the root lockfile.
# Naming the others by hand failed twice — the fuzz lockfile rotted onto an
# unsound `anyhow` before it was added, and `examples/hyperlight/host` shipped
# wasmtime 38.0.4 with 16 advisories (two of them critical) because nothing
# audited it either. Discovering every lockfile covers a new workspace the day
# it lands.
#
# Why three ecosystems rather than cargo alone: the same lesson, one ecosystem
# out. Until 2026-10-02 this scan was cargo-only, so the npm and PyPI lockfiles
# were covered by Dependabot version bumps and nothing else. A bump is not a
# scan — it fires when a release exists, not when an advisory lands — and on
# 2026-10-01 seven advisories (four high) were found sitting in three lockfiles
# by hand, with no job that was ever going to fail. Coverage that stops at an
# ecosystem boundary is quiet, not clean.
#
# All three ecosystems are audited on every run, and each is reported
# separately, so one ecosystem's advisory never masks another's.

set -uo pipefail

# Accepted risks, per ecosystem. Every entry needs a rationale and a removal
# condition in "Suppressed advisories" in knowledge/security/threat-model.md.
# The cargo list must also match the `[advisories] ignore` list in deny.toml.
#
# RUSTSEC-2026-0543 classifies chrono as unmaintained across every published
# version. No patched upgrade exists. Keep current clock behavior while the
# crate remains. Recheck at each release via cargo-deny and this lockfile audit;
# remove the exception once it leaves the dependency graph or resumes
# maintenance.
#
# The RUSTSEC-2026-0555 (chrono-tz) exception was retired when named zones moved
# to jiff and chrono-tz left every lockfile.
#
# The earlier RUSTSEC-2023-0071 (rsa Marvin Attack, TM-CRY-002) exception was
# retired once RustSec marked `>= 0.10.0` patched and Cargo.lock resolved `rsa`
# 0.10.0.
#
# RUSTSEC-2026-0733: `eventsource-stream` panics when a stream starts with a
# byte order mark. Its newest release, 0.2.3, is affected. Only
# contrib/llm/Cargo.lock has it, through the Everruns drivers, and the shell
# catches the panic, so one `llm` command fails (tested in
# contrib/llm/tests/llm.rs). Remove once a fixed release is out or the drivers
# leave the crate.
IGNORED_ADVISORIES=(
    RUSTSEC-2026-0543
    RUSTSEC-2026-0733
)

# npm advisories, by GHSA/CVE id. Same bar as the cargo list above: every
# entry needs a rationale and a removal condition in the threat model.
#
# GHSA-fc5q-39xc-vjpf (CVE-2026-112366) - ReDoS in `picomatch`, where a glob
# built from a single repeated extglob branch (`+(*)`) slips past
# `analyzeRepeatedExtglob` and backtracks. The advisory covers `<= 4.0.7`,
# which is picomatch's entire release history, and lists no patched version,
# so there is nothing to upgrade to. picomatch is build tooling here and
# nothing else: `ava` and `@napi-rs/cli` in crates/bashkit-js, `vite` and
# `tinyglobby` in examples/browser, `astro` and `vite` in site. Every glob it
# compiles comes from repo config or a build tool's own defaults, never from
# tenant input, and no published package resolves it. Drop once picomatch
# ships a release above 4.0.7 that patches the advisory.
#
# The earlier GHSA-vfj7-8cjw-p6xm (braces) exception was retired after GitHub
# withdrew the advisory on 2026-10-23 as not practically exploitable.
IGNORED_NPM_ADVISORIES=(
    GHSA-fc5q-39xc-vjpf
)

# PyPI advisories, by OSV (or GHSA) id. Same bar as the npm list above — an
# entry needs a rationale and a removal condition in the threat model, which a
# test enforces.
#
# PYSEC-2026-4403..4406 - `orjson` hash-collision key substitution in loads(),
# two heap overflows in dumps() and a use-after-free in loads() on a released
# memoryview. Published 2026-12-10; every advisory's last affected version is
# 3.13.0, orjson's newest release, so there is nothing to upgrade to. orjson is
# resolved only by examples/docs-grep-agent/uv.lock, through langgraph-sdk
# (required) and langsmith; no published bashkit package depends on it, so it
# is reachable only when someone runs that example locally. The list applies to
# every discovered uv.lock: if another lockfile ever resolves orjson, revisit
# these entries rather than inherit them. Drop once orjson ships a release
# above 3.13.0 that patches them.
IGNORED_PYPI_ADVISORIES=(
    PYSEC-2026-4403
    PYSEC-2026-4404
    PYSEC-2026-4405
    PYSEC-2026-4406
)

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root" || exit 1

status=0

# `${arr[@]+...}` keeps an empty suppression list from tripping `set -u`.
cargo_ignore_flags=()
for advisory in ${IGNORED_ADVISORIES[@]+"${IGNORED_ADVISORIES[@]}"}; do
    cargo_ignore_flags+=(--ignore "$advisory")
done

npm_ignore_flags=()
for advisory in ${IGNORED_NPM_ADVISORIES[@]+"${IGNORED_NPM_ADVISORIES[@]}"}; do
    npm_ignore_flags+=(--ignore "$advisory")
done

pypi_ignore_flags=()
for advisory in ${IGNORED_PYPI_ADVISORIES[@]+"${IGNORED_PYPI_ADVISORIES[@]}"}; do
    pypi_ignore_flags+=(--ignore "$advisory")
done

# Discover every lockfile of one kind. `target` and `node_modules` hold
# dependency copies, not lockfiles this repo resolves.
discover() {
    find . -name "$1" -not -path './target/*' -not -path '*/node_modules/*' | sort
}

# A scan that audited nothing is a broken scan, not a clean one. Each ecosystem
# asserts its own floor, so a lockfile kind disappearing from discovery fails
# here instead of silently narrowing the scan.
require_found() {
    if [ "$1" -eq 0 ]; then
        echo "error: no $2 found under $root" >&2
        status=1
    fi
}

# Fetch the RustSec advisory DB once on the first lockfile, then reuse it with
# `--no-fetch` for every remaining Cargo.lock. Re-fetching per lockfile adds 6x
# redundant network calls and caused transient GitHub runner DNS failures mid-scan.
found=0
while IFS= read -r lock; do
    found=$((found + 1))
    fetch_flags=()
    if [ "$found" -gt 1 ]; then
        fetch_flags=(--no-fetch)
    fi
    echo "::group::cargo audit $lock"
    cargo audit ${fetch_flags[@]+"${fetch_flags[@]}"} --deny unsound ${cargo_ignore_flags[@]+"${cargo_ignore_flags[@]}"} -f "$lock" || status=1
    echo "::endgroup::"
done < <(discover Cargo.lock)
require_found "$found" Cargo.lock

found=0
while IFS= read -r lock; do
    found=$((found + 1))
    echo "::group::pnpm audit $lock"
    "$root/scripts/lib/npm_audit.py" \
        ${npm_ignore_flags[@]+"${npm_ignore_flags[@]}"} "$(dirname "$lock")" || status=1
    echo "::endgroup::"
done < <(discover pnpm-lock.yaml)
require_found "$found" pnpm-lock.yaml

found=0
while IFS= read -r lock; do
    found=$((found + 1))
    echo "::group::osv audit $lock"
    "$root/scripts/lib/pypi_audit.py" \
        ${pypi_ignore_flags[@]+"${pypi_ignore_flags[@]}"} "$lock" || status=1
    echo "::endgroup::"
done < <(discover uv.lock)
require_found "$found" uv.lock

exit $status
