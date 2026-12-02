// Shared by build.rs (via `include!`) and the runtime so the precompiled
// module and the loading engine always agree on compile-affecting settings.

/// Wasmtime configuration the embedded module is compiled for.
///
/// Decisions:
/// - `pulley64` (default): portable interpreter bytecode, one artifact for
///   every 64-bit little-endian host; no executable memory.
/// - `native` feature: machine code for the build target's baseline ISA
///   instead; several times faster, needs executable memory.
/// - Fuel: lets the host meter guest work and yield cooperatively.
/// - 1 GiB reservation, 64 KiB guard: explicit bounds checks keep every
///   process of a command cheap in address space; git's memory is capped
///   well below the reservation by the host.
pub fn engine_config() -> wasmtime::Config {
    engine_config_for(cfg!(feature = "native"), None)
}

/// [`engine_config`] for an explicit code kind; `target` is the triple to
/// compile native code for (`None`: the host). Used by the build script.
pub fn engine_config_for(native: bool, target: Option<&str>) -> wasmtime::Config {
    let mut config = wasmtime::Config::new();
    if !native {
        config
            .target("pulley64")
            .expect("pulley64 target is always available with the `pulley` feature");
    } else if let Some(target) = target {
        config.target(target).expect("native target supported by Cranelift");
    }
    config.consume_fuel(true);
    config.memory_init_cow(true);
    config.memory_reservation(1 << 30);
    config.memory_guard_size(64 << 10);
    config
}
