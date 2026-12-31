//! `cherry-pick` and `revert`, and the steps that `rebase` shares with them.

use bashkit::vfs_join;

use super::commit::{
    Cleanup, SummaryOptions, clean_message, cleanup_mode, comment_char, end_operation, summary,
};
use super::files::stage_changes;
use super::revargs::RevArgs;
use crate::args::{Unknown, parse};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::index::{Entry, Index};
use crate::merge::{MergeOptions, Merged};
use crate::object::{Commit, Ident, Kind};
use crate::pathspec::Pathspec;
use crate::refs::Expect;
use crate::repo::Repo;
use crate::revs::Walk;
use crate::work::Local;

/// The tree of what the working tree has of the tracked files.
pub(crate) async fn tracked_tree(repo: &Repo, index: &mut Index) -> Res<Oid> {
    let changes = repo.diff_index_work(index, &Pathspec::default()).await?;
    let mut copy = index.copy(&repo.host)?;
    stage_changes(repo, &mut copy, &changes).await?;
    copy.write_tree(&repo.odb).await
}

/// Bring the result of a merge into index and working tree, which are at
/// `ours`. Conflicts stay in the index.
pub(crate) async fn put_merged(
    repo: &Repo,
    index: &mut Index,
    ours: Oid,
    merged: &Merged,
    what: &str,
) -> Res<()> {
    repo.switch_tree(index, Some(ours), Some(merged.tree), Local::Keep, what)
        .await?;
    if !merged.conflicts.is_empty() {
        // `checkout --merge` writes the conflicts again under these names.
        put_file(repo, "MERGE_LABELS", &(merged.names.join("\n") + "\n")).await?;
    }
    for (path, stages) in &merged.conflicts {
        index.remove(path);
        for (n, stage) in stages.iter().enumerate() {
            if let Some((mode, oid)) = stage {
                let mut entry = Entry::new(path, *mode, *oid);
                entry.stage = n as u8 + 1;
                index.put(entry);
            }
        }
    }
    Ok(())
}

/// What a merge leaves in `MERGE_MSG` when it needs help.
pub(crate) fn conflict_note(repo: &Repo, merged: &Merged) -> String {
    let c = comment_char(repo);
    let mut out = format!("\n{c} Conflicts:\n");
    for path in merged.conflicts.keys() {
        out.push_str(&format!("{c}\t{path}\n"));
    }
    out
}

pub(crate) async fn file(repo: &Repo, name: &str) -> Res<Option<String>> {
    let bytes = repo.host.read_opt(&vfs_join(&repo.git_dir, name)).await?;
    Ok(bytes.map(|b| crate::object::text(&b)))
}

pub(crate) async fn put_file(repo: &Repo, name: &str, text: &str) -> Res<()> {
    repo.host
        .write(&vfs_join(&repo.git_dir, name), &crate::object::bytes(text))
        .await
}

pub(crate) async fn drop_files(repo: &Repo, names: &[&str]) -> Res<()> {
    for name in names {
        repo.host.remove(&vfs_join(&repo.git_dir, name)).await?;
    }
    Ok(())
}

pub(crate) async fn hint(repo: &Repo, key: &str, text: &str) -> Res<()> {
    repo.host.err(hint_text(repo, key, text)).await
}

/// Advice as it is shown, or nothing where it is turned off.
pub(crate) fn hint_text(repo: &Repo, key: &str, text: &str) -> String {
    if repo.config.bool(&format!("advice.{}", key.to_lowercase())) == Some(false) {
        return String::new();
    }
    let mut out = String::new();
    for line in text.lines() {
        out.push_str(&if line.is_empty() {
            "hint:\n".to_string()
        } else {
            format!("hint: {line}\n")
        });
    }
    if repo
        .config
        .get(&format!("advice.{}", key.to_lowercase()))
        .is_none()
    {
        if text.ends_with('\n') {
            out.push_str("hint:\n");
        }
        out.push_str(&format!(
            "hint: Disable this message with \"git config set --global advice.{key} false\"\n"
        ));
    }
    out
}

/// The error of a command that finds conflicts in the index.
pub(crate) async fn unmerged(repo: &Repo, what: &str) -> Res<GitError> {
    let mut text = format!("error: {what} is not possible because you have unmerged files.\n");
    if repo.config.bool("advice.resolveconflict") != Some(false) {
        text.push_str(
            "hint: Fix them up in the work tree, and then use 'git add/rm <file>'\n\
             hint: as appropriate to mark resolution and make a commit.\n",
        );
    }
    text.push_str("fatal: Exiting because of an unresolved conflict.\n");
    Ok(GitError::Exit {
        code: 128,
        message: text,
    })
}

