//! `init`, `worktree`, `submodule`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bashkit::vfs_join;

use super::pick::hint;
use crate::args::{Unknown, parse, usage};
use crate::config::Config;
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::Host;
use crate::refs::{short, valid_branch};
use crate::repo::{Globals, Repo};

/// The name of the first branch, and whether nobody chose it.
pub(crate) fn first_branch(host: &Host, config: &Config) -> (String, bool) {
    match host
        .var_set("GIT_TEST_DEFAULT_INITIAL_BRANCH_NAME")
        .or(config.get("init.defaultbranch"))
    {
        Some(name) => (name.into(), false),
        None => ("master".into(), true),
    }
}

pub(crate) const BRANCH_HINT: &str = "hint: Using 'master' as the name for the initial branch. This default branch name\n\
hint: will change to \"main\" in Git 3.0. To configure the initial branch name\n\
hint: to use in all of your new repositories, which will suppress this warning,\n\
hint: call:\n\
hint:\n\
hint: \tgit config --global init.defaultBranch <name>\n\
hint:\n\
hint: Names commonly chosen instead of 'master' are 'main', 'trunk' and\n\
hint: 'development'. The just-created branch can be renamed via this command:\n\
hint:\n\
hint: \tgit branch -m <name>\n\
hint:\n\
hint: Disable this message with \"git config set --global advice.defaultBranchName false\"\n";

async fn copy_templates(host: &Host, from: PathBuf, to: PathBuf) -> Res<()> {
    let mut stack = vec![(from, to)];
    while let Some((from, to)) = stack.pop() {
        for entry in host.list(&from).await? {
            host.tick(1).await?;
            let (source, target) = (vfs_join(&from, &entry.name), vfs_join(&to, &entry.name));
            if entry.name.starts_with('.') {
                continue;
            }
            if entry.metadata.file_type.is_symlink()
                && let Ok(to) = host.fs.read_link(&source).await
                && host.lstat(&target).await?.is_none()
                && host.fs.symlink(&to, &target).await.is_ok()
            {
                continue;
            }
            if entry.metadata.file_type.is_dir() {
                host.mkdirs(&target).await?;
                stack.push((source, target));
            } else if entry.metadata.file_type.is_file() && !host.exists(&target).await? {
                let data = host.read(&source).await?;
                host.write(&target, &data).await?;
                let _ = host.fs.chmod(&target, entry.metadata.mode).await;
            }
        }
    }
    Ok(())
}

/// Put the files of a template into a new repository. `false`: none is chosen.
pub(super) async fn template(
    host: &Host,
    given: Option<&str>,
    config: &Config,
    dir: &Path,
) -> Res<bool> {
    let chosen = given
        .or(host.var_set("GIT_TEMPLATE_DIR"))
        .or(config.get("init.templatedir"));
    let from = match chosen {
        None => return Ok(false),
        Some("") => return Ok(true),
        Some(t) => host.resolve(&crate::config::expand_home(host, t)),
    };
    let named = chosen.unwrap_or_default();
    let shown = if named.starts_with(['/', '~']) {
        from.display().to_string()
    } else {
        format!("{}/{named}", host.cwd.display())
    };
    if !host.is_dir(&from).await? {
        host.err(format!("warning: templates not found in {shown}\n"))
            .await?;
        return Ok(true);
    }
    host.mkdirs(dir).await?;
    copy_templates(host, from, dir.to_path_buf()).await?;
    Ok(true)
}

