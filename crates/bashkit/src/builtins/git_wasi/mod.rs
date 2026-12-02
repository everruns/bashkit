//! `git` as upstream git compiled to WASI (`git-wasi` feature).
//!
//! Decisions (see knowledge/runtimes/git-wasm.md):
//! - git runs as a wasm guest over the shared WASI host ([`super::wasi_host`]):
//!   the VFS, the sandbox's exported variables, captured stdio, nothing else.
//! - git's child processes (`index-pack`, `upload-pack`, `pack-objects`, ...)
//!   are new instances of the same module, run as concurrent tasks and joined
//!   by host pipes (`bashkit_proc` imports). `start_async` workers are copies
//!   of their parent made by `fork_call`. Only git itself and its HTTPS
//!   helper can be started: hooks, pagers, editors and other programs are
//!   refused.
//! - Settings that would start other programs are forced through
//!   `GIT_CONFIG_*`; the identity comes from git's lowest-priority sources so
//!   repository config and `GIT_*` variables still win.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::Poll;
use std::time::Duration;

use wasmtime::error::format_err;
use wasmtime::{Caller, Engine, Extern, InstancePre, Linker, Store, Val};

use super::wasi_host::{
    self as wasi, ECHILD, EINVAL, ENOENT, Errno, Fd, GuestConfig, GuestState, Input, PipeEnd,
    ProcExit,
};
use super::{Context, ExecutionDeadline};
use crate::GitConfig;
use crate::error::Result;
use crate::interpreter::ExecResult;

#[cfg(feature = "http_client")]
mod remote;
#[cfg(feature = "http_client")]
pub(crate) use remote::check_helper as check_remote_helper;

const MAX_MEMORY: usize = 256 * 1024 * 1024;
const MAX_OUTPUT: usize = 16 * 1024 * 1024;
const MAX_DURATION: Duration = Duration::from_secs(120);
/// Processes one `git` command may start, its own included.
const MAX_PROCESSES: usize = 64;
const YIELD_INTERVAL_FUEL: u64 = 100_000;
/// Guest instructions per request-budget work unit, as for CPython.
const FUEL_PER_WORK_UNIT: u64 = 1024;
/// Request-budget work units charged for starting each process.
const PROCESS_WORK_UNITS: u64 = 1024;
const MAX_WASM_STACK: usize = 4 * 1024 * 1024;
const WASM_PAGE: usize = 64 * 1024;
/// Wait status of a child that trapped: killed by SIGABRT.
const STATUS_ABORTED: i32 = 6;

struct Runtime {
    engine: Engine,
    pre: InstancePre<GuestState>,
}

static RUNTIME: OnceLock<std::result::Result<Runtime, String>> = OnceLock::new();

fn runtime() -> std::result::Result<&'static Runtime, &'static str> {
    RUNTIME
        .get_or_init(|| init_runtime().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(String::as_str)
}

fn init_runtime() -> wasmtime::Result<Runtime> {
    let mut config = bashkit_git_wasm::engine_config();
    config.max_wasm_stack(MAX_WASM_STACK);
    config.async_stack_size(MAX_WASM_STACK + (1 << 20));
    let engine = Engine::new(&config)?;
    let module = bashkit_git_wasm::load_module(&engine)?;
    let mut linker = Linker::new(&engine);
    wasi::add_to_linker(&mut linker)?;
    add_proc_to_linker(&mut linker)?;
    let pre = linker.instantiate_pre(&module)?;
    Ok(Runtime { engine, pre })
}

/// State shared by every process of one `git` command.
struct Procs {
    rt: &'static Runtime,
    fs: Arc<dyn crate::fs::FileSystem>,
    deadline: crate::time_compat::Instant,
    budget: Option<crate::limits::ExecutionBudget>,
    next_pid: AtomicI32,
    started: AtomicUsize,
    /// Set once the command is over: no new process may start.
    closed: AtomicBool,
    children: Mutex<HashMap<i32, tokio::task::JoinHandle<i32>>>,
    #[cfg(feature = "http_client")]
    http: Option<Arc<crate::network::HttpClient>>,
    /// The embedder's remote allowlist, checked before any HTTP request.
    #[cfg(feature = "http_client")]
    git_config: GitConfig,
}

impl Procs {
    fn abort_all(&self) {
        self.closed.store(true, Ordering::SeqCst);
        for (_, child) in lock(&self.children).drain() {
            child.abort();
        }
    }

    /// Count one more process against the command's limits.
    fn reserve(&self) -> std::result::Result<(), Errno> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(wasi::EAGAIN);
        }
        if self.started.fetch_add(1, Ordering::Relaxed) >= MAX_PROCESSES {
            return Err(wasi::EAGAIN);
        }
        if let Some(budget) = &self.budget
            && budget.consume_work(PROCESS_WORK_UNITS).is_err()
        {
            return Err(wasi::EAGAIN);
        }
        Ok(())
    }

    /// Run `state` as a new process from `entry`; its pid.
    fn start(self: &Arc<Self>, state: GuestState, entry: Entry) -> i32 {
        let pid = self.next_pid.fetch_add(1, Ordering::Relaxed);
        let procs = self.clone();
        let handle = tokio::spawn(async move {
            match run(&procs, state, entry).await.0 {
                Ended::Exit(code) => (code & 0xff) << 8,
                _ => STATUS_ABORTED,
            }
        });
        lock(&self.children).insert(pid, handle);
        pid
    }
}