/// Apply the change of one commit, or its opposite, to index and working
/// tree. Gives whether all went well.
pub(crate) async fn apply_change(
    repo: &Repo,
    index: &mut Index,
    oid: Oid,
    commit: &Commit,
    parent: Option<Oid>,
    revert: bool,
    strategy: &[String],
    what: &str,
    quiet: bool,
) -> Res<Merged> {
    let ours = index.write_tree(&repo.odb).await?;
    let label = format!("{} ({})", repo.short(&oid).await?, commit.subject());
    let other = if parent.is_some() {
        format!("parent of {label}")
    } else {
        "(empty tree)".to_string()
    };
    let old = match parent {
        Some(parent) => repo.commit(&parent).await?.tree,
        None => repo.odb.write(Kind::Tree, b"").await?,
    };
    let (base, theirs, names) = match revert {
        false => (old, commit.tree, [other.as_str(), "HEAD", label.as_str()]),
        true => (commit.tree, old, [label.as_str(), "HEAD", other.as_str()]),
    };
    let mut options = MergeOptions::from_config(repo, names)?;
    for option in strategy {
        // As upstream: one that is not known has no effect.
        let _ = options.strategy(option);
    }
    let merged = repo.merge_trees(Some(base), ours, theirs, &options).await?;
    let put = put_merged(repo, index, ours, &merged, what).await;
    // A rebase speaks only of trouble.
    if (put.is_ok() && !quiet) || !merged.conflicts.is_empty() {
        for message in &merged.messages {
            repo.host.out(format!("{message}\n")).await?;
        }
    }
    put?;
    if let Some(hint) = merged.submodule_hint(repo) {
        repo.host.err(hint).await?;
    }
    index.save(repo).await?;
    Ok(merged)
}

/// The same with a strategy other than the usual one. `None`: there is no
/// such strategy.
pub(crate) async fn apply_by(
    repo: &Repo,
    index: &mut Index,
    how: &str,
    commit: &Commit,
    parent: Option<Oid>,
) -> Res<Option<Merged>> {
    let ours = index.write_tree(&repo.odb).await?;
    let base = match parent {
        Some(parent) => repo.commit(&parent).await?.tree,
        None => repo.odb.write(Kind::Tree, b"").await?,
    };
    let merged = match how {
        "ours" => {
            let options = MergeOptions::from_config(repo, ["", "", ""])?;
            repo.merge_trees(Some(ours), ours, ours, &options).await?
        }
        "resolve" => {
            repo.host.out("Trying simple merge.\n").await?;
            let note = "Simple merge failed, trying Automatic merge.\n";
            super::merging::by_file(repo, [base, ours, commit.tree], "", note).await?
        }
        _ => {
            repo.host
                .err(format!(
                    "git: 'merge-{how}' is not a git command. See 'git --help'.\n"
                ))
                .await?;
            return Ok(None);
        }
    };
    put_merged(repo, index, ours, &merged, "merge").await?;
    index.save(repo).await?;
    Ok(Some(merged))
}

/// Write a commit on top of `HEAD` and move the branch.
pub(crate) async fn record(
    repo: &Repo,
    tree: Oid,
    parents: Vec<Oid>,
    author: Ident,
    committer: Ident,
    message: String,
    reason: &str,
) -> Res<(Oid, Commit)> {
    let commit = Commit {
        tree,
        parents,
        author,
        committer,
        extra: Vec::new(),
        message,
    };
    let oid = repo.write_commit(&commit).await?;
    let first = commit.message.lines().next().unwrap_or("");
    let reason = format!("{reason}: {first}");
    repo.update_ref("HEAD", oid, Expect::Anything, &reason)
        .await?;
    Ok((oid, commit))
}

/// The same with the hooks of a commit. `clean`: what to do with the text
/// after a hook had it.
pub(crate) async fn record_hooked(
    repo: &Repo,
    tree: Oid,
    parents: Vec<Oid>,
    [author, committer]: [Ident; 2],
    mut message: String,
    reason: &str,
    clean: impl Fn(&str) -> String,
) -> Res<(Oid, Commit)> {
    if repo
        .host
        .find_hook(repo, "prepare-commit-msg")
        .await?
        .is_some()
    {
        put_file(repo, "COMMIT_EDITMSG", &message).await?;
        let path = vfs_join(&repo.git_dir, "COMMIT_EDITMSG");
        if super::commit::prepare(repo, &path, &["message".into()]).await? != 0 {
            return Err(GitError::error(1, "'prepare-commit-msg' hook failed"));
        }
        message = clean(&file(repo, "COMMIT_EDITMSG").await?.unwrap_or_default());
    }
    let made = record(repo, tree, parents, author, committer, message, reason).await?;
    repo.host.hook(repo, "post-commit", &[]).await?;
    Ok(made)
}

