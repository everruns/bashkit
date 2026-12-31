//! `rebase`, on the same files in `.git/rebase-merge` as git's own.

use std::collections::{HashMap, HashSet};

use bashkit::vfs_join;

use super::pick::{drop_files, file, hint};
use super::stash::{autostash, unstash};
use super::steps::{self, DIR, Item, Start, at, put, read, read_oid};
use crate::args::{Unknown, parse};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::index::Index;
use crate::object::Commit;
use crate::pathspec::Pathspec;
use crate::refs::short;
use crate::repo::Repo;
use crate::revs::{Found, Order, Walk};
use crate::work::Local;

/// The part of `status` about a rebase.
pub(crate) async fn rebase_state(
    repo: &Repo,
    conflicts: bool,
    clean: bool,
    hints: bool,
) -> Res<String> {
    let mut out = String::new();
    let interactive = read(repo, "interactive").await?.is_some();
    let lines = |text: Option<String>| -> Vec<String> {
        text.unwrap_or_default()
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_string)
            .collect()
    };
    if interactive {
        let short = async |line: &String| -> Res<String> {
            // Object names are shown short.
            let mut words: Vec<String> = line.splitn(3, ' ').map(str::to_string).collect();
            if let Some(word) = words.get_mut(1)
                && word.len() == 40
                && let Some(oid) = Oid::parse(word)
            {
                *word = repo.short(&oid).await?;
            }
            Ok(words.join(" "))
        };
        let done = lines(file(repo, &at("done")).await?);
        let todo = lines(file(repo, &at("git-rebase-todo")).await?);
        let n = done.len();
        if n == 0 {
            out.push_str("No commands done.\n");
        } else {
            out.push_str(&if n == 1 {
                "Last command done (1 command done):\n".to_string()
            } else {
                format!("Last commands done ({n} commands done):\n")
            });
            for line in &done[n.saturating_sub(2)..] {
                out.push_str(&format!("   {}\n", short(line).await?));
            }
            if n > 2 && hints {
                out.push_str(&format!(
                    "  (see more in file {})\n",
                    repo.show_git_path(&at("done"))
                ));
            }
        }
        let n = todo.len();
        if n == 0 {
            out.push_str("No commands remaining.\n");
        } else {
            out.push_str(&if n == 1 {
                "Next command to do (1 remaining command):\n".to_string()
            } else {
                format!("Next commands to do ({n} remaining commands):\n")
            });
            for line in todo.iter().take(2) {
                out.push_str(&format!("   {}\n", short(line).await?));
            }
            if hints {
                out.push_str("  (use \"git rebase --edit-todo\" to view and edit)\n");
            }
        }
    }
    let branch = read(repo, "head-name")
        .await?
        .filter(|n| n.starts_with("refs/heads/"))
        .map(|n| short(&n).to_string());
    let onto = match read(repo, "onto").await?.and_then(|o| Oid::parse(&o)) {
        Some(oid) => repo.short(&oid).await?,
        None => String::new(),
    };
    let place = |what: &str, alone: &str| match &branch {
        Some(branch) => format!("You are currently {what} branch '{branch}' on '{onto}'.\n"),
        None => format!("You are currently {alone}.\n"),
    };
    let text;
    if conflicts {
        text = place("rebasing", "rebasing");
        out.push_str(&text);
        if hints {
            out.push_str("  (fix conflicts and then run \"git rebase --continue\")\n  (use \"git rebase --skip\" to skip this patch)\n  (use \"git rebase --abort\" to check out the original branch)\n");
        }
    } else if file(repo, "MERGE_MSG").await?.is_some() {
        text = place("rebasing", "rebasing");
        out.push_str(&text);
        if hints {
            out.push_str("  (all conflicts fixed: run \"git rebase --continue\")\n");
        }
    } else {
        let amend = read(repo, "amend").await?;
        let split = amend.is_some() && amend.as_deref().and_then(Oid::parse) != repo.head().await?;
        if split && !clean {
            text = place(
                "splitting a commit while rebasing",
                "splitting a commit during a rebase",
            );
            out.push_str(&text);
            if hints {
                out.push_str(
                    "  (Once your working directory is clean, run \"git rebase --continue\")\n",
                );
            }
        } else {
            text = place(
                "editing a commit while rebasing",
                "editing a commit during a rebase",
            );
            out.push_str(&text);
            if hints {
                out.push_str("  (use \"git commit --amend\" to amend the current commit)\n  (use \"git rebase --continue\" once you are satisfied with your changes)\n");
            }
        }
    }
    out.push('\n');
    Ok(out)
}

const SPEC: &str = "i|interactive! onto= keep-base no-verify! verify! q|quiet v|verbose n! stat signoff \
    committer-date-is-author-date reset-author-date ignore-date ignore-whitespace f|force-rebase! no-ff! continue! \
    skip! abort! quit! edit-todo! show-current-patch! apply! m|merge! empty= k|keep-empty autosquash update-refs \
    S|gpg-sign? autostash x|exec= r|rebase-merges? p|preserve-merges fork-point s|strategy= X|strategy-option= root! \
    reschedule-failed-exec reapply-cherry-picks trailer= C= whitespace= allow-empty-message";