/// Stops every process of a command when the command ends or is cancelled.
struct AbortOnDrop(Arc<Procs>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort_all();
    }
}

/// Where a process starts.
enum Entry {
    /// A new git process: `_start`.
    Start,
    /// The copy of a process `fork_call` makes: its memory and stack pointer,
    /// then `table[func](arg)`.
    Fork {
        memory: Vec<u8>,
        sp: i32,
        func: u32,
        arg: i32,
    },
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a `git` guest's `bashkit_proc` imports reach.
struct GitExt {
    procs: Arc<Procs>,
}

enum Stop {
    Timeout,
    Budget(crate::limits::LimitExceeded),
}

/// How a guest process ended.
enum Ended {
    Exit(i32),
    Trap(String),
    Timeout,
    Budget(crate::limits::LimitExceeded),
}

/// Run one `git` command as upstream git, configured by the embedder's
/// [`GitConfig`]: the identity and, for HTTPS remotes, the URL allowlist.
pub(crate) async fn execute(ctx: Context<'_>, config: &GitConfig) -> Result<ExecResult> {
    let rt = match runtime() {
        Ok(rt) => rt,
        Err(e) => return Ok(ExecResult::err(format!("git: unavailable: {e}\n"), 128)),
    };
    let mut timeout = MAX_DURATION;
    if let Some(remaining) = ctx
        .execution_extension::<ExecutionDeadline>()
        .and_then(|d| d.try_with(ExecutionDeadline::remaining).ok())
    {
        timeout = timeout.min(remaining);
    }
    let budget = ctx
        .execution_budget()
        .map(|b| {
            b.try_with(Clone::clone)
                .map_err(|_| crate::Error::Cancelled)
        })
        .transpose()?;

    let mut env: Vec<(String, String)> = ctx
        .env
        .iter()
        .filter(|(k, _)| !k.starts_with("__BASHKIT_") && !k.starts_with("GIT_CONFIG_"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    env.sort();
    // THREAT[TM-GIT-017]: nothing in a repository may start a program.
    let forced = [
        ("core.hooksPath", "/dev/null"),
        ("core.pager", "cat"),
        ("maintenance.auto", "false"),
        ("gc.auto", "0"),
        ("core.fsmonitor", "false"),
    ];
    env.push(("GIT_CONFIG_COUNT".into(), forced.len().to_string()));
    for (i, (k, v)) in forced.iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{i}"), (*k).into()));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), (*v).into()));
    }
    for (k, v) in [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_TEMPLATE_DIR", ""),
        ("GIT_EDITOR", ":"),
        ("GIT_PAGER", "cat"),
    ] {
        env.push((k.into(), v.into()));
    }
    // THREAT[TM-GIT-002]: the identity is the configured one, never the host's.
    env.push(("__BASHKIT_GECOS".into(), config.author_name().to_string()));
    if !ctx.env.contains_key("EMAIL") {
        env.push(("EMAIL".into(), config.author_email().to_string()));
    }
    env.push((
        "__BASHKIT_CWD".into(),
        ctx.cwd.to_string_lossy().into_owned(),
    ));

    let mut args = vec!["git".to_string()];
    args.extend(ctx.args.iter().cloned());
    let stdin = ctx.stdin.map(|s| s.as_bytes().to_vec()).unwrap_or_default();

    ctx.consume_budget_input(stdin.len())?;
    ctx.consume_budget_work(PROCESS_WORK_UNITS)?;

    let procs = Arc::new(Procs {
        rt,
        fs: ctx.fs.clone(),
        deadline: crate::time_compat::Instant::now() + timeout,
        budget,
        next_pid: AtomicI32::new(100),
        started: AtomicUsize::new(1),
        closed: AtomicBool::new(false),
        children: Mutex::new(HashMap::new()),
        #[cfg(feature = "http_client")]
        http: ctx.http_client.cloned(),
        #[cfg(feature = "http_client")]
        git_config: config.clone(),
    });
    // THREAT[TM-GIT-018]: a cancelled or finished command leaves no process behind.
    let _guard = AbortOnDrop(procs.clone());
    let state = new_state(&procs, args, env);
    *lock(&state.stdin) = Input::with_data(stdin);
    let output = state.output.clone();
    let (ended, flush_error) = run(&procs, state, Entry::Start).await;
    procs.abort_all();

    let out = std::mem::take(&mut *lock(&output));
    let mut stderr = out.stderr;
    let code = match ended {
        Ended::Exit(code) => code,
        Ended::Trap(msg) => {
            stderr.extend_from_slice(format!("git: fatal error: {msg}\n").as_bytes());
            128
        }
        Ended::Timeout => {
            stderr.extend_from_slice(b"git: timed out\n");
            124
        }
        Ended::Budget(e) => return Err(e.into()),
    };
    let code = if flush_error.is_some() && code == 0 {
        stderr.extend_from_slice(b"git: failed to write back open files\n");
        128
    } else {
        code
    };
    let mut result = ExecResult::with_code(out.stdout, code);
    result.stderr = stderr.into();
    Ok(result)
}

fn new_state(procs: &Arc<Procs>, args: Vec<String>, env: Vec<(String, String)>) -> GuestState {
    GuestState::new(
        procs.fs.clone(),
        GuestConfig {
            args,
            env,
            stdin: Vec::new(),
            output_cap: MAX_OUTPUT,
            max_memory: MAX_MEMORY,
            stdlib_path: "",
            stdlib: &[],
            deadline: procs.deadline,
            ext: Box::new(GitExt {
                procs: procs.clone(),
            }),
        },
    )
}

/// Run one guest process to its end.
async fn run(procs: &Arc<Procs>, state: GuestState, entry: Entry) -> (Ended, Option<Errno>) {
    let rt = procs.rt;
    let mut store = Store::new(&rt.engine, state);
    store.limiter(|s| &mut s.limits);
    if let Err(e) = store
        .set_fuel(u64::MAX)
        .and_then(|()| store.fuel_async_yield_interval(Some(YIELD_INTERVAL_FUEL)))
    {
        return (Ended::Trap(e.to_string()), None);
    }
    let outcome = guarded(
        async {
            let instance = rt.pre.instantiate_async(&mut store).await?;
            match entry {
                Entry::Start => {
                    let start = instance.get_typed_func::<(), ()>(&mut store, "_start")?;
                    start.call_async(&mut store, ()).await
                }
                Entry::Fork {
                    memory,
                    sp,
                    func,
                    arg,
                } => {
                    let mem = instance
                        .get_memory(&mut store, "memory")
                        .ok_or_else(|| format_err!("git.wasm exports no memory"))?;
                    let have = mem.data_size(&store);
                    if memory.len() > have {
                        mem.grow(&mut store, ((memory.len() - have) / WASM_PAGE) as u64)?;
                    }
                    mem.data_mut(&mut store)[..memory.len()].copy_from_slice(&memory);
                    drop(memory);
                    instance
                        .get_global(&mut store, "__stack_pointer")
                        .ok_or_else(|| format_err!("git.wasm exports no __stack_pointer"))?
                        .set(&mut store, Val::I32(sp))?;
                    let func = instance
                        .get_table(&mut store, "__indirect_function_table")
                        .and_then(|t| t.get(&mut store, u64::from(func)))
                        .and_then(|r| r.as_func().flatten().copied())
                        .ok_or_else(|| format_err!("fork_call: no function {func}"))?;
                    func.typed::<i32, ()>(&store)?
                        .call_async(&mut store, arg)
                        .await
                }
            }
        },
        procs.deadline,
        procs.budget.as_ref(),
    )
    .await;
    store.data_mut().flush_all().await;
    let flush_error = store.data().flush_error;
    let fuel_used = u64::MAX - store.get_fuel().unwrap_or(0);
    let charged = procs
        .budget
        .as_ref()
        .map_or(Ok(()), |b| b.consume_work(fuel_used / FUEL_PER_WORK_UNIT));
    let ended = match (charged, outcome) {
        (Err(e), _) | (_, Err(Stop::Budget(e))) => Ended::Budget(e),
        (_, Err(Stop::Timeout)) => Ended::Timeout,
        (_, Ok(outcome)) => match outcome {
            Ok(()) => Ended::Exit(0),
            Err(e) => match e.downcast_ref::<ProcExit>() {
                Some(exit) => Ended::Exit(exit.0),
                None => {
                    let mut msg = e.to_string();
                    msg.truncate(msg.floor_char_boundary(512));
                    Ended::Trap(msg)
                }
            },
        },
    };
    // Dropping the store closes the guest's pipe ends: readers see EOF.
    drop(store);
    (ended, flush_error)
}

async fn guarded<F: Future>(
    fut: F,
    deadline: crate::time_compat::Instant,
    budget: Option<&crate::limits::ExecutionBudget>,
) -> std::result::Result<F::Output, Stop> {
    let mut fut = std::pin::pin!(fut);
    std::future::poll_fn(|cx| {
        if crate::time_compat::Instant::now() >= deadline {
            return Poll::Ready(Err(Stop::Timeout));
        }
        if let Some(budget) = budget
            && let Err(e) = budget.check()
        {
            return Poll::Ready(Err(Stop::Budget(e)));
        }
        fut.as_mut().poll(cx).map(Ok)
    })
    .await
}

// --- bashkit_proc imports ----------------------------------------------------

const PROC: &str = "bashkit_proc";

fn ret(r: std::result::Result<(), Errno>) -> i32 {
    i32::from(r.err().unwrap_or(0))
}

fn add_proc_to_linker(linker: &mut Linker<GuestState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        PROC,
        "pipe",
        |mut c: Caller<'_, GuestState>, rd: i32, wr: i32| {
            let r = (|| {
                let (r, w) = PipeEnd::pair();
                let rfd = c.data_mut().add_fd(Fd::Pipe(r))?;
                let wfd = c.data_mut().add_fd(Fd::Pipe(w))?;
                wasi::write_u32(&mut c, rd, rfd)?;
                wasi::write_u32(&mut c, wr, wfd)
            })();
            ret(r)
        },
    )?;
    linker.func_wrap(
        PROC,
        "dup",
        |mut c: Caller<'_, GuestState>, fd: i32, out: i32| {
            let r = (|| {
                let entry = c.data().dup_fd(fd as u32)?;
                let new = c.data_mut().add_fd(entry)?;
                wasi::write_u32(&mut c, out, new)
            })();
            ret(r)
        },
    )?;
    linker.func_wrap(
        PROC,
        "dup2",
        |mut c: Caller<'_, GuestState>, from: i32, to: i32| {
            let r = (|| {
                let entry = c.data().dup_fd(from as u32)?;
                if from != to {
                    c.data_mut().set_fd(to as u32, Some(entry))?;
                }
                Ok(())
            })();
            ret(r)
        },
    )?;
    linker.func_wrap(
        PROC,
        "spawn",
        |mut c: Caller<'_, GuestState>,
         path: i32,
         path_len: i32,
         argv: i32,
         argv_len: i32,
         envp: i32,
         envp_len: i32,
         fd0: i32,
         fd1: i32,
         fd2: i32,
         cwd: i32,
         cwd_len: i32,
         pid: i32| {
            let r = (|| {
                let path = string(&mut c, path, path_len)?;
                let argv = strings(&mut c, argv, argv_len)?;
                let envp = strings(&mut c, envp, envp_len)?;
                let cwd = string(&mut c, cwd, cwd_len)?;
                let child = spawn(&mut c, &path, argv, envp, [fd0, fd1, fd2], cwd)?;
                wasi::write_u32(&mut c, pid, child as u32)
            })();
            ret(r)
        },
    )?;
    linker.func_wrap(
        PROC,
        "fork_call",
        |mut c: Caller<'_, GuestState>, func: i32, arg: i32, pid: i32| {
            // THREAT[TM-GIT-022]: the copy holds only this guest's own memory and fds.
            let r = (|| {
                let memory = c
                    .get_export("memory")
                    .and_then(Extern::into_memory)
                    .ok_or(EINVAL)?
                    .data(&c)
                    .to_vec();
                let sp = c
                    .get_export("__stack_pointer")
                    .and_then(Extern::into_global)
                    .ok_or(EINVAL)?
                    .get(&mut c)
                    .i32()
                    .ok_or(EINVAL)?;
                let procs = c.data().ext::<GitExt>().procs.clone();
                procs.reserve()?;
                let child = c.data().fork(Box::new(GitExt {
                    procs: procs.clone(),
                }));
                let entry = Entry::Fork {
                    memory,
                    sp,
                    func: func as u32,
                    arg,
                };
                let child = procs.start(child, entry);
                wasi::write_u32(&mut c, pid, child as u32)
            })();
            ret(r)
        },
    )?;
    linker.func_wrap_async(
        PROC,
        "waitpid",
        |mut c: Caller<'_, GuestState>, (pid, options, status, ret_pid): (i32, i32, i32, i32)| {
            Box::new(async move {
                let r = async {
                    let procs = c.data().ext::<GitExt>().procs.clone();
                    let (pid, child) = {
                        let mut children = lock(&procs.children);
                        let pid = if pid == -1 {
                            *children.keys().min().ok_or(ECHILD)?
                        } else {
                            pid
                        };
                        (pid, children.remove(&pid).ok_or(ECHILD)?)
                    };
                    if options & 1 != 0 && !child.is_finished() {
                        lock(&procs.children).insert(pid, child);
                        return wasi::write_u32(&mut c, ret_pid, 0);
                    }
                    let st = child.await.unwrap_or(STATUS_ABORTED);
                    wasi::write_u32(&mut c, status, st as u32)?;
                    wasi::write_u32(&mut c, ret_pid, pid as u32)
                }
                .await;
                ret(r)
            })
        },
    )?;
    Ok(())
}