pub(crate) async fn init(host: &Arc<Host>, globals: &Globals, args: &[String]) -> Res<i32> {
    let spec = "template= bare shared? q|quiet separate-git-dir= b|initial-branch= object-format= ref-format= ref-storage-format= object-storage-format=";
    let given = parse("init", spec, args, Unknown::Error)?;
    if given.args.len() > 1 {
        return Err(usage("init", ""));
    }
    let bare = given.has("bare") || globals.bare;
    if bare && given.has("separate-git-dir") {
        bail!("options '--separate-git-dir' and '--bare' cannot be used together");
    }
    match given.value("object-format") {
        None | Some("sha1") => {}
        Some("sha256") => bail!("the object format 'sha256' is not supported"),
        Some(other) => bail!("unknown hash algorithm '{other}'"),
    }
    match given
        .value("ref-format")
        .or(given.value("ref-storage-format"))
    {
        None | Some("files") => {}
        Some("reftable") => bail!("the ref storage format 'reftable' is not supported"),
        Some(other) => {
            bail!("unknown ref storage format specified via command line: '{other}'")
        }
    }
    // A group's word, a boolean, or the permission bits.
    if let Some(mode) = given.value("shared")
        && !["umask", "group", "all", "world", "everybody", ""].contains(&mode)
        && crate::config::parse_bool(mode).is_none()
        && u32::from_str_radix(mode, 8).is_err()
    {
        bail!("bad boolean config value '{mode}' for 'arg'");
    }
    let shared =
        given.has("shared") && !matches!(given.value("shared"), Some("umask" | "false" | "0"));
    let top = match given.args.first() {
        Some(dir) if !dir.is_empty() => host.resolve(dir),
        _ => host.cwd.clone(),
    };
    host.mkdirs(&top).await?;
    let given_dir = globals
        .git_dir
        .as_deref()
        .filter(|_| !globals.bare)
        .or(host.var_set("GIT_DIR"))
        .map(|d| crate::host::resolve(&top, d));
    let given_tree = globals
        .work_tree
        .as_deref()
        .or(host.var_set("GIT_WORK_TREE"))
        .map(|d| crate::host::resolve(&top, d));
    if given_tree.is_some() && given_dir.is_none() {
        bail!(
            "GIT_WORK_TREE (or --work-tree=<directory>) not allowed without specifying GIT_DIR (or --git-dir=<directory>)"
        );
    }
    let dot_git = vfs_join(&top, ".git");
    let mut dir = match (&given_dir, bare) {
        (Some(dir), _) => dir.clone(),
        (None, true) => top.clone(),
        (None, false) => match crate::repo::git_dir_at(host, &top).await? {
            Some(old) if old != top => old,
            _ => dot_git.clone(),
        },
    };
    if let Some(separate) = given.value("separate-git-dir") {
        let new = host.resolve(separate);
        if host.is_dir(&dir).await? && dir != new {
            host.rename(&dir, &new).await?;
        }
        host.mkdirs(&new).await?;
        host.write(&dot_git, format!("gitdir: {}\n", new.display()).as_bytes())
            .await?;
        dir = new;
    }
    let config = Config::everything(host, None, &globals.config).await?;
    let (mut branch, by_default) = first_branch(host, &config);
    if let Some(name) = given.value("initial-branch") {
        branch = name.into();
    }
    if !valid_branch(&branch) {
        bail!("invalid initial branch name: '{branch}'");
    }
    // A bare repository by its place, as `GIT_DIR=x.git git init` makes one.
    let is_bare = bare
        || given_dir.is_some()
            && given_tree.is_none()
            && dir.file_name().is_none_or(|n| n != ".git");
    let again = crate::repo::is_git_dir(host, &dir).await?;
    let templated = template(host, given.value("template"), &config, &dir).await?;
    let quiet = given.has("quiet");
    if !again
        && by_default
        && !given.has("initial-branch")
        && !quiet
        && config.bool("advice.defaultbranchname") != Some(false)
    {
        host.err(BRANCH_HINT).await?;
    }
    crate::repo::create(host, &dir, is_bare, &branch, templated).await?;
    if again && given.has("initial-branch") {
        host.err(format!(
            "warning: re-init: ignored --initial-branch={branch}\n"
        ))
        .await?;
    }
    if shared || given_tree.is_some() {
        let mut repo = Repo::open(host, dir.clone(), None, None, &Globals::default()).await?;
        if shared {
            let mode = match given.value("shared") {
                None | Some("group" | "true" | "1") => "1",
                Some("all" | "world" | "everybody" | "2") => "2",
                Some(other) => other,
            }
            .to_string();
            super::configure::store(&mut repo, "core.sharedRepository", Some(&mode)).await?;
            super::configure::store(&mut repo, "receive.denyNonFastforwards", Some("true")).await?;
        }
        if let Some(tree) = given_tree {
            super::configure::store(&mut repo, "core.bare", Some("false")).await?;
            super::configure::store(
                &mut repo,
                "core.worktree",
                Some(&tree.display().to_string()),
            )
            .await?;
        }
    }
    if !quiet {
        let what = if again {
            "Reinitialized existing"
        } else {
            "Initialized empty"
        };
        let shared = if shared { " shared" } else { "" };
        host.out(format!(
            "{what}{shared} Git repository in {}/\n",
            dir.display()
        ))
        .await?;
    }
    Ok(0)
}

struct Tree {
    /// Name below `worktrees/`; empty for the main one.
    id: String,
    git_dir: PathBuf,
    path: PathBuf,
    bare: bool,
    head: Option<Oid>,
    head_ref: Option<String>,
    locked: Option<String>,
    prunable: Option<&'static str>,
}

async fn text_of(host: &Host, path: &Path) -> Res<Option<String>> {
    Ok(host
        .read_opt(path)
        .await?
        .map(|b| String::from_utf8_lossy(&b).trim_end().to_string()))
}

