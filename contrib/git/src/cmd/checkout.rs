//! `checkout`, `switch`, `restore` and `reset`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use bashkit::vfs_join;

use super::branch::{Start, make, start};
use super::commit::end_operation;
use super::files::path_args;
use super::hunks::{PatchMode, context, patch_mode};
use super::objects::{fill_index, keep_stats};
use super::status::{Tracking, in_progress};
use crate::args::{Parsed, Unknown, parse};
use crate::diff::Side;
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::index::{Entry, Index};
use crate::merge::{ConflictStyle, TextOptions, merge_text};
use crate::pathspec::Pathspec;
use crate::refs::{Expect, short, valid_branch};
use crate::repo::Repo;
use crate::work::Local;

/// What `checkout` and `switch` were asked for.
struct Switch {
    quiet: bool,
    force: bool,
    merge: Option<ConflictStyle>,
    detach: bool,
    /// Name, and whether an existing branch may be reset.
    create: Option<(String, bool)>,
    orphan: Option<String>,
    track: Option<Option<String>>,
    no_track: bool,
    others: bool,
    /// Called as `switch`: empty the tree for an orphan.
    is_switch: bool,
}

struct Target {
    /// As shown: "main", "abc1234", "v1.0".
    name: String,
    /// The branch to be on.
    branch: Option<String>,
    oid: Oid,
}

/// `a...b`, `-`, `@{-1}` and plain revisions.
async fn find_target(repo: &Repo, arg: &str) -> Res<Option<Target>> {
    let name = match arg {
        "-" => "@{-1}",
        "@" => "HEAD",
        a => a,
    };
    let mut shown = name.to_string();
    if let Some(n) = name
        .strip_prefix("@{-")
        .and_then(|n| n.strip_suffix('}'))
        .and_then(|n| n.parse().ok())
    {
        match repo.previous_branch(n).await? {
            Some(found) => shown = found,
            None if arg == "-" => return Ok(None),
            None => {
                return Err(super::revargs::unknown(arg));
            }
        }
    }
    let full = format!("refs/heads/{shown}");
    if let Some(oid) = repo.resolve_ref(&full).await? {
        return Ok(Some(Target {
            name: shown,
            branch: Some(full),
            oid,
        }));
    }
    if let Some((a, b)) = name.split_once("...") {
        let side = async |t: &str| repo.rev_commit(if t.is_empty() { "HEAD" } else { t }).await;
        if let (Ok(a), Ok(b)) = (side(a).await, side(b).await) {
            return match repo.merge_bases(a, &[b]).await?[..] {
                [oid] => Ok(Some(Target {
                    name: shown,
                    branch: None,
                    oid,
                })),
                _ => bail!("'{arg}' needs exactly one merge base"),
            };
        }
    }
    let Some(oid) = repo.try_rev(&shown).await? else {
        return Ok(None);
    };
    Ok(Some(Target {
        name: shown,
        branch: None,
        oid,
    }))
}

/// The only remote that has this branch.
async fn guess(repo: &Repo, name: &str) -> Res<(Option<String>, usize)> {
    let mut found = Vec::new();
    for remote in repo.config.subsections("remote") {
        if let Some(full) = repo.tracking_ref(&remote, &format!("refs/heads/{name}"))
            && repo.resolve_ref(&full).await?.is_some()
        {
            found.push((remote, full));
        }
    }
    let count = found.len();
    if count > 1
        && let Some(favorite) = repo.config.get("checkout.defaultremote")
    {
        found.retain(|f| f.0 == favorite);
    }
    Ok(match &found[..] {
        [one] => (Some(one.1.clone()), 1),
        _ => (None, count),
    })
}

/// More than one remote has the branch.
async fn ambiguous(repo: &Repo, command: &str, name: &str, count: usize) -> Res<GitError> {
    if repo.config.bool("advice.checkoutambiguousremotebranchname") != Some(false) {
        let mut out = format!("hint: Branch name '{name}' appears in multiple remotes:\n");
        for remote in repo.config.subsections("remote") {
            if let Some(full) = repo.tracking_ref(&remote, &format!("refs/heads/{name}"))
                && repo.resolve_ref(&full).await?.is_some()
            {
                out.push_str(&format!("hint:   {remote}\n"));
            }
        }
        out.push_str(&format!(
            "hint: If you meant to check out a remote tracking branch on <remote>,\n\
             hint: you can do so by fully qualifying the name with the --track option:\nhint:\n\
             hint:     git {command} --track <remote>/{name}\nhint:\n\
             hint: If you'd like to always have checkouts of an ambiguous name prefer\n\
             hint: one remote, e.g. the 'origin' remote, consider setting\n\
             hint: checkout.defaultRemote=origin in your config.\n"
        ));
        repo.host.err(out).await?;
    }
    Ok(GitError::fatal(format!(
        "'{name}' matched multiple ({count}) remote tracking branches"
    )))
}

/// `A\tfile` and so on, for what stays changed.
async fn show_local(repo: &Repo, index: &mut Index, tree: Oid) -> Res<()> {
    let mut letters: BTreeMap<String, char> = BTreeMap::new();
    for change in repo
        .diff_tree_work(Some(tree), index, &Pathspec::default())
        .await?
    {
        letters.insert(change.path().to_string(), change.status.letter());
    }
    for (path, letter) in letters {
        repo.host
            .out(format!("{letter}\t{}\n", repo.quote(&path)))
            .await?;
    }
    Ok(())
}

async fn describe_head(repo: &Repo, text: &str, oid: Oid) -> Res<String> {
    Ok(format!(
        "{text} {} {}\n",
        repo.short(&oid).await?,
        repo.commit(&oid).await?.subject()
    ))
}