#[derive(Clone, Default, Debug)]
struct Options {
    revert: bool,
    no_commit: bool,
    edit: Option<bool>,
    origin: bool,
    signoff: bool,
    mainline: usize,
    ff: bool,
    allow_empty: bool,
    keep_redundant: bool,
    drop_redundant: bool,
    empty_message: bool,
    strategy: Vec<String>,
    /// How to merge, where it is not the usual way.
    how: Option<String>,
    cleanup: Option<String>,
    reference: bool,
}

impl Options {
    fn name(&self) -> &'static str {
        if self.revert { "revert" } else { "cherry-pick" }
    }

    fn save(&self) -> String {
        let mut out = String::new();
        let mut put = |on: bool, key: &str, value: &str| {
            if on {
                out.push_str(&format!("\t{key} = {value}\n"));
            }
        };
        put(self.no_commit, "no-commit", "true");
        put(
            self.edit.is_some(),
            "edit",
            if self.edit == Some(true) {
                "true"
            } else {
                "false"
            },
        );
        put(self.allow_empty, "allow-empty", "true");
        put(self.empty_message, "allow-empty-message", "true");
        put(self.drop_redundant, "drop-redundant-commits", "true");
        put(self.keep_redundant, "keep-redundant-commits", "true");
        put(self.signoff, "signoff", "true");
        put(self.origin, "record-origin", "true");
        put(self.ff, "allow-ff", "true");
        put(self.mainline > 0, "mainline", &self.mainline.to_string());
        put(
            self.how.is_some(),
            "strategy",
            self.how.as_deref().unwrap_or(""),
        );
        for option in &self.strategy {
            put(true, "strategy-option", option);
        }
        put(
            self.cleanup.is_some(),
            "default-msg-cleanup",
            self.cleanup.as_deref().unwrap_or(""),
        );
        if out.is_empty() {
            out
        } else {
            format!("[options]\n{out}")
        }
    }

    fn load(&mut self, text: &str) {
        for line in text.lines() {
            let Some((key, value)) = line.trim().split_once(" = ") else {
                continue;
            };
            let on = value == "true";
            match key {
                "no-commit" => self.no_commit = on,
                "edit" => self.edit = Some(on),
                "allow-empty" => self.allow_empty = on,
                "allow-empty-message" => self.empty_message = on,
                "drop-redundant-commits" => self.drop_redundant = on,
                "keep-redundant-commits" => self.keep_redundant = on,
                "signoff" => self.signoff = on,
                "record-origin" => self.origin = on,
                "allow-ff" => self.ff = on,
                "mainline" => self.mainline = value.parse().unwrap_or(0),
                "strategy" => self.how = Some(value.into()),
                "strategy-option" => self.strategy.push(value.into()),
                "default-msg-cleanup" => self.cleanup = Some(value.into()),
                _ => {}
            }
        }
    }
}

const COMMON: &str = "quit! continue! abort! skip! cleanup= n|no-commit commit e|edit r! s|signoff m|mainline= rerere-autoupdate \
    strategy= X|strategy-option= S|gpg-sign? stdin! no-merges! merges! reverse! max-count= author= grep= first-parent! \
    all! branches? tags? remotes? ";

const HEADS: [&str; 2] = ["CHERRY_PICK_HEAD", "REVERT_HEAD"];

pub(crate) async fn cherry_pick(repo: &mut Repo, args: &[String]) -> Res<i32> {
    run(repo, args, false).await
}

pub(crate) async fn revert(repo: &mut Repo, args: &[String]) -> Res<i32> {
    run(repo, args, true).await
}

