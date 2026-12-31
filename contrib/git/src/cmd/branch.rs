//! `branch`.

use super::configure::{move_section, store};
use super::reflist::{self, FILTERS, Format, short_name};
use super::status::Tracking;
use crate::args::{Unknown, parse, usage};
use crate::column::{Columns, Frame};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::refs::{Expect, short, valid_branch};
use crate::repo::Repo;

/// Where a new branch starts, and what it follows.
pub(crate) struct Start {
    pub(crate) oid: Oid,
    pub(crate) upstream: Option<Upstream>,
    /// Why it can't be followed. Upstream makes the branch and says so after.
    pub(crate) trouble: Option<GitError>,
}

pub(crate) struct Upstream {
    /// "." for a branch of this repository.
    pub(crate) remote: String,
    /// The name there: `refs/heads/main`.
    pub(crate) merge: String,
    /// The reference here.
    pub(crate) full: String,
}

/// The remote and branch behind a reference.
pub(crate) fn behind(repo: &Repo, full: &str) -> Option<Upstream> {
    if full.starts_with("refs/heads/") {
        return Some(Upstream {
            remote: ".".into(),
            merge: full.into(),
            full: full.into(),
        });
    }
    for remote in repo.config.subsections("remote") {
        let key = format!("remote.{remote}.fetch");
        for spec in repo.config.all(&key) {
            let Some(spec) = crate::remote::Refspec::parse(spec) else {
                continue;
            };
            if let Some(merge) = spec.map_back(full) {
                return Some(Upstream {
                    remote,
                    merge,
                    full: full.into(),
                });
            }
        }
    }
    None
}

/// Refuse to choose between remotes that all fetch into one reference.
pub(crate) async fn one_remote(repo: &Repo, full: &str) -> Res<()> {
    let mut names = Vec::new();
    for name in repo.config.subsections("remote") {
        if crate::remote::Remote::get(&repo.config, &name)?
            .tracked_by(full)
            .is_some()
        {
            names.push(name);
        }
    }
    if names.len() < 2 {
        return Ok(());
    }
    let mut message = format!("fatal: not tracking: ambiguous information for ref '{full}'\n");
    if repo.config.bool("advice.ambiguousfetchrefspec") != Some(false) {
        message.push_str(&format!("hint: There are multiple remotes whose fetch refspecs map to the remote\nhint: tracking ref '{full}':\n"));
        for name in names {
            message.push_str(&format!("hint:   {name}\n"));
        }
        message.push_str(
            "hint:\nhint: This is typically a configuration error.\nhint:\nhint: To support setting up tracking branches, ensure that\n\
             hint: different remotes' fetch refspecs map into different\nhint: tracking namespaces.\n",
        );
    }
    Err(GitError::Exit { code: 128, message })
}

/// The commit that a name stands for, where `A...B` is their merge base.
pub(crate) async fn start_point(repo: &Repo, rev: &str) -> Res<Option<Oid>> {
    let Some((a, b)) = rev.split_once("...") else {
        return repo.try_rev(rev).await;
    };
    let or_head = |t: &str| {
        if t.is_empty() {
            "HEAD".to_string()
        } else {
            t.to_string()
        }
    };
    let (Some(a), Some(b)) = (
        repo.try_rev(&or_head(a)).await?,
        repo.try_rev(&or_head(b)).await?,
    ) else {
        return Ok(None);
    };
    let bases = repo
        .merge_bases(repo.peel_commit(a).await?, &[repo.peel_commit(b).await?])
        .await?;
    Ok(match bases[..] {
        [one] => Some(one),
        _ => None,
    })
}

fn no_upstream(repo: &Repo, name: &str) -> GitError {
    let mut message = format!("fatal: the requested upstream branch '{name}' does not exist\n");
    if repo.config.bool("advice.setupstreamfailure") != Some(false) {
        message.push_str(
            "hint:\n\
             hint: If you are planning on basing your work on an upstream\n\
             hint: branch that already exists at the remote, you may need to\n\
             hint: run \"git fetch\" to retrieve it.\n\
             hint:\n\
             hint: If you are planning to push out a new local branch that\n\
             hint: will track its remote counterpart, you may want to use\n\
             hint: \"git push -u\" to set the upstream config as you push.\n\
             hint: Disable this message with \"git config set --global advice.setUpstreamFailure false\"\n",
        );
    }
    GitError::Exit { code: 128, message }
}