/// Commits that nothing else leads to.
async fn left_behind(repo: &Repo, old: Oid, new: Oid) -> Res<String> {
    let mut walk = crate::revs::Walk::new(repo);
    walk.push(old, false).await?;
    walk.push(new, true).await?;
    for (_, oid) in repo.list_refs("refs/").await? {
        if let Ok(oid) = repo.peel_commit(oid).await {
            walk.push(oid, true).await?;
        }
    }
    let mut lost = Vec::new();
    while let Some(found) = walk.next().await? {
        lost.push(found.oid);
    }
    if lost.is_empty() {
        return describe_head(repo, "Previous HEAD position was", old).await;
    }
    let one = lost.len() == 1;
    let mut text = format!(
        "Warning: you are leaving {} commit{} behind, not connected to\nany of your branches:\n\n",
        lost.len(),
        if one { "" } else { "s" }
    );
    for oid in lost.iter().take(4) {
        text.push_str(&format!(
            "  {} {}\n",
            repo.short(oid).await?,
            repo.commit(oid).await?.subject()
        ));
    }
    if lost.len() > 4 {
        text.push_str(&format!(" ... and {} more.\n", lost.len() - 4));
    }
    if repo.config.bool("advice.detachedhead") != Some(false) {
        text.push_str(&format!(
            "\nIf you want to keep {} by creating a new branch, this may be a good time\nto do so with:\n\n git branch <new-branch-name> {}\n\n",
            if one { "it" } else { "them" },
            repo.short(&old).await?
        ));
    } else {
        text.push('\n');
    }
    Ok(text)
}

