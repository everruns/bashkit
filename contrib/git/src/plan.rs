//! Commands that need the shell: `$EDITOR`, hooks, `bisect run`.
//!
//! Editors and hooks run in the same sandbox, with the same limits, as any
//! other command of the script ([`bashkit::CommandShell`]).

use bashkit::{ExecResult, SubCommand};

use crate::error::{GitError, Res};
use crate::host::Host;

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

/// Whether `git` with these arguments may start another command.
pub(crate) fn may_run(args: &[String]) -> bool {
    let Some(name) = crate::cmd::command_name(args) else {
        return false;
    };
    // What is no command may be an alias.
    !crate::cmd::is_command(name)
        || COMMANDS.contains(&name)
        || ["add", "reset", "restore"].contains(&name) && args.iter().any(|a| is_patch(a))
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
    ) -> Res<Option<ExecResult>> {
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
    ) -> Res<Option<ExecResult>> {
        let Some(shell) = &self.shell else {
            return Ok(None);
        };
        self.flush().await?;
        let command = SubCommand {
            name: name.into(),
            args,
            stdin: stdin.map(Into::into),
            assignments: env,
        };
        let cwd = Some(cwd.to_path_buf());
        Ok(Some(match capture {
            true => shell.capture(command, cwd).await?,
            false => shell.run(command, cwd).await?,
        }))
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
        let Some(result) = self.shell("sh", args, Vec::new(), &self.cwd, false).await? else {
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
            .await?;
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
        if self.shell.is_none() {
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
