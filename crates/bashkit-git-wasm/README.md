# bashkit-git-wasm

Upstream git compiled to WebAssembly (`wasm32-wasip1`) and precompiled at
build time to Wasmtime's portable Pulley bytecode.

This crate ships bytes, not behavior: the precompiled git module and the
matching `wasmtime::Config`. It is consumed by
[bashkit](https://crates.io/crates/bashkit)'s `git-wasi` feature, which
provides the WASI host over bashkit's virtual filesystem, git's child
processes and HTTPS remotes. Most users want that feature, not this crate
directly:

```toml
[dependencies]
bashkit = { version = "0.22.0", features = ["git-wasi"] }
```

## Contents

| Item | Description |
|------|-------------|
| `load_module(&engine)` | git as a `wasmtime::Module` |
| `engine_config()` | The compile-affecting Wasmtime configuration the module was built for |
| `GIT_VERSION` | `2.55.0` |

Guest contract: a WASI command (`_start`) with exactly one preopen, `/`, at
fd 3, plus the `bashkit_proc` imports for pipes and processes, documented in
bashkit's `knowledge/runtimes/git-wasm.md`.

## Rebuilding

`guest/build.sh` rebuilds `artifacts/` from pinned sources (git, WASI SDK,
zlib) and `guest/patches/`. `build.rs` compiles the module on every build; no
network access is needed at build or run time. To use a module of your own,
set `BASHKIT_GIT_WASM=/path/git.wasm` when building.

## License

The embedded git and `guest/patches/` are GPL-2.0-only. The crate's own code
is MIT; zlib is Zlib. See [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
