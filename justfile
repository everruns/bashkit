# Development commands
# Install just: cargo install just (or ./scripts/init-cloud-env.sh on Linux cloud sandboxes)
# Usage: just <recipe>   (or: just --list)

# Upstream OKF spec linter, pinned. Keep in lockstep with .github/workflows/ci.yml.
okf_lint_version := "0.1.1"

# Knowledge docs wrap prose at author discretion, so the line-length rule is off.
okf_lint_max_line_length := "10000"

# Default: show available commands
default:
    @just --list

# === Build & Test ===

# Build all crates
build:
    cargo build

# Build the browser wasm package (@everruns/bashkit-wasm) and run its tests.
# Requires: rustup target add wasm32-unknown-unknown; bash scripts/install-wasm-bindgen.sh
build-wasm:
    bash crates/bashkit-wasm/scripts/build.sh release
    node --test "crates/bashkit-wasm/__test__/*.test.mjs"

# Build the Java binding (com.everruns:bashkit) and run its tests.
# Requires: rustup target add wasm32-wasip1; Java 11+ and Maven
build-java:
    cargo build -p bashkit-java --target wasm32-wasip1 --profile wasm-release
    mvn -B -f crates/bashkit-java/pom.xml install

# Run all tests (including fail-point tests)
test:
    cargo test --features http_client
    cargo test --features failpoints --test security_failpoint_tests -- --test-threads=1

# Full workspace/doc suites plus serialized native/security fault injection.
# Uses the same broad feature slice as CI; optional runtime slices remain in CI.
test-execution-plan:
    cargo test --workspace --lib --bins --tests --features http_client,ssh,sqlite,bashkit/experimental_execution_plan
    cargo test --workspace --doc --features http_client,ssh,sqlite,bashkit/experimental_execution_plan
    cargo test -p bashkit --features failpoints,experimental_execution_plan --lib --test security_failpoint_tests -- --test-threads=1

# Discover and smoke every fuzz target with the optional compiler enabled.
# Requires the pinned nightly and cargo-fuzz (see scripts/fuzz-smoke.py).
fuzz-execution-plan:
    python3 scripts/fuzz-smoke.py --execution-plan

# Run fail-point tests only (single-threaded, requires failpoints feature)
test-failpoints:
    cargo test --features failpoints --test security_failpoint_tests -- --test-threads=1

# Run formatters and linters (auto-fix)
fmt:
    cargo fmt
    cargo clippy --all-targets --fix --allow-dirty --allow-staged 2>/dev/null || true

# Check that PyYAML is available to the active python3 before running workflow checks/tests.
_ensure-pyyaml:
    @python3 -c "import yaml" 2>/dev/null || { echo "error: PyYAML is not installed for the active python3 ($(command -v python3 || echo python3))." >&2; echo "Install it with: python3 -m pip install pyyaml   (or on Debian/Ubuntu: sudo apt install python3-yaml)" >&2; exit 1; }

# Run format, lint, and test checks
check: _ensure-pyyaml
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test
    python3 -m unittest discover -s scripts/tests -p 'test_*.py'
    just check-capability-parity
    just check-okf
    just check-doc-links
    just check-workflow-parity
    just check-changelog
    just check-monty-fork

# Validate the CHANGELOG release-section convention (Highlights + What's Changed).
check-changelog:
    python3 scripts/check_changelog.py

# Validate the canonical public-surface capability matrix and generated inventory.
check-capability-parity:
    python3 scripts/capability_parity.py --check

# Regenerate the public-surface capability inventory from its canonical manifest.
regen-capability-parity:
    python3 scripts/capability_parity.py

# A release workflow that tests a runtime version CI does not is invisible
# until the tag exists (v0.17.0 published to crates.io and PyPI while npm
# stalled on ava running under Node 20). This compares the matrices.
# Validate release workflows against their CI counterparts
check-workflow-parity: _ensure-pyyaml
    python3 scripts/check_workflow_parity.py

