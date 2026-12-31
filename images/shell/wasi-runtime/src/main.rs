//! An OCI runtime for WebAssembly images, on top of `runc`.
//!
//! Docker and containerd call it in place of `runc`. If the program that a
//! container is to run is a WASI module, it compiles the module once, and lets
//! `runc` start this same file inside of the container to run the result. So
//! `runc` still does namespaces, limits, users, terminals and signals, and every
//! option of `docker run` works. Everything else goes to `runc` as it is.
//!
//! The compiled code is native code that wasmtime trusts. That is why it is made
//! outside of the container, in a directory of root's, and is mounted read-only.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wasmtime::{Config, Engine, Linker, Module, Store};
use wasmtime_wasi::{FsPerms, I32Exit, WasiCtxBuilder, p1};

/// Where the container finds this program and the compiled module.
const HOST: &str = "/.wasi/host";
const MODULE: &str = "/.wasi/module";
const CACHE: &str = "/var/cache/wasi-runtime";

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let result = if args[0] == HOST {
        run_module(&args[1..])
    } else {
        as_runtime(&args[1..])
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("wasi-runtime: {e:#}");
            std::process::exit(126);
        }
    }
}

/// Rewrites what `create`, `run` and `exec` are about to start, then becomes `runc`.
fn as_runtime(args: &[OsString]) -> Result<i32> {
    let runc = std::env::var_os("WASI_RUNTIME_RUNC").unwrap_or_else(|| "runc".into());
    let has = |name: &str| args.iter().any(|a| a == name);
    let option = |names: [&str; 2]| {
        let at = args.iter().position(|a| names.iter().any(|n| a == n))?;
        args.get(at + 1).map(PathBuf::from)
    };
    if has("create") || has("run") {
        let bundle = option(["--bundle", "-b"]).unwrap_or_else(|| ".".into());
        rewrite_container(&bundle)?;
    } else if has("exec")
        && let Some(process) = option(["--process", "-p"])
    {
        rewrite_exec(&runc, args, &process)?;
    }
    Err(Command::new(runc).args(args).exec()).context("cannot start runc")
}

fn read_json(path: &Path) -> Result<Value> {
    let text = std::fs::read(path).with_context(|| path.display().to_string())?;
    Ok(serde_json::from_slice(&text)?)
}

fn rewrite_container(bundle: &Path) -> Result<()> {
    let path = bundle.join("config.json");
    let mut spec = read_json(&path)?;
    let root = bundle.join(spec["root"]["path"].as_str().context("no root.path")?);
    let Some(module) = find_module(&root, &spec["process"])? else {
        return Ok(());
    };
    let compiled = compile(&module)?;
    let host = std::env::current_exe()?;
    let mounts = spec["mounts"].as_array_mut().context("no mounts")?;
    for (from, to) in [(host.as_path(), HOST), (&compiled, MODULE)] {
        mounts.push(json!({
            "destination": to,
            "type": "bind",
            "source": from,
            "options": ["bind", "ro", "nosuid", "nodev"],
        }));
    }
    start_host(&mut spec["process"]);
    std::fs::write(&path, serde_json::to_vec(&spec)?)?;
    Ok(())
}

/// A second program (`docker exec`). `runc` knows where the container's files are.
fn rewrite_exec(runc: &OsString, args: &[OsString], path: &Path) -> Result<()> {
    let at = args.iter().position(|a| a == "exec").context("no exec")?;
    let id = args.last().context("no container")?;
    let state = Command::new(runc)
        .args(&args[..at])
        .arg("state")
        .arg(id)
        .output()?;
    let state: Value = serde_json::from_slice(&state.stdout).context("no such container")?;
    let bundle = Path::new(state["bundle"].as_str().context("no bundle")?);
    let spec = read_json(&bundle.join("config.json"))?;
    // Only the module that the container was started with is mounted.
    if spec["process"]["args"][0] != HOST {
        return Ok(());
    }
    let root = bundle.join(spec["root"]["path"].as_str().context("no root.path")?);
    let mut process = read_json(path)?;
    if find_module(&root, &process)?.is_some() {
        start_host(&mut process);
        std::fs::write(path, serde_json::to_vec(&process)?)?;
    }
    Ok(())
}

fn start_host(process: &mut Value) {
    if let Some(args) = process["args"].as_array_mut() {
        args.insert(0, json!(HOST));
    }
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