/// Follow `--track`, `--no-track` and `branch.autoSetupMerge`.
pub(crate) async fn start(
    repo: &Repo,
    rev: &str,
    track: Option<Option<&str>>,
    no_track: bool,
    new: &str,
) -> Res<Start> {
    let mut trouble = None;
    let explicit = track.is_some();
    let full = match repo.full_ref(rev).await? {
        Some(full) => Some(repo.follow_ref(&full).await?.0),
        None => None,
    };
    let Some(oid) = start_point(repo, rev).await? else {
        if explicit {
            return Err(no_upstream(repo, rev));
        }
        bail!("not a valid object name: '{rev}'");
    };
    let Ok(oid) = repo.peel_commit(oid).await else {
        bail!("not a valid branch point: '{rev}'");
    };
    let auto = repo.config.get("branch.autosetupmerge").unwrap_or("true");
    let mut upstream = None;
    if !no_track && let Some(full) = &full {
        let inherit = auto == "inherit" && !explicit || track == Some(Some("inherit"));
        if !inherit && (explicit || auto != "false") {
            trouble = one_remote(repo, full).await.err();
        }
        let found = behind(repo, full);
        let is_remote = found.as_ref().is_some_and(|u| u.remote != ".");
        let wanted = explicit
            || is_remote && auto != "false" && auto != "simple"
            || is_remote
                && auto == "simple"
                && found
                    .as_ref()
                    .is_some_and(|u| u.merge.strip_prefix("refs/heads/") == Some(new))
            || auto == "always" && found.is_some();
        if wanted {
            upstream = found;
        }
        if auto == "inherit" && !explicit || track == Some(Some("inherit")) {
            let branch = short(full).to_string();
            let get = |k: &str| {
                repo.config
                    .get(&format!("branch.{branch}.{k}"))
                    .map(str::to_string)
            };
            upstream = match (get("remote"), get("merge")) {
                (Some(remote), Some(merge)) => {
                    let full = repo.tracking_ref(&remote, &merge).unwrap_or(merge.clone());
                    Some(Upstream {
                        remote,
                        merge,
                        full,
                    })
                }
                _ => None,
            };
        }
    }
    if explicit && upstream.is_none() && !no_track {
        bail!("cannot set up tracking information; starting point '{rev}' is not a branch");
    }
    Ok(Start {
        oid,
        upstream,
        trouble,
    })
}

pub(crate) async fn follow(repo: &mut Repo, branch: &str, up: &Upstream, quiet: bool) -> Res<()> {
    let rebase = match repo.config.get("branch.autosetuprebase") {
        Some("always") => true,
        Some("local") => up.remote == ".",
        Some("remote") => up.remote != ".",
        _ => false,
    };
    if up.remote == "." && up.merge == format!("refs/heads/{branch}") {
        return repo
            .host
            .err(format!(
                "warning: not setting branch '{branch}' as its own upstream\n"
            ))
            .await;
    }
    let mut settings = vec![("remote", &*up.remote), ("merge", &*up.merge)];
    if rebase {
        settings.push(("rebase", "true"));
    }
    for (key, value) in settings {
        let Err(e) = store(repo, &format!("branch.{branch}.{key}"), Some(value)).await else {
            continue;
        };
        if !e.is_recoverable() {
            return Err(e);
        }
        let name = short(&up.merge);
        let name = if up.remote == "." {
            name.to_string()
        } else {
            format!("{}/{name}", up.remote)
        };
        return Err(GitError::Exit {
            code: 1,
            message: format!(
                "error: {}\nerror: unable to write upstream branch configuration\n\
                 hint:\nhint: After fixing the error cause you may try to fix up\nhint: the remote tracking information by invoking:\n\
                 hint:   git branch --set-upstream-to={name}\n",
                e.text()
            ),
        });
    }
    if !quiet {
        let how = if rebase { " by rebasing" } else { "" };
        repo.host
            .out(format!(
                "branch '{branch}' set up to track '{}'{how}.\n",
                short(&up.full)
            ))
            .await?;
    }
    Ok(())
}

fn bad_name(repo: &Repo, name: &str) -> GitError {
    let mut message = format!("fatal: '{name}' is not a valid branch name\n");
    if repo.config.bool("advice.refsyntax") != Some(false) {
        message.push_str("hint: See 'git help check-ref-format'\nhint: Disable this message with \"git config set --global advice.refSyntax false\"\n");
    }
    GitError::Exit { code: 128, message }
}

/// Make a branch, or move one.
pub(crate) async fn make(
    repo: &mut Repo,
    name: &str,
    start: Start,
    rev: &str,
    force: bool,
    quiet: bool,
) -> Res<()> {
    let full = format!("refs/heads/{name}");
    if !valid_branch(name) {
        return Err(bad_name(repo, name));
    }
    let old = repo.resolve_ref(&full).await?;
    if old.is_some() && !force {
        bail!("a branch named '{name}' already exists");
    }
    let reason = if old.is_some() {
        format!("branch: Reset to {rev}")
    } else {
        format!("branch: Created from {rev}")
    };
    repo.update_ref(
        &full,
        start.oid,
        if old.is_some() {
            Expect::Anything
        } else {
            Expect::Missing
        },
        &reason,
    )
    .await?;
    if let Some(trouble) = start.trouble {
        return Err(trouble);
    }
    if let Some(up) = &start.upstream {
        follow(repo, name, up, quiet).await?;
    }
    Ok(())
}