pub(crate) async fn rebase(repo: &mut Repo, args: &[String]) -> Res<i32> {
    repo.top()?;
    let total = args.len();
    let given = parse("rebase", SPEC, args, Unknown::Error)?;
    // Some values are checked before anything else.
    let (merges, cousins) = merge_mode(repo, &given)?;
    let mut empty = None;
    for value in given.values("empty") {
        empty = Some(match value.to_lowercase().as_str() {
            "stop" => "stop",
            "ask" => {
                repo.host
                    .err("warning: --empty=ask is deprecated; use '--empty=stop' instead.\n")
                    .await?;
                "stop"
            }
            "drop" => "drop",
            "keep" => "keep",
            _ => bail!(
                "unrecognized empty type '{value}'; valid values are \"drop\", \"keep\", and \"stop\"."
            ),
        });
    }
    if given.has("preserve-merges") {
        bail!(
            "--preserve-merges was replaced by --rebase-merges\nNote: Your `pull.rebase` configuration may also be set to 'preserve',\nwhich is no longer supported; use 'merges' instead"
        );
    }
    let running = repo.host.exists(&vfs_join(&repo.git_dir, DIR)).await?;
    if let Some(action) = [
        "continue",
        "skip",
        "abort",
        "quit",
        "edit-todo",
        "show-current-patch",
    ]
    .into_iter()
    .find(|a| given.has(a))
    {
        if total != 1 {
            return Err(crate::args::usage("rebase", ""));
        }
        if !running {
            bail!("no rebase in progress");
        }
        return match action {
            "continue" => steps::resume(repo).await,
            "skip" => steps::skip(repo).await,
            "abort" => abort(repo).await,
            "quit" => {
                if let Some(oid) = read_oid(repo, "autostash").await? {
                    unstash(repo, oid, false).await?;
                }
                steps::remove_state(repo).await?;
                Ok(0)
            }
            "show-current-patch" => {
                let args = ["REBASE_HEAD".to_string(), "--".into()];
                crate::roomy::roomy(|| super::log::show(repo, &args)).await
            }
            _ => steps::edit_todo(repo).await,
        };
    }
    if running {
        let dir = repo.show_git_path(DIR);
        bail!(
            "It seems that there is already a {DIR} directory, and\nI wonder if you are in the middle of another rebase.  If that is the\ncase, please try\n\tgit rebase (--continue | --abort | --skip)\nIf that is not the case, please\n\trm -fr \"{}\"\nand run me again.  I am stopping in case you still have something\nvaluable there.\n",
            dir
        );
    }
    if repo
        .host
        .exists(&vfs_join(&repo.git_dir, "rebase-apply"))
        .await?
    {
        bail!("It looks like 'git am' is in progress. Cannot rebase.");
    }
    // The older way of doing it, with patches.
    let old = ["C", "whitespace", "apply"]
        .into_iter()
        .find(|o| given.has(o));
    let merging = |given: &crate::args::Parsed| {
        given.has("interactive")
            || given.has("root") && !given.has("onto")
            || [
                "merge",
                "empty",
                "exec",
                "strategy",
                "strategy-option",
                "trailer",
            ]
            .iter()
            .any(|o| given.has(o))
            || given.has("reapply-cherry-picks") && !given.has("keep-base")
            || ["update-refs", "rebase-merges", "autosquash"]
                .iter()
                .any(|o| given.flag(o) == Some(true))
    };
    if let Some(option) = old {
        if merging(&given) {
            bail!("apply options and merge options cannot be used together");
        }
        bail!(
            "option '{}{option}' is not supported",
            if option.len() > 1 { "--" } else { "-" }
        );
    }
    match repo.config.get("rebase.backend") {
        None | Some("merge") => {}
        Some(_) if merging(&given) => {}
        Some("apply") => bail!("option 'rebase.backend=apply' is not supported"),
        Some(other) => bail!("Unknown rebase backend: {other}"),
    }
    if given.has("gpg-sign") {
        bail!("option '--gpg-sign' is not supported");
    }
    if let Some(how @ ("subtree" | "octopus")) = given.value("strategy") {
        bail!("merge strategy '{how}' is not supported");
    }
    for (a, b) in [
        ("keep-base", "onto"),
        ("keep-base", "root"),
        ("root", "fork-point"),
    ] {
        if given.has(a) && given.has(b) {
            bail!("options '--{a}' and '--{b}' cannot be used together");
        }
    }
    let explicit = given.has("interactive") || given.has("edit-todo");
    for command in given.values("exec") {
        if command.trim().is_empty() {
            return Err(GitError::error(1, "empty exec command"));
        }
        if command.contains('\n') {
            return Err(GitError::error(1, "exec commands cannot contain newlines"));
        }
    }
    let mut args = given.args.clone();
    if args.len() > 2 {
        return Err(crate::args::usage("rebase", ""));
    }
    let root = given.has("root");
    // Upstream.
    let (upstream_name, upstream) = if root {
        ("--root".to_string(), None)
    } else {
        let name = match args.is_empty() {
            false => args.remove(0),
            true => {
                let found = match repo.branch().await? {
                    Some(branch) => repo.upstream_of(&branch).await.ok().flatten(),
                    None => None,
                };
                match found {
                    Some(full) => full,
                    None => return Err(no_upstream(repo).await?),
                }
            }
        };
        let name = if name == "-" {
            "@{-1}".to_string()
        } else {
            name
        };
        let oid = match repo.rev_commit(&name).await {
            Ok(oid) => oid,
            Err(e) if e.no_such_entry() => return Err(e),
            Err(_) => bail!("invalid upstream '{name}'"),
        };
        (name, Some(oid))
    };
    if args.len() > 1 {
        return Err(crate::args::usage("rebase", ""));
    }
    // The branch, perhaps not the current one.
    let mut switch_to = None;
    let shown = match args.first() {
        Some(name) => name.clone(),
        None => match repo.head_ref().await? {
            Some(name) => short(&name).to_string(),
            None => "HEAD".into(),
        },
    };
    let (head_name, orig) = match args.first() {
        Some(name) => {
            let full = format!("refs/heads/{name}");
            match repo.resolve_ref(&full).await? {
                Some(oid) => {
                    if let Some(place) = super::setup::used_by(repo, &full, true).await? {
                        bail!("'{name}' is already used by worktree at '{place}'");
                    }
                    switch_to = Some(name.clone());
                    (Some(full), oid)
                }
                None => match repo.rev_commit(name).await {
                    Ok(oid) => {
                        switch_to = Some(name.clone());
                        (None, oid)
                    }
                    Err(_) => bail!("no such branch/commit '{name}'"),
                },
            }
        }
        None => {
            let Some(head) = repo.head().await? else {
                bail!("Could not resolve HEAD to a commit");
            };
            (repo.head_ref().await?, head)
        }
    };
    let onto_name = given.value("onto").map(str::to_string);
    let onto = match (&onto_name, upstream) {
        (Some(name), _) if name.contains("...") => {
            let (a, b) = name.split_once("...").unwrap_or(("", ""));
            let side = async |t: &str| repo.rev_commit(if t.is_empty() { "HEAD" } else { t }).await;
            match repo.merge_bases(side(a).await?, &[side(b).await?]).await?[..] {
                [one] => Some(one),
                _ => bail!("'{name}': need exactly one merge base"),
            }
        }
        (Some(name), _) => match repo.rev_commit(name).await {
            Ok(oid) => Some(oid),
            Err(e) if e.no_such_entry() => return Err(e),
            Err(_) => bail!("Does not point to a valid commit '{name}'"),
        },
        (None, Some(up)) if given.has("keep-base") => {
            match repo.merge_bases(up, &[orig]).await?[..] {
                [one] => Some(one),
                _ => bail!("'{upstream_name}': need exactly one merge base with branch"),
            }
        }
        (None, up) => up,
    };
    let reapply = given
        .flag("reapply-cherry-picks")
        .unwrap_or(given.has("keep-base"));
    let upstream = if given.has("keep-base") && reapply {
        onto
    } else {
        upstream
    };
    let onto_label = onto_name.clone().unwrap_or(if given.has("keep-base") {
        format!("{upstream_name}...{shown}")
    } else {
        upstream_name.clone()
    });
    let quiet = given.has("quiet");
    let stash_first = given
        .flag("autostash")
        .or(repo.config.bool("rebase.autostash"))
        .unwrap_or(false);
    let saved = if stash_first {
        autostash(repo).await.map_err(|e| match e {
            GitError::Exit { code, message } => GitError::Exit {
                code,
                message: format!("{message}fatal: Cannot autostash\n"),
            },
            e => e,
        })?
    } else {
        None
    };
    let mut index = Index::load(repo).await?;
    let mut trouble = String::new();
    if index.has_conflicts()
        || !repo
            .diff_index_work(&mut index, &Pathspec::default())
            .await?
            .is_empty()
    {
        trouble.push_str("error: cannot rebase: You have unstaged changes.\n");
    }
    if index.entries.iter().any(|e| e.has(crate::index::INTENT))
        || !repo
            .diff_tree_index(repo.head_tree().await?, &index, &Pathspec::default())
            .await?
            .is_empty()
    {
        trouble.push_str(if trouble.is_empty() {
            "error: cannot rebase: Your index contains uncommitted changes.\n"
        } else {
            "error: additionally, your index contains uncommitted changes.\n"
        });
    }
    if !trouble.is_empty() {
        trouble.push_str("error: Please commit or stash them.\n");
        return Err(GitError::Exit {
            code: 1,
            message: trouble,
        });
    }
    // Where to start from: the fork point, or the upstream itself.
    let fork = given.flag("fork-point").unwrap_or(
        given.args.is_empty()
            && !given.has("keep-base")
            && repo.config.bool("rebase.forkpoint") != Some(false),
    ) && !root;
    let mut limit = upstream;
    let mut point = None;
    if fork {
        point = super::log::fork_point(repo, &upstream_name, orig).await?;
        limit = point.or(limit);
    }
    let base = match (onto, upstream) {
        (Some(onto), _) => repo.merge_bases(onto, &[orig]).await?,
        _ => Vec::new(),
    };
    let linear = async |repo: &Repo, from: Oid| -> Res<bool> {
        let mut walk = Walk::new(repo);
        walk.push(orig, false).await?;
        walk.push(from, true).await?;
        while let Some(found) = walk.next().await? {
            if found.commit.parents.len() > 1 {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let force = given.has("force-rebase")
        || given.has("no-ff")
        || given.has("signoff")
        || given.has("committer-date-is-author-date")
        || given.has("reset-author-date")
        || given.has("ignore-date")
        || !given.values("trailer").is_empty();
    let update_refs = given
        .flag("update-refs")
        .or(repo.config.bool("rebase.updaterefs"))
        .unwrap_or(false);
    let autosquash = given
        .flag("autosquash")
        .unwrap_or(explicit && repo.config.bool("rebase.autosquash") == Some(true));
    let same = match (onto, upstream) {
        (Some(onto), Some(up)) => {
            base == [onto]
                && point.is_none_or(|p| p == onto)
                && repo.merge_bases(up, &[orig]).await? == [onto]
                && linear(repo, onto).await?
        }
        _ => false,
    };
    let forward = !explicit && given.values("exec").is_empty() && !given.has("autosquash");
    if same && forward {
        if !force {
            if let Some(name) = &switch_to {
                let action = repo.host.var_set("GIT_REFLOG_ACTION").unwrap_or("rebase");
                let action = format!("{action}: checkout {name}");
                let args = ["-q".to_string(), name.clone(), "--".into()];
                let env = [("GIT_REFLOG_ACTION", action.as_str())];
                super::pick::in_env(repo, &env, async |repo| {
                    crate::roomy::roomy(|| super::checkout::checkout(repo, &args)).await
                })
                .await?;
            }
            if !quiet {
                let text = match shown.as_str() {
                    "HEAD" => "HEAD is up to date.\n".to_string(),
                    name => format!("Current branch {name} is up to date.\n"),
                };
                repo.host.out(text).await?;
            }
            if let Some(oid) = saved {
                unstash(repo, oid, true).await?;
            }
            return Ok(0);
        }
        if !quiet {
            let text = match shown.as_str() {
                "HEAD" => "HEAD is up to date, rebase forced.\n".to_string(),
                name => format!("Current branch {name} is up to date, rebase forced.\n"),
            };
            repo.host.out(text).await?;
        }
    }
    let hook_args = [
        upstream_name.as_str(),
        args.first().map_or("", String::as_str),
    ];
    let hook_args = if args.is_empty() {
        &hook_args[..1]
    } else {
        &hook_args[..]
    };
    if !given.has("no-verify") && repo.host.hook(repo, "pre-rebase", hook_args).await? != 0 {
        if let Some(oid) = saved {
            unstash(repo, oid, true).await?;
        }
        return Err(GitError::error(1, "The pre-rebase hook refused to rebase."));
    }
    if (given.has("stat") || given.has("verbose") || repo.config.bool("rebase.stat") == Some(true))
        && given.last_of(&["stat", "n"]) != Some("n")
        && let Some(onto) = onto
    {
        let from = base.first().copied();
        if given.has("verbose") {
            let text = match from {
                Some(b) => format!("Changes from {b} to {onto}:\n"),
                None => format!("Changes to {onto}:\n"),
            };
            repo.host.out(text).await?;
        }
        let mut args = vec!["--stat".to_string(), "--summary".into()];
        args.extend([
            from.map_or(crate::object::Kind::Tree.name().to_string(), |b| b.hex()),
            onto.hex(),
        ]);
        if from.is_some() {
            crate::roomy::roomy(|| super::diffs::diff(repo, &args)).await?;
        }
    }
    // Fast-forward: nothing of our own.
    let mut walk = Walk::new(repo);
    walk.order = Order::Topo;
    walk.push(orig, false).await?;
    if let Some(limit) = limit {
        walk.push(limit, true).await?;
    }
    if let Some(up) = upstream
        && limit != upstream
    {
        // Nothing that upstream has, either.
        walk.push(up, true).await?;
    }
    if root && let Some(onto) = onto {
        walk.push(onto, true).await?;
    }
    let mut commits = Vec::new();
    while let Some(found) = walk.next().await? {
        if merges || found.commit.parents.len() < 2 {
            commits.push(found);
        }
    }
    commits.reverse();
    // Leave out what upstream has under another name.
    let mut skipped = Vec::new();
    if !reapply && let Some(up) = upstream {
        let mut theirs = Walk::new(repo);
        theirs.push(up, false).await?;
        theirs.push(orig, true).await?;
        let mut have = std::collections::HashSet::new();
        while let Some(found) = theirs.next().await? {
            if found.commit.parents.len() < 2
                && let Some(id) =
                    super::log::patch_id(repo, &found.commit, &Pathspec::default()).await?
            {
                have.insert(id);
            }
        }
        for found in &commits {
            if have.is_empty() || found.commit.parents.len() > 1 {
                continue;
            }
            let id = super::log::patch_id(repo, &found.commit, &Pathspec::default()).await?;
            if id.is_some_and(|id| have.contains(&id)) {
                skipped.push(found.oid);
            }
        }
    }
    let told: &[Oid] = if quiet { &[] } else { &skipped };
    for oid in told {
        repo.host
            .err(format!(
                "warning: skipped previously applied commit {}\n",
                repo.short(oid).await?
            ))
            .await?;
    }
    if !skipped.is_empty() {
        hint(
            repo,
            "skippedCherryPicks",
            "use --reapply-cherry-picks to include skipped commits",
        )
        .await?;
    }
    let format = repo
        .config
        .get("rebase.instructionformat")
        .filter(|f| !f.is_empty())
        .map(|f| f.strip_prefix("# ").unwrap_or(f).to_string());
    let abbreviate = repo.config.bool("rebase.abbreviatecommands") == Some(true);
    let mut script = Script {
        repo,
        format,
        given: parse("log", "x", &[], Unknown::Error)?,
        abbreviate,
        cousins,
        keep_base: root && onto.is_some(),
        keep_empty: given.flag("keep-empty") != Some(false),
        skipped,
    };
    let text = match merges {
        true => {
            let base = match (upstream.or(onto), onto) {
                (Some(from), _) => repo.merge_bases(from, &[orig]).await?.first().copied(),
                _ => None,
            };
            script.with_merges(&commits, base).await?
        }
        false => script.plain(&commits).await?,
    };
    let empty = match empty {
        Some(how) => how,
        None if explicit => "stop",
        None if !given.values("exec").is_empty() => "keep",
        None => "drop",
    };
    // State.
    repo.host.mkdirs(&vfs_join(&repo.git_dir, DIR)).await?;
    let head = head_name.as_deref().unwrap_or("detached HEAD");
    put(repo, "head-name", &format!("{head}\n")).await?;
    let (onto, onto_label) = match onto {
        Some(onto) => (onto, onto_label),
        None => {
            let oid = steps::fake_root(repo).await?;
            put(repo, "squash-onto", &format!("{oid}\n")).await?;
            (oid, oid.hex())
        }
    };
    put(repo, "onto", &format!("{onto}\n")).await?;
    put(repo, "orig-head", &format!("{orig}\n")).await?;
    put(repo, "interactive", "").await?;
    if quiet {
        put(repo, "quiet", "t\n").await?;
    }
    if given.has("verbose") {
        put(repo, "verbose", "t\n").await?;
    }
    if let Some(oid) = saved {
        put(repo, "autostash", &format!("{oid}\n")).await?;
    }
    for (option, name) in [
        ("signoff", "signoff"),
        ("committer-date-is-author-date", "cdate_is_adate"),
        ("reset-author-date", "ignore_date"),
        ("ignore-date", "ignore_date"),
    ] {
        if given.has(option) {
            put(repo, name, "").await?;
        }
    }
    let lines = |list: &[String]| -> String { list.iter().map(|t| format!("{t}\n")).collect() };
    let trailers = given.values("trailer");
    if !trailers.is_empty() {
        put(repo, "trailer", &lines(&trailers)).await?;
    }
    let mut strategy = given.values("strategy-option");
    if given.has("ignore-whitespace") {
        strategy.push("ignore-space-change".into());
    }
    if let Some(how) = given
        .value("strategy")
        .or((!strategy.is_empty()).then_some("ort"))
    {
        put(repo, "strategy", &format!("{how}\n")).await?;
    }
    if !strategy.is_empty() {
        put(repo, "strategy_opts", &lines(&strategy)).await?;
    }
    match empty {
        "drop" => put(repo, "drop_redundant_commits", "").await?,
        "keep" => put(repo, "keep_redundant_commits", "").await?,
        _ => {}
    }
    let reschedule = given
        .flag("reschedule-failed-exec")
        .or(repo.config.bool("rebase.reschedulefailedexec"))
        .unwrap_or(false);
    let name = if reschedule {
        "reschedule-failed-exec"
    } else {
        "no-reschedule-failed-exec"
    };
    put(repo, name, "").await?;
    if force {
        put(repo, "no-ff", "").await?;
    }
    // The list of steps.
    let (mut items, problems) = steps::parse(repo, &text).await?;
    if !problems.is_empty() {
        steps::finish_early(repo).await?;
        return Err(steps::stop(problems));
    }
    if items.is_empty() {
        items.push(Item::new("noop", None, ""));
    }
    if update_refs {
        items = with_refs(repo, items).await?;
    }
    if autosquash {
        items = squash_order(repo, items).await?;
    }
    items = with_commands(items, &given.values("exec"));
    let start = Start {
        onto,
        onto_name: onto_label,
        orig,
        range: match upstream {
            Some(up) => format!("{}..{}", repo.short(&up).await?, repo.short(&orig).await?),
            None => repo.short(&orig).await?,
        },
        explicit,
        force,
    };
    steps::begin(repo, items, start).await
}

/// Make the list for the commits that are to be moved.
struct Script<'a> {
    repo: &'a Repo,
    format: Option<String>,
    given: crate::args::Parsed,
    abbreviate: bool,
    cousins: bool,
    /// `--root` with a new base: roots go on top of it.
    keep_base: bool,
    keep_empty: bool,
    /// Commits that upstream has under another name.
    skipped: Vec<Oid>,
}

impl Script<'_> {
    fn word(&self, long: &'static str, short: &'static str) -> &'static str {
        if self.abbreviate { short } else { long }
    }

    /// `# subject`, or what is asked for.
    async fn oneline(&self, oid: &Oid, commit: &Commit) -> Res<String> {
        let text = match &self.format {
            Some(format) => {
                let style = crate::pretty::Style::User(format.clone(), false);
                let printer = super::log::printer(self.repo, style, &self.given).await?;
                let text = printer.show(oid, commit, "", None).await?;
                text.trim_end_matches('\n').to_string()
            }
            None => commit.subject(),
        };
        Ok(format!("# {text}"))
    }

    /// Whether a commit changes nothing.
    async fn empty(&self, commit: &Commit) -> Res<bool> {
        Ok(match commit.parents.first() {
            Some(p) => self.repo.commit(p).await?.tree == commit.tree,
            None => commit.tree == self.repo.odb.write(crate::object::Kind::Tree, b"").await?,
        })
    }

    /// The line for a commit that is no merge, if it stays.
    async fn pick(&self, found: &Found) -> Res<Option<String>> {
        let empty = self.empty(&found.commit).await?;
        if empty && !self.keep_empty || !empty && self.skipped.contains(&found.oid) {
            return Ok(None);
        }
        Ok(Some(format!(
            "{} {} {}{}\n",
            self.word("pick", "p"),
            found.oid,
            self.oneline(&found.oid, &found.commit).await?,
            if empty { " # empty" } else { "" }
        )))
    }

    async fn plain(&mut self, commits: &[Found]) -> Res<String> {
        let mut out = String::new();
        for found in commits {
            self.repo.host.tick(1).await?;
            out.push_str(&self.pick(found).await?.unwrap_or_default());
        }
        Ok(out)
    }

    /// The list for `--rebase-merges`: branches one after the other, each
    /// from its first commit on, then the merges that join them.
    async fn with_merges(&mut self, commits: &[Found], base: Option<Oid>) -> Res<String> {
        let repo = self.repo;
        let mut labels = Labels {
            of: HashMap::new(),
            used: HashSet::new(),
            limit: repo
                .config
                .int("rebase.maxlabellength")
                .map_or(LABEL_LENGTH, |n| usize::try_from(n).unwrap_or(LABEL_LENGTH)),
        };
        if let Some(base) = base {
            labels.of.insert(base, "onto".into());
            labels.used.insert("onto".into());
        }
        let known: HashMap<Oid, &Found> = commits.iter().map(|c| (c.oid, c)).collect();
        // Names of branches, the way `log --decorate` picks one.
        let mut names: HashMap<Oid, String> = HashMap::new();
        for (name, oid) in repo.list_refs("refs/heads/").await? {
            names.insert(oid, short(&name).to_string());
        }
        let mut lines: HashMap<Oid, String> = HashMap::new();
        let mut tips: Vec<Oid> = Vec::new();
        let mut before: HashSet<Oid> = HashSet::new();
        for found in commits {
            repo.host.tick(2).await?;
            before.insert(found.oid);
            if found.commit.parents.len() < 2 {
                if let Some(line) = self.pick(found).await? {
                    lines.insert(found.oid, line);
                }
                continue;
            }
            if !self.keep_empty && self.empty(&found.commit).await? {
                continue;
            }
            let oneline = self.oneline(&found.oid, &found.commit).await?;
            let quoted = |text: &str| {
                let rest = &text[text.find('\'')? + 1..];
                Some(rest[..rest.find('\'')?].to_string())
            };
            let from_message = oneline
                .strip_prefix("# Merge ")
                .and_then(quoted)
                .or_else(|| {
                    let rest = oneline.strip_prefix("# Merge pull request ")?;
                    Some(rest[rest.find(" from ")? + 6..].to_string())
                })
                .unwrap_or_else(|| oneline.clone());
            let mut line = format!("{} -C {}", self.word("merge", "m"), found.oid);
            for parent in &found.commit.parents[1..] {
                let label = match before.contains(parent) {
                    true => {
                        tips.push(*parent);
                        let label = names.get(parent).unwrap_or(&from_message);
                        labels.name(repo, *parent, Some(label)).await?
                    }
                    false => labels.name(repo, *parent, None).await?,
                };
                line.push_str(&format!(" {label}"));
            }
            lines.insert(found.oid, format!("{line} {oneline}\n"));
        }
        // Where branches part.
        let mut seen: HashSet<Oid> = HashSet::new();
        for found in commits {
            for parent in &found.commit.parents {
                if known.contains_key(parent) && !seen.insert(*parent) {
                    labels.name(repo, *parent, Some("branch-point")).await?;
                }
            }
        }
        tips.extend(commits.last().map(|c| c.oid));
        let reset = self.word("reset", "t");
        let label = self.word("label", "l");
        let mut out = format!("{label} onto\n");
        let mut shown: HashSet<Oid> = HashSet::new();
        for tip in tips {
            if shown.contains(&tip) {
                continue;
            }
            out.push_str(&match labels.of.get(&tip) {
                Some(name) => format!("\n# Branch {name}\n"),
                None => "\n".into(),
            });
            let mut list = Vec::new();
            let mut at = Some(tip);
            while let Some(oid) = at
                && let Some(found) = known.get(&oid)
                && !shown.contains(&oid)
            {
                repo.host.tick(1).await?;
                list.push(oid);
                at = found.commit.parents.first().copied();
            }
            let to = match at {
                None if self.cousins || self.keep_base => "onto".to_string(),
                None => "[new root]".into(),
                Some(oid) => {
                    let to = match labels.of.get(&oid) {
                        Some(name) => name.clone(),
                        None if self.cousins => "onto".into(),
                        None => labels.name(repo, oid, None).await?,
                    };
                    match to.as_str() {
                        "onto" => to,
                        _ => {
                            let commit = repo.commit(&oid).await?;
                            format!("{to} {}", self.oneline(&oid, &commit).await?)
                        }
                    }
                }
            };
            out.push_str(&format!("{reset} {to}\n"));
            for oid in list.into_iter().rev() {
                out.push_str(lines.get(&oid).map_or("", String::as_str));
                if let Some(name) = labels.of.get(&oid) {
                    out.push_str(&format!("{label} {name}\n"));
                }
                shown.insert(oid);
            }
        }
        Ok(out)
    }
}

