#!/usr/bin/env bash
# Run the git (WASI) benchmark on Pulley and on native code and save results to
# crates/bashkit/benches/results/criterion-git-<moniker>-<timestamp>.md.
#
# Usage: ./scripts/bench-git.sh   (BENCH_HOSTNAME=name to label the machine)
set -euo pipefail

RESULTS_DIR="crates/bashkit/benches/results"
HOSTNAME=${BENCH_HOSTNAME:-$(hostname 2>/dev/null || echo "unknown")}
OS=$(uname -s | tr '[:upper:]' '[:lower:]')
ARCH=$(uname -m)
CPUS=$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo "?")
TIMESTAMP=$(date +%s)
MONIKER="${HOSTNAME}-${OS}-${ARCH}"
HOST_GIT=$(git --version 2>/dev/null || echo "none")

# Security: private temp file so tee cannot follow a pre-created /tmp symlink.
BENCH_OUT=$(mktemp "${TMPDIR:-/tmp}/criterion-git-output.XXXXXX")
trap 'rm -f "$BENCH_OUT"' EXIT

for features in git-wasi git-wasi-native; do
    echo "Running criterion git bench ($features)..."
    cargo bench -p bashkit --bench git --features "$features" 2>&1 | tee -a "$BENCH_OUT"
done

rows() {
    grep -A2 '^git/' "$BENCH_OUT" |
        awk '
            /^git\// {name=$1}
            /time:/ {
                match($0, /\[.*\]/)
                bracket = substr($0, RSTART+1, RLENGTH-2)
                split(bracket, vals, " ")
                printf "| %s | %s %s |\n", name, vals[3], vals[4]
            }'
}

MD_PATH="${RESULTS_DIR}/criterion-git-${MONIKER}-${TIMESTAMP}.md"
{
    cat <<HEADER
# git (WASI) Benchmark: Pulley vs native code

One \`git\` command through the bashkit interpreter, end to end, in a warm
session on a repository of 200 commits over 100 files. git 2.55 runs as a
WebAssembly guest on wasmtime; \`clone\` and \`gc\` start child processes. See
knowledge/runtimes/git-wasm.md.

## System Information

- **Moniker**: \`${MONIKER}\`
- **Hostname**: ${HOSTNAME}
- **OS**: ${OS}
- **Architecture**: ${ARCH}
- **CPUs**: ${CPUS}
- **Host git (not used, for reference)**: ${HOST_GIT}
- **Timestamp**: ${TIMESTAMP}

## Per command (median)

| Benchmark | Time |
|-----------|------|
HEADER
    rows
} >"$MD_PATH"

echo ""
echo "Saved: $MD_PATH"