pub(crate) async fn branch(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = format!(
        "a|all r|remotes l|list v|verbose q|quiet t|track? u|set-upstream-to= unset-upstream! d|delete D! m|move M! \
         c|copy C! show-current! f|force edit-description! create-reflog column? recurse-submodules forked=! \
         delete-merged=! dry-run {FILTERS}"
    );
    let given = parse("branch", &spec, args, Unknown::Error)?;
    if let Some(entry) = repo
        .config
        .entries
        .iter()
        .rev()
        .find(|e| e.key == "branch.autosetuprebase")
    {
        match entry.value.as_deref() {
            None => {
                return Err(crate::config::missing_value(
                    &entry.key,
                    &entry.from,
                    entry.line,
                ));
            }
            Some("never" | "local" | "remote" | "always") => {}
            Some(_) => {
                return Err(crate::config::bad_value(
                    "malformed value for branch.autosetuprebase",
                    &entry.key,
                    &entry.from,
                    entry.line,
                ));
            }
        }
    }
    let filters = [
        "contains",
        "no-contains",
        "merged",
        "no-merged",
        "points-at",
        "forked",
    ]
    .iter()
    .any(|f| given.has(f));
    let mut actions = [
        given.has("delete") || given.has("D"),
        given.has("move") || given.has("M"),
        given.has("copy") || given.has("C"),
        given.has("set-upstream-to"),
        given.has("show-current"),
        given.has("edit-description"),
        given.has("unset-upstream"),
        given.has("delete-merged"),
        given.has("list") || filters,
    ];
    if !actions.contains(&true) && given.args.is_empty() {
        actions[8] = true;
    }
    if actions.iter().filter(|a| **a).count() > 1 {
        return Err(usage("branch", ""));
    }
    let listing = actions[8];
    if given.has("dry-run") && !given.has("delete-merged") {
        bail!("--dry-run requires --delete-merged");
    }
    if given.has("recurse-submodules")
        && repo.config.bool("submodule.propagatebranches") != Some(true)
    {
        bail!(
            "branch with --recurse-submodules can only be used if submodule.propagateBranches is enabled"
        );
    }
    let quiet = given.has("quiet");
    if given.has("show-current") {
        if let Some(name) = repo.branch().await? {
            repo.host.out(format!("{name}\n")).await?;
        }
        return Ok(0);
    }
    if given.has("delete") || given.has("D") {
        if given.has("all") {
            bail!("cannot use -a with -d");
        }
        return delete(
            repo,
            &given.args,
            given.has("D") || given.has("force"),
            given.has("remotes"),
            quiet,
        )
        .await;
    }
    if given.has("delete-merged") {
        return delete_merged(repo, &given, quiet).await;
    }
    let current = repo.branch().await?;
    let real = async |repo: &Repo, name: &str| -> Res<String> {
        if name == "@" {
            return Ok(current.clone().unwrap_or("HEAD".into()));
        }
        match name
            .strip_prefix("@{-")
            .and_then(|n| n.strip_suffix('}'))
            .and_then(|n| n.parse().ok())
        {
            Some(n) => Ok(repo.previous_branch(n).await?.unwrap_or(name.into())),
            None if name == "-" => Ok(repo.previous_branch(1).await?.unwrap_or(name.into())),
            None => Ok(name.into()),
        }
    };
    if let Some(up) = given.value("set-upstream-to") {
        if given.args.len() > 1 {
            bail!("too many arguments to set new upstream");
        }
        let name = match given.args.first() {
            Some(name) => real(repo, name).await?,
            None => match current.clone() {
                Some(name) => name,
                None => bail!(
                    "could not set upstream of HEAD to {up} when it does not point to any branch"
                ),
            },
        };
        if repo
            .resolve_ref(&format!("refs/heads/{name}"))
            .await?
            .is_none()
        {
            if repo.head_ref().await?.as_deref() == Some(&format!("refs/heads/{name}")) {
                bail!("no commit on branch '{name}' yet");
            }
            let at = format!("refs/remotes/{up}/{name}");
            if !up.contains('/')
                && repo.config.subsections("remote").iter().any(|r| r == up)
                && repo.resolve_ref(&at).await?.is_some()
            {
                let mut message =
                    "fatal: --set-upstream-to takes a single <remote>/<branch> argument\n"
                        .to_string();
                if repo.config.bool("advice.setupstreamfailure") != Some(false) {
                    message.push_str(&format!(
                        "hint: Did you mean to use: git branch --set-upstream-to={up}/{name}?\n\
                         hint: Disable this message with \"git config set --global advice.setUpstreamFailure false\"\n"
                    ));
                }
                return Err(GitError::Exit { code: 128, message });
            }
            bail!("branch '{name}' does not exist");
        }
        let up = real(repo, up).await?;
        let full = match repo.full_ref(&up).await? {
            Some(full) => repo.follow_ref(&full).await?.0,
            None if repo.try_rev(&up).await?.is_some() => {
                bail!("cannot set up tracking information; starting point '{up}' is not a branch")
            }
            None => return Err(no_upstream(repo, &up)),
        };
        one_remote(repo, &full).await?;
        let Some(found) = behind(repo, &full) else {
            bail!("cannot set up tracking information; starting point '{up}' is not a branch");
        };
        follow(repo, &name, &found, quiet).await?;
        return Ok(0);
    }
    if given.has("unset-upstream") {
        if given.args.len() > 1 {
            bail!("too many arguments to unset upstream");
        }
        let name = match given.args.first() {
            Some(name) => real(repo, name).await?,
            None => match current {
                Some(name) => name,
                None => {
                    bail!("could not unset upstream of HEAD when it does not point to any branch")
                }
            },
        };
        if repo.config.get(&format!("branch.{name}.merge")).is_none() {
            bail!("branch '{name}' has no upstream information");
        }
        store(repo, &format!("branch.{name}.remote"), None).await?;
        store(repo, &format!("branch.{name}.merge"), None).await?;
        return Ok(0);
    }
    if given.has("edit-description") {
        if given.args.len() > 1 {
            bail!("cannot edit description of more than one branch");
        }
        let Some(name) = given.args.first().cloned().or(current) else {
            bail!("cannot give description to detached HEAD");
        };
        if repo
            .resolve_ref(&format!("refs/heads/{name}"))
            .await?
            .is_none()
        {
            return Err(GitError::error(1, format!("no branch named '{name}'")));
        }
        let path = bashkit::vfs_join(&repo.git_dir, "EDIT_DESCRIPTION");
        let key = format!("branch.{name}.description");
        let old = repo.config.get(&key).unwrap_or("").to_string();
        let c = super::commit::comment_char(repo);
        let text = format!(
            "{old}{}{c} Please edit the description for the branch\n{c}   {name}\n{c} Lines starting with '{c}' will be stripped.\n",
            if old.ends_with('\n') { "" } else { "\n" }
        );
        repo.host.write(&path, text.as_bytes()).await?;
        repo.host.edit(repo, &path).await?;
        let text = String::from_utf8_lossy(&repo.host.read(&path).await?).into_owned();
        repo.host.remove(&path).await?;
        let text = super::commit::clean_message(&text, super::commit::Cleanup::Strip, &c);
        store(repo, &key, (!text.is_empty()).then_some(text.as_str())).await?;
        return Ok(0);
    }
    let (moving, copying) = (
        given.has("move") || given.has("M"),
        given.has("copy") || given.has("C"),
    );
    if moving || copying {
        let word = if moving { "rename" } else { "copy" };
        let force = given.has("M") || given.has("C") || given.has("force");
        let (old, new) = match &given.args[..] {
            [] => bail!("branch name required"),
            [new] => match &current {
                Some(old) => (old.clone(), new.clone()),
                None => bail!("cannot {word} the current branch while not on any"),
            },
            [old, new] => (real(repo, old).await?, new.clone()),
            _ if copying => bail!("too many branches for a copy operation"),
            _ => bail!("too many arguments for a rename operation"),
        };
        return rename(repo, &old, &new, force, copying).await;
    }
    if listing {
        return list(repo, &given).await;
    }
    if given.has("all") || given.has("remotes") {
        bail!("options '-a' and '-r' do not take a branch name");
    }
    let (name, rev) = match &given.args[..] {
        [name] => (name.clone(), "HEAD".to_string()),
        [name, rev] => (name.clone(), real(repo, rev).await?),
        _ => return Err(usage("branch", "")),
    };
    if given.args.len() == 1 && repo.head().await?.is_none() {
        let at = repo.branch().await?.unwrap_or("HEAD".into());
        bail!("not a valid object name: '{at}'");
    }
    if !valid_branch(&name) {
        return Err(bad_name(repo, &name));
    }
    let shown = if given.args.len() == 1 {
        current.clone().unwrap_or("HEAD".into())
    } else {
        rev.clone()
    };
    let track = given
        .given
        .iter()
        .rev()
        .find(|g| g.0 == "track")
        .map(|g| g.1.as_deref());
    let start = start(
        repo,
        if given.args.len() == 1 { &shown } else { &rev },
        track,
        given.flag("track") == Some(false),
        &name,
    )
    .await?;
    if given.has("force")
        && repo
            .resolve_ref(&format!("refs/heads/{name}"))
            .await?
            .is_some()
        && let Some(place) =
            super::setup::used_by(repo, &format!("refs/heads/{name}"), false).await?
    {
        bail!("cannot force update the branch '{name}' used by worktree at '{place}'");
    }
    if given.has("create-reflog") {
        let path = repo.log_path(&format!("refs/heads/{name}"));
        if valid_branch(&name) && !repo.host.exists(&path).await? {
            repo.host.append(&path, b"").await?;
        }
    }
    make(repo, &name, start, &shown, given.has("force"), quiet).await?;
    Ok(0)
}

