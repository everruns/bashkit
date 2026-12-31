//! Commands that need the shell: `$EDITOR`, hooks, `bisect run`.
//!
//! Important decision: git runs as one future that can ask for a command and
//! wait for its result. The driver polls that future and hands each request to
//! the interpreter, so editors and hooks run in the same sandbox, with the
//! same limits, as any other command of the script.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use bashkit::{
    BuiltinContext, CommandInput, ExecResult, ExecutionBudget, ExecutionPlan, PlanDriver, PlanStep,
    SubCommand, async_trait,
};

use crate::Git;
use crate::error::{GitError, Res};
use crate::host::{Host, Parts, Sink, lock};

pub(crate) struct Request {
    command: SubCommand,
    cwd: std::path::PathBuf,
    capture: bool,
}

/// Where the future leaves a request and finds the answer.
#[derive(Default)]
pub(crate) struct Slot {
    request: Mutex<Option<Request>>,
    reply: Mutex<Option<ExecResult>>,
}

/// The commands that may start another one.
const COMMANDS: &[&str] = &[
    "commit",
    "merge",
    "rebase",
    "cherry-pick",
    "revert",
    "tag",
    "am",
    "pull",
    "push",
    "checkout",
    "switch",
    "notes",
    "branch",
    "config",
    "bisect",
    "stash",
    "worktree",
    "clone",
    "submodule",
    "fetch",
    "remote",
    "ls-remote",
    "interpret-trailers",
];

/// `-p`, also together with other letters: a hunk can be edited.
fn is_patch(arg: &str) -> bool {
    arg == "--patch" || arg.starts_with('-') && !arg.starts_with("--") && arg.contains('p')
}

pub(crate) async fn plan(
    git: &Git,
    ctx: &BuiltinContext<'_>,
) -> bashkit::Result<Option<ExecutionPlan>> {
    let name = crate::cmd::command_name(ctx.args);
    let alias = name.is_some_and(|n| !crate::cmd::is_command(n));
    let listed = name.is_some_and(|n| {
        COMMANDS.contains(&n)
            || ["add", "reset", "restore"].contains(&n) && ctx.args.iter().any(|a| is_patch(a))
    });
    if !listed && !alias {
        return Ok(None);
    }
    let budget = ctx
        .execution_extension::<ExecutionBudget>()
        .and_then(|b| b.try_with(Clone::clone).ok());
    let slot = Arc::new(Slot::default());
    let mut host = Host::new(Parts {
        fs: ctx.fs.clone(),
        cwd: ctx.cwd.clone(),
        env: crate::with_home(ctx.env, ctx.variables.get("HOME").map(String::as_str)),
        settings: git.settings.clone(),
        #[cfg(feature = "http_client")]
        http: ctx.http_client.cloned(),
        stdin: Some(CommandInput::of(ctx)?),
        now: ctx.now(),
        budget,
        out: Sink::Held,
        err: Sink::Held,
    });
    host.slot = Some(slot.clone());
    let host = Arc::new(host);
    let args = ctx.args.to_vec();
    let run_host = host.clone();
    let future = Box::pin(async move {
        let result = crate::cmd::run(&run_host, &args).await;
        crate::finish(&run_host, result).await
    });
    Ok(Some(ExecutionPlan::Driver(Box::new(Driver {
        host,
        slot,
        future: Mutex::new(Some(future)),
        shown: (Vec::new(), Vec::new()),
        after: None,
        passing: false,
    }))))
}

type Run = Pin<Box<dyn Future<Output = Res<i32>> + Send>>;

struct Driver {
    host: Arc<Host>,
    slot: Arc<Slot>,
    future: Mutex<Option<Run>>,
    /// Everything printed so far, for callers that capture.
    shown: (Vec<u8>, Vec<u8>),
    /// The step to take after output was passed on.
    after: Option<PlanStep>,
    /// The command that runs now shows what it prints.
    passing: bool,
}