/// The longest label by default: a file name with room for `.lock`.
const LABEL_LENGTH: usize = 255 - ".lock".len();

/// The names that commits get in a list with merges.
struct Labels {
    of: HashMap<Oid, String>,
    /// In lower case, since they may become file names.
    used: HashSet<String>,
    limit: usize,
}

impl Labels {
    async fn name(&mut self, repo: &Repo, oid: Oid, wish: Option<&str>) -> Res<String> {
        if let Some(name) = self.of.get(&oid) {
            return Ok(name.clone());
        }
        let taken = |used: &HashSet<String>, name: &str| used.contains(&name.to_lowercase());
        let mut name = String::new();
        match wish {
            None => {
                name = repo.short(&oid).await?;
                let hex = oid.hex();
                let mut len = name.len() + 1;
                while taken(&self.used, &name) && len < hex.len() {
                    name = hex[..len].to_string();
                    len += 1;
                }
            }
            Some(wish) => {
                for c in wish.chars() {
                    if name.len() + c.len_utf8() >= self.limit.max(1) {
                        break;
                    }
                    if c.is_ascii_alphanumeric() || !c.is_ascii() {
                        name.push(c);
                    } else if !name.is_empty() && !name.ends_with('-') {
                        name.push('-');
                    }
                }
                if name.is_empty() {
                    name = format!("rev-{}", repo.short(&oid).await?);
                }
                if Oid::parse(&name).is_some() || taken(&self.used, &name) {
                    let mut n = 2;
                    while taken(&self.used, &format!("{name}-{n}")) {
                        n += 1;
                    }
                    name = format!("{name}-{n}");
                }
            }
        }
        self.used.insert(name.to_lowercase());
        self.of.insert(oid, name.clone());
        Ok(name)
    }
}