async fn delete(
    repo: &mut Repo,
    names: &[String],
    force: bool,
    remotes: bool,
    quiet: bool,
) -> Res<i32> {
    if names.is_empty() {
        bail!("branch name required");
    }
    let head = repo.head().await?;
    let mut code = 0;
    let mut found = Vec::new();
    for name in names {
        let name = match name
            .strip_prefix("@{-")
            .and_then(|n| n.strip_suffix('}'))
            .and_then(|n| n.parse().ok())
        {
            Some(n) => repo.previous_branch(n).await?.unwrap_or(name.clone()),
            None => name.clone(),
        };
        let full = if remotes {
            format!("refs/remotes/{name}")
        } else {
            format!("refs/heads/{name}")
        };
        if !remotes
            && let Some((place, bisect)) = super::setup::used_how(repo, &full, false).await?
        {
            let how = if bisect { " for bisect" } else { "" };
            repo.host
                .err(format!(
                    "error: cannot delete branch '{name}' used by worktree at '{place}'{how}\n"
                ))
                .await?;
            code = 1;
            continue;
        }
        let target = repo.ref_target(&full).await?;
        let Some(target) = target else {
            let kind = if remotes {
                "remote-tracking branch"
            } else {
                "branch"
            };
            let hint = match !remotes
                && repo
                    .ref_target(&format!("refs/remotes/{name}"))
                    .await?
                    .is_some()
            {
                true => ".\nDid you forget --remote?",
                false => "",
            };
            repo.host
                .err(format!("error: {kind} '{name}' not found{hint}\n"))
                .await?;
            code = 1;
            continue;
        };
        let was = match &target {
            crate::refs::Target::Symbolic(to) => to.clone(),
            crate::refs::Target::Direct(oid) => {
                if !force && !remotes {
                    let up = repo.upstream_of(&name).await.ok().flatten();
                    let up_oid = match &up {
                        Some(up) => repo.resolve_ref(up).await?,
                        None => None,
                    };
                    if repo.peel_commit(*oid).await.is_err() {
                        repo.host
                            .err(format!(
                                "error: couldn't look up commit object for '{full}'\n"
                            ))
                            .await?;
                        code = 1;
                        continue;
                    }
                    let merged = match up_oid.or(head) {
                        Some(base) => repo.is_ancestor(*oid, base).await?,
                        None => false,
                    };
                    let in_head = match head {
                        Some(head) => repo.is_ancestor(*oid, head).await?,
                        None => false,
                    };
                    if up_oid.is_some() && head.is_some() && merged != in_head {
                        let up = up.unwrap_or_default();
                        let text = match merged {
                            true => format!(
                                "warning: deleting branch '{name}' that has been merged to\n         '{up}', but not yet merged to HEAD\n"
                            ),
                            false => format!(
                                "warning: not deleting branch '{name}' that is not yet merged to\n         '{up}', even though it is merged to HEAD\n"
                            ),
                        };
                        repo.host.err(text).await?;
                    }
                    if !merged {
                        repo.host
                            .err(format!("error: the branch '{name}' is not fully merged\n"))
                            .await?;
                        if repo.config.bool("advice.forcedeletebranch") != Some(false) {
                            repo.host
                                .err(format!(
                                    "hint: If you are sure you want to delete it, run 'git branch -D {name}'\n\
                                     hint: Disable this message with \"git config set --global advice.forceDeleteBranch false\"\n"
                                ))
                                .await?;
                        }
                        code = 1;
                        continue;
                    }
                }
                repo.short(oid).await?
            }
        };
        if !remotes
            && found
                .iter()
                .any(|f: &(String, String, String, bool)| f.1 == full)
        {
            return Err(GitError::error(
                1,
                format!(
                    "could not delete references: multiple updates for ref '{full}' not allowed"
                ),
            ));
        }
        found.push((
            name,
            full,
            was,
            matches!(target, crate::refs::Target::Symbolic(_)),
        ));
    }
    for (name, full, was, symbolic) in found {
        if symbolic {
            repo.host.remove(&repo.ref_path(&full)).await?;
        } else {
            repo.delete_ref(&full, Expect::Anything).await?;
        }
        if !remotes {
            move_section(repo, &format!("branch.{name}"), None).await?;
        }
        if !quiet {
            let kind = if remotes {
                "remote-tracking branch"
            } else {
                "branch"
            };
            repo.host
                .out(format!("Deleted {kind} {name} (was {was}).\n"))
                .await?;
        }
    }
    Ok(code)
}