# Monty forks differ from upstream 1.5.0 only at `bashkit fork:` markers
check-monty-fork:
    python3 scripts/check_monty_fork.py

# Upstream Monty releases + OSV advisories vs the fork base (network)
check-monty-upstream:
    python3 scripts/check_monty_upstream.py

# The site rewrites doc links by basename, so a cross-tree link written as a
# bare `jq.md` renders fine on bashkit.sh while 404-ing on GitHub. This checks
# the source-relative form the site rewriter also accepts.
# Validate relative markdown links in docs/ and crates/bashkit/docs/
check-doc-links:
    python3 scripts/check_doc_links.py

# okf-lint covers the spec rules; check_okf.py covers the bundle-local
# conventions it does not enforce (see knowledge/knowledge-contract.md).
# okf-lint is pinned in CI and skipped here when absent: just install-okf-lint
# Validate the knowledge/ OKF v0.2 bundle
check-okf:
    #!/usr/bin/env bash
    set -euo pipefail
    python3 scripts/check_okf.py knowledge
    if command -v okf-lint >/dev/null; then
        okf-lint knowledge --max-line-length {{ okf_lint_max_line_length }}
        echo "okf-lint {{ okf_lint_version }}: knowledge conforms to OKF v0.2"
    else
        echo "okf-lint not installed — skipping (just install-okf-lint)"
    fi

# Install the pinned upstream OKF spec linter
install-okf-lint:
    cargo install okf-lint --version {{ okf_lint_version }} --locked

# Lint and format-check Python bindings
python-lint:
    ruff check crates/bashkit-python
    ruff format --check crates/bashkit-python

# Run all pre-PR checks
pre-pr: check vet
    @echo "Pre-PR checks passed"

# Run all pre-PR checks plus strict host-bash parity
pre-pr-strict: pre-pr check-bash-compat
    @echo "Strict pre-PR checks passed"

# Check spec tests against real bash
check-bash-compat:
    ./scripts/update-spec-expected.sh

# Check spec tests against real bash (verbose)
check-bash-compat-verbose:
    ./scripts/update-spec-expected.sh --verbose

# Run the checked-in quarterly competitor regression corpus. Hermetic: the
# HTTP case uses an injected transport and no fixture is fetched at test time.
competitor-regressions:
    cargo test -p bashkit --test integration --features http_client,jq competitor_regression_tests

# Generate comprehensive compatibility report
compat-report:
    cargo test --test integration -- spec_tests::bash_comparison_tests --ignored --nocapture

# Run differential fuzzing tests (grammar-based proptest)
fuzz-diff:
    cargo test --test integration -- proptest_differential:: --nocapture

# Run differential fuzzing with more iterations
fuzz-diff-deep:
    PROPTEST_CASES=500 cargo test --test integration -- proptest_differential:: --nocapture

# Clean build artifacts
clean:
    cargo clean

# Regenerate the self-hosted Python API reference (docs.rs analog for PyPI).
# Output committed at site/src/content/apidocs/python.md; refresh on release.
# Needs griffe: pip install griffe. See knowledge/operations/documentation.md.
apidocs-python:
    python3 scripts/gen_python_apidocs.py

# Regenerate the self-hosted TypeScript API reference (docs.rs analog for npm).
# Output committed at site/src/content/apidocs/typescript.md; refresh on release.
# Requires `napi build` first (generates index.d.ts the .ts wrappers import).
# Needs network for `npx typedoc`. See knowledge/operations/documentation.md.
apidocs-ts:
    cd crates/bashkit-js && pnpm exec napi build --platform
    cd crates/bashkit-js && pnpm run build:cjs
    node scripts/gen_ts_apidocs.mjs

# Regenerate all self-hosted package API references.
apidocs: apidocs-python apidocs-ts