/// `--update-refs`: branches move along with the commits they are at.
async fn with_refs(repo: &Repo, items: Vec<Item>) -> Res<Vec<Item>> {
    let head = repo.head_ref().await?;
    let mut names = repo.list_refs("refs/heads/").await?;
    names.reverse();
    let mut out = Vec::new();
    for item in items {
        let oid = item.oid;
        out.push(item);
        for (name, _) in names.iter().filter(|n| Some(n.1) == oid) {
            // The blank line after each is upstream's.
            if Some(name) == head.as_ref() {
                continue;
            }
            out.push(match super::setup::used_by(repo, name, false).await? {
                Some(place) => Item::new(
                    "#",
                    None,
                    &format!(
                        "{} Ref {name} checked out at '{place}'",
                        super::commit::comment_char(repo)
                    ),
                ),
                None => Item::new("update-ref", None, &format!("{name}\n")),
            });
        }
    }
    Ok(out)
}

/// `--exec`: commands after each commit with all that is melded into it.
fn with_commands(items: Vec<Item>, commands: &[String]) -> Vec<Item> {
    if commands.is_empty() {
        return items;
    }
    let mut out = Vec::new();
    let mut due = false;
    let add = |out: &mut Vec<Item>| {
        out.extend(commands.iter().map(|c| Item::new("exec", None, c)));
    };
    for item in items {
        if due && !matches!(item.command, "squash" | "fixup") {
            add(&mut out);
            due = false;
        }
        due |= matches!(item.command, "pick" | "merge");
        out.push(item);
    }
    if due {
        add(&mut out);
    }
    out
}

