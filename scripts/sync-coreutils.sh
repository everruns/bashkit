#!/usr/bin/env bash
# Sync the uutils/coreutils port to upstream HEAD: regenerate every ported
# argument surface (args mode), re-port every vendored uucore module (module
# mode), bump the UUTILS_REVISION pin, then build, run the cat/tac spec tests
# and the body-drift differential harness against a multicall built from the
# same tree. Leaves the diff under crates/bashkit/src/builtins/generated/ for
# review; commits nothing.
#
# Decision: this replaced the weekly `coreutils-args-drift.yml` workflow
# (2026-12). The workflow needed a long-lived PAT from CI secrets only to
# open its PR; drift is now picked up by maintenance
# (knowledge/operations/maintenance.md). The uutils build and tests run
# third-party code: run this in a sandbox that holds no credentials
# (TM-INF-025).
#
# Usage: scripts/sync-coreutils.sh [UUTILS_DIR] [REV]
#   UUTILS_DIR  uutils checkout (default /tmp/uutils, cloned if missing)
#   REV         uutils revision to sync to (default origin/main HEAD)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
uutils="${1:-/tmp/uutils}"
target_rev="${2:-}"
out="crates/bashkit/src/builtins/generated"
manifest="crates/bashkit-coreutils-port/vendored.toml"
cd "$root"

pinned="$(grep -oE 'UUTILS_REVISION: &str = "[^"]+"' "$out/mod.rs" \
    | sed -E 's/.*"([^"]+)"/\1/')"
if [[ -z "$pinned" ]]; then
    echo "could not parse UUTILS_REVISION pin" >&2
    exit 1
fi

if [[ ! -d "$uutils/.git" ]]; then
    echo "Cloning uutils into $uutils..."
    git clone --quiet https://github.com/uutils/coreutils.git "$uutils"
fi
git -C "$uutils" fetch --quiet origin
git -C "$uutils" checkout --quiet --detach "${target_rev:-origin/HEAD}"
rev="$(git -C "$uutils" rev-parse --short HEAD)"
echo "Pinned: $pinned   Syncing to: $rev"

# Args mode: the pub-mod lines in generated/mod.rs are the list of ported
# utilities.
mapfile -t utils < <(grep -oE 'pub mod [a-z0-9_]+_args' "$out/mod.rs" \
    | sed -E 's/pub mod ([a-z0-9_]+)_args/\1/')
if [[ ${#utils[@]} -eq 0 ]]; then
    echo "no utilities found in $out/mod.rs" >&2
    exit 1
fi
for util in "${utils[@]}"; do
    cargo run -q -p bashkit-coreutils-port -- "$uutils" "$util" "$rev" \
        > "$out/${util}_args.rs"
    echo "regenerated $out/${util}_args.rs"
done

# Bump the pin so generated headers and the constant agree.
sed -i.bak -E 's|(UUTILS_REVISION: &str = ")[^"]+(";)|\1'"$rev"'\2|' "$out/mod.rs"
rm -f "$out/mod.rs.bak"

# Module mode: every `name = "<x>"` stanza in the manifest.
mapfile -t modules < <(grep -E '^name = "[^"]+"' "$manifest" \
    | sed -E 's/^name = "([^"]+)"/\1/')
for m in "${modules[@]}"; do
    cargo run -q -p bashkit-coreutils-port -- port-module "$uutils" "$m" "$rev"
    echo "re-ported module $m"
done

# Module output lives in generated/ subdirectories too.
cargo fmt -- $(find "$out" -name '*.rs')

cargo build -p bashkit
cargo test -p bashkit --test integration -- spec_tests::bash_spec_tests

# Body-drift gate: multicall from the same tree, then the differential
# harness, which catches semantic divergence the args codegen cannot see.
(cd "$uutils" && cargo build --release --bin coreutils)
PATH="$uutils/target/release:$PATH" BASHKIT_RUN_COREUTILS_DIFF=1 \
    cargo test -p bashkit --test integration -- coreutils_differential_tests::

# Report only after the build, spec tests and differential harness ran:
# body drift (same flags, different behavior) leaves generated/ unchanged
# and only shows up as a harness failure above.
if git diff --quiet -- "$out"; then
    echo "No drift: generated sources match uutils@$rev and the harness passed."
    exit 0
fi
echo
echo "Drift synced to uutils@$rev (was $pinned). Review and commit:"
git diff --stat -- "$out"
