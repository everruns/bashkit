//! Upstream git compiled to WebAssembly (`wasm32-wasip1`) and precompiled for
//! Wasmtime, for bashkit's `git-wasi` feature.
//!
//! This crate ships bytes, not behavior: the module and the `wasmtime::Config`
//! it was compiled for. The WASI host over bashkit's virtual filesystem and the
//! `bashkit_proc` process imports live in bashkit.

include!("config.rs");

/// The git version the module is built from.
pub const GIT_VERSION: &str = "2.55.0";

static CWASM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/git.cwasm"));

/// Load the precompiled module into an engine built from [`engine_config`].
pub fn load_module(engine: &wasmtime::Engine) -> wasmtime::Result<wasmtime::Module> {
    // SAFETY: the bytes were produced by `precompile_module` in build.rs with
    // the same wasmtime version and `engine_config_for` settings.
    unsafe { wasmtime::Module::deserialize(engine, CWASM) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_matches_the_committed_module() {
        let manifest = include_str!("../artifacts/MANIFEST");
        assert!(
            manifest
                .lines()
                .any(|l| l == format!("git={}", super::GIT_VERSION))
        );
    }

    #[test]
    fn module_loads() {
        let engine = wasmtime::Engine::new(&super::engine_config()).unwrap();
        let module = super::load_module(&engine).unwrap();
        assert!(module.get_export_index("_start").is_some());
        assert!(module.imports().any(|i| i.module() == "bashkit_proc"));
    }
}