async fn run(repo: &mut Repo, args: &[String], revert: bool) -> Res<i32> {
    let mut options = Options {
        revert,
        ..Default::default()
    };
    let name = options.name();
    let own = if revert {
        "reference"
    } else {
        "x! ff allow-empty allow-empty-message keep-redundant-commits empty="
    };
    let spec = format!("{COMMON}{own}");
    let mut given = parse(name, &spec, args, Unknown::Error).map_err(|e| match e {
        // Only the usage, not what is wrong.
        GitError::Exit { code: 129, message } if message.starts_with("error: unknown") => {
            crate::args::usage(name, "")
        }
        e => e,
    })?;
    let edits = |name: &str| name.ends_with("edit");
    if let Some(action) = ["quit", "continue", "abort", "skip"]
        .into_iter()
        .find(|a| given.has(a))
    {
        if !given.args.is_empty() || given.given.iter().any(|g| g.0 != action && !edits(&g.0)) {
            let other = given
                .given
                .iter()
                .find(|g| g.0 != action && !edits(&g.0))
                .map(|g| format!("--{}", g.0))
                .unwrap_or("arguments".into());
            bail!("{name}: {other} cannot be used with --{action}");
        }
        if let Some(text) = file(repo, "sequencer/opts").await? {
            options.load(&text);
        }
        options.edit = given.flag("edit").or(options.edit);
        return match action {
            "quit" => {
                drop_files(repo, &HEADS).await?;
                repo.host
                    .remove_all(&vfs_join(&repo.git_dir, "sequencer"))
                    .await?;
                Ok(0)
            }
            "abort" => abort(repo, name).await,
            "skip" => skip(repo, &options).await,
            _ => resume(repo, &options).await,
        };
    }
    if given.has("gpg-sign") {
        bail!("signing commits is not supported");
    }
    options.how = given
        .value("strategy")
        .filter(|s| !revert && !["ort", "recursive"].contains(s))
        .map(str::to_string);
    if let Some(how @ ("subtree" | "octopus")) = options.how.as_deref() {
        bail!("merge strategy '{how}' is not supported");
    }
    options.no_commit = given.has("no-commit");
    options.edit = given.flag("edit");
    options.origin = given.has("x");
    options.signoff = given.has("signoff");
    options.ff = given.has("ff");
    options.reference = given
        .flag("reference")
        .or(repo.config.bool("revert.reference"))
        .unwrap_or(false);
    options.strategy = given.values("strategy-option");
    options.cleanup = given.value("cleanup").map(str::to_string);
    cleanup_mode(repo, options.cleanup.as_deref(), true)?;
    options.empty_message = given.has("allow-empty-message");
    if let Some(n) = given.value("mainline") {
        options.mainline = match n.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => {
                return Err(GitError::error(
                    129,
                    "option `mainline' expects a number greater than zero",
                ));
            }
        };
    }
    for value in given.values("empty") {
        if !["stop", "drop", "keep"].contains(&value.as_str()) {
            return Err(GitError::error(
                129,
                format!("invalid value for '--empty': '{value}'"),
            ));
        }
    }
    options.keep_redundant =
        given.has("keep-redundant-commits") || given.value("empty") == Some("keep");
    options.drop_redundant = given.value("empty") == Some("drop");
    options.allow_empty =
        given.has("allow-empty") || options.keep_redundant || options.drop_redundant;
    if options.ff {
        for (on, other) in [
            (options.signoff, "--signoff"),
            (options.no_commit, "--no-commit"),
            (options.origin, "-x"),
            (options.edit == Some(true), "--edit"),
        ] {
            if on {
                bail!("{name}: {other} cannot be used with --ff");
            }
        }
    }
    if given.args.is_empty() && !given.has("stdin") && !given.has("all") {
        return Err(crate::args::usage(name, ""));
    }
    // Which commits.
    given.given.retain(|g| !matches!(g.0.as_str(), "x"));
    if given.dashdash.is_none() {
        given.dashdash = Some(given.args.len());
    }
    if given.dashdash == Some(0)
        && let Some(arg) = given.args.first()
    {
        bail!("bad revision '{arg}'");
    }
    let revs = RevArgs::read(repo, &given).await?;
    let walks = revs.revs.iter().any(|r| r.range || r.is_hidden()) || given.has("all");
    let mut todo = Vec::new();
    if walks {
        let mut walk = Walk::new(repo);
        walk.first_parent = given.has("first-parent");
        for rev in &revs.revs {
            walk.push(repo.peel_commit(rev.oid).await?, rev.is_hidden())
                .await?;
        }
        while let Some(found) = walk.next().await? {
            let merge = found.commit.parents.len() > 1;
            if given.has("no-merges") && merge || given.has("merges") && !merge {
                continue;
            }
            todo.push(found.oid);
        }
        if revert == given.has("reverse") {
            todo.reverse();
        }
    } else {
        for rev in &revs.revs {
            let Ok(oid) = repo.peel_commit(rev.oid).await else {
                let kind = repo
                    .odb
                    .header(&rev.oid)
                    .await?
                    .map_or("object".into(), |h| h.0.to_string());
                return Err(GitError::Exit {
                    code: 128,
                    message: format!(
                        "error: {}: can't cherry-pick a {kind}\nfatal: {name} failed\n",
                        rev.name
                    ),
                });
            };
            // Named twice is picked once.
            if !todo.contains(&oid) {
                todo.push(oid);
            }
        }
    }
    if todo.is_empty() {
        return Err(GitError::Exit {
            code: 128,
            message: format!("error: empty commit set passed\nfatal: {name} failed\n"),
        });
    }
    let index = Index::load(repo).await?;
    if index.has_conflicts() {
        let word = if revert {
            "Reverting"
        } else {
            "Cherry-picking"
        };
        let e = unmerged(repo, word).await?;
        return Err(match e {
            GitError::Exit { message, .. } => GitError::Exit {
                code: 128,
                message: message.replace(
                    "Exiting because of an unresolved conflict.",
                    &format!("{name} failed"),
                ),
            },
            e => e,
        });
    }
    let many = walks || todo.len() > 1;
    if many {
        if repo
            .host
            .exists(&vfs_join(&repo.git_dir, "sequencer/todo"))
            .await?
        {
            let skip = if repo.resolve_ref(HEADS[0]).await?.is_some()
                || repo.resolve_ref(HEADS[1]).await?.is_some()
            {
                "--skip | "
            } else {
                ""
            };
            return Err(GitError::Exit {
                code: 128,
                message: format!(
                    "error: {name} is already in progress\nhint: try \"git {name} (--continue | {skip}--abort | --quit)\"\nfatal: {name} failed\n"
                ),
            });
        }
        let Some(head) = repo.head().await? else {
            return Err(GitError::Exit {
                code: 128,
                message: format!("error: can't revert as initial commit\nfatal: {name} failed\n"),
            });
        };
        repo.host
            .mkdirs(&vfs_join(&repo.git_dir, "sequencer"))
            .await?;
        put_file(repo, "sequencer/head", &format!("{head}\n")).await?;
        put_file(repo, "sequencer/abort-safety", &format!("{head}\n")).await?;
        let text = options.save();
        if !text.is_empty() {
            put_file(repo, "sequencer/opts", &text).await?;
        }
    }
    go_on(repo, &options, todo, many).await
}