async fn rename(repo: &mut Repo, old: &str, new: &str, force: bool, copy: bool) -> Res<i32> {
    let (from, to) = (format!("refs/heads/{old}"), format!("refs/heads/{new}"));
    let word = if copy { "copy" } else { "rename" };
    let trees = super::setup::with_branch(repo, &from).await?;
    let oid = repo.resolve_ref(&from).await?;
    if oid.is_none() && (copy || trees.is_empty()) {
        if !trees.is_empty() {
            bail!("no commit on branch '{old}' yet");
        }
        bail!("no branch named '{old}'");
    }
    if !valid_branch(new) {
        return Err(bad_name(repo, new));
    }
    if old != new && repo.resolve_ref(&to).await?.is_some() {
        if !force {
            bail!("a branch named '{new}' already exists");
        }
        if let Some(place) = super::setup::used_by(repo, &to, false).await? {
            bail!("cannot force update the branch '{new}' used by worktree at '{place}'");
        }
    }
    if let Some((place, what)) = super::setup::rebased_at(repo, &from).await? {
        bail!("branch {from} is being {what} at {place}");
    }
    let reason = format!(
        "Branch: {}d {from} to {to}",
        if copy { "copie" } else { "rename" }
    );
    if let Some(oid) = oid
        && old != new
    {
        if let Some(crate::refs::Target::Symbolic(_)) = repo.ref_target(&from).await? {
            return Err(GitError::Exit {
                code: 128,
                message: format!("error: refname {from} is a symbolic ref, {word}{} it is not supported\nfatal: branch {word} failed\n", if copy { "ing" } else { "" })
                    .replace("rename it", "renaming it"),
            });
        }
        // Look before the old name is gone.
        for (other, _) in repo.list_refs("refs/").await? {
            let clash = other.strip_prefix(&to).is_some_and(|r| r.starts_with('/'))
                || to.strip_prefix(&other).is_some_and(|r| r.starts_with('/'));
            if clash && (copy || other != from) {
                return Err(GitError::Exit {
                    code: 128,
                    message: format!(
                        "error: '{other}' exists; cannot create '{to}'\nfatal: branch {word} failed\n"
                    ),
                });
            }
        }
        let log = repo.read_log(&from).await?;
        if !copy {
            repo.delete_ref(&from, Expect::Anything).await?;
        }
        if repo.ref_target(&to).await?.is_some() {
            // A symbolic one goes itself, not what it names.
            repo.delete_ref(&to, Expect::Anything).await?;
        }
        if let Some(log) = log {
            repo.write_log(&to, &log).await?;
        }
        repo.update_ref(&to, oid, Expect::Anything, &reason).await?;
        // The change itself is no move, but it belongs into the log.
        let mut log = repo.read_log(&to).await?.unwrap_or_default();
        if let Some(last) = log.last_mut().filter(|l| l.message == reason) {
            last.old = oid;
            repo.write_log(&to, &log).await?;
        }
    } else if let Some(oid) = oid {
        // Onto itself it changes nothing but the log.
        repo.log_ref(&to, oid, oid, &reason, false).await?;
        if copy && repo.head_ref().await?.as_ref() == Some(&to) {
            repo.log_ref("HEAD", oid, oid, &reason, false).await?;
        }
    }
    let mut failed = false;
    if !copy {
        for (path, git_dir) in trees {
            let head = bashkit::vfs_join(&git_dir, "HEAD");
            if let Err(e) = repo
                .host
                .replace_locked(&head, format!("ref: {to}\n").as_bytes())
                .await
            {
                if !e.is_recoverable() {
                    return Err(e);
                }
                repo.host
                    .err(format!(
                        "error: {}\nerror: HEAD of working tree {path} is not updated\n",
                        e.text()
                    ))
                    .await?;
                failed = true;
                continue;
            }
            if let Some(oid) = oid {
                let log = bashkit::vfs_join(&git_dir, "logs/HEAD");
                repo.append_log(&log, oid, Oid::ZERO, &reason).await?;
                repo.append_log(&log, if old == new { oid } else { Oid::ZERO }, oid, &reason)
                    .await?;
            }
        }
    }
    if failed {
        bail!("branch renamed to {new}, but HEAD is not updated");
    }
    if old == new {
        return Ok(0);
    }
    let (a, b) = (format!("branch.{old}"), format!("branch.{new}"));
    if copy {
        super::configure::copy_section(repo, &a, &b).await?;
    } else {
        move_section(repo, &a, Some(&b)).await?;
    }
    Ok(0)
}