impl Switch {
    async fn run(self, repo: &mut Repo, target: Option<Target>, rev: Option<&str>) -> Res<i32> {
        if let Some(style) = self.create.as_ref().map(|c| &c.0).or(self.orphan.as_ref()) {
            let name = style;
            if !valid_branch(name) {
                return Err(GitError::Exit {
                    code: 128,
                    message: format!(
                        "fatal: '{name}' is not a valid branch name\nhint: See 'git help check-ref-format'\nhint: Disable this message with \"git config set --global advice.refSyntax false\"\n"
                    ),
                });
            }
            let full = format!("refs/heads/{name}");
            let exists = repo.resolve_ref(&full).await?.is_some();
            if exists && !self.create.as_ref().is_some_and(|c| c.1) {
                bail!("a branch named '{name}' already exists");
            }
            if exists
                && !self.others
                && let Some(place) = super::setup::used_by(repo, &full, true).await?
            {
                bail!("cannot force update the branch '{name}' used by worktree at '{place}'");
            }
        }
        let (quiet, old_ref) = (self.quiet, repo.head_ref().await?);
        let old = repo.head().await?;
        let mut index = Index::load(repo).await?;
        if let Some(name) = &self.orphan {
            if !self.force && index.has_conflicts() {
                return Err(repo.resolve_first(&index));
            }
            let tree = match (&target, self.is_switch) {
                (_, true) => Some(Oid::EMPTY_TREE),
                (Some(t), _) => Some(repo.tree_of(t.oid).await?),
                (None, _) => None,
            };
            if let Some(tree) = tree {
                let local = if self.force {
                    Local::Discard
                } else {
                    Local::Keep
                };
                repo.switch_tree(
                    &mut index,
                    repo.head_tree().await?,
                    Some(tree),
                    local,
                    "checkout",
                )
                .await?;
                index.save(repo).await?;
                if !quiet && !self.is_switch {
                    show_local(repo, &mut index, tree).await?;
                }
            }
            repo.set_symbolic("HEAD", &format!("refs/heads/{name}"), None)
                .await?;
            end_operation(repo).await?;
            if !quiet {
                repo.host
                    .err(format!("Switched to a new branch '{name}'\n"))
                    .await?;
            }
            return Ok(0);
        }
        // An unborn branch can be renamed by `-b`.
        let Some(new) = target.as_ref().map(|t| t.oid).or(old) else {
            if let Some((name, _)) = &self.create
                && rev.is_none()
            {
                repo.set_symbolic("HEAD", &format!("refs/heads/{name}"), None)
                    .await?;
                if !quiet {
                    repo.host
                        .err(format!("Switched to a new branch '{name}'\n"))
                        .await?;
                }
                return Ok(0);
            }
            bail!("You are on a branch yet to be born");
        };
        let new = repo.peel_commit(new).await?;
        let rev_is_none = target.is_none();
        let mut target = target.unwrap_or_else(|| Target {
            name: old_ref
                .as_deref()
                .map_or("HEAD".into(), |r| short(r).to_string()),
            branch: old_ref.clone(),
            oid: new,
        });
        if self.detach {
            target.branch = None;
        }
        if self.create.is_none()
            && !self.others
            && target.branch != old_ref
            && let Some(full) = &target.branch
            && let Some(place) = super::setup::used_by(repo, full, true).await?
        {
            bail!("'{}' is already used by worktree at '{place}'", short(full));
        }
        let start = match &self.create {
            Some((name, _)) => {
                let track = self.track.as_ref().map(|t| t.as_deref());
                let from = rev.unwrap_or("HEAD");
                Some(match rev {
                    Some(_) if !from.contains("...") => {
                        start(repo, from, track, self.no_track, name).await?
                    }
                    _ => Start {
                        oid: new,
                        upstream: None,
                        trouble: None,
                    },
                })
            }
            None => None,
        };
        let old_tree = match old {
            Some(old) => Some(repo.commit(&old).await?.tree),
            None => None,
        };
        let new_tree = repo.commit(&new).await?.tree;
        // How local changes came back that `-m` had put aside.
        let mut stashed = None;
        if self.force {
            repo.switch_tree(
                &mut index,
                old_tree,
                Some(new_tree),
                Local::Discard,
                "checkout",
            )
            .await?;
        } else if index.has_conflicts() {
            return Err(repo.resolve_first(&index));
        } else if old != Some(new) || rev.is_some() {
            let first = repo
                .switch_tree(
                    &mut index,
                    old_tree,
                    Some(new_tree),
                    Local::Keep,
                    "checkout",
                )
                .await;
            match (first, &self.merge, old_tree) {
                (Ok(()), ..) => {}
                (Err(e), Some(style), Some(_)) if e.is_recoverable() => {
                    // Take the local changes over by way of a stash.
                    let text = format!("autostash while switching to '{}'", target.name);
                    let Some(stash) = super::stash::set_aside(repo, &text).await? else {
                        return Err(e);
                    };
                    index = Index::load(repo).await?;
                    let again = repo
                        .switch_tree(
                            &mut index,
                            old_tree,
                            Some(new_tree),
                            Local::Keep,
                            "checkout",
                        )
                        .await;
                    if again.is_ok() {
                        index.save(repo).await?;
                    }
                    let base = match (&old_ref, old) {
                        (Some(full), _) => short(full).to_string(),
                        (_, Some(old)) => repo.short(&old).await?,
                        _ => String::new(),
                    };
                    let back = super::stash::Back {
                        labels: [Some(&target.name), Some("local"), Some(&base)],
                        style: Some(*style),
                        message: &text,
                    };
                    let done = super::stash::bring_back(repo, stash, back).await?;
                    again?;
                    index = Index::load(repo).await?;
                    stashed = Some(done);
                }
                (Err(e), ..) => return Err(e),
            }
        }
        index.save(repo).await?;
        // Nothing is looked at when a new branch starts right here.
        let here = self.create.is_some() && rev.is_none() && self.merge.is_none();
        if !quiet && !self.force && !here && stashed.is_none() {
            show_local(repo, &mut index, new_tree).await?;
        }
        // The new branch, then HEAD.
        let from = match &old_ref {
            Some(full) => short(full).to_string(),
            None => old.map(|o| o.hex()).unwrap_or_default(),
        };
        let mut note = String::new();
        let mut on = target.branch.clone();
        let mut shown = target.name.clone();
        if let Some((name, _)) = &self.create {
            let full = format!("refs/heads/{name}");
            let existed = repo.resolve_ref(&full).await?.is_some();
            let start = start.unwrap_or(Start {
                oid: new,
                upstream: None,
                trouble: None,
            });
            let label = rev.map_or_else(|| "HEAD".to_string(), str::to_string);
            make(repo, name, start, &label, true, quiet).await?;
            note = match (existed, old_ref.as_deref() == Some(&*full)) {
                (true, true) => format!("Reset branch '{name}'\n"),
                (true, false) => format!("Switched to and reset branch '{name}'\n"),
                _ => format!("Switched to a new branch '{name}'\n"),
            };
            on = Some(full);
            shown = name.clone();
        }
        if self.detach && rev.is_none() {
            shown = "HEAD".into();
        }
        let reason = match repo.host.var("GIT_REFLOG_ACTION") {
            Some(action) => action.to_string(),
            None => format!("checkout: moving from {from} to {shown}"),
        };
        // `git checkout HEAD` leaves HEAD as it is.
        let stay = self.create.is_none()
            && !self.detach
            && (target.name == "HEAD" || target.branch.is_some() && rev_is_none);
        if stay {
            on = old_ref.clone();
        }
        if !quiet
            && old_ref.is_none()
            && let Some(old) = old
            && old != new
        {
            repo.host.err(left_behind(repo, old, new).await?).await?;
        }
        let labels = match stashed {
            Some(super::stash::Outcome::Conflict) => {
                if !quiet {
                    repo.host.err("\n").await?;
                }
                super::pick::file(repo, "MERGE_LABELS").await?
            }
            _ => None,
        };
        match &on {
            _ if stay => {}
            Some(full) => {
                if note.is_empty() {
                    note = match old_ref.as_deref() == Some(&**full) {
                        true => format!("Already on '{}'\n", short(full)),
                        false => format!("Switched to branch '{}'\n", short(full)),
                    };
                }
                repo.set_symbolic("HEAD", full, None).await?;
                repo.log_ref("HEAD", old.unwrap_or_default(), new, &reason, false)
                    .await?;
                if !quiet {
                    repo.host.err(&note).await?;
                }
            }
            None => {
                repo.detach_head(new, &reason).await?;
                if !quiet {
                    if old_ref.is_some()
                        && !self.detach
                        && repo.config.bool("advice.detachedhead") != Some(false)
                    {
                        repo.host.err(detached_advice(&target.name)).await?;
                    }
                    repo.host
                        .err(describe_head(repo, "HEAD is now at", new).await?)
                        .await?;
                }
            }
        }
        for (name, what) in [
            ("CHERRY_PICK_HEAD", "cherry picking"),
            ("REVERT_HEAD", "revert"),
        ] {
            if !quiet && repo.resolve_ref(name).await?.is_some() {
                repo.host
                    .err(format!("warning: cancelling a {what} in progress\n"))
                    .await?;
            }
        }
        end_operation(repo).await?;
        if !quiet
            && let Some(full) = &on
            && self.create.is_none()
            && let Some(track) = Tracking::of(repo, short(full), true).await?
        {
            let hints = repo.config.bool("advice.statushints") != Some(false);
            repo.host.out(track.text(hints)).await?;
        }
        if let Some(labels) = labels {
            super::pick::put_file(repo, "MERGE_LABELS", &labels).await?;
        }
        if stashed.is_some() && !quiet {
            repo.host
                .out("The following paths have local changes:\n")
                .await?;
            show_local(repo, &mut index, new_tree).await?;
        }
        let args = [old.unwrap_or_default().hex(), new.hex()];
        repo.host
            .hook(repo, "post-checkout", &[&args[0], &args[1], "1"])
            .await
    }
}

pub(super) fn detached_advice(name: &str) -> String {
    format!(
        "Note: switching to '{name}'.\n\n\
         You are in 'detached HEAD' state. You can look around, make experimental\n\
         changes and commit them, and you can discard any commits you make in this\n\
         state without impacting any branches by switching back to a branch.\n\n\
         If you want to create a new branch to retain commits you create, you may\n\
         do so (now or later) by using -c with the switch command. Example:\n\n  \
         git switch -c <new-branch-name>\n\n\
         Or undo this operation with:\n\n  git switch -\n\n\
         Turn off this advice by setting config variable advice.detachedHead to false\n\n"
    )
}