async fn go_on(repo: &mut Repo, options: &Options, todo: Vec<Oid>, many: bool) -> Res<i32> {
    for (n, oid) in todo.iter().enumerate() {
        if many {
            let word = if options.revert { "revert" } else { "pick" };
            let mut text = String::new();
            for oid in &todo[n..] {
                text.push_str(&format!(
                    "{word} {} {}\n",
                    repo.short(oid).await?,
                    repo.commit(oid).await?.subject()
                ));
            }
            put_file(repo, "sequencer/todo", &text).await?;
        }
        let code = one(repo, options, *oid).await?;
        if many {
            let head = repo.head().await?.unwrap_or_default();
            put_file(repo, "sequencer/abort-safety", &format!("{head}\n")).await?;
        }
        if code != 0 {
            return Ok(code);
        }
    }
    if many {
        repo.host
            .remove_all(&vfs_join(&repo.git_dir, "sequencer"))
            .await?;
    }
    Ok(0)
}

/// The parent that a change is measured against.
pub(crate) async fn parent_of(
    repo: &Repo,
    oid: Oid,
    commit: &Commit,
    mainline: usize,
) -> Res<Option<Oid>> {
    let _ = repo;
    match (commit.parents.len(), mainline) {
        (0, 0 | 1) => Ok(None),
        (0 | 1, n) if n > 1 => Err(GitError::error(
            1,
            format!("commit {oid} does not have parent {n}"),
        )),
        (1, _) => Ok(commit.parents.first().copied()),
        (_, 0) => Err(GitError::error(
            1,
            format!("commit {oid} is a merge but no -m option was given."),
        )),
        (have, n) if n > have => Err(GitError::error(
            1,
            format!("commit {oid} does not have parent {n}"),
        )),
        (_, n) => Ok(commit.parents.get(n - 1).copied()),
    }
}

fn failed(name: &str, e: GitError) -> GitError {
    match e {
        GitError::Exit { message, .. } => GitError::Exit {
            code: 128,
            message: format!("{message}fatal: {name} failed\n"),
        },
        e => e,
    }
}