# Regenerate the canonical builtin inventory consumed by the site's
# builtins page. Committed output; the builtins-drift workflow fails on diff.
regen-builtins:
    cargo run -q --example dump_builtins \
        --features jq,ssh,http_client,python,typescript,sqlite,mcpfs \
        > knowledge/status/builtins.json

# === uutils argument-surface port (POC) ===

# Regenerate the clap `Command` builders for utilities ported from
# uutils/coreutils. Output is committed under
# `crates/bashkit/src/builtins/generated/`. Pass UUTILS=/path/to/uutils to
# point at a checkout (defaults to /tmp/uutils, cloned if missing).
#
# Add new utilities by extending the for-loop below and wiring the resulting
# `<util>_command()` into the matching builtin module.
regen-coreutils-args UUTILS="/tmp/uutils":
    #!/usr/bin/env bash
    set -euo pipefail
    pinned="$(grep -oE 'UUTILS_REVISION: &str = "[^"]+"' \
        crates/bashkit/src/builtins/generated/mod.rs \
        | sed -E 's/.*"([^"]+)"/\1/')"
    if [[ -z "$pinned" ]]; then
        echo "could not parse UUTILS_REVISION pin" >&2
        exit 1
    fi
    if [[ ! -d "{{UUTILS}}/.git" ]]; then
        echo "Cloning uutils into {{UUTILS}}..."
        git clone https://github.com/uutils/coreutils.git "{{UUTILS}}"
    fi
    git -C "{{UUTILS}}" fetch --quiet
    git -C "{{UUTILS}}" checkout --quiet "$pinned"
    rev="$(git -C "{{UUTILS}}" rev-parse --short HEAD)"
    out="crates/bashkit/src/builtins/generated"
    mkdir -p "$out"
    # Discover utils from the manifest (every `pub mod <util>_args;` line)
    # so adding a new util is one edit in mod.rs, not two.
    utils=()
    while IFS= read -r util; do
        [[ -n "$util" ]] && utils+=("$util")
    done < <(grep -oE 'pub mod [a-z0-9_]+_args' "$out/mod.rs" \
        | sed -E 's/pub mod ([a-z0-9_]+)_args/\1/')
    for util in "${utils[@]}"; do
        cargo run -q -p bashkit-coreutils-port -- "{{UUTILS}}" "$util" "$rev" \
            > "$out/${util}_args.rs"
        echo "regenerated $out/${util}_args.rs (uutils@$rev)"
    done
    cargo fmt -- "$out"/*.rs

# Sync the uutils port to upstream HEAD (or REV): regenerate argument
# surfaces and vendored modules, bump UUTILS_REVISION, build, and run the
# spec + differential tests. Builds and runs third-party uutils code: use a
# credential-free sandbox. Replaces the removed weekly drift workflow.
sync-coreutils UUTILS="/tmp/uutils" REV="":
    scripts/sync-coreutils.sh "{{UUTILS}}" "{{REV}}"

# === Run ===

# Run the CLI
run *args:
    cargo run -p bashkit-cli -- {{args}}

# Run REPL
repl:
    cargo run -p bashkit-cli

# Run a script file
run-script file *args:
    cargo run -p bashkit-cli -- {{file}} {{args}}

# === Benchmarks ===

# Bash-parity scoreboard: recorded real-bash output for every case in
# scripts/bash-oracle/cases. Fails on a regression below floor.txt; pass
# --case NAME to see one case diffed section by section.
bash-oracle *ARGS:
    cargo build -q -p bashkit-cli
    python3 scripts/bash-oracle/run.py {{ARGS}}

# Matrix differential testing: one behaviour across every context, live
# against the host bash and GNU coreutils. Fails above
# scripts/compat-matrix/gaps.txt; --emit DIR writes bash-verified spec cases.
compat-matrix *ARGS:
    cargo build -q -p bashkit-cli
    python3 scripts/compat-matrix/run.py {{ARGS}}

# Differential search: random behaviours in nested contexts at several sizes,
# live against the host bash, each mismatch reduced. Runs nightly for 30
# minutes; here for one (--minutes N, --seed S, --replay SEED:N).
compat-search *ARGS:
    cargo build -q -p bashkit-cli
    python3 scripts/compat-matrix/search.py {{ARGS}}

# Oils spec pass rate: the upstream Oils spec suite (bash column, fetched at a
# pinned commit) through bashkit and real bash. Saves JSON/Markdown under
# scripts/oils-spec/results/ and refreshes /benches data. Ad-hoc subsets:
# python3 scripts/oils-spec/run.py SPEC... --fails FILE (not saved).
oils-spec:
    cargo build -q -p bashkit-cli --features realfs
    python3 scripts/oils-spec/run.py --save
    pnpm --dir site run data:performance

# Debian-oracle scoreboard (pseudo-linus bench, fetched at a pinned commit).
# Fails on a regression below scripts/debian-oracle/floors.tsv; pass
# --update-floors after a fix raises a score. Optional TOOL args narrow the run.
debian-oracle *ARGS:
    scripts/debian-oracle/run.sh {{ARGS}}

# Run benchmarks comparing bashkit to bash and save site-indexed JSON/Markdown results
bench:
    cargo run -p bashkit-bench --release -- --save
    pnpm --dir site run data:performance

# Run benchmarks and save results to JSON/Markdown
bench-save file="":
    cargo run -p bashkit-bench --release -- --save {{file}}
    pnpm --dir site run data:performance

# Run benchmarks with verbose output and save site-indexed JSON/Markdown results
bench-verbose:
    cargo run -p bashkit-bench --release -- --verbose --save
    pnpm --dir site run data:performance

# Exploratory: run specific benchmark category without updating site results (startup, variables, arithmetic, control, strings, arrays, pipes, tools, complex)
bench-category cat:
    cargo run -p bashkit-bench --release -- --category {{cat}}

# Run benchmarks with more iterations for accuracy and save site-indexed JSON/Markdown results
bench-accurate:
    cargo run -p bashkit-bench --release -- --iterations 50 --warmup 5 --save
    pnpm --dir site run data:performance

# List available benchmarks
bench-list:
    cargo run -p bashkit-bench --release -- --list

# Run benchmarks with all runners and save site-indexed JSON/Markdown results (including just-bash if available)
bench-all:
    cargo run -p bashkit-bench --release -- --runners bashkit,bash,just-bash --save
    pnpm --dir site run data:performance

# Run Criterion parallel_execution benchmark and save results
bench-parallel:
    ./scripts/bench-parallel.sh
    pnpm --dir site run data:performance

# Compare jq backends in alternating rounds; save raw estimates and /benches data.
bench-jq *args:
    python3 scripts/bench-jq.py {{args}}

# Native jq/yq conformance with independent storage and shell execution modes.
test-jq:
    cargo test --locked -p bashkit --no-default-features --features jq --lib --test integration -- jq yq
    cargo test --locked -p bashkit --no-default-features --features experimental_jq --lib --test integration -- jq yq
    cargo test --locked -p bashkit --no-default-features --features jq,experimental_execution_plan --lib --test integration -- jq yq
    cargo test --locked -p bashkit --no-default-features --features experimental_jq,experimental_execution_plan --lib --test integration -- jq yq

# The same discovered jq/yq lifecycle targets as native PR/nightly fuzzing.
fuzz-jq:
    #!/usr/bin/env bash
    set -euo pipefail
    for jq_plan in "" --execution-plan; do
        for jq_owned in "" --experimental-jq; do
            for jq_target in jq_fuzz yq_fuzz jq_lifecycle_fuzz; do
                fuzz_args=(--target "$jq_target")
                [[ -z "$jq_plan" ]] || fuzz_args+=("$jq_plan")
                [[ -z "$jq_owned" ]] || fuzz_args+=("$jq_owned")
                python3 scripts/fuzz-smoke.py "${fuzz_args[@]}"
            done
        done
    done

# Large-tree stress tests at millions of files (release; TM-DOS-140)
stress files="2000000":
    BASHKIT_STRESS_FILES={{files}} cargo test --release -p bashkit --test large_tree_stress_tests -- --nocapture

# Large binary/JSONL files: integrity, heap growth, and resource-limit rejection
stress-files mib="64":
    BASHKIT_STRESS_MIB={{mib}} cargo test --locked --release -p bashkit --test large_file_stress_tests --features http_client,jq -- --nocapture

# Run Criterion sqlite builtin benchmark and save results
bench-sqlite:
    ./scripts/bench-sqlite.sh
    pnpm --dir site run data:performance

# The git command beside real git, e.g. just bench-git --repo ~/linux --big
bench-git *ARGS:
    ./scripts/bench-git.sh {{ARGS}}

# How close the git command is to real git: verifiers/git/README.md
verify-git *ARGS:
    verifiers/git/verify {{ARGS}}

# Python runtimes (CPython wasm vs Monty): raw start, per call, compute, load
bench-python:
    ./scripts/bench-python.sh
    pnpm --dir site run data:performance

# === Eval (mira study) ===
# Evals run on the mira framework (github.com/everruns/mira). The crate is a
# study binary the `mira` host CLI spawns over stdio; mira owns the model
# matrix, scheduling, and reporting. Install the host once:
#   cargo install mira-cli      # provides the `mira` binary
# Targets are gated on ANTHROPIC_API_KEY / OPENAI_API_KEY / OPENROUTER_API_KEY — set the keys for
# the models you want to run; unkeyed targets are skipped. See knowledge/operations/eval.md.

# List advertised evals, samples, scorers, and targets
eval-list:
    mira list --study-bin bashkit-eval

# Run the bash agent eval. Pass extra mira flags through, e.g. (--targets takes
# comma-separated label globs, e.g. 'anthropic/*'):
#   just eval --targets anthropic/claude-opus-5-5 --tag json_processing --format html --out report.html
eval *ARGS:
    mira run --study-bin bashkit-eval bashkit_bash {{ARGS}}

# Quick 3-task smoke eval
eval-smoke *ARGS:
    mira run --study-bin bashkit-eval bashkit_smoke {{ARGS}}

# Slices of bashkit_bash by tag (difficulty=repo / hard). Reference solutions
# for these run offline in `cargo test -p bashkit-eval`.
eval-repo *ARGS:
    mira run --study-bin bashkit-eval bashkit_bash --tag repo {{ARGS}}

eval-hard *ARGS:
    mira run --study-bin bashkit-eval bashkit_bash --tag hard {{ARGS}}

# One-shot generation eval: one reply, one script run, no feedback. Slice with
# `--tag basic` / `--tag hard`; references run in `cargo test -p bashkit-eval`.
eval-generate *ARGS:
    mira run --study-bin bashkit-eval bashkit_generate {{ARGS}}

# mode=runtime slice: python3 (CPython) / sqlite3 scripts, state across calls
eval-runtime *ARGS:
    mira run --study-bin bashkit-eval bashkit_bash --tag runtime {{ARGS}}

# Scripting-tool eval. The `mode` axis compares scripted vs baseline; select one
# with `--axis mode=scripted` (omit to run both).
eval-scripting *ARGS:
    mira run --study-bin bashkit-eval bashkit_scripting {{ARGS}}

# Gap telemetry: replay every recorded eval tool call on the current bashkit,
# save results/gaps/gaps-<ts>.{json,md}, refresh /benches data. No model or
# network needed. `just gaps --print` only prints the report.
gaps *ARGS:
    cargo run --release -q -p bashkit-eval --bin bashkit-replay -- {{ARGS}}
    @if [ -z "{{ARGS}}" ]; then node site/scripts/build-performance-data.mjs; fi

# === Security ===

# Install cargo-vet for supply chain audits
install-vet:
    cargo install cargo-vet --locked

# Check that cargo-vet is installed without silently compiling it from source.
_ensure-vet:
    @command -v cargo-vet >/dev/null 2>&1 || { echo "error: cargo-vet is not installed. Run 'just install-vet' (or 'cargo binstall cargo-vet') first." >&2; exit 1; }

# Run supply chain audit (cargo-vet)
vet: _ensure-vet
    cargo vet --locked

# Suggest crates to audit
vet-suggest: _ensure-vet
    cargo vet suggest

# Certify a crate after audit
vet-certify crate version: _ensure-vet
    cargo vet certify {{crate}} {{version}}

# === Nightly CI ===

# Check that the three newest nightly and fuzz runs on main are green (requires gh CLI)
check-nightly:
    python3 scripts/check_nightly.py

# === Release ===

# Prepare a release (update version, remind to edit changelog)
release-prepare version:
    #!/usr/bin/env bash
    set -euo pipefail
    echo "Preparing release v{{version}}..."

    # Update workspace version
    sed -i 's/^version = ".*"/version = "{{version}}"/' Cargo.toml

    # Verify the change
    echo "Updated Cargo.toml workspace version to {{version}}"
    grep '^version' Cargo.toml | head -1

    # Remind to update changelog
    echo ""
    echo "Next steps:"
    echo "1. Edit CHANGELOG.md to add release notes for {{version}}"
    echo "2. Run: just release-check"
    echo "3. Run: just release-tag {{version}}"

# Verify release is ready
release-check:
    #!/usr/bin/env bash
    set -euo pipefail
    echo "Running release checks..."

    # Run pre-PR checks
    just pre-pr

    # Check nightly CI jobs (last 3 runs must be green)
    just check-nightly

    # Cargo stages selected workspace packages in a temporary registry, so
    # verification builds the exact new graph before any internal crate is live.
    echo ""
    echo "Dry-run publish all release crates..."
    cargo publish --dry-run --allow-dirty \
        -p bashkit-cpython-wasm -p bashkit-monty-types -p bashkit-monty \
        -p bashkit -p bashkit-git -p bashkit-scripted-tool

    # The other contrib crates are workspaces of their own, so Cargo can't stage the
    # new bashkit for them. CI builds and tests them against it; here only the
    # archive is checked. Its lockfile needs the published bashkit.
    for crate in markkit fetchkit; do
        (cd "contrib/$crate" && cargo metadata --locked --format-version 1 >/dev/null &&
            cargo package --allow-dirty --no-verify --exclude-lockfile)
    done
    # The CLI depends on both, so the same goes for it.
    cargo package -p bashkit-cli --allow-dirty --no-verify --exclude-lockfile

    echo ""
    echo "All release checks passed!"

# Create and push release tag
release-tag version:
    #!/usr/bin/env bash
    set -euo pipefail

    # Verify version matches Cargo.toml
    CARGO_VERSION=$(grep '^version' Cargo.toml | head -1 | sed 's/.*"\(.*\)".*/\1/')
    if [ "{{version}}" != "$CARGO_VERSION" ]; then
        echo "Error: Requested version ({{version}}) does not match Cargo.toml version ($CARGO_VERSION)"
        echo "Run: just release-prepare {{version}}"
        exit 1
    fi

    # Check for uncommitted changes
    if [ -n "$(git status --porcelain)" ]; then
        echo "Error: Uncommitted changes detected. Commit all changes before tagging."
        git status --short
        exit 1
    fi

    # Create tag
    echo "Creating tag v{{version}}..."
    git tag -a "v{{version}}" -m "Release v{{version}}"

    # Push tag
    echo "Pushing tag to origin..."
    git push origin "v{{version}}"

    echo ""
    echo "Release v{{version}} tagged and pushed!"
    echo "CI will now publish to crates.io"
