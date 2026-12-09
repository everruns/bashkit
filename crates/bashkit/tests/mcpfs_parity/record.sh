#!/usr/bin/env bash
# Record goldens from real mcpfs over FUSE (Linux, fuse3, python3).
# Usage: record.sh /path/to/openai/mcpfs/checkout
# Bashkit replays corpus.sh in tests/mcpfs_parity_tests.rs against the
# Rust port of tests/mcp_server.py (bashkit::mcpfs::testing::FixtureClient).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
src=$(cd "$1" && pwd)
(cd "$src" && cargo build --release -q -p mcpfs-fusefs)
driver=$src/target/release/mcpfs-fusefs
server=$src/tests/mcp_server.py

record() {
    local mode=$1
    shift
    local work
    work=$(mktemp -d)
    mkdir "$work/mcp"
    "$driver" "${@//MOUNT/$work/mcp}" 2>/dev/null &
    local pid=$!
    for _ in $(seq 100); do
        mountpoint -q "$work/mcp" && break
        sleep 0.1
    done
    # FUSE scripts name the host binary; mcpfs VMs and Bashkit name `mcpfs`.
    (MODE=$mode && source "$here/corpus.sh" "$work/mcp") |
        sed "s|'$driver'|'mcpfs'|g" >"$here/$mode.golden"
    fusermount3 -uz "$work/mcp"
    wait "$pid" || true
    rm -rf "$work"
}

record single mount stdio:// MOUNT -- python3 "$server"
record multi mount MOUNT \
    --server alpha stdio:// --command python3 "$server" --fixture-name alpha \
    --server beta stdio:// --command python3 "$server" --fixture-name beta
