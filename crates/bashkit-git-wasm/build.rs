//! Compile the committed git module ahead of time: to Pulley bytecode, or to
//! native code for the target with the `native` feature.
//!
//! Set `BASHKIT_GIT_WASM=/path/git.wasm` to compile a module built with
//! `guest/build.sh` instead of the committed one.

use std::path::PathBuf;

include!("src/config.rs");

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("git.cwasm");
    let committed = manifest.join("artifacts/git.wasm.xz");
    println!("cargo:rerun-if-changed={}", committed.display());
    println!("cargo:rerun-if-changed=src/config.rs");
    println!("cargo:rerun-if-env-changed=BASHKIT_GIT_WASM");

    let wasm = match std::env::var_os("BASHKIT_GIT_WASM") {
        Some(path) => {
            println!("cargo:rerun-if-changed={}", PathBuf::from(&path).display());
            std::fs::read(&path).expect("read BASHKIT_GIT_WASM")
        }
        None => {
            let mut wasm = Vec::new();
            let file = std::fs::File::open(&committed).expect("open artifacts/git.wasm.xz");
            lzma_rs::xz_decompress(&mut std::io::BufReader::new(file), &mut wasm)
                .expect("decompress git.wasm.xz");
            wasm
        }
    };
    // The build script's own cfg is the host's; read the crate feature and
    // the cross-compilation target from Cargo instead.
    let native = std::env::var_os("CARGO_FEATURE_NATIVE").is_some();
    let target = std::env::var("TARGET").expect("TARGET");
    let engine = wasmtime::Engine::new(&engine_config_for(native, Some(&target))).expect("engine");
    let cwasm = engine
        .precompile_module(&wasm)
        .expect("precompile git.wasm");
    std::fs::write(&out, cwasm).expect("write git.cwasm");
}