fn merge_style(repo: &Repo, given: &Parsed) -> Res<Option<ConflictStyle>> {
    if let Some(style) = given.value("conflict") {
        return ConflictStyle::parse(style).map(Some);
    }
    if !given.has("merge") {
        return Ok(None);
    }
    Ok(Some(match repo.config.get("merge.conflictstyle") {
        Some(style) => ConflictStyle::parse(style)?,
        None => ConflictStyle::default(),
    }))
}

fn track_of(given: &Parsed) -> Option<Option<String>> {
    given
        .given
        .iter()
        .rev()
        .find(|g| g.0 == "track")
        .map(|g| g.1.clone())
}

pub(crate) async fn checkout(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "b= B= l q|quiet progress f|force m|merge conflict= p|patch ignore-skip-worktree-bits overlay \
        recurse-submodules? overwrite-ignore d|detach t|track? orphan= 2|ours 3|theirs ignore-other-worktrees guess \
        pathspec-from-file= pathspec-file-nul U|unified= inter-hunk-context=";
    let given = parse("checkout", spec, args, Unknown::Error)?;
    let lines = context(&given, "--patch")?;
    let track = track_of(&given);
    given.exclusive(&["b", "B", "orphan"])?;
    let mut create = given
        .value("b")
        .map(|b| (b.to_string(), false))
        .or(given.value("B").map(|b| (b.to_string(), true)));
    let from_file = given.has("pathspec-from-file");
    let (mut rev, mut paths) = (None::<String>, given.args.clone());
    let mut target = None;
    let mut split = given.dashdash == Some(0) && !paths.is_empty();
    if let Some(at) = given.dashdash {
        if at > 1 {
            bail!("only one reference expected, {at} given.");
        }
        if at == 1 {
            let name = paths.remove(0);
            target = find_target(repo, &name).await?;
            if target.is_none() && !(paths.is_empty() && given.flag("guess") != Some(false)) {
                bail!("invalid reference: {name}");
            }
            rev = Some(name);
            split = !paths.is_empty();
        }
    }
    let may_guess = given
        .flag("guess")
        .or(repo.config.bool("checkout.guess"))
        .unwrap_or(true)
        && track.is_none()
        && create.is_none()
        && !given.has("orphan")
        && !given.has("detach");
    if given.dashdash.is_none() && !paths.is_empty() {
        let name = paths[0].clone();
        target = find_target(repo, &name).await?;
        let is_file = repo.host.lstat(&repo.host.resolve(&name)).await?.is_some();
        if target.is_some() {
            if is_file
                && name != "HEAD"
                && paths.len() == 1
                && !repo.bare
                && repo.full_ref(&name).await?.is_some()
                && create.is_none()
            {
                return Err(GitError::Exit {
                    code: 128,
                    message: format!(
                        "fatal: ambiguous argument '{name}': both revision and filename\nUse '--' to separate paths from revisions, like this:\n'git <command> [<revision>...] -- [<file>...]'\n"
                    ),
                });
            }
            rev = Some(paths.remove(0));
        }
    }
    if target.is_none()
        && let Some(name) = rev.clone().or(paths.first().cloned())
        && may_guess
        && paths.len() + usize::from(rev.is_some()) == 1
        && !split
    {
        let is_file = rev.is_none() && repo.host.lstat(&repo.host.resolve(&name)).await?.is_some();
        let (found, count) = guess(repo, &name).await?;
        if let Some(full) = found
            && !is_file
        {
            create = Some((name, false));
            target = find_target(repo, &full).await?;
            rev = Some(full);
            paths.clear();
            let switch = Switch {
                track: Some(None),
                create,
                ..options(repo, &given)?
            };
            return switch.run(repo, target, rev.as_deref()).await;
        }
        if count > 1 && !is_file {
            return Err(ambiguous(repo, "checkout", &name, count).await?);
        }
        if rev.is_some() {
            bail!("invalid reference: {name}");
        }
    }
    if let Some(name) = &mut rev
        && track.is_some()
        && create.is_none()
        && !given.has("orphan")
    {
        let bare = name.strip_prefix("refs/").unwrap_or(name);
        let bare = bare.strip_prefix("remotes/").unwrap_or(bare);
        match bare.split_once('/') {
            Some((_, branch)) if !branch.is_empty() => create = Some((branch.to_string(), false)),
            _ => bail!("missing branch name; try -b"),
        }
    }
    if track.is_some() && rev.is_none() && create.is_none() {
        bail!("missing branch name; try -b");
    }
    if given.has("patch") {
        let paths = path_args(
            repo,
            &Parsed {
                args: paths,
                ..given.clone()
            },
        )
        .await?;
        let revision = target.as_ref().and(rev.as_deref());
        return patch_mode(repo, PatchMode::Checkout, revision, &paths, lines).await;
    }
    if !paths.is_empty() || from_file || split {
        if let Some((name, _)) = &create {
            bail!(
                "'{}' is not a commit and a branch '{name}' cannot be created from it",
                paths[0]
            );
        }
        if given.has("detach") {
            bail!(
                "git checkout: --detach does not take a path argument '{}'",
                paths.first().map_or("", |p| p)
            );
        }
        if track.is_some() {
            bail!("'--track' cannot be used with updating paths");
        }
        let paths = path_args(
            repo,
            &Parsed {
                args: paths,
                ..given.clone()
            },
        )
        .await?;
        let tree = match &target {
            Some(t) => Some(repo.tree_of(t.oid).await?),
            None => None,
        };
        if tree.is_some() && (given.has("ours") || given.has("theirs")) {
            bail!("'--ours/--theirs' cannot be used with updating paths from a tree");
        }
        let from_tree = match (&target, tree) {
            (Some(t), Some(tree)) => {
                let _ = tree;
                Some(repo.short(&t.oid).await.unwrap_or_default())
            }
            _ => None,
        };
        let done = Restore {
            source: tree,
            staged: tree.is_some(),
            worktree: true,
            overlay: given.flag("overlay") != Some(false),
            stage: side_of(&given),
            merge: merge_style(repo, &given)?,
            ignore_unmerged: given.has("force"),
        }
        .run(repo, &paths)
        .await?;
        if !given.has("quiet") && !split {
            let s = |n: usize| if n == 1 { "" } else { "s" };
            if done.merged > 0 {
                repo.host
                    .err(format!(
                        "Recreated {} merge conflict{}\n",
                        done.merged,
                        s(done.merged)
                    ))
                    .await?;
            }
            if done.updated > 0 || done.merged == 0 {
                let from = from_tree.unwrap_or("the index".into());
                repo.host
                    .err(format!(
                        "Updated {} path{} from {from}\n",
                        done.updated,
                        s(done.updated)
                    ))
                    .await?;
            }
        }
        return Ok(i32::from(done.failed));
    }
    if let Some(t) = &target
        && repo.peel_commit(t.oid).await.is_err()
    {
        bail!("Cannot switch branch to a non-commit '{}'", t.name);
    }
    let switch = Switch {
        create,
        ..options(repo, &given)?
    };
    switch.run(repo, target, rev.as_deref()).await
}