async fn all_trees(repo: &Repo) -> Res<Vec<Tree>> {
    let host = &repo.host;
    let mut dirs = vec![(String::new(), repo.common_dir.clone())];
    let top = vfs_join(&repo.common_dir, "worktrees");
    let mut names: Vec<String> = host.list(&top).await?.into_iter().map(|e| e.name).collect();
    names.sort();
    dirs.extend(names.into_iter().map(|n| (n.clone(), vfs_join(&top, n))));
    let mut out = Vec::new();
    for (id, git_dir) in dirs {
        host.tick(5).await?;
        let mut prunable = None;
        let mut bare = false;
        let path = if id.is_empty() {
            bare = repo.config.bool("core.bare") == Some(true);
            match (
                repo.config.get("core.worktree"),
                repo.common_dir.file_name(),
            ) {
                (Some(tree), _) => crate::host::resolve(&repo.common_dir, tree),
                (None, Some(name)) if name == ".git" => repo
                    .common_dir
                    .parent()
                    .unwrap_or(Path::new("/"))
                    .to_path_buf(),
                _ => repo.common_dir.clone(),
            }
        } else {
            match text_of(host, &vfs_join(&git_dir, "gitdir")).await? {
                None => {
                    prunable = Some("gitdir file does not exist");
                    git_dir.clone()
                }
                Some(text) if text.is_empty() => {
                    prunable = Some("invalid gitdir file");
                    git_dir.clone()
                }
                Some(text) => {
                    let file = crate::host::resolve(&git_dir, &text);
                    if !host.exists(&file).await? {
                        prunable = Some("gitdir file points to non-existent location");
                    }
                    file.parent().unwrap_or(Path::new("/")).to_path_buf()
                }
            }
        };
        let text = text_of(host, &vfs_join(&git_dir, "HEAD"))
            .await?
            .unwrap_or_default();
        let head_ref = text.strip_prefix("ref:").map(|r| r.trim().to_string());
        let head = match &head_ref {
            Some(name) => repo.resolve_ref(name).await?,
            None => Oid::parse(&text),
        };
        let locked = text_of(host, &vfs_join(&git_dir, "locked"))
            .await?
            .filter(|_| !id.is_empty());
        if locked.is_some() {
            prunable = None;
        }
        out.push(Tree {
            id,
            git_dir,
            path,
            bare,
            head,
            head_ref,
            locked,
            prunable,
        });
    }
    Ok(out)
}

/// The working trees whose `HEAD` is a branch: path and git directory.
pub(crate) async fn with_branch(repo: &Repo, full: &str) -> Res<Vec<(String, PathBuf)>> {
    Ok(all_trees(repo)
        .await?
        .into_iter()
        .filter(|t| t.head_ref.as_deref() == Some(full))
        .map(|t| (t.path.display().to_string(), t.git_dir))
        .collect())
}

/// Where a branch is in the middle of a rebase or bisection.
pub(crate) async fn rebased_at(repo: &Repo, full: &str) -> Res<Option<(String, &'static str)>> {
    for tree in all_trees(repo).await? {
        // Only while no branch is checked out, as git asks.
        if tree.head_ref.is_some() {
            continue;
        }
        for file in ["rebase-merge/head-name", "rebase-apply/head-name"] {
            if text_of(&repo.host, &vfs_join(&tree.git_dir, file))
                .await?
                .as_deref()
                == Some(full)
            {
                return Ok(Some((tree.path.display().to_string(), "rebased")));
            }
        }
        if let Some(start) = text_of(&repo.host, &vfs_join(&tree.git_dir, "BISECT_START")).await?
            && full.strip_prefix("refs/heads/") == Some(&start)
        {
            return Ok(Some((tree.path.display().to_string(), "bisected")));
        }
    }
    Ok(None)
}

/// The working tree that has a branch checked out. `others`: not this one.
pub(crate) async fn used_by(repo: &Repo, full: &str, others: bool) -> Res<Option<String>> {
    Ok(used_how(repo, full, others).await?.map(|u| u.0))
}

/// The same, and whether it is for a bisection.
pub(crate) async fn used_how(repo: &Repo, full: &str, others: bool) -> Res<Option<(String, bool)>> {
    for tree in all_trees(repo).await? {
        if others && tree.git_dir == repo.git_dir || tree.bare {
            continue;
        }
        let mut used = tree.head_ref.as_deref() == Some(full);
        for file in ["rebase-merge/head-name", "rebase-apply/head-name"] {
            used |= text_of(&repo.host, &vfs_join(&tree.git_dir, file))
                .await?
                .as_deref()
                == Some(full);
        }
        if let Some(start) = text_of(&repo.host, &vfs_join(&tree.git_dir, "BISECT_START")).await?
            && full.strip_prefix("refs/heads/") == Some(&start)
        {
            return Ok(Some((tree.path.display().to_string(), true)));
        }
        if used {
            return Ok(Some((tree.path.display().to_string(), false)));
        }
    }
    Ok(None)
}