async fn one(repo: &mut Repo, options: &Options, oid: Oid) -> Res<i32> {
    let name = options.name();
    let head = repo.head().await?;
    let mut index = Index::load(repo).await?;
    let commit = repo.commit(&oid).await?;
    let parent = parent_of(repo, oid, &commit, options.mainline)
        .await
        .map_err(|e| failed(name, e))?;
    let head_tree = repo.head_tree().await?;
    if !options.no_commit {
        let staged = repo
            .diff_tree_index(head_tree, &index, &Pathspec::default())
            .await?;
        if !staged.is_empty() || index.entries.iter().any(|e| e.has(crate::index::INTENT)) {
            let mut text = format!("error: your local changes would be overwritten by {name}.\n");
            if repo.config.bool("advice.commitbeforemerge") != Some(false) {
                text.push_str("hint: commit your changes or stash them to proceed.\n");
            }
            return Err(GitError::Exit {
                code: 128,
                message: format!("{text}fatal: {name} failed\n"),
            });
        }
    }
    if options.ff && !options.revert && parent == head {
        repo.switch_tree(
            &mut index,
            head_tree,
            Some(commit.tree),
            Local::Keep,
            "merge",
        )
        .await?;
        index.save(repo).await?;
        repo.update_ref("HEAD", oid, Expect::Anything, "cherry-pick: fast-forward")
            .await?;
        return Ok(0);
    }
    // The message.
    let mut message = if options.revert {
        let hex = |oid: &Oid| oid.hex();
        let subject = commit.message.trim_start_matches('\n');
        let subject = subject.lines().next().unwrap_or("");
        let mut text = if options.reference {
            let c = comment_char(repo);
            format!(
                "{c} *** SAY WHY WE ARE REVERTING ON THE TITLE LINE ***\n\nThis reverts commit "
            )
        } else if let Some(rest) = subject
            .strip_prefix("Revert \"")
            .filter(|r| !r.starts_with("Revert \""))
        {
            format!("Reapply \"{rest}\n\nThis reverts commit ")
        } else {
            format!("Revert \"{subject}\"\n\nThis reverts commit ")
        };
        let refer = async |oid: Oid| -> Res<String> {
            if !options.reference {
                return Ok(hex(&oid));
            }
            let c = repo.commit(&oid).await?;
            let date =
                crate::date::Format::parse("short")?.show(repo, c.committer.time, c.committer.zone);
            Ok(format!(
                "{} ({}, {date})",
                repo.short(&oid).await?,
                c.subject()
            ))
        };
        text.push_str(&refer(oid).await?);
        if commit.parents.len() > 1
            && let Some(parent) = parent
        {
            text.push_str(&format!(
                ", reversing\nchanges made to {}",
                refer(parent).await?
            ));
        }
        text.push_str(".\n");
        text
    } else {
        commit.message.clone()
    };
    if options.origin {
        let line = format!("(cherry picked from commit {oid})");
        message = crate::trailer::origin(repo, &message, &line)?;
    }
    let committer = repo.ident("committer")?;
    if options.signoff {
        let line = format!("Signed-off-by: {}", committer.person());
        message = crate::trailer::sign(repo, &message, &line, false)?;
    }
    let done = match &options.how {
        Some(how) => apply_by(repo, &mut index, how, &commit, parent).await,
        None => apply_change(
            repo,
            &mut index,
            oid,
            &commit,
            parent,
            options.revert,
            &options.strategy,
            "merge",
            false,
        )
        .await
        .map(Some),
    };
    let done = done.map_err(|e| failed(name, e))?;
    let label = format!("{}... {}", repo.short(&oid).await?, commit.subject());
    let Some(merged) = done.as_ref().filter(|m| m.conflicts.is_empty()) else {
        let note = match &done {
            Some(merged) if options.how.is_none() => conflict_note(repo, merged),
            _ => String::new(),
        };
        put_file(repo, "MERGE_MSG", &format!("{message}{note}")).await?;
        if !options.no_commit {
            let which = HEADS[usize::from(options.revert)];
            put_file(repo, which, &format!("{oid}\n")).await?;
        }
        repo.host
            .err(format!(
                "error: could not {} {label}\n",
                if options.revert { "revert" } else { "apply" }
            ))
            .await?;
        let help = match (options.no_commit, repo.host.var("GIT_CHERRY_PICK_HELP")) {
            (_, Some(help)) => help.to_string(),
            (true, _) => "after resolving the conflicts, mark the corrected paths\nwith 'git add <paths>' or 'git rm <paths>'".into(),
            _ => format!(
                "After resolving the conflicts, mark them with\n\"git add/rm <pathspec>\", then run\n\"git {name} --continue\".\n\
                 You can instead skip this commit with \"git {name} --skip\".\n\
                 To abort and get back to the state before \"git {name}\",\nrun \"git {name} --abort\"."
            ),
        };
        hint(repo, "mergeConflict", &help).await?;
        if repo.host.var("GIT_CHERRY_PICK_HELP").is_some() {
            drop_files(repo, &["CHERRY_PICK_HEAD"]).await?;
        }
        return Ok(1);
    };
    if options.no_commit {
        put_file(repo, "MERGE_MSG", &message).await?;
        // So upstream: the note is left for a revert, not for a pick.
        if options.revert {
            put_file(repo, HEADS[1], &format!("{oid}\n")).await?;
        }
        return Ok(0);
    }
    // A commit that does nothing.
    if Some(merged.tree) == head_tree {
        let was_empty = match parent {
            Some(parent) => repo.commit(&parent).await?.tree == commit.tree,
            None => false,
        };
        let allowed = if was_empty {
            options.allow_empty
        } else {
            options.keep_redundant
        };
        if !was_empty && options.drop_redundant {
            repo.host
                .err(format!(
                    "dropping {oid} {} -- patch contents already upstream\n",
                    commit.subject()
                ))
                .await?;
            return Ok(0);
        }
        if !allowed {
            put_file(repo, "MERGE_MSG", &message).await?;
            if !options.revert {
                put_file(repo, HEADS[0], &format!("{oid}\n")).await?;
            }
            super::status::nothing(repo, &mut Index::load(repo).await?).await?;
            if !options.revert {
                let text = super::commit::empty_pick(repo).await?;
                repo.host.err(text).await?;
            }
            return Ok(1);
        }
    }
    if options.edit == Some(true) {
        put_file(repo, "MERGE_MSG", &message).await?;
        put_file(
            repo,
            HEADS[usize::from(options.revert)],
            &format!("{oid}\n"),
        )
        .await?;
        let mut args = vec!["-e".to_string()];
        if options.keep_redundant || options.allow_empty {
            args.push("--allow-empty".into());
        }
        return in_env(repo, &[("GIT_REFLOG_ACTION", name)], async |repo| {
            crate::roomy::roomy(|| super::commit::commit(repo, &args)).await
        })
        .await;
    }
    let mode = match &options.cleanup {
        Some(mode) => cleanup_mode(repo, Some(mode), false)?,
        None if options.origin || options.signoff || options.revert => Cleanup::Whitespace,
        None => Cleanup::Verbatim,
    };
    let text = clean_message(&message, mode, &comment_char(repo));
    let author = if options.revert {
        repo.ident("author")?
    } else {
        commit.author.clone()
    };
    let reason = repo
        .host
        .var_set("GIT_REFLOG_ACTION")
        .unwrap_or(name)
        .to_string();
    let (new, commit) = record_hooked(
        repo,
        merged.tree,
        head.into_iter().collect(),
        [author, committer],
        text,
        &reason,
        |t| clean_message(t, mode, &comment_char(repo)),
    )
    .await?;
    let text = summary(
        repo,
        new,
        &commit,
        head,
        SummaryOptions {
            root: false,
            show_date: true,
        },
    )
    .await?;
    repo.host.out(text).await?;
    end_operation(repo).await?;
    Ok(0)
}

