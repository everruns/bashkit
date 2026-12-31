//! Runs containers whose program is a WASI module.
//!
//! It compiles the module once, outside of the container, and runs the result
//! inside of it. Containers with another program are left to `runc`.
//!
//! The compiled code is native code that wasmtime trusts. That is why it is made
//! outside of the container, in a directory of root's, and is mounted read-only.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use bashkit_runtimes::{Runtime, read_only_mount, root_of, start_host};
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
use serde_json::Value;
use sha2::{Digest, Sha256};
use wasmtime::{Config, Engine, Linker, Module, Store};
use wasmtime_wasi::{FsPerms, I32Exit, WasiCtxBuilder, p1};

/// Where the container finds the compiled module.
const MODULE: &str = "/.wasi/module";
const CACHE: &str = "/var/cache/wasi-runtime";

struct Wasi;

impl Runtime for Wasi {
    const NAME: &'static str = "wasi-runtime";
    const HOST: &'static str = "/.wasi/host";

    fn container(&self, bundle: &Path, spec: &mut Value) -> Result<bool> {
        let root = root_of(bundle, spec)?;
        let Some(module) = find_module(&root, &spec["process"])? else {
            return Ok(false);
        };
        let compiled = compile(&module)?;
        let mounts = spec["mounts"].as_array_mut().context("no mounts")?;
        mounts.push(read_only_mount(&std::env::current_exe()?, Self::HOST));
        mounts.push(read_only_mount(&compiled, MODULE));
        start_host(&mut spec["process"], &[Self::HOST])?;
        Ok(true)
    }

    /// Only the module that the container was started with is mounted.
    fn exec(&self, bundle: &Path, spec: &Value, process: &mut Value) -> Result<bool> {
        let found = find_module(&root_of(bundle, spec)?, process)?.is_some();
        if found {
            start_host(process, &[Self::HOST])?;
        }
        Ok(found)
    }

    fn host(&self, args: &[OsString]) -> Result<i32> {
        run_module(args)
    }
}

fn main() {
    bashkit_runtimes::main(Wasi)
}

/// The program's bytes, if it is a WebAssembly module. The image decides what is
/// in the root, so links must not lead out of it.
fn find_module(root: &Path, process: &Value) -> Result<Option<Vec<u8>>> {
    let Some(name) = process["args"][0].as_str() else {
        return Ok(None);
    };
    let directories: Vec<&str> = if name.contains('/') {
        vec![process["cwd"].as_str().unwrap_or("/")]
    } else {
        let environment = process["env"].as_array();
        let path = environment
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str()?.strip_prefix("PATH="))
            .next_back();
        path.unwrap_or("/bin:/usr/bin").split(':').collect()
    };
    let root = std::fs::File::open(root)?;
    for directory in directories {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let inside = ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS;
        let file = Path::new(directory).join(name);
        let Ok(file) = openat2(&root, &file, flags, Mode::empty(), inside) else {
            continue;
        };
        let mut file = std::fs::File::from(file);
        if !file.metadata()?.is_file() {
            continue;
        }
        let mut bytes = vec![0; 4];
        if file.read_exact(&mut bytes).is_err() || bytes != b"\0asm" {
            return Ok(None);
        }
        file.read_to_end(&mut bytes)?;
        return Ok(Some(bytes));
    }
    Ok(None)
}

fn engine() -> Result<Engine> {
    Ok(Engine::new(&Config::new())?)
}

/// The module as native code, from the cache if some container had it before.
fn compile(module: &[u8]) -> Result<PathBuf> {
    let engine = engine()?;
    let mut key = Sha256::new();
    key.update(module);
    // Another wasmtime, processor or setting needs other code.
    let mut compatibility = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&engine.precompile_compatibility_hash(), &mut compatibility);
    key.update(std::hash::Hasher::finish(&compatibility).to_le_bytes());
    let name: String = key.finalize().iter().map(|b| format!("{b:02x}")).collect();

    let cache = Path::new(CACHE);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(cache)?;
    let path = cache.join(name);
    if !path.exists() {
        let code = engine.precompile_module(module)?;
        let part = cache.join(format!(".{}", std::process::id()));
        let mut file = std::fs::File::create(&part)?;
        file.write_all(&code)?;
        // The container's user reads it.
        file.set_permissions(std::fs::Permissions::from_mode(0o444))?;
        std::fs::rename(&part, &path)?;
    }
    Ok(path)
}

/// Inside of the container: the program with its files, environment and streams.
fn run_module(args: &[OsString]) -> Result<i32> {
    end_on_signals()?;
    let engine = engine()?;
    // SAFETY: the file comes from `compile`, through a mount that the container
    // cannot write to.
    let module = unsafe { Module::deserialize_file(&engine, MODULE)? };
    let mut wasi = WasiCtxBuilder::new();
    for arg in args {
        wasi.arg(arg.to_string_lossy());
    }
    for (name, value) in std::env::vars_os() {
        if let (Ok(name), Ok(value)) = (name.into_string(), value.into_string()) {
            wasi.env(name, value);
        }
    }
    // WASI has no working directory; the C library of the module follows PWD.
    if let Ok(cwd) = std::env::current_dir() {
        wasi.env("PWD", cwd.to_string_lossy());
    }
    wasi.inherit_stdio()
        .preopened_dir("/", "/", FsPerms::ReadWrite)?;
    let mut linker: Linker<p1::WasiP1Ctx> = Linker::new(&engine);
    p1::add_to_linker_sync(&mut linker, |ctx| ctx)?;
    let mut store = Store::new(&engine, wasi.build_p1());
    // How much one call may copy, 128 MiB by default. The container has the limit.
    store.set_hostcall_fuel(usize::MAX);
    let instance = linker.instantiate(&mut store, &module)?;
    let start = instance.get_typed_func::<(), ()>(&mut store, "_start")?;
    match start.call(&mut store, ()) {
        Ok(()) => Ok(0),
        Err(e) => match e.downcast_ref::<I32Exit>() {
            Some(exit) => Ok(exit.0),
            None => bail!("{e:?}"),
        },
    }
}

/// A module gets no signals, and the kernel drops those that process 1 has no
/// handler for, so `docker stop` would wait ten seconds.
fn end_on_signals() -> Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
    let always = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    for signal in [SIGTERM, SIGHUP, SIGQUIT, SIGINT] {
        signal_hook::flag::register_conditional_shutdown(signal, 128 + signal, always.clone())?;
    }
    Ok(())
}