fn bytes(
    c: &mut Caller<'_, GuestState>,
    ptr: i32,
    len: i32,
) -> std::result::Result<Vec<u8>, Errno> {
    if !(0..=1 << 20).contains(&len) {
        return Err(EINVAL);
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    Ok(wasi::guest_bytes(c, ptr, len)?.to_vec())
}

fn string(
    c: &mut Caller<'_, GuestState>,
    ptr: i32,
    len: i32,
) -> std::result::Result<String, Errno> {
    String::from_utf8(bytes(c, ptr, len)?).map_err(|_| EINVAL)
}

/// NUL-terminated strings back to back.
fn strings(
    c: &mut Caller<'_, GuestState>,
    ptr: i32,
    len: i32,
) -> std::result::Result<Vec<String>, Errno> {
    let raw = bytes(c, ptr, len)?;
    raw.split(|b| *b == 0)
        .take(raw.iter().filter(|b| **b == 0).count())
        .map(|s| String::from_utf8(s.to_vec()).map_err(|_| EINVAL))
        .collect()
}

/// Start `path` with `argv`, the full environment `envp`, stdio from the
/// caller's `fds` and working directory `cwd` (git's Windows spawn contract).
fn spawn(
    c: &mut Caller<'_, GuestState>,
    path: &str,
    argv: Vec<String>,
    envp: Vec<String>,
    fds: [i32; 3],
    cwd: String,
) -> std::result::Result<i32, Errno> {
    let args = resolve(path, &argv)?;
    let state = c.data();
    let procs = state.ext::<GitExt>().procs.clone();
    let mut stdio: [Option<Fd>; 3] = [None, None, None];
    for (slot, fd) in stdio.iter_mut().zip(fds) {
        *slot = Some(state.dup_fd(u32::try_from(fd).map_err(|_| wasi::EBADF)?)?);
    }
    procs.reserve()?;
    // git's HTTP transport: the host speaks the remote-helper protocol.
    #[cfg(feature = "http_client")]
    if let ("remote-https" | "remote-http", Some(url)) = (args[1].as_str(), args.get(3).cloned()) {
        let pid = procs.next_pid.fetch_add(1, Ordering::Relaxed);
        let allowed = procs.git_config.is_url_allowed(&url);
        let helper = remote::Helper::new(
            url,
            allowed,
            procs.http.clone(),
            stdio,
            state.output.clone(),
        );
        let handle = tokio::spawn(async move { (helper.run().await & 0xff) << 8 });
        lock(&procs.children).insert(pid, handle);
        return Ok(pid);
    }
    let mut env: Vec<(String, String)> = envp
        .into_iter()
        .filter_map(|kv| {
            kv.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .filter(|(k, _)| k != "__BASHKIT_CWD")
        .collect();
    env.push(("__BASHKIT_CWD".into(), cwd));
    let mut child = new_state(&procs, args, env);
    child.inherit_stdio(state.stdin.clone(), state.output.clone(), stdio);
    Ok(procs.start(child, Entry::Start))
}

/// The only commands git starts in dashed form: transport services. Any other
/// `git-<cmd>` is git looking for an external command before its aliases,
/// which must not exist (it would start git again, forever).
const DASHED: &[&str] = &["upload-pack", "receive-pack", "upload-archive"];

/// The argv of the git guest to start, or ENOENT for any other program.
// THREAT[TM-GIT-017]: git and its HTTPS helper are the only programs.
fn resolve(path: &str, argv: &[String]) -> std::result::Result<Vec<String>, Errno> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let words = if name == "sh" && argv.get(1).map(String::as_str) == Some("-c") {
        let script = argv.get(2).ok_or(EINVAL)?;
        shell_words(script, argv.get(4..).unwrap_or(&[]))?
    } else {
        argv.to_vec()
    };
    let first = words.first().ok_or(ENOENT)?;
    let program = first.rsplit('/').next().unwrap_or(first);
    let mut out = vec!["git".to_string()];
    if program == "git" {
        out.extend(words[1..].iter().cloned());
    } else if let Some(sub) = program
        .strip_prefix("git-")
        .filter(|sub| DASHED.contains(sub))
    {
        out.push(sub.to_string());
        out.extend(words[1..].iter().cloned());
    } else {
        return Err(ENOENT);
    }
    Ok(out)
}

/// Split the simple commands git hands to `sh -c`: words, single quotes,
/// backslash escapes and `"$@"`.
fn shell_words(script: &str, positional: &[String]) -> std::result::Result<Vec<String>, Errno> {
    let (body, splice) = match script.strip_suffix(" \"$@\"") {
        Some(body) => (body, true),
        None => (script, false),
    };
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                in_word = true;
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    cur.push(q);
                }
            }
            '\\' => {
                in_word = true;
                cur.push(chars.next().ok_or(EINVAL)?);
            }
            c if c.is_ascii_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '|' | '&' | ';' | '<' | '>' | '(' | ')' | '$' | '`' | '"' | '*' | '?' => {
                return Err(ENOENT);
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    if splice {
        words.extend(positional.iter().cloned());
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    // THREAT[TM-GIT-018]: a command's processes are capped, and none start once it ends.
    #[test]
    fn process_cap_and_end_of_command_stop_new_processes() {
        let procs = Procs {
            rt: runtime().expect("git module"),
            fs: Arc::new(crate::fs::InMemoryFs::new()),
            deadline: crate::time_compat::Instant::now() + MAX_DURATION,
            budget: None,
            next_pid: AtomicI32::new(100),
            started: AtomicUsize::new(MAX_PROCESSES - 1),
            closed: AtomicBool::new(false),
            children: Mutex::new(HashMap::new()),
            #[cfg(feature = "http_client")]
            http: None,
            #[cfg(feature = "http_client")]
            git_config: GitConfig::new(),
        };
        assert_eq!(procs.reserve(), Ok(()));
        assert_eq!(procs.reserve(), Err(wasi::EAGAIN));
        procs.started.store(0, Ordering::Relaxed);
        procs.abort_all();
        assert_eq!(procs.reserve(), Err(wasi::EAGAIN));
    }

    #[test]
    fn resolves_git_and_dashed_and_shell_forms() {
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            resolve("git", &s(&["git", "stash", "create"])).unwrap(),
            s(&["git", "stash", "create"])
        );
        assert_eq!(
            resolve(
                "/bin/sh",
                &s(&[
                    "/bin/sh",
                    "-c",
                    "git-upload-pack '/src dir'",
                    "git-upload-pack '/src dir'"
                ])
            )
            .unwrap(),
            s(&["git", "upload-pack", "/src dir"])
        );
        assert_eq!(resolve("vim", &s(&["vim", "x"])), Err(ENOENT));
        assert_eq!(resolve("git-st", &s(&["git-st"])), Err(ENOENT));
        assert_eq!(
            resolve("/bin/sh", &s(&["/bin/sh", "-c", "rm -rf / | true", "x"])),
            Err(ENOENT)
        );
    }
}