/// Put `fixup!` and `squash!` commits behind the ones they belong to.
async fn squash_order(repo: &Repo, items: Vec<Item>) -> Res<Vec<Item>> {
    const WORDS: [&str; 3] = ["fixup! ", "amend! ", "squash! "];
    // Each with what follows it now, and its title.
    let mut out: Vec<(Vec<Item>, Option<String>)> = Vec::new();
    // Where each commit ended up.
    let mut places: HashMap<Oid, usize> = HashMap::new();
    let mut titles: HashMap<String, usize> = HashMap::new();
    let mut subjects: Vec<(String, usize)> = Vec::new();
    for mut item in items {
        repo.host.tick(subjects.len() as u64 / 16 + 1).await?;
        let Some(oid) = item.oid.filter(|_| item.command != "drop") else {
            out.push((vec![item], None));
            continue;
        };
        let subject = repo.commit(&oid).await?.subject();
        let mut rest = subject.as_str();
        while let Some(after) = WORDS.iter().find_map(|w| rest.strip_prefix(w)) {
            rest = after.trim_start();
        }
        let mut place = None;
        if rest.len() < subject.len() {
            place = titles.get(rest).copied();
            if place.is_none()
                && !rest.contains(' ')
                && let Some(found) = repo.try_rev(rest).await?
            {
                place = places.get(&found).copied();
            }
            if place.is_none() {
                place = subjects.iter().find(|s| s.0.starts_with(rest)).map(|s| s.1);
            }
        }
        let n = match place {
            Some(n) => {
                item.command = if subject.starts_with("squash!") {
                    "squash"
                } else {
                    "fixup"
                };
                if subject.starts_with("amend!") {
                    item.flag = 'C';
                }
                out[n].0.push(item);
                n
            }
            None => {
                out.push((vec![item], None));
                titles.entry(subject.clone()).or_insert(out.len() - 1);
                out.len() - 1
            }
        };
        places.insert(oid, n);
        subjects.push((subject, n));
    }
    Ok(out.into_iter().flat_map(|g| g.0).collect())
}