fn options(repo: &Repo, given: &Parsed) -> Res<Switch> {
    Ok(Switch {
        quiet: given.has("quiet"),
        force: given.has("force") || given.has("discard-changes"),
        merge: merge_style(repo, given)?,
        detach: given.has("detach"),
        create: None,
        orphan: given.value("orphan").map(str::to_string),
        track: track_of(given),
        no_track: given.flag("track") == Some(false),
        others: given.has("ignore-other-worktrees"),
        is_switch: false,
    })
}

fn side_of(given: &Parsed) -> Option<u8> {
    match given.last_of(&["ours", "theirs"]) {
        Some("ours") => Some(2),
        Some(_) => Some(3),
        None => None,
    }
}

pub(crate) async fn switch(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "c|create= C|force-create= guess discard-changes q|quiet progress f|force m|merge conflict= d|detach \
        t|track? orphan= recurse-submodules? overwrite-ignore ignore-other-worktrees";
    let given = parse("switch", spec, args, Unknown::Error)?;
    given.exclusive(&["create", "force-create", "orphan"])?;
    let mut create = given
        .value("create")
        .map(|b| (b.to_string(), false))
        .or(given.value("force-create").map(|b| (b.to_string(), true)));
    if given.args.len() > 1 {
        bail!("only one reference expected, {} given.", given.args.len());
    }
    let mut track = track_of(&given);
    let mut rev = given.args.first().cloned();
    if rev.is_none() && create.is_none() && !given.has("orphan") && !given.has("detach") {
        bail!("missing branch or commit argument");
    }
    let mut target = match &rev {
        Some(rev) => find_target(repo, rev).await?,
        None => None,
    };
    if let Some(name) = &rev
        && target.is_none()
    {
        let may_guess = given
            .flag("guess")
            .or(repo.config.bool("checkout.guess"))
            .unwrap_or(true)
            && create.is_none()
            && !given.has("detach")
            && track.is_none();
        let (found, count) = if may_guess {
            guess(repo, name).await?
        } else {
            (None, 0)
        };
        match found {
            Some(full) => {
                create = Some((name.clone(), false));
                target = find_target(repo, &full).await?;
                track = Some(None);
                rev = Some(full);
            }
            None if count > 1 => return Err(ambiguous(repo, "switch", name, count).await?),
            None => bail!("invalid reference: {name}"),
        }
    }
    if let Some(name) = &rev
        && track.is_some()
        && create.is_none()
        && !given.has("orphan")
    {
        let bare = name.strip_prefix("refs/").unwrap_or(name);
        let bare = bare.strip_prefix("remotes/").unwrap_or(bare);
        match bare.split_once('/') {
            Some((_, branch)) if !branch.is_empty() => create = Some((branch.to_string(), false)),
            _ => bail!("missing branch name; try -c"),
        }
    }
    if given.has("orphan") && rev.is_some() {
        bail!("'--orphan' cannot take <start-point>");
    }
    if let Some(t) = &target
        && t.branch.is_none()
        && create.is_none()
        && !given.has("detach")
    {
        let kind = match repo.full_ref(&t.name).await? {
            Some(full) => match (
                full.strip_prefix("refs/tags/"),
                full.strip_prefix("refs/remotes/"),
            ) {
                (Some(tag), _) => format!("tag '{tag}'"),
                (_, Some(branch)) => format!("remote branch '{branch}'"),
                // `HEAD` shows what it stands for.
                _ if full == "HEAD" => format!("'{}'", repo.head_ref().await?.unwrap_or(full)),
                _ => format!("'{full}'"),
            },
            None => format!("commit '{}'", t.name),
        };
        return Err(GitError::Exit {
            code: 128,
            message: format!(
                "fatal: a branch is expected, got {kind}\nhint: If you want to detach HEAD at the commit, try again with the --detach option.\n"
            ),
        });
    }
    if !given.has("ignore-other-worktrees") {
        let progress = in_progress(repo).await?;
        for (what, text) in [
            ("merge", "merging"),
            ("am", "in the middle of an am session"),
            ("rebase", "rebasing"),
            ("cherry-pick", "cherry-picking"),
            ("revert", "reverting"),
            ("bisect", "bisecting"),
        ] {
            if !progress.contains(&what) {
                continue;
            }
            if what == "bisect" {
                repo.host
                    .err("warning: you are switching branch while bisecting\n")
                    .await?;
                continue;
            }
            let word = if what == "am" {
                text.to_string()
            } else {
                format!("while {text}")
            };
            bail!(
                "cannot switch branch {word}\nConsider \"git {what} --quit\" or \"git worktree add\"."
            );
        }
    }
    let switch = Switch {
        create,
        track,
        is_switch: true,
        ..options(repo, &given)?
    };
    switch.run(repo, target, rev.as_deref()).await
}

struct Restore {
    source: Option<Oid>,
    staged: bool,
    worktree: bool,
    overlay: bool,
    stage: Option<u8>,
    merge: Option<ConflictStyle>,
    ignore_unmerged: bool,
}