fn find<'a>(host: &Host, trees: &'a [Tree], name: &str) -> Res<&'a Tree> {
    let path = host.resolve(name);
    if let Some(tree) = trees.iter().find(|t| t.path == path) {
        return Ok(tree);
    }
    // A unique tail of a path will do.
    let tail = Path::new(name);
    let mut found = trees.iter().filter(|t| t.path.ends_with(tail));
    match (found.next(), found.next()) {
        (Some(one), None) if !name.is_empty() => Ok(one),
        _ => bail!("'{name}' is not a working tree"),
    }
}

async fn open_tree(repo: &Repo, tree: &Tree) -> Res<Repo> {
    let host = Arc::new(repo.host.at(tree.path.clone()));
    let globals = Globals {
        git_dir: None,
        work_tree: None,
        ..repo.globals.clone()
    };
    Repo::open(
        &host,
        tree.git_dir.clone(),
        Some(tree.path.clone()),
        None,
        &globals,
    )
    .await
}

pub(crate) async fn worktree(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let Some(word) = args.first() else {
        return Err(usage("worktree", "error: need a subcommand\n"));
    };
    let rest = &args[1..];
    let host = repo.host.clone();
    match word.as_str() {
        "add" => add(repo, rest).await,
        "list" => list(repo, rest).await,
        "prune" => {
            let given = parse(
                "worktree prune",
                "n|dry-run v|verbose expire=",
                rest,
                Unknown::Error,
            )?;
            if !given.args.is_empty() {
                return Err(usage("worktree prune", ""));
            }
            for tree in all_trees(repo).await? {
                let Some(why) = tree.prunable else { continue };
                if given.has("dry-run") || given.has("verbose") {
                    host.err(format!("Removing worktrees/{}: {why}\n", tree.id))
                        .await?;
                }
                if !given.has("dry-run") {
                    drop_tree(repo, &tree).await?;
                }
            }
            Ok(0)
        }
        "lock" | "unlock" => {
            let spec = if word == "lock" { "reason=" } else { "" };
            let given = parse(&format!("worktree {word}"), spec, rest, Unknown::Error)?;
            let [name] = &given.args[..] else {
                return Err(usage(&format!("worktree {word}"), ""));
            };
            let trees = all_trees(repo).await?;
            let tree = find(&host, &trees, name)?;
            if tree.id.is_empty() {
                bail!("The main working tree cannot be locked or unlocked");
            }
            let file = vfs_join(&tree.git_dir, "locked");
            match (word.as_str(), &tree.locked) {
                ("lock", Some(why)) if !why.is_empty() => {
                    bail!("'{name}' is already locked, reason: {why}")
                }
                ("lock", Some(_)) => bail!("'{name}' is already locked"),
                ("lock", None) => {
                    let why = given.value("reason").unwrap_or("");
                    let text = if why.is_empty() {
                        String::new()
                    } else {
                        format!("{why}\n")
                    };
                    host.write(&file, text.as_bytes()).await?;
                }
                (_, None) => bail!("'{name}' is not locked"),
                _ => host.remove(&file).await?,
            }
            Ok(0)
        }
        "remove" => {
            let given = parse("worktree remove", "f|force", rest, Unknown::Error)?;
            let [name] = &given.args[..] else {
                return Err(usage("worktree remove", ""));
            };
            let trees = all_trees(repo).await?;
            let tree = find(&host, &trees, name)?;
            if tree.id.is_empty() {
                bail!("'{name}' is a main working tree");
            }
            check_lock(tree, given.count("force"), "remove")?;
            if host.exists(&tree.path).await? {
                if tree.prunable.is_some() {
                    bail!(
                        "validation failed, cannot remove working tree: '{}/.git' does not exist",
                        tree.path.display()
                    );
                }
                if !given.has("force") {
                    let mut there = open_tree(repo, tree).await?;
                    there.host.capture();
                    let args = ["--porcelain".to_string(), "--ignore-submodules=none".into()];
                    let done =
                        crate::roomy::roomy(|| super::status::status(&mut there, &args)).await;
                    let text = there.host.end_capture();
                    done?;
                    if !text.is_empty() {
                        bail!(
                            "'{name}' contains modified or untracked files, use --force to delete it"
                        );
                    }
                }
                host.remove_all(&tree.path).await?;
            }
            drop_tree(repo, tree).await?;
            Ok(0)
        }
        "move" => {
            let given = parse(
                "worktree move",
                "f|force relative-paths",
                rest,
                Unknown::Error,
            )?;
            let [name, to] = &given.args[..] else {
                return Err(usage("worktree move", ""));
            };
            let trees = all_trees(repo).await?;
            let tree = find(&host, &trees, name)?;
            if tree.id.is_empty() {
                bail!("'{name}' is a main working tree");
            }
            check_lock(tree, given.count("force"), "move")?;
            let mut target = host.resolve(to);
            if host.is_dir(&target).await? {
                target = vfs_join(
                    &target,
                    tree.path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .as_ref(),
                );
            }
            if host.exists(&target).await? {
                bail!("target '{}' already exists", target.display());
            }
            host.rename(&tree.path, &target).await?;
            let (dir, near) = (tree.git_dir.clone(), is_near(repo, &given));
            link_trees(repo, &dir, &target, near).await?;
            Ok(0)
        }
        "repair" => {
            let given = parse("worktree repair", "relative-paths", rest, Unknown::Error)?;
            let near = is_near(repo, &given);
            let mut code = 0;
            // Working trees that moved know where they belong.
            let here = [".".to_string()];
            let names = if given.args.is_empty() {
                &here[..]
            } else {
                &given.args[..]
            };
            for name in names {
                let top = host.resolve(name);
                if vfs_join(&top, ".git") == repo.common_dir || top == repo.common_dir {
                    continue;
                }
                let file = vfs_join(&top, ".git");
                let why = match text_of(&host, &file).await? {
                    _ if !host.exists(&top).await? => {
                        host.err(format!("error: not a valid path: {name}\n"))
                            .await?;
                        code = 1;
                        continue;
                    }
                    _ if host.is_dir(&file).await? => Err(".git is not a file"),
                    None => Err(".git file broken"),
                    Some(text) => {
                        let dir =
                            crate::host::resolve(&top, text.trim_start_matches("gitdir:").trim());
                        match text_of(&host, &vfs_join(&dir, "gitdir")).await? {
                            Some(link) => Ok((dir, link)),
                            None if given.args.is_empty() => continue,
                            None => Err(".git file does not reference a repository"),
                        }
                    }
                };
                match why {
                    Err(why) => {
                        host.err(format!(
                            "error: unable to locate repository; {why}: {}\n",
                            file.display()
                        ))
                        .await?;
                        code = 1;
                    }
                    Ok((dir, link)) if crate::host::resolve(&dir, &link) != file => {
                        host.err(format!(
                            "repair: gitdir incorrect: {}/gitdir\n",
                            dir.display()
                        ))
                        .await?;
                        link_trees(repo, &dir, &top, near).await?;
                    }
                    Ok(_) => {}
                }
            }
            for tree in all_trees(repo).await?.iter().filter(|t| !t.id.is_empty()) {
                let text = text_of(&host, &vfs_join(&tree.path, ".git")).await?;
                let right = text.as_deref().is_some_and(|text| {
                    text.strip_prefix("gitdir:")
                        .is_some_and(|t| crate::host::resolve(&tree.path, t.trim()) == tree.git_dir)
                });
                if host.is_dir(&tree.path).await? && !right {
                    host.err(format!(
                        "repair: .git file broken: {}\n",
                        tree.path.display()
                    ))
                    .await?;
                    link_trees(repo, &tree.git_dir, &tree.path, near).await?;
                }
            }
            Ok(code)
        }
        other => Err(usage(
            "worktree",
            &format!("error: unknown subcommand: `{other}'\n"),
        )),
    }
}

