//! `stash`.
//!
//! A stash is a commit of the working tree whose parents are `HEAD`, a commit
//! of the index and, perhaps, one of the untracked files.

use super::checkout::{index_from, reset};
use super::files::{path_args, stage_changes};
use super::hunks::{PatchMode, context, patch_mode};
use super::pick::{put_merged, tracked_tree};
use crate::args::{Unknown, parse};
use crate::diff::{Side, list_tree};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::ignore::Ignore;
use crate::index::{Entry, Index};
use crate::merge::{ConflictStyle, MergeOptions};
use crate::object::{Commit, Kind};
use crate::pathspec::Pathspec;
use crate::refs::Expect;
use crate::repo::Repo;
use crate::work::{Local, Untracked};

const REF: &str = "refs/stash";

struct Stash {
    /// `refs/stash@{0}`, when it is one of the list.
    name: String,
    listed: Option<usize>,
    oid: Oid,
    base: Oid,
    work: Oid,
    index: Oid,
    untracked: Option<Oid>,
}

async fn open(repo: &Repo, oid: Oid, name: String, listed: Option<usize>) -> Res<Stash> {
    let commit = repo.commit(&oid).await?;
    let (Some(base), Some(index)) = (commit.parents.first(), commit.parents.get(1)) else {
        bail!("'{name}' is not a stash-like commit");
    };
    Ok(Stash {
        oid,
        listed,
        base: *base,
        work: commit.tree,
        index: repo.commit(index).await?.tree,
        untracked: match commit.parents.get(2) {
            Some(u) => Some(repo.commit(u).await?.tree),
            None => None,
        },
        name,
    })
}