/// Whether merges are kept, and whether branches from below move too.
fn merge_mode(repo: &Repo, given: &crate::args::Parsed) -> Res<(bool, bool)> {
    let read = |value: &str| match value {
        "rebase-cousins" => Ok(true),
        "no-rebase-cousins" => Ok(false),
        value => bail!("Unknown rebase-merges mode: {value}"),
    };
    let mut out = match repo.config.get("rebase.rebasemerges") {
        None => (false, false),
        Some(value) => match crate::config::parse_bool(value) {
            Some(on) => (on, false),
            None => (true, read(value)?),
        },
    };
    match (given.flag("rebase-merges"), given.value("rebase-merges")) {
        (Some(false), _) => out.0 = false,
        (_, Some(value)) if !value.is_empty() => out = (true, read(value)?),
        (Some(true), _) => out.0 = true,
        _ => {}
    }
    Ok(out)
}

async fn no_upstream(repo: &Repo) -> Res<GitError> {
    let text = match repo.branch().await? {
        Some(branch) => format!(
            "There is no tracking information for the current branch.\nPlease specify which branch you want to rebase against.\n\
             See git-rebase(1) for details.\n\n    git rebase '<branch>'\n\n\
             If you wish to set tracking information for this branch you can do so with:\n\n    git branch --set-upstream-to=<remote>/<branch> {branch}\n\n"
        ),
        None => "You are not currently on a branch.\nPlease specify which branch you want to rebase against.\nSee git-rebase(1) for details.\n\n    git rebase '<branch>'\n\n".into(),
    };
    repo.host.out(text).await?;
    Ok(GitError::silent(1))
}

async fn abort(repo: &mut Repo) -> Res<i32> {
    let orig = read(repo, "orig-head").await?.unwrap_or_default();
    let Some(oid) = Oid::parse(&orig) else {
        return Err(GitError::error(1, format!("invalid orig-head: '{orig}'")));
    };
    let name = read(repo, "head-name").await?.unwrap_or_default();
    let mut index = Index::load(repo).await?;
    let tree = Some(repo.commit(&oid).await?.tree);
    repo.switch_tree(&mut index, None, tree, Local::Discard, "reset")
        .await?;
    index.save(repo).await?;
    let action = repo
        .host
        .var_set("GIT_REFLOG_ACTION")
        .unwrap_or("rebase")
        .to_string();
    if name.starts_with("refs/") {
        repo.detach_head(oid, &format!("{action} (abort): returning to {name}"))
            .await?;
        repo.set_symbolic("HEAD", &name, None).await?;
    } else {
        repo.detach_head(oid, &format!("{action} (abort): returning to {oid}"))
            .await?;
    }
    super::commit::end_operation(repo).await?;
    drop_files(repo, &["REBASE_HEAD"]).await?;
    steps::finish_early(repo).await?;
    Ok(0)
}