#[derive(Default)]
struct Restored {
    updated: usize,
    merged: usize,
    failed: bool,
}

impl Restore {
    async fn run(&self, repo: &Repo, paths: &[String]) -> Res<Restored> {
        let spec = repo.pathspec(paths)?;
        let mut index = Index::load(repo).await?;
        let mut done = Restored::default();
        let mut want: BTreeMap<String, Side> = BTreeMap::new();
        if let Some(tree) = self.source {
            for side in crate::diff::list_tree(repo, tree, "").await? {
                if spec.matches(&side.path) {
                    want.insert(side.path.clone(), side);
                }
            }
        }
        let known = |index: &Index| -> Vec<String> {
            let set: BTreeSet<&str> = index.entries.iter().map(|e| &*e.path).collect();
            set.into_iter()
                .filter(|p| spec.matches(p))
                .map(str::to_string)
                .collect()
        };
        let in_index = known(&index);
        // `checkout TREE -- PATH` takes what the tree has and nothing else.
        let also = if self.source.is_some() && self.overlay {
            &[][..]
        } else {
            &in_index[..]
        };
        let missing = spec.unmatched(
            want.keys()
                .map(String::as_str)
                .chain(also.iter().map(String::as_str)),
        );
        if !missing.is_empty() {
            let text = missing
                .iter()
                .map(|p| format!("error: pathspec '{p}' did not match any file(s) known to git\n"))
                .collect();
            return Err(GitError::Exit {
                code: 1,
                message: text,
            });
        }
        let mut write: Vec<Side> = Vec::new();
        let mut remove: Vec<String> = Vec::new();
        if self.source.is_some() {
            write.extend(want.values().cloned());
            if !self.overlay {
                remove.extend(in_index.iter().filter(|p| !want.contains_key(*p)).cloned());
            }
        } else {
            let conflicts: HashSet<String> = index.conflicts().keys().cloned().collect();
            let mut problems = String::new();
            for path in &in_index {
                if let Some(entry) = index.get(path) {
                    write.push(crate::diff::entry_side(entry));
                    continue;
                }
                if !conflicts.contains(path) {
                    continue;
                }
                let get = |n: u8| index.stage(path, n).map(crate::diff::entry_side);
                if let Some(stage) = self.stage {
                    match get(stage) {
                        Some(side) => write.push(side),
                        None if !self.overlay => remove.push(path.clone()),
                        None => {
                            let word = if stage == 2 { "our" } else { "their" };
                            problems.push_str(&format!(
                                "error: path '{path}' does not have {word} version\n"
                            ));
                        }
                    }
                } else if let Some(style) = self.merge {
                    let saved = super::pick::file(repo, "MERGE_LABELS").await?;
                    let mut labels: Vec<&str> =
                        saved.as_deref().unwrap_or("").lines().take(3).collect();
                    if labels.len() < 3 {
                        labels = vec!["base", "ours", "theirs"];
                    }
                    match [get(1), get(2), get(3)] {
                        [base, Some(ours), Some(theirs)] => {
                            let read = async |s: &Side| -> Res<Vec<u8>> {
                                Ok(repo.odb.blob(&s.oid).await?.data.clone())
                            };
                            let base = match base {
                                Some(b) => read(&b).await?,
                                None => Vec::new(),
                            };
                            let options = TextOptions {
                                style,
                                ..Default::default()
                            };
                            let (text, _) = merge_text(
                                &base,
                                &read(&ours).await?,
                                &read(&theirs).await?,
                                [labels[0], labels[1], labels[2]],
                                &options,
                            );
                            let oid = repo.odb.write(crate::object::Kind::Blob, &text).await?;
                            repo.write_work_file(path, ours.mode, oid).await?;
                            done.merged += 1;
                        }
                        _ => problems.push_str(&format!(
                            "error: path '{path}' does not have necessary versions\n"
                        )),
                    }
                } else if self.ignore_unmerged {
                    repo.host
                        .err(format!("warning: path '{path}' is unmerged\n"))
                        .await?;
                } else {
                    problems.push_str(&format!("error: path '{path}' is unmerged\n"));
                }
            }
            if !problems.is_empty() {
                return Err(GitError::Exit {
                    code: 1,
                    message: problems,
                });
            }
        }
        if self.staged {
            for path in &remove {
                index.remove(path);
            }
            for side in &write {
                let same = index
                    .get(&side.path)
                    .is_some_and(|e| e.oid == side.oid && e.mode == side.mode);
                if !same {
                    if index.stage(&side.path, 0).is_none() {
                        index.remove(&side.path);
                    }
                    index.put(Entry::new(&side.path, side.mode, side.oid));
                    if !self.worktree {
                        done.updated += 1;
                    }
                }
            }
        }
        if self.worktree {
            for path in &remove {
                repo.remove_work_file(path).await?;
                done.updated += 1;
            }
            repo.forget_dirs();
            for side in write {
                // Leave what is right already, with its time.
                let probe = index
                    .get(&side.path)
                    .filter(|e| e.oid == side.oid && e.mode == side.mode)
                    .cloned();
                if let Some(entry) = &probe
                    && entry.mtime != (0, 0)
                    && !repo.is_changed(&index, entry).await?
                {
                    continue;
                }
                let mut entry = repo
                    .write_work_file(&side.path, side.mode, side.oid)
                    .await?;
                done.updated += 1;
                if let Some(probe) = probe {
                    entry.flags = probe.flags;
                    index.put(entry);
                }
            }
        }
        index.save(repo).await?;
        Ok(done)
    }
}