/// Whether working trees are linked by relative paths.
fn is_near(repo: &Repo, given: &crate::args::Parsed) -> bool {
    given
        .flag("relative-paths")
        .or(repo.config.bool("worktree.userelativepaths"))
        .unwrap_or(false)
}

/// Write both links between a working tree and its git directory.
async fn link_trees(repo: &mut Repo, dir: &Path, path: &Path, near: bool) -> Res<()> {
    let (mut to_dir, mut to_path) = (dir.display().to_string(), path.display().to_string());
    if near {
        let between = |from: &str, to: &str| crate::repo::relative(&format!("{from}/"), to);
        (to_dir, to_path) = (between(&to_path, &to_dir), between(&to_dir, &to_path));
        if repo.config.bool("extensions.relativeworktrees") != Some(true) {
            super::configure::store(repo, "core.repositoryformatversion", Some("1")).await?;
            super::configure::store(repo, "extensions.relativeWorktrees", Some("true")).await?;
        }
    }
    let host = &repo.host;
    host.write(
        &vfs_join(path, ".git"),
        format!("gitdir: {to_dir}\n").as_bytes(),
    )
    .await?;
    host.write(
        &vfs_join(dir, "gitdir"),
        format!("{to_path}/.git\n").as_bytes(),
    )
    .await
}

