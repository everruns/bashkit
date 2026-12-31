//! OCI runtimes on top of `runc`, for containers whose program is not a process
//! of the host's Linux kernel.
//!
//! Docker and containerd call a runtime in place of `runc`. Ours change what
//! `create`, `run` and `exec` are about to start, so that `runc` starts the same
//! file once more, inside of the container, as the host of the real program.
//! `runc` still does namespaces, limits, users, terminals and signals, so every
//! option of `docker run` works. Everything else goes to `runc` as it is.

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde_json::{Value, json};

/// How one kind of program is started.
pub trait Runtime {
    const NAME: &'static str;
    /// Where the container finds this file. A program that is started under this
    /// name is the host inside of the container.
    const HOST: &'static str;

    /// Changes the container's `config.json`; false leaves it to `runc`.
    fn container(&self, bundle: &Path, spec: &mut Value) -> Result<bool>;

    /// Changes the process of `docker exec` in a container that `container`
    /// changed to `spec`; false leaves it to `runc`.
    fn exec(&self, bundle: &Path, spec: &Value, process: &mut Value) -> Result<bool>;

    /// Runs the program, inside of the container, and returns its exit code.
    fn host(&self, args: &[OsString]) -> Result<i32>;
}

/// The whole of a runtime's `main`.
pub fn main<R: Runtime>(runtime: R) -> ! {
    let args: Vec<OsString> = std::env::args_os().collect();
    let result = if args[0] == R::HOST {
        runtime.host(&args[1..])
    } else {
        as_runtime(&runtime, &args[1..])
    };
    let code = result.unwrap_or_else(|e| {
        eprintln!("{}: {e:#}", R::NAME);
        126
    });
    std::process::exit(code)
}

/// Rewrites what `create`, `run` and `exec` are about to start, then becomes `runc`.
fn as_runtime<R: Runtime>(runtime: &R, args: &[OsString]) -> Result<i32> {
    let runc = std::env::var_os("RUNC").unwrap_or_else(|| "runc".into());
    let has = |name: &str| args.iter().any(|a| a == name);
    let option = |names: [&str; 2]| {
        let at = args.iter().position(|a| names.iter().any(|n| a == n))?;
        args.get(at + 1).map(PathBuf::from)
    };
    if has("create") || has("run") {
        let bundle = option(["--bundle", "-b"]).unwrap_or_else(|| ".".into());
        let bundle = bundle.canonicalize()?;
        let path = bundle.join("config.json");
        let mut spec = read_json(&path)?;
        if runtime.container(&bundle, &mut spec)? {
            write_json(&path, &spec)?;
        }
    } else if has("exec")
        && let Some(path) = option(["--process", "-p"])
    {
        let bundle = bundle_of(&runc, args)?;
        let spec = read_json(&bundle.join("config.json"))?;
        // Else the container was left to `runc`, and has no host in it.
        if spec["process"]["args"][0] == R::HOST {
            let mut process = read_json(&path)?;
            if runtime.exec(&bundle, &spec, &mut process)? {
                write_json(&path, &process)?;
            }
        }
    }
    Err(Command::new(runc).args(args).exec()).context("cannot start runc")
}

/// `exec` names the container only, and `runc` knows where its files are.
fn bundle_of(runc: &OsString, args: &[OsString]) -> Result<PathBuf> {
    let at = args.iter().position(|a| a == "exec").context("no exec")?;
    let state = Command::new(runc)
        .args(&args[..at])
        .arg("state")
        .arg(args.last().context("no container")?)
        .output()?;
    let state: Value = serde_json::from_slice(&state.stdout).context("no such container")?;
    Ok(state["bundle"].as_str().context("no bundle")?.into())
}

fn read_json(path: &Path) -> Result<Value> {
    let text = std::fs::read(path).with_context(|| path.display().to_string())?;
    Ok(serde_json::from_slice(&text)?)
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    std::fs::write(path, serde_json::to_vec(value)?).with_context(|| path.display().to_string())
}

/// The container's files, as the host sees them.
pub fn root_of(bundle: &Path, spec: &Value) -> Result<PathBuf> {
    Ok(bundle.join(spec["root"]["path"].as_str().context("no root.path")?))
}

/// A read-only mount of a file or directory of the host.
pub fn read_only_mount(from: &Path, to: &str) -> Value {
    json!({
        "destination": to,
        "type": "bind",
        "source": from,
        "options": ["bind", "ro", "nosuid", "nodev"],
    })
}

/// Puts the host, and arguments for it, in front of the program.
pub fn start_host(process: &mut Value, host: &[&str]) -> Result<()> {
    let args = process["args"].as_array_mut().context("no process.args")?;
    args.splice(0..0, host.iter().map(|arg| json!(arg)));
    Ok(())
}