pub(crate) async fn restore(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "s|source= S|staged W|worktree ignore-unmerged overlay q|quiet progress recurse-submodules? 2|ours 3|theirs \
        m|merge conflict= p|patch ignore-skip-worktree-bits pathspec-from-file= pathspec-file-nul \
        U|unified= inter-hunk-context=";
    let given = parse("restore", spec, args, Unknown::Error)?;
    let lines = context(&given, "--patch")?;
    let staged = given.has("staged");
    let worktree = given.flag("worktree").unwrap_or(!staged);
    let mut source = match given.value("source") {
        Some(name) => {
            let Some(target) = find_target(repo, name).await? else {
                bail!("could not resolve '{name}'");
            };
            Some(repo.tree_of(target.oid).await?)
        }
        None => None,
    };
    if given.has("patch") {
        let paths = path_args(repo, &given).await?;
        let name = given.value("source");
        return match (staged, worktree) {
            (true, false) => patch_mode(repo, PatchMode::Reset, name, &paths, lines).await,
            (true, true) => {
                patch_mode(
                    repo,
                    PatchMode::Checkout,
                    name.or(Some("HEAD")),
                    &paths,
                    lines,
                )
                .await
            }
            _ => patch_mode(repo, PatchMode::Worktree, name, &paths, lines).await,
        };
    }
    if source.is_none() && staged {
        source = Some(match repo.head_tree().await? {
            Some(tree) => tree,
            None => bail!("could not resolve 'HEAD'"),
        });
    }
    let paths = path_args(repo, &given).await?;
    if paths.is_empty() {
        bail!("you must specify path(s) to restore");
    }
    if staged && (given.has("ours") || given.has("theirs") || given.has("merge")) {
        bail!("'--ours', '--theirs' and '--merge' cannot be used with '--staged'");
    }
    if source.is_some() && (given.has("ours") || given.has("theirs")) {
        bail!("'--ours/--theirs' cannot be used with updating paths from a tree");
    }
    Restore {
        source,
        staged,
        worktree,
        overlay: given.flag("overlay") == Some(true),
        stage: side_of(&given),
        merge: merge_style(repo, &given)?,
        ignore_unmerged: given.has("ignore-unmerged"),
    }
    .run(repo, &paths)
    .await?;
    Ok(0)
}

/// Move the branch, and remember where it was.
pub(crate) async fn move_head(repo: &Repo, new: Oid, reason: &str) -> Res<()> {
    if let Some(old) = repo.head().await? {
        repo.host
            .replace(
                &vfs_join(&repo.git_dir, "ORIG_HEAD"),
                format!("{old}\n").as_bytes(),
            )
            .await?;
    }
    repo.update_ref("HEAD", new, Expect::Anything, reason).await
}

/// Make the index equal to a tree, and keep what it knows of the files.
pub(crate) async fn index_from(repo: &Repo, index: &Index, tree: Oid) -> Res<Index> {
    let mut fresh = Index::default();
    fill_index(repo, &mut fresh, tree, "").await?;
    keep_stats(&mut fresh, index);
    Ok(fresh)
}