fn check_lock(tree: &Tree, force: usize, what: &str) -> Res<()> {
    let verb = if what == "move" { "move" } else { "remove" };
    match &tree.locked {
        Some(why) if force < 2 && !why.is_empty() => {
            bail!(
                "cannot {verb} a locked working tree, lock reason: {why}\nuse '{verb} -f -f' to override or unlock first"
            )
        }
        Some(_) if force < 2 => bail!(
            "cannot {verb} a locked working tree;\nuse '{verb} -f -f' to override or unlock first"
        ),
        _ => Ok(()),
    }
}

async fn drop_tree(repo: &Repo, tree: &Tree) -> Res<()> {
    repo.host.remove_all(&tree.git_dir).await?;
    let top = vfs_join(&repo.common_dir, "worktrees");
    if repo.host.list(&top).await?.is_empty() {
        repo.host.remove_all(&top).await?;
    }
    Ok(())
}

async fn list(repo: &Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "worktree list",
        "porcelain v|verbose expire= z",
        args,
        Unknown::Error,
    )?;
    if !given.args.is_empty() {
        return Err(usage("worktree list", ""));
    }
    if given.has("porcelain") && given.has("verbose") {
        bail!("options '--verbose' and '--porcelain' cannot be used together");
    }
    if given.has("z") && !given.has("porcelain") {
        bail!("the option '-z' requires '--porcelain'");
    }
    let end = if given.has("z") { '\0' } else { '\n' };
    let mut trees = all_trees(repo).await?;
    trees[1..].sort_by(|a, b| a.path.cmp(&b.path));
    let mut out = String::new();
    if given.has("porcelain") {
        for tree in &trees {
            out.push_str(&format!("worktree {}{end}", tree.path.display()));
            if tree.bare {
                out.push_str(&format!("bare{end}"));
            } else {
                out.push_str(&format!("HEAD {}{end}", tree.head.unwrap_or_default()));
                match &tree.head_ref {
                    Some(name) => out.push_str(&format!("branch {name}{end}")),
                    None => out.push_str(&format!("detached{end}")),
                }
            }
            match &tree.locked {
                Some(why) if !why.is_empty() => {
                    let why = if end == '\0' {
                        why.clone()
                    } else {
                        crate::object::quote(why, true)
                    };
                    out.push_str(&format!("locked {why}{end}"));
                }
                Some(_) => out.push_str(&format!("locked{end}")),
                None => {}
            }
            if let Some(why) = tree.prunable {
                out.push_str(&format!("prunable {why}{end}"));
            }
            out.push(end);
        }
    } else {
        let paths: Vec<String> = trees
            .iter()
            .map(|t| crate::object::quote(&t.path.display().to_string(), true))
            .collect();
        let width = paths
            .iter()
            .map(|p| crate::pretty::width(p))
            .max()
            .unwrap_or(0);
        for (tree, path) in trees.iter().zip(&paths) {
            out.push_str(&format!(
                "{path}{:1$}",
                "",
                1 + width - crate::pretty::width(path)
            ));
            if tree.bare {
                out.push_str("(bare)");
            } else {
                let head = tree.head.unwrap_or_default();
                let name = if head.is_zero() {
                    "0000000".to_string()
                } else {
                    repo.short(&head).await?
                };
                match &tree.head_ref {
                    Some(full) => out.push_str(&format!("{name} [{}]", short(full))),
                    None => out.push_str(&format!("{name} (detached HEAD)")),
                }
            }
            match (&tree.locked, given.has("verbose")) {
                (Some(why), true) if !why.is_empty() => out.push_str(&format!("\n\tlocked: {why}")),
                (Some(_), _) => out.push_str(" locked"),
                _ => {}
            }
            match (tree.prunable, given.has("verbose")) {
                (Some(why), true) => out.push_str(&format!("\n\tprunable: {why}")),
                (Some(_), false) => out.push_str(" prunable"),
                _ => {}
            }
            out.push('\n');
        }
    }
    repo.host.out(out).await?;
    Ok(0)
}