#[async_trait]
impl PlanDriver for Driver {
    async fn next(&mut self, last: Option<ExecResult>) -> bashkit::Result<PlanStep> {
        if let Some(step) = self.after.take() {
            return Ok(step);
        }
        if let Some(result) = last {
            // The result of the whole command holds everything it showed.
            if self.passing {
                self.shown.0.extend_from_slice(result.stdout.as_bytes());
                self.shown.1.extend_from_slice(result.stderr.as_bytes());
            }
            *lock(&self.slot.reply) = Some(result);
        }
        let slot = self.slot.clone();
        let Some(mut future) = lock(&self.future).take() else {
            return Ok(PlanStep::Done(ExecResult::with_code("", 1)));
        };
        let outcome = std::future::poll_fn(|cx| match future.as_mut().poll(cx) {
            Poll::Ready(result) => Poll::Ready(Err(result)),
            Poll::Pending => match lock(&slot.request).take() {
                Some(request) => Poll::Ready(Ok(request)),
                None => Poll::Pending,
            },
        })
        .await;
        let (out, err) = self.host.take_held();
        self.shown.0.extend_from_slice(&out);
        self.shown.1.extend_from_slice(&err);
        let step = match outcome {
            Ok(request) => {
                *lock(&self.future) = Some(future);
                let (command, cwd) = (request.command, Some(request.cwd));
                self.passing = !request.capture;
                match request.capture {
                    true => PlanStep::Capture { command, cwd },
                    false => PlanStep::Run { command, cwd },
                }
            }
            Err(result) => {
                let code = match result {
                    Ok(code) => code,
                    Err(GitError::Shell(error)) => return Err(error),
                    Err(_) => 141,
                };
                let mut done = ExecResult::with_code("", code);
                done.stdout = std::mem::take(&mut self.shown.0).into();
                done.stderr = std::mem::take(&mut self.shown.1).into();
                PlanStep::Done(done)
            }
        };
        if out.is_empty() && err.is_empty() {
            return Ok(step);
        }
        self.after = Some(step);
        Ok(PlanStep::Emit {
            stdout: out.into(),
            stderr: err.into(),
        })
    }
}

impl Host {
    /// Run a command in the shell. `None` when this command cannot.
    pub(crate) async fn shell(
        &self,
        name: &str,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: &std::path::Path,
        capture: bool,
    ) -> Option<ExecResult> {
        self.shell_with(name, args, env, cwd, capture, None).await
    }

    /// The same, with something to read.
    pub(crate) async fn shell_with(
        &self,
        name: &str,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: &std::path::Path,
        capture: bool,
        stdin: Option<String>,
    ) -> Option<ExecResult> {
        let slot = self.slot.as_ref()?;
        *lock(&slot.request) = Some(Request {
            command: SubCommand {
                name: name.into(),
                args,
                stdin: stdin.map(Into::into),
                assignments: env,
            },
            cwd: cwd.to_path_buf(),
            capture,
        });
        Some(
            std::future::poll_fn(|_| match lock(&slot.reply).take() {
                Some(reply) => Poll::Ready(reply),
                None => Poll::Pending,
            })
            .await,
        )
    }

    /// Let the user edit a file. The program is `$GIT_EDITOR` and so on.
    pub(crate) async fn edit(&self, repo: &crate::repo::Repo, path: &std::path::Path) -> Res<()> {
        self.edit_with(Some(repo), path).await
    }