pub(crate) async fn reset(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "q|quiet no-refresh! refresh! mixed! soft! hard! merge! keep! recurse-submodules? p|patch N|intent-to-add \
        pathspec-from-file= pathspec-file-nul U|unified= inter-hunk-context=";
    let given = parse("reset", spec, args, Unknown::Error)?;
    let lines = context(&given, "--patch")?;
    let mut paths = given.args.clone();
    let mut rev = "HEAD".to_string();
    let end = given.dashdash.unwrap_or(paths.len());
    if end > 0 {
        let first = paths[0].clone();
        let known = if given.dashdash.is_some()
            || paths.len() == 1
            || repo.host.lstat(&repo.host.resolve(&first)).await?.is_none()
        {
            repo.try_rev(&first).await?
        } else {
            match repo.try_rev(&first).await? {
                Some(_) => bail!(
                    "ambiguous argument '{first}': both revision and filename\nUse '--' to separate paths from revisions, like this:\n'git <command> [<revision>...] -- [<file>...]'"
                ),
                None => None,
            }
        };
        if known.is_some() {
            rev = first;
            paths.remove(0);
        } else if given.dashdash.is_some() {
            let what = if paths.len() > 1 { "tree" } else { "revision" };
            bail!("Failed to resolve '{first}' as a valid {what}.");
        } else {
            for path in &paths {
                if repo.host.lstat(&repo.host.resolve(path)).await?.is_none()
                    && !crate::ignore::has_glob(path)
                    && !path.starts_with(':')
                {
                    return Err(super::revargs::unknown(path));
                }
            }
        }
    }
    let mode = given
        .last_of(&["mixed", "soft", "hard", "merge", "keep"])
        .unwrap_or("mixed")
        .to_string();
    let quiet = given
        .flag("quiet")
        .or(repo.config.bool("reset.quiet"))
        .unwrap_or(false);
    let by_path = !paths.is_empty() || given.has("pathspec-from-file");
    let head = repo.head().await?;
    let unborn = rev == "HEAD" && head.is_none();
    let (oid, tree) = if unborn {
        (None, Oid::EMPTY_TREE)
    } else if by_path {
        let Some(oid) = repo.try_rev(&rev).await? else {
            bail!("Failed to resolve '{rev}' as a valid tree.");
        };
        (None, repo.tree_of(oid).await?)
    } else {
        let Some(oid) = repo.try_rev(&rev).await? else {
            bail!("Failed to resolve '{rev}' as a valid revision.");
        };
        let Ok(oid) = repo.peel_commit(oid).await else {
            let kind = repo
                .odb
                .header(&oid)
                .await?
                .map_or("object", |h| h.0.name());
            repo.host
                .err(format!("error: object {oid} is a {kind}, not a commit\n"))
                .await?;
            bail!("Could not parse object '{rev}'.");
        };
        (Some(oid), repo.commit(&oid).await?.tree)
    };
    if given.has("patch") {
        if mode != "mixed" || given.has("mixed") {
            bail!("options '--patch' and '--{{hard,mixed,soft}}' cannot be used together");
        }
        let name = Some(rev.as_str()).filter(|r| *r != "HEAD");
        return patch_mode(repo, PatchMode::Reset, name, &paths, lines).await;
    }
    if by_path {
        if mode != "mixed" {
            bail!("Cannot do {mode} reset with paths.");
        }
        if given.has("mixed") {
            repo.host.err("warning: --mixed with paths is deprecated; use 'git reset -- <paths>' instead.\n").await?;
        }
        paths = path_args(
            repo,
            &Parsed {
                args: paths,
                ..given.clone()
            },
        )
        .await?;
    }
    if repo.work_tree.is_none() && mode != "soft" && mode != "mixed" {
        bail!("this operation must be run in a work tree");
    }
    if repo.bare && mode == "mixed" {
        bail!("mixed reset is not allowed in a bare repository");
    }
    let mut index = Index::load(repo).await?;
    match mode.as_str() {
        "soft" => {
            if index.has_conflicts()
                || repo
                    .host
                    .exists(&vfs_join(&repo.git_dir, "MERGE_HEAD"))
                    .await?
            {
                bail!("Cannot do a soft reset in the middle of a merge.");
            }
        }
        "mixed" => {
            let spec = repo.pathspec(&paths)?;
            if by_path {
                for change in repo.diff_tree_index(Some(tree), &index, &spec).await? {
                    let path = change.path().to_string();
                    index.remove(&path);
                    match change.old {
                        Some(side) => index.put(Entry::new(&side.path, side.mode, side.oid)),
                        None if given.has("intent-to-add") => {
                            let mut entry = Entry::new(
                                &path,
                                crate::object::MODE_FILE,
                                crate::hash::object_id("blob", b"").unwrap_or_default(),
                            );
                            entry.flags |= crate::index::INTENT;
                            index.put(entry);
                        }
                        None => {}
                    }
                }
                if !given.has("intent-to-add") {
                    index
                        .entries
                        .retain(|e| !(e.has(crate::index::INTENT) && spec.matches(&e.path)));
                }
            } else {
                let mut fresh = index_from(repo, &index, tree).await?;
                if given.has("intent-to-add") {
                    for entry in &index.entries {
                        if !fresh.has_path(&entry.path) {
                            let mut entry = Entry::new(
                                &entry.path,
                                entry.mode,
                                crate::hash::object_id("blob", b"").unwrap_or_default(),
                            );
                            entry.flags |= crate::index::INTENT;
                            fresh.put(entry);
                        }
                    }
                }
                index = fresh;
            }
            let refresh = given.last_of(&["refresh", "no-refresh"]) != Some("no-refresh");
            let changes = if !repo.bare && refresh {
                repo.diff_index_work(&mut index, &Pathspec::default())
                    .await?
            } else {
                Vec::new()
            };
            index.save(repo).await?;
            if !quiet && !changes.is_empty() {
                let mut text = String::from("Unstaged changes after reset:\n");
                for change in &changes {
                    text.push_str(&format!("{}\t{}\n", change.status.letter(), change.path()));
                }
                repo.host.out(text).await?;
            }
        }
        "hard" => {
            repo.switch_tree(&mut index, None, Some(tree), Local::Discard, "reset")
                .await?;
            index.save(repo).await?;
        }
        "keep" => {
            if repo
                .host
                .exists(&vfs_join(&repo.git_dir, "MERGE_HEAD"))
                .await?
                || index.has_conflicts()
            {
                bail!("Cannot do a keep reset in the middle of a merge.");
            }
            let dirty = keep_check(repo, &mut index, tree, repo.head_tree().await?).await?;
            if let Some(path) = dirty {
                return Err(GitError::Exit {
                    code: 128,
                    message: format!(
                        "error: Entry '{path}' not uptodate. Cannot merge.\nfatal: Could not reset index file to revision '{rev}'.\n"
                    ),
                });
            }
            let mut head_index = index_from(
                repo,
                &index,
                repo.head_tree().await?.unwrap_or(Oid::EMPTY_TREE),
            )
            .await?;
            repo.switch_tree(
                &mut head_index,
                repo.head_tree().await?,
                Some(tree),
                Local::Keep,
                "reset",
            )
            .await?;
            index = index_from(repo, &head_index, tree).await?;
            index.save(repo).await?;
        }
        _ => {
            // --merge: undo what is staged, keep what is not.
            let mut write = Vec::new();
            let mut remove = Vec::new();
            let conflicts: HashSet<String> = index.conflicts().keys().cloned().collect();
            for change in repo
                .diff_tree_index(Some(tree), &index, &Pathspec::default())
                .await?
            {
                let path = change.path().to_string();
                if !conflicts.contains(&path)
                    && let Some(entry) = index.get(&path)
                    && repo.work_stat(&path).await?.is_some()
                    && repo.is_changed(&index, entry).await?
                {
                    return Err(GitError::Exit {
                        code: 128,
                        message: format!(
                            "error: Entry '{path}' not uptodate. Cannot merge.\nfatal: Could not reset index file to revision '{rev}'.\n"
                        ),
                    });
                }
                match change.old {
                    Some(side) => write.push(side),
                    None => remove.push(path),
                }
            }
            repo.apply_tree(&mut index, remove, write).await?;
            index.save(repo).await?;
        }
    }
    if by_path {
        return Ok(0);
    }
    if let Some(oid) = oid {
        move_head(
            repo,
            oid,
            &format!(
                "reset: moving to {}",
                if rev == "@" { "HEAD" } else { &rev }
            ),
        )
        .await?;
        if mode == "hard" && !quiet {
            repo.host
                .out(describe_head(repo, "HEAD is now at", oid).await?)
                .await?;
        }
        end_operation(repo).await?;
    }
    Ok(0)
}

/// `reset --keep`: a file that differs between the commits and here.
async fn keep_check(
    repo: &Repo,
    index: &mut Index,
    new: Oid,
    old: Option<Oid>,
) -> Res<Option<String>> {
    let local: HashSet<String> = repo
        .diff_tree_work(old, index, &Pathspec::default())
        .await?
        .iter()
        .map(|c| c.path().to_string())
        .collect();
    for change in repo
        .diff_trees(old, Some(new), &Pathspec::default())
        .await?
    {
        if local.contains(change.path()) {
            return Ok(Some(change.path().to_string()));
        }
    }
    Ok(None)
}