async fn add(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "f|force b= B= orphan d|detach checkout lock reason= q|quiet track? guess-remote relative-paths";
    let given = parse("worktree add", spec, args, Unknown::Error)?;
    let host = repo.host.clone();
    if [given.has("b"), given.has("B"), given.has("detach")]
        .iter()
        .filter(|x| **x)
        .count()
        > 1
    {
        bail!("options '-b', '-B', and '--detach' cannot be used together");
    }
    for (a, name) in [("detach", "--detach"), ("track", "--track")] {
        if given.has("orphan") && given.has(a) {
            bail!("options '--orphan' and '{name}' cannot be used together");
        }
    }
    if given.has("orphan") && given.flag("checkout") == Some(false) {
        bail!("options '--orphan' and '--no-checkout' cannot be used together");
    }
    if given.has("orphan") && given.args.len() == 2 {
        bail!("option '--orphan' and commit-ish cannot be used together");
    }
    if given.has("reason") && !given.has("lock") {
        bail!("the option '--reason' requires '--lock'");
    }
    let (shown, rev) = match &given.args[..] {
        [path] => (path, None),
        [path, rev] => (path, Some(if rev == "-" { "@{-1}" } else { rev.as_str() })),
        _ => return Err(usage("worktree add", "")),
    };
    let path = host.resolve(shown);
    let mut taken = false;
    if host.exists(&path).await?
        && !(host.is_dir(&path).await? && host.list(&path).await?.is_empty())
    {
        taken = true;
    }
    let quiet = given.has("quiet");
    let force = given.count("force");
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut new_branch = given.value("b").or(given.value("B")).map(str::to_string);
    let mut rev = rev.map(str::to_string);
    let mut orphan = given.has("orphan");
    let no_refs = repo.head().await?.is_none() && repo.list_refs("refs/heads/").await?.is_empty();
    if orphan && new_branch.is_none() {
        new_branch = Some(name.clone());
    } else if !orphan && !given.has("detach") && rev.is_none() {
        if new_branch.is_none() {
            // The name of the directory names the branch.
            if repo
                .resolve_ref(&format!("refs/heads/{name}"))
                .await?
                .is_some()
            {
                rev = Some(name.clone());
            } else {
                new_branch = Some(name.clone());
                if given
                    .flag("guess-remote")
                    .or(repo.config.bool("worktree.guessremote"))
                    == Some(true)
                    && let Some(remote) = on_a_remote(repo, &name).await?
                {
                    rev = Some(remote);
                }
            }
        }
        if rev.is_none() && no_refs {
            host.err("No possible source branch, inferring '--orphan'\n")
                .await?;
            orphan = true;
        }
    } else if let (Some(rev_name), None, false) = (rev.clone(), &new_branch, given.has("detach"))
        && repo.try_rev(&rev_name).await?.is_none()
        && let Some(remote) = on_a_remote(repo, &rev_name).await?
    {
        new_branch = Some(rev_name);
        rev = Some(remote);
    }
    let had_rev = rev.is_some();
    let rev = rev.unwrap_or("HEAD".into());
    if !orphan && repo.rev_commit(&rev).await.is_err() {
        if !had_rev {
            hint(
                repo,
                "worktreeAddOrphan",
                &format!("If you meant to create a worktree containing a new unborn branch\nfor this repository, you can do so using the --orphan flag:\n\n    git worktree add --orphan {shown}\n"),
            )
            .await?;
        }
        bail!("invalid reference: {rev}");
    }
    let mut branch = None;
    if let Some(new) = &new_branch {
        if !valid_branch(new) {
            bail!("'{new}' is not a valid branch name");
        }
        let full = format!("refs/heads/{new}");
        let old = repo.resolve_ref(&full).await?;
        if given.has("B")
            && force == 0
            && let Some(place) = used_by(repo, &full, false).await?
        {
            bail!("'{new}' is already used by worktree at '{place}'");
        }
        if !quiet {
            host.err(match old {
                Some(old) if given.has("B") => {
                    format!(
                        "Preparing worktree (resetting branch '{new}'; was at {})\n",
                        repo.short(&old).await?
                    )
                }
                _ => format!("Preparing worktree (new branch '{new}')\n"),
            })
            .await?;
        }
        if !orphan {
            let track = given.has("track").then(|| given.value("track"));
            let start =
                super::branch::start(repo, &rev, track, given.flag("track") == Some(false), new)
                    .await?;
            super::branch::make(repo, new, start, &rev, given.has("B"), quiet).await?;
        } else if old.is_some() {
            bail!("a branch named '{new}' already exists");
        }
        branch = Some(full);
    } else if !given.has("detach") {
        let full = repo.full_ref(&rev).await?;
        if let Some(full) = full.filter(|f| f.starts_with("refs/heads/") && rev != "HEAD") {
            branch = Some(full);
        }
    }
    let commit = match orphan {
        true => None,
        false => Some(repo.rev_commit(&rev).await?),
    };
    if new_branch.is_none() && !quiet {
        host.err(match (&branch, commit) {
            (Some(full), _) => format!("Preparing worktree (checking out '{}')\n", short(full)),
            (None, Some(oid)) => format!(
                "Preparing worktree (detached HEAD {})\n",
                repo.short(&oid).await?
            ),
            _ => String::new(),
        })
        .await?;
    }
    if taken {
        bail!("'{shown}' already exists");
    }
    if let Some(old) = all_trees(repo).await?.into_iter().find(|t| t.path == path) {
        match &old.locked {
            Some(_) if force < 2 => bail!(
                "'{shown}' is a missing but locked worktree;\nuse 'add -f -f' to override, or 'unlock' and 'prune' or 'remove' to clear"
            ),
            None if force < 1 => bail!(
                "'{shown}' is a missing but already registered worktree;\nuse 'add -f' to override, or 'prune' or 'remove' to clear"
            ),
            _ => drop_tree(repo, &old).await?,
        }
    }
    if new_branch.is_none()
        && force == 0
        && let Some(full) = &branch
        && let Some(place) = used_by(repo, full, false).await?
    {
        bail!("'{}' is already used by worktree at '{place}'", short(full));
    }
    let base: String = name
        .chars()
        .map(|c| {
            if c.is_control() || " ~^:?*[\\".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim_start_matches('.')
        .to_string();
    let base = if base.is_empty() {
        "worktree".to_string()
    } else {
        base
    };
    let top = vfs_join(&repo.common_dir, "worktrees");
    let mut id = base.clone();
    let mut n = 0;
    while host.exists(&vfs_join(&top, &id)).await? {
        host.tick(1).await?;
        n += 1;
        id = format!("{base}{n}");
    }
    let dir = vfs_join(&top, &id);
    host.mkdirs(&path).await?;
    host.mkdirs(&dir).await?;
    if given.has("lock") {
        host.write(
            &vfs_join(&dir, "locked"),
            given
                .value("reason")
                .unwrap_or("added with --lock")
                .as_bytes(),
        )
        .await?;
    }
    let near = is_near(repo, &given);
    link_trees(repo, &dir, &path, near).await?;
    host.write(&vfs_join(&dir, "commondir"), b"../..\n").await?;
    let head = match (&branch, commit) {
        (Some(full), _) => format!("ref: {full}\n"),
        (None, Some(oid)) => format!("{oid}\n"),
        _ => return Err(GitError::fatal("no branch")),
    };
    host.write(&vfs_join(&dir, "HEAD"), head.as_bytes()).await?;
    let tree = Tree {
        id,
        git_dir: dir,
        path,
        bare: false,
        head: commit,
        head_ref: branch,
        locked: None,
        prunable: None,
    };
    let mut there = open_tree(repo, &tree).await?;
    if let Some(oid) = commit {
        there.log_ref("HEAD", Oid::ZERO, oid, "", true).await?;
        if given.flag("checkout") != Some(false) {
            let mut args = vec!["--hard".to_string()];
            if quiet {
                args.push("-q".into());
            }
            crate::roomy::roomy(|| super::checkout::reset(&mut there, &args)).await?;
            return there
                .host
                .hook(
                    &there,
                    "post-checkout",
                    &[&Oid::ZERO.hex(), &oid.hex(), "1"],
                )
                .await;
        }
    }
    Ok(0)
}

/// `origin/x`, when exactly one remote has the branch.
async fn on_a_remote(repo: &Repo, name: &str) -> Res<Option<String>> {
    let mut found = Vec::new();
    for remote in repo.config.subsections("remote") {
        if let Some(full) = repo.tracking_ref(&remote, &format!("refs/heads/{name}"))
            && repo.resolve_ref(&full).await?.is_some()
        {
            found.push((remote, full));
        }
    }
    if found.len() > 1
        && let Some(preferred) = repo.config.get("checkout.defaultremote")
    {
        found.retain(|f| f.0 == preferred);
    }
    if found.len() > 1 {
        bail!(
            "'{name}' matched multiple ({}) remote tracking branches",
            found.len()
        );
    }
    Ok(found.pop().map(|f| f.1))
}

/// Repositories inside of others are recorded but not fetched.
pub(crate) async fn submodule(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let word = words.first().copied().unwrap_or("status");
    if ![
        "status", "init", "update", "sync", "foreach", "deinit", "summary",
    ]
    .contains(&word)
    {
        bail!("'git submodule {word}' is not supported");
    }
    let index = crate::index::Index::load(repo).await?;
    let links: Vec<_> = index
        .entries
        .iter()
        .filter(|e| e.mode == crate::object::MODE_GITLINK)
        .collect();
    if links.is_empty() {
        return Ok(0);
    }
    if word != "status" {
        bail!("submodules are not supported");
    }
    for link in links {
        repo.host
            .out(format!("-{} {}\n", link.oid, link.path))
            .await?;
    }
    Ok(0)
}
