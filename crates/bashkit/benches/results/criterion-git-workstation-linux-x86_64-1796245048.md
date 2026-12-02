# git (WASI) Benchmark: Pulley vs native code

One `git` command through the bashkit interpreter, end to end, in a warm
session on a repository of 200 commits over 100 files. git 2.55 runs as a
WebAssembly guest on wasmtime; `clone` and `gc` start child processes. See
knowledge/runtimes/git-wasm.md.

## System Information

- **Moniker**: `workstation-linux-x86_64`
- **Hostname**: workstation
- **OS**: linux
- **Architecture**: x86_64
- **CPUs**: 16
- **Host git (not used, for reference)**: git version 2.54.0
- **Timestamp**: 1796245048

## Per command (median)

| Benchmark | Time |
|-----------|------|
| git/pulley/status | 10.079 ms |
| git/pulley/log_oneline | 74.759 ms |
| git/pulley/diff_stat | 34.380 ms |
| git/pulley/log_patch_20 | 61.044 ms |
| git/pulley/clone_local | 335.46 ms |
| git/pulley/gc_repeat | 277.53 ms |
| git/pulley/commit | 14.334 ms |
| git/native/status | 2.2427 ms |
| git/native/log_oneline | 19.132 ms |
| git/native/diff_stat | 4.5328 ms |
| git/native/log_patch_20 | 9.7272 ms |
| git/native/clone_local | 292.96 ms |
| git/native/gc_repeat | 37.258 ms |
| git/native/commit | 6.0148 ms |