/// `--delete-merged`: branches that landed on the upstream they follow.
async fn delete_merged(repo: &mut Repo, given: &crate::args::Parsed, quiet: bool) -> Res<i32> {
    let wanted = reflist::upstream_patterns(repo, &given.values("delete-merged")).await?;
    let all = repo.list_refs("refs/heads/").await?;
    let mut going: Vec<(String, Oid)> = Vec::new();
    for (full, oid) in &all {
        let name = &full["refs/heads/".len()..];
        if !given.args.is_empty()
            && !given
                .args
                .iter()
                .any(|p| crate::ignore::wildmatch(p, name, false, false))
        {
            continue;
        }
        let Some(up) = repo.upstream_of(name).await.ok().flatten() else {
            continue;
        };
        if !reflist::upstream_matches(&wanted, &up)
            || super::setup::used_by(repo, full, false).await?.is_some()
        {
            continue;
        }
        let Some(tip) = repo.resolve_ref(&up).await? else {
            continue;
        };
        // One that is pushed to where it comes from may just be up to date.
        let remote = crate::remote::Remote::get(
            &repo.config,
            repo.config
                .get(&format!("branch.{name}.remote"))
                .unwrap_or("origin"),
        )?;
        let there = if remote.push.is_empty() {
            Some(full.clone())
        } else {
            remote.push.iter().find_map(|s| s.map(full))
        };
        if there.and_then(|t| remote.tracking(&t)).as_deref() == Some(&*up)
            || !repo.is_ancestor(*oid, tip).await?
        {
            continue;
        }
        if repo.config.bool(&format!("branch.{name}.deletemerged")) == Some(false) {
            if !quiet {
                repo.host
                    .err(format!(
                        "Skipping '{name}' (branch.{name}.deleteMerged is false)\n"
                    ))
                    .await?;
            }
            continue;
        }
        going.push((name.to_string(), *oid));
    }
    // What a branch that stays builds on stays too.
    let mut kept: Vec<String> = Vec::new();
    for (full, _) in &all {
        let name = &full["refs/heads/".len()..];
        if going.iter().any(|g| g.0 == name) {
            continue;
        }
        if let Some(up) = repo.upstream_of(name).await.ok().flatten()
            && let Some(base) = up.strip_prefix("refs/heads/")
            && going.iter().any(|g| g.0 == base)
        {
            kept.push(base.to_string());
        }
    }
    going.retain(|g| !kept.contains(&g.0));
    for (name, oid) in &going {
        let short = repo.short(oid).await?;
        if !given.has("dry-run") {
            repo.delete_ref(&format!("refs/heads/{name}"), Expect::Value(*oid))
                .await?;
            move_section(repo, &format!("branch.{name}"), None).await?;
        }
        if !quiet {
            let word = if given.has("dry-run") {
                "Would delete"
            } else {
                "Deleted"
            };
            repo.host
                .out(format!("{word} branch {name} (was {short}).\n"))
                .await?;
        }
    }
    if !given.has("dry-run") {
        for name in kept {
            let gone = repo.config.get(&format!("branch.{name}.remote")) == Some(".")
                && repo
                    .config
                    .get(&format!("branch.{name}.merge"))
                    .is_some_and(|m| {
                        going
                            .iter()
                            .any(|g| m.strip_prefix("refs/heads/") == Some(&g.0))
                    });
            if gone {
                store(repo, &format!("branch.{name}.merge"), None).await?;
                store(repo, &format!("branch.{name}.remote"), None).await?;
            }
        }
    }
    Ok(0)
}