    pub(crate) async fn edit_with(
        &self,
        repo: Option<&crate::repo::Repo>,
        path: &std::path::Path,
    ) -> Res<()> {
        let editor = self
            .var("GIT_EDITOR")
            .or_else(|| repo?.config.get("core.editor"))
            .or_else(|| self.var_set("VISUAL"))
            .or_else(|| self.var_set("EDITOR"))
            .unwrap_or("vi")
            .to_string();
        if editor == ":" || editor == "true" {
            return Ok(());
        }
        let script = format!("{editor} \"$@\"");
        let args = vec![
            "-c".into(),
            script,
            editor.clone(),
            path.display().to_string(),
        ];
        let Some(result) = self.shell("sh", args, Vec::new(), &self.cwd, false).await else {
            return Err(GitError::error(
                1,
                "Terminal is dumb, but EDITOR unset\nPlease supply the message using either -m or -F option.",
            ));
        };
        if result.exit_code == 127 || result.exit_code == 126 {
            return Err(GitError::Exit {
                code: 1,
                message: format!(
                    "error: cannot run {editor}: No such file or directory\nerror: unable to start editor '{editor}'\n"
                ),
            });
        }
        if result.exit_code != 0 {
            return Err(GitError::Exit {
                code: 1,
                message: format!("error: there was a problem with the editor '{editor}'\n"),
            });
        }
        Ok(())
    }

    /// Run a hook if the repository has it. Gives its exit code.
    pub(crate) async fn hook(
        &self,
        repo: &crate::repo::Repo,
        name: &str,
        args: &[&str],
    ) -> Res<i32> {
        Ok(self
            .hook_with(repo, name, args, None, None)
            .await?
            .map_or(0, |r| r.exit_code))
    }

    /// The same, with something to read. With `capture`, more variables for
    /// it, its output is not shown. `None`: there is no such hook.
    pub(crate) async fn hook_with(
        &self,
        repo: &crate::repo::Repo,
        name: &str,
        args: &[&str],
        stdin: Option<String>,
        capture: Option<Vec<(String, String)>>,
    ) -> Res<Option<ExecResult>> {
        let Some(path) = self.find_hook(repo, name).await? else {
            return Ok(None);
        };
        // Hooks of the side that receives run in its git directory.
        let cwd = repo
            .work_tree
            .clone()
            .filter(|_| capture.is_none())
            .unwrap_or(repo.git_dir.clone());
        let mut env = vec![("GIT_DIR".to_string(), repo.git_dir.display().to_string())];
        let quiet = capture.is_some();
        env.extend(capture.unwrap_or_default());
        let args = args.iter().map(|a| a.to_string()).collect();
        let done = self
            .shell_with(&path.display().to_string(), args, env, &cwd, true, stdin)
            .await;
        if let Some(done) = done.as_ref().filter(|_| !quiet) {
            // All that a hook says goes to stderr, but for this one.
            match name {
                "pre-push" => self.out(done.stdout.as_bytes()).await?,
                _ => self.err(done.stdout.as_bytes()).await?,
            }
            self.err(done.stderr.as_bytes()).await?;
        }
        Ok(done)
    }

    /// The path of a hook that can run.
    pub(crate) async fn find_hook(
        &self,
        repo: &crate::repo::Repo,
        name: &str,
    ) -> Res<Option<std::path::PathBuf>> {
        if self.slot.is_none() {
            return Ok(None);
        }
        let dir = match repo.config.get("core.hookspath") {
            Some(path) => {
                let base = repo.work_tree.as_deref().unwrap_or(&repo.git_dir);
                crate::host::resolve(base, &crate::config::expand_home(self, path))
            }
            None => bashkit::vfs_join(&repo.common_dir, "hooks"),
        };
        let path = bashkit::vfs_join(&dir, name);
        let Ok(meta) = self.fs.stat(&path).await else {
            return Ok(None);
        };
        if !meta.file_type.is_file() {
            return Ok(None);
        }
        if meta.mode & 0o111 == 0 {
            if repo.config.bool("advice.ignoredhook") == Some(false) {
                return Ok(None);
            }
            self.err(format!(
                "hint: The '{}' hook was ignored because it's not set as executable.\n\
                 hint: You can disable this warning with `git config set advice.ignoredHook false`.\n",
                repo.work_tree
                    .as_deref()
                    .and_then(|top| path.strip_prefix(top).ok())
                    .unwrap_or(&path)
                    .display()
            ))
            .await?;
            return Ok(None);
        }
        Ok(Some(path))
    }
}