/// Run something with more variables set.
pub(crate) async fn in_env<T>(
    repo: &mut Repo,
    more: &[(&str, &str)],
    f: impl AsyncFnOnce(&mut Repo) -> Res<T>,
) -> Res<T> {
    let host = std::sync::Arc::new(repo.host.with_env(more));
    let old = std::mem::replace(&mut repo.host, host);
    let done = crate::roomy::roomy(|| f(repo)).await;
    repo.host = old;
    done
}

async fn safe(repo: &Repo) -> Res<bool> {
    let expect = file(repo, "sequencer/abort-safety")
        .await?
        .unwrap_or_default();
    Ok(Oid::parse(expect.trim()) == repo.head().await?)
}

async fn abort(repo: &mut Repo, name: &str) -> Res<i32> {
    let target = match file(repo, "sequencer/head").await? {
        Some(head) => Oid::parse(head.trim()),
        None => {
            if repo.resolve_ref(HEADS[0]).await?.is_none()
                && repo.resolve_ref(HEADS[1]).await?.is_none()
            {
                return Err(GitError::Exit {
                    code: 128,
                    message: format!(
                        "error: no cherry-pick or revert in progress\nfatal: {name} failed\n"
                    ),
                });
            }
            repo.head().await?
        }
    };
    let Some(target) = target else {
        return Err(GitError::Exit {
            code: 128,
            message: format!(
                "error: cannot abort from a branch yet to be born\nfatal: {name} failed\n"
            ),
        });
    };
    if repo
        .host
        .exists(&vfs_join(&repo.git_dir, "sequencer/head"))
        .await?
        && !safe(repo).await?
    {
        repo.host
            .err("warning: You seem to have moved HEAD. Not rewinding, check your HEAD!\n")
            .await?;
    } else {
        let args = ["--merge".to_string(), target.hex()];
        crate::roomy::roomy(|| super::checkout::reset(repo, &args)).await?;
    }
    repo.host
        .remove_all(&vfs_join(&repo.git_dir, "sequencer"))
        .await?;
    Ok(0)
}

