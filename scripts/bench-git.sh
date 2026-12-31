#!/usr/bin/env bash
# The git command beside real git. Saves contrib/git/benches/results/git-<name>-<time>.md
# and .json. Arguments go to the benchmark, e.g. --repo ~/linux --big.
set -euo pipefail
cd "$(dirname "$0")/.."

results=contrib/git/benches/results
mkdir -p "$results"
kind=small
for arg in "$@"; do [ "$arg" = --big ] && kind=big; done
name="$results/git-$kind-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)-$(date +%s)"

cargo bench -p bashkit-git --bench git -- --json "$PWD/$name.json" "$@" | tee "$name.txt"
{
    echo "# git beside real git"
    echo
    echo "- Commit: $(git rev-parse --short HEAD)"
    echo "- Machine: $(uname -sm), $(getconf _NPROCESSORS_ONLN) cores"
    echo "- Arguments: ${*:-none}"
    echo
    echo '```text'
    cat "$name.txt"
    echo '```'
} > "$name.md"
rm "$name.txt"
echo "Saved $name.md"