async fn find(repo: &Repo, args: &[String]) -> Res<Stash> {
    if args.len() > 1 {
        return Err(GitError::Exit {
            code: 128,
            message: format!(
                "Too many revisions specified: {}\n",
                args.iter()
                    .map(|a| format!("'{a}'"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        });
    }
    let spec = match args.first() {
        None => {
            if repo.resolve_ref(REF).await?.is_none() {
                return Err(GitError::Exit {
                    code: 128,
                    message: "No stash entries found.\n".into(),
                });
            }
            format!("{REF}@{{0}}")
        }
        Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            format!("{REF}@{{{n}}}")
        }
        Some(other) => other.clone(),
    };
    let found = repo.rev(&spec).await;
    if let Err(e) = &found
        && (!e.is_recoverable() || e.no_such_entry())
    {
        return Err(found.unwrap_err());
    }
    let Ok(oid) = found else {
        return Err(GitError::error(
            128,
            format!("{spec} is not a valid reference"),
        ));
    };
    let listed = match spec.split_once("@{") {
        Some((name, n)) if repo.full_ref(name).await?.as_deref() == Some(REF) => {
            n.trim_end_matches('}').parse().ok()
        }
        None if repo.full_ref(&spec).await?.as_deref() == Some(REF) => Some(0),
        _ => None,
    };
    open(repo, repo.peel_commit(oid).await?, spec, listed).await
}

/// `main: abc1234 subject`
async fn place(repo: &Repo, head: Oid) -> Res<(String, String)> {
    let branch = repo.branch().await?.unwrap_or("(no branch)".into());
    let at = format!(
        "{branch}: {} {}",
        repo.short(&head).await?,
        repo.commit(&head).await?.subject()
    );
    Ok((branch, at))
}

struct Made {
    oid: Oid,
    title: String,
    untracked: Vec<String>,
}

async fn put_commit(repo: &Repo, tree: Oid, parents: Vec<Oid>, message: String) -> Res<Oid> {
    let commit = Commit {
        tree,
        parents,
        author: repo.ident("author")?,
        committer: repo.ident("committer")?,
        extra: Vec::new(),
        message,
    };
    repo.write_commit(&commit).await
}

/// `untracked`: `Some(true)` with ignored files too.
async fn make(
    repo: &Repo,
    message: &str,
    spec: &Pathspec,
    untracked: Option<bool>,
    staged_only: bool,
    list: bool,
) -> Res<Option<Made>> {
    let Some(head) = repo.head().await? else {
        return Err(GitError::Exit {
            code: 1,
            message: "You do not have the initial commit yet\n".into(),
        });
    };
    let mut index = Index::load(repo).await?;
    if index.has_conflicts() {
        let text: String = index
            .conflicts()
            .keys()
            .map(|p| format!("{p}: needs merge\n"))
            .collect();
        repo.host.out(text).await?;
        let stages = index.entries.iter().filter(|e| e.stage > 0);
        let text: String = stages
            .map(|e| format!("{}: unmerged ({})\n", e.path, e.oid))
            .collect();
        return Err(GitError::Exit {
            code: if list { 1 } else { 128 },
            message: format!("{text}Cannot save the current index state\n"),
        });
    }
    let head_tree = repo.commit(&head).await?.tree;
    let staged = repo.diff_tree_index(Some(head_tree), &index, spec).await?;
    let changes = repo.diff_index_work(&mut index, spec).await?;
    let mut others = Vec::new();
    if let Some(ignored) = untracked {
        let ignore = Ignore::load(repo, !ignored, &[]).await?;
        others = repo
            .untracked(
                &index,
                spec,
                &ignore,
                Untracked {
                    all: true,
                    ..Default::default()
                },
            )
            .await?
            .0;
    }
    if staged.is_empty() && (changes.is_empty() || staged_only) && others.is_empty() {
        return Ok(None);
    }
    let (branch, at) = place(repo, head).await?;
    let index_tree = index.copy(&repo.host)?.write_tree(&repo.odb).await?;
    let mut parents = vec![
        head,
        put_commit(repo, index_tree, vec![head], format!("index on {at}\n")).await?,
    ];
    if untracked.is_some() {
        let mut extra = Index::default();
        for path in &others {
            if let Some(meta) = repo.work_stat(path).await? {
                extra.put(repo.add_file(path, &meta, None).await?);
            }
        }
        let tree = extra.write_tree(&repo.odb).await?;
        parents
            .push(put_commit(repo, tree, Vec::new(), format!("untracked files on {at}\n")).await?);
    }
    // What `add -N` marked is in no tree, and upstream stumbles over it.
    if !staged_only {
        for entry in index.entries.iter().filter(|e| e.has(crate::index::INTENT)) {
            if repo.work_stat(&entry.path).await?.is_some() {
                let message = format!(
                    "error: Entry '{}' not uptodate. Cannot merge.\nCannot save the current worktree state\n",
                    entry.path
                );
                return Err(GitError::Exit {
                    code: if list { 1 } else { 128 },
                    message,
                });
            }
        }
    }
    let work = if staged_only {
        index_tree
    } else {
        // Files outside of the paths stay as in the index's own tree.
        let mut copy = index.copy(&repo.host)?;
        stage_changes(repo, &mut copy, &changes).await?;
        copy.write_tree(&repo.odb).await?
    };
    let title = if message.is_empty() {
        format!("WIP on {at}")
    } else {
        format!("On {branch}: {message}")
    };
    let oid = put_commit(repo, work, parents, title.clone()).await?;
    Ok(Some(Made {
        oid,
        title: title.trim_end_matches('\n').into(),
        untracked: others,
    }))
}

async fn store(repo: &Repo, oid: Oid, message: &str) -> Res<()> {
    let old = repo.resolve_ref(REF).await?.unwrap_or_default();
    if old == oid {
        return Ok(());
    }
    if repo.read_log(REF).await?.is_none() {
        repo.write_log(REF, &[]).await?;
    }
    repo.update_ref(REF, oid, Expect::Anything, message).await
}

/// Put a stash back. Exit code 1 stands for conflicts, 128 for anything else.
async fn apply(
    repo: &mut Repo,
    stash: &Stash,
    with_index: bool,
    quiet: bool,
    labels: [Option<&str>; 3],
    style: Option<ConflictStyle>,
) -> Res<i32> {
    let mut index = Index::load(repo).await?;
    if index.has_conflicts() {
        let text: String = index
            .conflicts()
            .keys()
            .map(|p| format!("{p}: needs merge\n"))
            .collect();
        repo.host.out(text).await?;
        return Err(GitError::error(128, "could not write index"));
    }
    let now = index.write_tree(&repo.odb).await?;
    let base = repo.commit(&stash.base).await?.tree;
    let mut index_tree = None;
    if with_index && stash.index != base && stash.index != now {
        let options = MergeOptions::from_config(repo, ["base", "ours", "theirs"])?;
        let merged = repo
            .merge_trees(Some(base), now, stash.index, &options)
            .await?;
        if !merged.conflicts.is_empty() {
            return Err(GitError::error(
                128,
                "conflicts in index. Try without --index.",
            ));
        }
        index_tree = Some(merged.tree);
    }
    let ours = labels[0].unwrap_or(if base == now {
        "Version stash was based on"
    } else {
        "Updated upstream"
    });
    let mut options = MergeOptions::from_config(
        repo,
        [
            labels[2].unwrap_or("Stash base"),
            ours,
            labels[1].unwrap_or("Stashed changes"),
        ],
    )?;
    if let Some(style) = style {
        options.text.style = style;
    }
    let merged = repo
        .merge_trees(Some(base), now, stash.work, &options)
        .await?;
    let put = put_merged(repo, &mut index, now, &merged, "merge").await;
    let (mut failed, mut blocked) = (false, false);
    let mut clean = put.is_ok() && merged.conflicts.is_empty();
    match put {
        Ok(()) => {
            if stash.work == base {
                repo.host.out("Already up to date.\n").await?;
            }
            for message in &merged.messages {
                if !quiet || !merged.conflicts.is_empty() {
                    repo.host.out(format!("{message}\n")).await?;
                }
            }
            if merged.conflicts.is_empty() {
                if let Some(tree) = index_tree {
                    index = index_from(repo, &index, tree).await?;
                } else {
                    // Only new files stay in the index.
                    for change in repo
                        .diff_tree_index(Some(now), &index.copy(&repo.host)?, &Pathspec::default())
                        .await?
                    {
                        if let Some(side) = change.old {
                            index.put(Entry::new(&side.path, side.mode, side.oid));
                        }
                    }
                }
            } else if with_index {
                repo.host.err("Index was not unstashed.\n").await?;
            }
            index.save(repo).await?;
        }
        Err(GitError::Exit { message, .. }) => {
            repo.host.err(message).await?;
            if with_index {
                repo.host.err("Index was not unstashed.\n").await?;
            }
            failed = true;
        }
        Err(e) => return Err(e),
    }
    if let Some(tree) = stash.untracked {
        let mut write: Vec<Side> = Vec::new();
        for side in list_tree(repo, tree, "").await? {
            if repo.host.lstat(&repo.full(&side.path)).await?.is_some() {
                repo.host
                    .err(format!("{} already exists, no checkout\n", side.path))
                    .await?;
                blocked = true;
            } else {
                write.push(side);
            }
        }
        for side in write {
            repo.write_work_file(&side.path, side.mode, side.oid)
                .await?;
        }
        if blocked {
            repo.host
                .err("error: could not restore untracked files from stash\n")
                .await?;
            clean = false;
        }
    }
    if !quiet {
        crate::roomy::roomy(|| super::status::status(repo, &[])).await?;
    }
    Ok(if failed || blocked {
        128
    } else {
        i32::from(!clean)
    })
}

/// Put local changes aside for a merge or rebase.
pub(crate) async fn autostash(repo: &mut Repo) -> Res<Option<Oid>> {
    let made = set_aside(repo, "autostash").await?;
    if let Some(oid) = &made {
        let name = repo.short(oid).await?;
        repo.host
            .out(format!("Created autostash: {name}\n"))
            .await?;
    }
    Ok(made)
}

/// The same without a word.
pub(crate) async fn set_aside(repo: &mut Repo, message: &str) -> Res<Option<Oid>> {
    let Some(made) = make(repo, message, &Pathspec::default(), None, false, false).await? else {
        return Ok(None);
    };
    let mut index = Index::load(repo).await?;
    repo.switch_tree(
        &mut index,
        None,
        repo.head_tree().await?,
        Local::Discard,
        "reset",
    )
    .await?;
    index.save(repo).await?;
    Ok(Some(made.oid))
}

/// Bring them back, or keep them in the list of stashes.
pub(crate) async fn unstash(repo: &mut Repo, oid: Oid, attempt: bool) -> Res<()> {
    if attempt {
        let back = Back {
            labels: [None; 3],
            style: None,
            message: "autostash",
        };
        bring_back(repo, oid, back).await?;
        return Ok(());
    }
    store(repo, oid, "autostash").await?;
    repo.host
        .err(
            "Autostash exists; creating a new stash entry.\n\
             Your changes are safe in the stash.\n\
             You can run \"git stash pop\" or \"git stash drop\" at any time.\n",
        )
        .await
}

/// How to bring changes back.
pub(crate) struct Back<'a> {
    /// Names of ours, theirs and the base in conflicts.
    pub(crate) labels: [Option<&'a str>; 3],
    pub(crate) style: Option<ConflictStyle>,
    /// What the stash is called if it has to stay.
    pub(crate) message: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Outcome {
    Clean,
    Conflict,
    Failed,
}

pub(crate) async fn bring_back(repo: &mut Repo, oid: Oid, back: Back<'_>) -> Res<Outcome> {
    let stash = open(repo, oid, oid.hex(), None).await?;
    repo.host.capture();
    let done = apply(repo, &stash, false, true, back.labels, back.style).await;
    repo.host.end_capture();
    let outcome = match done {
        Ok(0) => {
            repo.host.err("Applied autostash.\n").await?;
            return Ok(Outcome::Clean);
        }
        Ok(1) => Outcome::Conflict,
        Ok(_) => Outcome::Failed,
        Err(e) if e.is_recoverable() => Outcome::Failed,
        Err(e) => return Err(e),
    };
    store(repo, oid, back.message).await?;
    repo.host
        .err(match outcome {
            Outcome::Conflict => {
                "Your local changes are stashed, however applying them\n\
                 resulted in conflicts.  You can either resolve the conflicts\n\
                 and then discard the stash with \"git stash drop\", or, if you\n\
                 do not want to resolve them now, run \"git reset --hard\" and\n\
                 apply the local changes later by running \"git stash pop\".\n"
            }
            _ => "error: could not apply autostash; your changes are safe in the stash\n",
        })
        .await?;
    Ok(outcome)
}

async fn drop(repo: &Repo, stash: &Stash, quiet: bool) -> Res<()> {
    let Some(n) = stash.listed else {
        return Err(GitError::error(
            128,
            format!("'{}' is not a stash reference", stash.name),
        ));
    };
    let mut log = repo.read_log(REF).await?.unwrap_or_default();
    if n >= log.len() {
        return Err(GitError::error(
            128,
            format!("{}: Could not drop stash entry", stash.name),
        ));
    }
    let at = log.len() - 1 - n;
    log.remove(at);
    if at < log.len() {
        log[at].old = if at == 0 { Oid::ZERO } else { log[at - 1].new };
    }
    match log.last().map(|l| l.new) {
        None => repo.delete_ref(REF, Expect::Anything).await?,
        Some(last) => {
            if n == 0 {
                repo.update_ref(REF, last, Expect::Anything, "").await?;
            }
            repo.write_log(REF, &log).await?;
        }
    }
    if !quiet {
        repo.host
            .out(format!("Dropped {} ({})\n", stash.name, stash.oid))
            .await?;
    }
    Ok(())
}

pub(crate) async fn stash(repo: &mut Repo, args: &[String]) -> Res<i32> {
    repo.top()?;
    let (word, rest) = match args.first().map(String::as_str) {
        None => ("push", args),
        Some(
            w @ ("list" | "show" | "drop" | "pop" | "apply" | "branch" | "clear" | "store"
            | "create" | "push" | "save" | "export" | "import"),
        ) => (w, &args[1..]),
        Some(a) if a.starts_with('-') => {
            // Without `push`, paths have to follow `--`.
            ("implied", args)
        }
        Some(other) => {
            bail!(
                "subcommand wasn't specified; 'push' can't be assumed due to unexpected token '{other}'"
            );
        }
    };
    match word {
        "list" => {
            if repo.resolve_ref(REF).await?.is_none() {
                return Ok(0);
            }
            let mut all: Vec<String> = ["--format=%gd: %gs", "-g", "--first-parent", "-m"]
                .map(str::to_string)
                .to_vec();
            all.extend_from_slice(rest);
            all.extend([REF.to_string(), "--".into()]);
            super::log::log(repo, &all).await
        }
        "clear" => {
            if !rest.is_empty() {
                return Err(GitError::error(
                    128,
                    "git stash clear with arguments is unimplemented",
                ));
            }
            if repo.resolve_ref(REF).await?.is_some() {
                repo.delete_ref(REF, Expect::Anything).await?;
            }
            Ok(0)
        }
        "drop" => {
            let given = parse("stash drop", "q|quiet", rest, Unknown::Error)?;
            let found = find(repo, &given.args).await?;
            drop(repo, &found, given.has("quiet")).await?;
            Ok(0)
        }
        "apply" | "pop" => {
            let given = parse(
                "stash apply",
                "q|quiet index label-ours= label-theirs= label-base=",
                rest,
                Unknown::Error,
            )?;
            let found = find(repo, &given.args).await?;
            if word == "pop" && found.listed.is_none() {
                return Err(GitError::error(
                    128,
                    format!("'{}' is not a stash reference", found.name),
                ));
            }
            let labels = [
                given.value("label-ours"),
                given.value("label-theirs"),
                given.value("label-base"),
            ];
            let with_index = given
                .flag("index")
                .or(repo.config.bool("stash.index"))
                .unwrap_or(false);
            let done = apply(repo, &found, with_index, given.has("quiet"), labels, None).await;
            let code = match &done {
                Ok(code) => *code,
                Err(GitError::Exit { code, .. }) => *code,
                Err(_) => return done,
            };
            if word == "pop" {
                if code == 0 {
                    drop(repo, &found, given.has("quiet")).await?;
                } else {
                    repo.host
                        .out("The stash entry is kept in case you need it again.\n")
                        .await?;
                }
            }
            done
        }
        "branch" => {
            let Some(name) = rest.first() else {
                return Err(GitError::Exit {
                    code: 128,
                    message: "No branch name specified\n".into(),
                });
            };
            let found = find(repo, &rest[1..]).await?;
            let args = ["-b".to_string(), name.clone(), found.base.hex()];
            let code = crate::roomy::roomy(|| super::checkout::checkout(repo, &args)).await?;
            if code != 0 {
                return Ok(code);
            }
            let code = apply(repo, &found, true, false, [None; 3], None).await?;
            if code == 0 && found.listed.is_some() {
                drop(repo, &found, false).await?;
            }
            Ok(code)
        }
        "store" => {
            let given = parse("stash store", "q|quiet m|message=", rest, Unknown::Error)?;
            let [rev] = &given.args[..] else {
                return Err(GitError::Exit {
                    code: 128,
                    message: "\"git stash store\" requires one <commit> argument\n".into(),
                });
            };
            let Ok(Some(oid)) = repo.try_rev(rev).await else {
                return Err(GitError::Exit {
                    code: 128,
                    message: format!("Cannot update {REF} with {rev}\n"),
                });
            };
            let oid = repo.peel_commit(oid).await?;
            open(repo, oid, oid.hex(), None).await?;
            store(
                repo,
                oid,
                given
                    .value("message")
                    .unwrap_or("Created via \"git stash store\"."),
            )
            .await?;
            Ok(0)
        }
        "create" => {
            if let Some(made) = make(
                repo,
                &rest.join(" "),
                &Pathspec::default(),
                None,
                false,
                false,
            )
            .await?
            {
                repo.host.out(format!("{}\n", made.oid)).await?;
            }
            Ok(0)
        }
        "show" => show(repo, rest).await,
        "export" => export(repo, rest).await,
        "import" => import(repo, rest).await,
        _ => push(repo, rest, word).await,
    }
}

/// What the messages of exported entries start with.
const EXPORTED: &str = "git stash: ";

/// All entries as a chain of commits that can be pushed.
async fn export(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("stash export", "print to-ref=", args, Unknown::Error)?;
    let to = given.value("to-ref");
    if to.is_some() == given.has("print") {
        return Err(GitError::error(
            1,
            "exactly one of --print and --to-ref is required",
        ));
    }
    let mut entries = Vec::new();
    if given.args.is_empty() {
        for entry in repo.read_log(REF).await?.unwrap_or_default() {
            entries.push(entry.new);
        }
    } else {
        for name in given.args.iter().rev() {
            entries.push(find(repo, std::slice::from_ref(name)).await?.oid);
        }
    }
    let nobody = crate::object::Ident::parse("git stash <git@stash> 1000684800 +0000");
    let empty = repo.odb.write(Kind::Tree, b"").await?;
    let mut last = repo
        .write_commit(&Commit {
            tree: empty,
            parents: Vec::new(),
            author: nobody.clone(),
            committer: nobody,
            extra: Vec::new(),
            message: String::new(),
        })
        .await?;
    for oid in entries {
        let mut commit = repo.commit(&oid).await?;
        commit.message = format!("{EXPORTED}{}", commit.message);
        if !commit.message.ends_with('\n') {
            commit.message.push('\n');
        }
        commit.tree = empty;
        commit.parents = vec![last, oid];
        last = repo.write_commit(&commit).await?;
    }
    match to {
        Some(name) => repo.update_ref(name, last, Expect::Anything, "").await?,
        None => repo.host.out(format!("{last}\n")).await?,
    }
    Ok(0)
}

async fn import(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("stash import", "", args, Unknown::Error)?;
    let [rev] = &given.args[..] else {
        return Err(crate::args::usage(
            "stash import",
            "fatal: a revision is required\n\n",
        ));
    };
    let Some(oid) = repo.try_rev(rev).await? else {
        return Err(GitError::error(1, format!("not a valid revision: {rev}")));
    };
    let mut at = repo.peel_commit(oid).await?;
    let mut entries = Vec::new();
    loop {
        repo.host.tick(4).await?;
        let commit = repo.commit(&at).await?;
        let bad = |why: &str| Err(GitError::error(1, format!("{at} {why}")));
        match commit.parents[..] {
            _ if commit.tree != Oid::EMPTY_TREE => {
                return bad("is not a valid exported stash commit");
            }
            [] => break,
            [next, entry] => {
                if !commit.message.starts_with(EXPORTED) {
                    return Err(GitError::error(
                        1,
                        format!("found stash commit {at} without expected prefix"),
                    ));
                }
                open(repo, entry, entry.hex(), None).await?;
                entries.push(entry);
                at = next;
            }
            _ => return bad("is not a valid exported stash commit"),
        }
    }
    for oid in entries.into_iter().rev() {
        let message = repo.commit(&oid).await?.message.clone();
        store(repo, oid, message.trim_end_matches('\n')).await?;
    }
    Ok(0)
}

async fn show(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let mut options = Vec::new();
    let mut revs = Vec::new();
    let mut untracked = repo.config.bool("stash.showincludeuntracked") == Some(true);
    let mut only = false;
    for arg in args {
        match arg.as_str() {
            "-u" | "--include-untracked" => untracked = true,
            "--no-include-untracked" => untracked = false,
            "--only-untracked" => only = true,
            "--no-stat" => return Err(crate::args::usage("stash show", "")),
            a if a.starts_with('-') => options.push(arg.clone()),
            _ => revs.push(arg.clone()),
        }
    }
    let found = find(repo, &revs).await?;
    if options.is_empty() {
        if repo.config.bool("stash.showstat") != Some(false) {
            options.push("--stat".into());
        }
        if repo.config.bool("stash.showpatch") == Some(true) {
            options.push("-p".into());
        }
        if options.is_empty() {
            return Ok(0);
        }
    }
    let base = repo.commit(&found.base).await?.tree;
    let empty = repo.odb.write(Kind::Tree, b"").await?;
    let (old, new) = match (only, untracked, found.untracked) {
        (true, _, Some(tree)) => (empty, tree),
        (true, _, None) => return Ok(0),
        (_, true, Some(tree)) => {
            let edits = list_tree(repo, tree, "")
                .await?
                .into_iter()
                .map(|s| (s.path.clone(), Some((s.mode, s.oid))))
                .collect();
            (
                base,
                repo.edit_tree(Some(found.work), &edits)
                    .await?
                    .unwrap_or(empty),
            )
        }
        _ => (base, found.work),
    };
    options.extend([old.hex(), new.hex()]);
    crate::roomy::roomy(|| super::diffs::diff(repo, &options)).await
}

async fn push(repo: &mut Repo, args: &[String], word: &str) -> Res<i32> {
    let spec = "k|keep-index S|staged p|patch q|quiet u|include-untracked a|all m|message= pathspec-from-file= pathspec-file-nul U|unified= inter-hunk-context=";
    let given = parse("stash push", spec, args, Unknown::Error)?;
    if word == "implied"
        && !given.args.is_empty()
        && given.dashdash != Some(0)
        && !given.has("patch")
    {
        let other = &given.args[0];
        bail!(
            "subcommand wasn't specified; 'push' can't be assumed due to unexpected token '{other}'"
        );
    }
    // Only a bare `git stash` keeps the exit code of what it runs.
    let bare = args.is_empty() && word == "implied";
    let mut message = given.value("message").unwrap_or("").to_string();
    let mut paths = Vec::new();
    if word == "save" {
        if !given.args.is_empty() {
            message = given.args.join(" ");
        }
    } else {
        paths = path_args(repo, &given).await?;
    }
    let quiet = given.has("quiet");
    let untracked = match (given.has("all"), given.flag("include-untracked")) {
        (true, _) => Some(true),
        (_, Some(true)) => Some(false),
        _ => None,
    };
    let lines = context(&given, "--patch")?;
    if given.has("patch") && untracked.is_some() {
        return Err(GitError::Exit {
            code: 128,
            message: "Can't use --patch and --include-untracked or --all at the same time\n".into(),
        });
    }
    if given.has("staged") && untracked.is_some() {
        return Err(GitError::Exit {
            code: 128,
            message: "Can't use --staged and --include-untracked or --all at the same time\n"
                .into(),
        });
    }
    let spec = repo.pathspec(&paths)?;
    let index = Index::load(repo).await?;
    if untracked.is_none() {
        let missing = spec.unmatched(index.entries.iter().map(|e| &*e.path));
        if !missing.is_empty() {
            let text: String = missing
                .iter()
                .map(|p| {
                    format!(
                        "error: pathspec ':(prefix:0){p}' did not match any file(s) known to git\n"
                    )
                })
                .collect();
            return Err(GitError::Exit {
                code: 128,
                message: format!("{text}Did you forget to 'git add'?\n"),
            });
        }
    }
    if given.has("patch") {
        let mut index = Index::load(repo).await?;
        if repo
            .diff_tree_work(repo.head_tree().await?, &mut index, &spec)
            .await?
            .is_empty()
        {
            if !quiet {
                repo.host.out("No local changes to save\n").await?;
            }
            return Ok(0);
        }
        return choose(
            repo,
            &message,
            &paths,
            given.flag("keep-index") != Some(false),
            quiet,
            lines,
        )
        .await;
    }
    let staged_only = given.has("staged");
    let Some(made) = make(repo, &message, &spec, untracked, staged_only, bare).await? else {
        if !quiet {
            repo.host.out("No local changes to save\n").await?;
        }
        return Ok(0);
    };
    store(repo, made.oid, &made.title).await?;
    if !quiet {
        repo.host
            .out(format!(
                "Saved working directory and index state {}\n",
                made.title
            ))
            .await?;
    }
    let index_tree = repo
        .commit(&repo.commit(&made.oid).await?.parents[1])
        .await?
        .tree;
    let head_tree = repo.head_tree().await?;
    if staged_only {
        // Undo what is staged, in the files too.
        let mut index = Index::load(repo).await?;
        if let Some(head) = repo.head().await? {
            repo.update_ref("HEAD", head, Expect::Anything, "reset: moving to HEAD")
                .await?;
        }
        let work = tracked_tree(repo, &mut index).await?;
        let options = MergeOptions::from_config(repo, ["base", "ours", "theirs"])?;
        let empty = repo.odb.write(Kind::Tree, b"").await?;
        let merged = repo
            .merge_trees(Some(index_tree), work, head_tree.unwrap_or(empty), &options)
            .await?;
        if !merged.conflicts.is_empty() {
            return Err(GitError::Exit {
                code: 1,
                message: "Cannot remove worktree changes\n".into(),
            });
        }
        let mut at_work = index_from(repo, &index, work).await?;
        repo.switch_tree(
            &mut at_work,
            Some(work),
            Some(merged.tree),
            Local::Discard,
            "reset",
        )
        .await?;
        index_from(repo, &at_work, head_tree.unwrap_or(empty))
            .await?
            .save(repo)
            .await?;
        return Ok(0);
    }
    for path in &made.untracked {
        repo.remove_work_file(path).await?;
    }
    if spec.is_empty() {
        reset(repo, &["--hard".to_string(), "-q".into()]).await?;
    } else {
        let mut index = Index::load(repo).await?;
        let mut write = Vec::new();
        let mut remove = Vec::new();
        for change in repo.diff_tree_work(head_tree, &mut index, &spec).await? {
            match change.old {
                Some(side) => write.push(side),
                None => remove.push(change.path().to_string()),
            }
        }
        for change in repo.diff_tree_index(head_tree, &index, &spec).await? {
            match change.old {
                Some(side) if !write.iter().any(|w| w.path == side.path) => write.push(side),
                None if !remove.iter().any(|r| r == change.path()) => {
                    remove.push(change.path().to_string())
                }
                _ => {}
            }
        }
        repo.apply_tree(&mut index, remove, write).await?;
        index.save(repo).await?;
    }
    if given.flag("keep-index") == Some(true) {
        let mut index = Index::load(repo).await?;
        if spec.is_empty() {
            repo.switch_tree(
                &mut index,
                head_tree,
                Some(index_tree),
                Local::Discard,
                "reset",
            )
            .await?;
        } else {
            let write = list_tree(repo, index_tree, "")
                .await?
                .into_iter()
                .filter(|s| spec.matches(&s.path))
                .collect();
            repo.apply_tree(&mut index, Vec::new(), write).await?;
        }
        index.save(repo).await?;
    }
    Ok(0)
}

/// `stash -p`: the hunks are chosen in a scratch index.
async fn choose(
    repo: &mut Repo,
    message: &str,
    paths: &[String],
    keep: bool,
    quiet: bool,
    lines: [Option<usize>; 2],
) -> Res<i32> {
    let Some(head) = repo.head().await? else {
        return Err(GitError::Exit {
            code: 1,
            message: "You do not have the initial commit yet\n".into(),
        });
    };
    let mut index = Index::load(repo).await?;
    let index_tree = index.copy(&repo.host)?.write_tree(&repo.odb).await?;
    let head_tree = repo.commit(&head).await?.tree;
    let scratch = repo.host.temp_beside(&repo.index_path());
    let name = scratch.display().to_string();
    let fresh = index_from(repo, &index, head_tree).await?;
    let picked = super::pick::in_env(repo, &[("GIT_INDEX_FILE", &name)], async |repo| {
        fresh.save(repo).await?;
        patch_mode(repo, PatchMode::Stash, None, paths, lines).await?;
        let mut chosen = Index::load(repo).await?;
        chosen.write_tree(&repo.odb).await
    })
    .await;
    repo.host.remove(&scratch).await?;
    let picked = picked?;
    if picked == head_tree {
        return Err(GitError::Exit {
            code: 1,
            message: "No changes selected\n".into(),
        });
    }
    let (branch, at) = place(repo, head).await?;
    let title = if message.is_empty() {
        format!("WIP on {at}")
    } else {
        format!("On {branch}: {message}")
    };
    let parent = put_commit(repo, index_tree, vec![head], format!("index on {at}\n")).await?;
    let oid = put_commit(repo, picked, vec![head, parent], title.clone()).await?;
    let title = title.trim_end_matches('\n');
    store(repo, oid, title).await?;
    if !quiet {
        repo.host
            .out(format!("Saved working directory and index state {title}\n"))
            .await?;
    }
    // Take the chosen changes out of the working tree.
    let work = tracked_tree(repo, &mut index).await?;
    let options = MergeOptions::from_config(repo, ["base", "ours", "theirs"])?;
    let merged = repo
        .merge_trees(Some(picked), work, head_tree, &options)
        .await?;
    if !merged.conflicts.is_empty() {
        return Err(GitError::Exit {
            code: 1,
            message: "Cannot remove worktree changes\n".into(),
        });
    }
    let mut at_work = index_from(repo, &index, work).await?;
    repo.switch_tree(
        &mut at_work,
        Some(work),
        Some(merged.tree),
        Local::Discard,
        "reset",
    )
    .await?;
    index_from(repo, &at_work, if keep { index_tree } else { head_tree })
        .await?
        .save(repo)
        .await?;
    Ok(0)
}