async fn list(repo: &Repo, given: &crate::args::Parsed) -> Res<i32> {
    let (all, remotes) = (given.has("all"), given.has("remotes"));
    let mut bases: Vec<&str> = Vec::new();
    if !remotes || all {
        bases.push("refs/heads/");
    }
    if remotes || all {
        bases.push("refs/remotes/");
    }
    let sort = repo.config.get("branch.sort").map(str::to_string);
    let mut found = reflist::load(repo, given, &bases, sort.as_deref()).await?;
    let fold = given.has("ignore-case");
    found.items.retain(|i| {
        given.args.is_empty()
            || given
                .args
                .iter()
                .any(|p| crate::ignore::wildmatch(p, short(&i.name), false, fold))
    });
    // A detached HEAD comes first.
    let mut detached = None;
    let filtered = [
        "contains",
        "no-contains",
        "merged",
        "no-merged",
        "points-at",
    ]
    .iter()
    .any(|f| given.has(f));
    if (!remotes || all)
        && found.head.is_none()
        && given.args.is_empty()
        && let Some(oid) = repo.head().await?
    {
        let keep = !filtered || {
            let mut hit = true;
            for (option, wanted, up) in [
                ("contains", true, false),
                ("no-contains", false, false),
                ("merged", true, true),
                ("no-merged", false, true),
            ] {
                for (name, value) in given.given.iter().filter(|g| g.0 == option) {
                    let _ = name;
                    let target = repo.rev_commit(value.as_deref().unwrap_or("HEAD")).await?;
                    let (a, b) = if up { (oid, target) } else { (target, oid) };
                    hit &= repo.is_ancestor(a, b).await? == wanted;
                }
            }
            for spec in given.values("points-at") {
                hit &= repo.rev_commit(&spec).await? == oid;
            }
            hit
        };
        if keep {
            let progress = super::status::in_progress(repo).await?;
            let text = if progress.contains(&"rebase") {
                let head = bashkit::vfs_join(&repo.git_dir, "rebase-merge/head-name");
                let name =
                    String::from_utf8_lossy(&repo.host.read_opt(&head).await?.unwrap_or_default())
                        .trim()
                        .to_string();
                match name.strip_prefix("refs/heads/") {
                    Some(name) => format!("(no branch, rebasing {name})"),
                    None => {
                        let onto = bashkit::vfs_join(&repo.git_dir, "rebase-merge/orig-head");
                        let was = String::from_utf8_lossy(
                            &repo.host.read_opt(&onto).await?.unwrap_or_default(),
                        )
                        .trim()
                        .to_string();
                        let was = match Oid::parse(&was) {
                            Some(oid) => repo.short(&oid).await?,
                            None => was,
                        };
                        format!("(no branch, rebasing detached HEAD {was})")
                    }
                }
            } else {
                match super::status::detached_at(repo).await? {
                    Some((name, true)) => format!("(HEAD detached at {name})"),
                    Some((name, false)) => format!("(HEAD detached from {name})"),
                    None => "(no branch)".into(),
                }
            };
            detached = Some((text, oid));
        }
    }
    if let Some(text) = given.value("format") {
        let format = Format::parse(text, given)?;
        if let Some((text, oid)) = &detached {
            let item = reflist::Item {
                name: text.clone(),
                oid: *oid,
            };
            let line = format.show(repo, &item, &found).await?;
            if !line.is_empty() || !given.has("omit-empty") {
                repo.host.out(format!("{line}\n")).await?;
            }
        }
        return super::refs::print(repo, given, &format, &found, Columns::default()).await;
    }
    let verbose = given.count("verbose");
    let explicit = given.has("column") && Columns::default().given(given)?.on;
    if verbose > 0 && explicit {
        bail!("options '--column' and '--verbose' cannot be used together");
    }
    let columns = match verbose {
        0 => Columns::configured(&repo.config, "branch")?.given(given)?,
        _ => Columns::default(),
    };
    let mut lines = Vec::new();
    let mut rows: Vec<(char, String, Oid, Option<String>, String)> = Vec::new();
    let mut places = std::collections::BTreeMap::new();
    let on = found.head.clone();
    if let Some((text, oid)) = detached {
        rows.push(('*', text, oid, None, String::new()));
    }
    for item in &found.items {
        let is_remote = item.name.starts_with("refs/remotes/");
        let mark = if on.as_deref() == Some(&item.name) {
            '*'
        } else if !is_remote
            && let Some(place) = super::setup::used_by(repo, &item.name, true).await?
        {
            places.insert(item.name.clone(), place);
            '+'
        } else {
            ' '
        };
        let mut name = if is_remote && !all {
            item.name["refs/remotes/".len()..].to_string()
        } else if is_remote {
            item.name["refs/".len()..].to_string()
        } else {
            item.name["refs/heads/".len()..].to_string()
        };
        let target = match repo.ref_target(&item.name).await? {
            Some(crate::refs::Target::Symbolic(to)) => Some(short_name(repo, &to).await?),
            _ => None,
        };
        if name.is_empty() {
            name = item.name.clone();
        }
        rows.push((mark, name, item.oid, target, item.name.clone()));
    }
    let width = rows
        .iter()
        .map(|r| crate::pretty::width(&r.1))
        .max()
        .unwrap_or(0);
    let color = given.has("color") && given.value("color").is_none_or(|c| c == "always")
        || !given.has("color")
            && matches!(
                repo.config
                    .get("color.branch")
                    .or(repo.config.get("color.ui")),
                Some("always")
            );
    let count = given
        .number("count")?
        .map_or(usize::MAX, |n| n.max(0) as usize);
    for (mark, name, oid, target, full) in rows.into_iter().take(count) {
        let paint = match (color, mark, full.starts_with("refs/remotes/")) {
            (false, ..) => ("", ""),
            (_, '*', _) => ("\x1b[32m", "\x1b[m"),
            (_, '+', _) => ("\x1b[36m", "\x1b[m"),
            (_, _, true) => ("\x1b[31m", "\x1b[m"),
            _ => ("", "\x1b[m"),
        };
        let mut line = format!("{mark} {}{name}{}", paint.0, paint.1);
        match (&target, verbose) {
            (Some(target), 0) => line.push_str(&format!(" -> {target}")),
            (None, 0) => {}
            (target, _) => {
                line.push_str(&" ".repeat(width - crate::pretty::width(&name)));
                if let Some(target) = target {
                    line.push_str(&format!(" -> {target}"));
                } else {
                    let mut track = String::new();
                    if let Some(branch) = full.strip_prefix("refs/heads/")
                        && let Some(up) = Tracking::of(repo, branch, true).await?
                    {
                        let counts = match up.counts {
                            None => "gone".into(),
                            Some((0, 0)) => String::new(),
                            Some((a, 0)) => format!("ahead {a}"),
                            Some((0, b)) => format!("behind {b}"),
                            Some((a, b)) => format!("ahead {a}, behind {b}"),
                        };
                        track = match (verbose > 1, counts.is_empty()) {
                            (true, true) => format!("[{}] ", up.name),
                            (true, false) => format!("[{}: {counts}] ", up.name),
                            (false, true) => String::new(),
                            (false, false) => format!("[{counts}] "),
                        };
                    }
                    if verbose > 1
                        && let Some(place) = places.get(&full)
                    {
                        track = format!("({}{place}{}) {track}", paint.0, paint.1);
                    }
                    let commit = repo.commit(&oid).await?;
                    let short = match given.number("abbrev")? {
                        Some(0) => oid.hex(),
                        Some(n) => repo.odb.abbrev(&oid, n.clamp(4, 40) as usize).await?,
                        None if given.flag("abbrev") == Some(false) => oid.hex(),
                        None => repo.short(&oid).await?,
                    };
                    line.push_str(&format!(" {short} {track}{}", commit.subject()));
                }
            }
        }
        lines.push(line);
    }
    let frame = Frame {
        width: crate::column::terminal(&repo.host) - 1,
        indent: "",
        end: "\n",
        padding: 1,
    };
    repo.host.out(columns.show(&lines, &frame)).await?;
    Ok(0)
}