async fn rest(repo: &Repo) -> Res<Option<Vec<Oid>>> {
    let Some(text) = file(repo, "sequencer/todo").await? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for line in text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let Some(hex) = line.split(' ').nth(1) else {
            return Err(GitError::error(128, format!("invalid line: {line}")));
        };
        out.push(repo.rev_commit(hex).await?);
    }
    Ok(Some(out))
}

async fn skip(repo: &mut Repo, options: &Options) -> Res<i32> {
    let name = options.name();
    let which = HEADS[usize::from(options.revert)];
    if repo.resolve_ref(which).await?.is_none() {
        let todo = file(repo, "sequencer/todo").await?.unwrap_or_default();
        let ours = todo.starts_with(if options.revert { "revert" } else { "pick" });
        if !ours {
            return Err(GitError::Exit {
                code: 128,
                message: format!("error: no {name} in progress\nfatal: {name} failed\n"),
            });
        }
        if !safe(repo).await? {
            return Err(GitError::Exit {
                code: 128,
                message: format!(
                    "error: there is nothing to skip\nhint: have you committed already?\nhint: try \"git {name} --continue\"\nfatal: {name} failed\n"
                ),
            });
        }
    }
    // By its id, as the log of HEAD shows.
    let mut args = vec!["--merge".to_string()];
    args.extend(repo.head().await?.map(|h| h.hex()));
    crate::roomy::roomy(|| super::checkout::reset(repo, &args)).await?;
    match rest(repo).await? {
        Some(mut todo) => {
            todo.remove(0);
            go_on(repo, options, todo, true).await
        }
        None => Ok(0),
    }
}

async fn resume(repo: &mut Repo, options: &Options) -> Res<i32> {
    let name = options.name();
    let single =
        repo.resolve_ref(HEADS[0]).await?.is_some() || repo.resolve_ref(HEADS[1]).await?.is_some();
    let todo = rest(repo).await?;
    if !single && todo.is_none() {
        return Err(GitError::Exit {
            code: 128,
            message: format!("error: no cherry-pick or revert in progress\nfatal: {name} failed\n"),
        });
    }
    if single {
        let args: Vec<String> = match options.edit {
            Some(true) => vec!["-e".into()],
            _ => vec!["--no-edit".into(), "--cleanup=strip".into()],
        };
        let code = crate::roomy::roomy(|| super::commit::commit(repo, &args)).await?;
        if code != 0 {
            return Ok(code);
        }
    }
    let Some(mut todo) = todo else {
        return Ok(0);
    };
    let index = Index::load(repo).await?;
    if index.has_conflicts()
        || !repo
            .diff_tree_index(repo.head_tree().await?, &index, &Pathspec::default())
            .await?
            .is_empty()
    {
        return Err(GitError::Exit {
            code: 128,
            message: format!(
                "error: your local changes would be overwritten by {name}.\nhint: commit your changes or stash them to proceed.\nfatal: {name} failed\n"
            ),
        });
    }
    if !todo.is_empty() {
        todo.remove(0);
    }
    go_on(repo, options, todo, true).await
}

/// `rerere` as it is without `rerere.enabled`: nothing to do.
pub(crate) async fn rerere(repo: &mut Repo, _args: &[String]) -> Res<i32> {
    if repo.config.bool("rerere.enabled") == Some(true) {
        bail!("'git rerere' is not supported");
    }
    Ok(0)
}
