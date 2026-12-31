//! `merge`.

use bashkit::vfs_join;

use super::commit::{clean_message, cleanup_mode, comment_char, end_operation};
use super::pick::{conflict_note, drop_files, file, hint, put_file, put_merged, unmerged};
use super::stash::{autostash, unstash};
use crate::args::{Unknown, parse, usage};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::index::Index;
use crate::merge::{MergeOptions, Merged};
use crate::patch::{DiffOptions, stat_text};
use crate::pathspec::Pathspec;
use crate::pretty::Style;
use crate::refs::{Expect, short};
use crate::repo::Repo;
use crate::revs::Walk;
use crate::work::Local;

struct Head {
    /// As given.
    name: String,
    oid: Oid,
    /// The tag object, if it is one.
    tag: Option<Oid>,
}

/// The numbers after a merge.
async fn stat(repo: &Repo, old: Oid, new: Oid, compact: bool) -> Res<String> {
    let changes = repo
        .diff_trees(
            Some(repo.tree_of(old).await?),
            Some(repo.tree_of(new).await?),
            &Pathspec::default(),
        )
        .await?;
    let mut options = DiffOptions::from_config(repo, false)?;
    options.renames = Some(Default::default());
    options.compact_summary = compact;
    let changes = repo.refine(changes, &options, &[]).await?;
    stat_text(repo, &changes, &options, true).await
}

/// "branch 'x'", "tag 'v1'" and so on, by kind.
async fn describe(repo: &Repo, head: &Head) -> Res<(&'static str, String)> {
    let name = &head.name;
    let full = repo.full_ref(name).await?;
    let quoted = |n: &str| format!("'{n}'");
    Ok(match full {
        Some(full) if full.starts_with("refs/heads/") => ("branch", quoted(short(&full))),
        Some(full) if full.starts_with("refs/tags/") => ("tag", quoted(short(&full))),
        Some(full) if full.starts_with("refs/remotes/") => {
            ("remote-tracking branch", quoted(short(&full)))
        }
        _ => {
            // `x~2` and `x^`: an early part of a branch.
            let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
            let base = base.strip_suffix('~').map(|b| (b, true)).or(name
                .strip_suffix('^')
                .map(|b| (b.trim_end_matches('^'), true)));
            if let Some((base, _)) = base
                && let Some(full) = repo.full_ref(base).await?
                && full.starts_with("refs/heads/")
            {
                return Ok(("branch", format!("'{base}' (early part)")));
            }
            ("commit", quoted(name))
        }
    })
}

/// "Merge branch 'x' into y"
pub(crate) fn title(repo: &Repo, what: &[(String, String, Option<String>)], into: &str) -> String {
    // Kind, name and the place it came from.
    let mut parts: Vec<String> = Vec::new();
    let mut origins: Vec<Option<String>> = Vec::new();
    for w in what {
        if !origins.contains(&w.2) {
            origins.push(w.2.clone());
        }
    }
    let mut out = String::from("Merge ");
    for origin in origins {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for (kind, name, _) in what.iter().filter(|w| w.2 == origin) {
            match groups.iter_mut().find(|g| g.0 == *kind) {
                Some(group) => group.1.push(name.clone()),
                None => groups.push((kind.clone(), vec![name.clone()])),
            }
        }
        let texts: Vec<String> = groups
            .into_iter()
            .map(|(kind, names)| {
                let plural = if names.len() < 2 {
                    ""
                } else if kind.ends_with('h') {
                    "es"
                } else {
                    "s"
                };
                let list = match &names[..] {
                    [one] => one.clone(),
                    [most @ .., last] => format!("{} and {last}", most.join(", ")),
                    [] => String::new(),
                };
                if kind.is_empty() {
                    list
                } else {
                    format!("{kind}{plural} {list}")
                }
            })
            .collect();
        let mut text = texts.join(", ");
        if let Some(origin) = origin {
            text.push_str(&format!(" of {origin}"));
        }
        parts.push(text);
    }
    out.push_str(&parts.join("; "));
    let hidden: Vec<&str> = repo.config.all("merge.suppressdest").collect();
    let quiet = match hidden.is_empty() {
        true => into == "main" || into == "master",
        false => hidden
            .iter()
            .rev()
            .take_while(|p| !p.is_empty())
            .any(|p| crate::ignore::wildmatch(p, into, true, false)),
    };
    if !quiet {
        out.push_str(&format!(" into {into}"));
    }
    out.push('\n');
    out
}

/// `--log`: subjects of what comes in.
async fn shortlog(repo: &Repo, name: &str, oid: Oid, head: Oid, max: usize) -> Res<String> {
    let mut walk = Walk::new(repo);
    walk.push(oid, false).await?;
    walk.push(head, true).await?;
    let mut subjects = Vec::new();
    while let Some(found) = walk.next().await? {
        if found.commit.parents.len() < 2 {
            subjects.push(found.commit.subject());
        }
    }
    let count = subjects.len();
    let more = if count > max {
        format!(" ({count} commits)")
    } else {
        String::new()
    };
    let mut out = format!("\n* {name}:{more}\n");
    for subject in subjects.iter().take(max) {
        out.push_str(&format!("  {subject}\n"));
    }
    if count > max {
        out.push_str("  ...\n");
    }
    Ok(out)
}

/// What `resolve` and `octopus` do: file by file, without renames, and with
/// the words of git's scripts for that. `note`: said when a file needs it.
pub(crate) async fn by_file(repo: &Repo, trees: [Oid; 3], name: &str, note: &str) -> Res<Merged> {
    let mut options = MergeOptions::from_config(repo, ["base", "HEAD", name])?;
    options.renames = None;
    let merged = repo
        .merge_trees(Some(trees[0]), trees[1], trees[2], &options)
        .await?;
    if merged.messages.is_empty() && merged.conflicts.is_empty() {
        return Ok(merged);
    }
    repo.host.out(note).await?;
    for (text, path) in merged.messages.iter().zip(&merged.about) {
        if !text.starts_with("Auto-merging ") {
            continue;
        }
        let added = merged.conflicts.get(path).is_some_and(|s| s[0].is_none());
        repo.host
            .out(match added {
                true => format!("Added {path} in both, but differently.\n"),
                false => format!("{text}\n"),
            })
            .await?;
    }
    for (path, stages) in &merged.conflicts {
        let text = match stages {
            [_, Some(_), Some(_)] => format!("ERROR: content conflict in {path}\n"),
            _ => {
                let [a, b, c] = stages.map(|s| s.map_or(String::new(), |s| s.1.hex()));
                format!("ERROR: {path}: Not handling case {a} -> {b} -> {c}\n")
            }
        };
        repo.host.err(text).await?;
    }
    if !merged.conflicts.is_empty() {
        repo.host.err("fatal: merge program failed\n").await?;
    }
    Ok(merged)
}

const NOT_MERGED: &str = "Automatic merge failed; fix conflicts and then commit the result.\n";

async fn squash_message(repo: &Repo, heads: &[Head], head: Oid) -> Res<String> {
    let mut walk = Walk::new(repo);
    for h in heads {
        walk.push(h.oid, false).await?;
    }
    walk.push(head, true).await?;
    let given = parse("log", "x", &[], Unknown::Error)?;
    let mut printer = super::log::printer(repo, Style::Medium, &given).await?;
    printer.color = false;
    let mut out = String::from("Squashed commit of the following:\n");
    while let Some(found) = walk.next().await? {
        if found.commit.parents.len() > 1 {
            continue;
        }
        out.push('\n');
        out.push_str(&printer.show(&found.oid, &found.commit, "", None).await?);
    }
    Ok(out)
}

/// The merged tree, if each file changed on one side only and none is gone.
async fn one_sided(repo: &Repo, base: Oid, ours: Oid, theirs: Oid) -> Res<Option<Oid>> {
    let (base, ours, theirs) = (
        repo.tree_of(base).await?,
        repo.tree_of(ours).await?,
        repo.tree_of(theirs).await?,
    );
    let all = Pathspec::default();
    let mut mine = std::collections::HashMap::new();
    for change in repo.diff_trees(Some(base), Some(ours), &all).await? {
        let Some(new) = change.new else {
            return Ok(None);
        };
        mine.insert(new.path.clone(), (new.mode, new.oid));
    }
    let mut edits = std::collections::BTreeMap::new();
    for change in repo.diff_trees(Some(base), Some(theirs), &all).await? {
        let Some(new) = change.new else {
            return Ok(None);
        };
        match mine.get(&new.path) {
            Some(same) if *same != (new.mode, new.oid) => return Ok(None),
            _ => drop(edits.insert(new.path, Some((new.mode, new.oid)))),
        }
    }
    repo.edit_tree(Some(ours), &edits).await
}

pub(crate) async fn merge(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let mut args = args.to_vec();
    if let Some(branch) = repo.branch().await?
        && let Some(more) = repo.config.get(&format!("branch.{branch}.mergeoptions"))
    {
        let mut all: Vec<String> = more.split_whitespace().map(str::to_string).collect();
        all.append(&mut args);
        args = all;
    }
    let spec = "n! stat summary compact-summary log? squash commit e|edit cleanup= ff ff-only! rerere-autoupdate \
        verify-signatures s|strategy= X|strategy-option= m|message= F|file= into-name= v|verbose q|quiet abort! quit! \
        continue! allow-unrelated-histories progress S|gpg-sign? autostash overwrite-ignore signoff verify no-verify!";
    let given = parse("merge", spec, &args, Unknown::Error)?;
    let quiet = given.last_of(&["quiet", "verbose"]) == Some("quiet");
    let merging = file(repo, "MERGE_HEAD").await?;
    if let Some(action) = ["abort", "quit", "continue"]
        .into_iter()
        .find(|a| given.has(a))
    {
        if !given.args.is_empty() || given.given.len() > 1 && action != "continue" {
            return Err(usage(
                "merge",
                &format!("fatal: --{action} expects no arguments\n\n"),
            ));
        }
        match (action, merging.is_some()) {
            ("abort", false) => bail!("There is no merge to abort (MERGE_HEAD missing)."),
            ("abort", true) => {
                let saved = file(repo, "MERGE_AUTOSTASH").await?;
                let args = ["--merge".to_string()];
                crate::roomy::roomy(|| super::checkout::reset(repo, &args)).await?;
                if let Some(oid) = saved.and_then(|s| Oid::parse(s.trim())) {
                    drop_files(repo, &["MERGE_AUTOSTASH"]).await?;
                    unstash(repo, oid, true).await?;
                }
            }
            ("quit", _) => {
                end_operation(repo).await?;
                if let Some(oid) = file(repo, "MERGE_AUTOSTASH")
                    .await?
                    .and_then(|s| Oid::parse(s.trim()))
                {
                    drop_files(repo, &["MERGE_AUTOSTASH"]).await?;
                    unstash(repo, oid, false).await?;
                }
            }
            ("continue", false) => bail!("There is no merge in progress (MERGE_HEAD missing)."),
            _ => return crate::roomy::roomy(|| super::commit::commit(repo, &[])).await,
        }
        return Ok(0);
    }
    let strategy = match &given.values("strategy")[..] {
        [] => None,
        [one] => Some(one.clone()),
        _ => bail!("only one merge strategy is supported"),
    };
    let known = ["ort", "recursive", "resolve", "ours", "octopus", "subtree"];
    if let Some(name) = &strategy
        && !known.contains(&name.as_str())
    {
        return Err(GitError::Exit {
            code: 1,
            message: format!(
                "Could not find merge strategy '{name}'.\nAvailable strategies are: octopus ours recursive resolve subtree.\n"
            ),
        });
    }
    if strategy.as_deref() == Some("subtree") {
        bail!("merge strategy 'subtree' is not supported");
    }
    let mut from_file = None;
    if let Some(name) = given.value("file") {
        let bytes = match name {
            "-" => repo.host.read_stdin().await?,
            path => match repo.host.read_opt(&repo.host.resolve(path)).await? {
                Some(bytes) => bytes,
                None => {
                    return Err(GitError::error(
                        129,
                        format!("could not read file '{name}'"),
                    ));
                }
            },
        };
        from_file = Some(crate::object::text(&bytes));
    }
    let mut index = Index::load(repo).await?;
    if index.has_conflicts() {
        return Err(unmerged(repo, "Merging").await?);
    }
    let advice = if repo.config.bool("advice.resolveconflict") != Some(false) {
        "\nPlease, commit your changes before you merge."
    } else {
        ""
    };
    if merging.is_some() {
        bail!("You have not concluded your merge (MERGE_HEAD exists).{advice}");
    }
    if repo.resolve_ref("CHERRY_PICK_HEAD").await?.is_some() {
        bail!("You have not concluded your cherry-pick (CHERRY_PICK_HEAD exists).{advice}");
    }
    if given.has("gpg-sign") || given.has("verify-signatures") {
        bail!("signatures are not supported");
    }
    let ff = match given.last_of(&["ff", "no-ff", "ff-only"]) {
        Some(ff) => ff.to_string(),
        None => match repo.config.get("merge.ff") {
            Some("only") => "ff-only".into(),
            Some(v) if crate::config::parse_bool(v) == Some(false) => "no-ff".into(),
            _ => "ff".into(),
        },
    };
    let squash = given.has("squash");
    if squash && given.last_of(&["ff", "no-ff", "ff-only"]) == Some("no-ff") {
        bail!("options '--squash' and '--no-ff.' cannot be used together");
    }
    if squash && given.flag("commit") == Some(true) {
        bail!("options '--squash' and '--commit.' cannot be used together");
    }
    let commit_it = !squash && given.flag("commit") != Some(false);
    let head = repo.head().await?;
    let mut names = given.args.clone();
    if names.is_empty() {
        if repo.config.bool("merge.defaulttoupstream") == Some(false) {
            bail!("No commit specified and merge.defaultToUpstream not set.");
        }
        let Some(branch) = repo.branch().await? else {
            bail!("No current branch.");
        };
        if repo
            .config
            .get(&format!("branch.{branch}.remote"))
            .is_none()
        {
            bail!("No remote for the current branch.");
        }
        match repo.upstream_of(&branch).await {
            Ok(Some(full)) => names.push(short(&full).to_string()),
            Ok(None) => bail!("No default upstream defined for the current branch."),
            Err(e) => return Err(e),
        }
    }
    let mut heads: Vec<Head> = Vec::new();
    let mut fetched: Vec<(String, String, Option<String>)> = Vec::new();
    if names == ["FETCH_HEAD"] {
        let Some(text) = file(repo, "FETCH_HEAD").await? else {
            bail!("could not open '.git/FETCH_HEAD' for reading: No such file or directory");
        };
        for line in text.lines() {
            let mut parts = line.splitn(3, '\t');
            let (Some(hex), Some(""), Some(what)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Some(oid) = Oid::parse(hex) else {
                bail!("not something we can merge in .git/FETCH_HEAD: {line}");
            };
            let (what, origin) = match what.rsplit_once(" of ") {
                Some((w, o)) => (w, Some(o.to_string())),
                None if what.starts_with('\'') || what.contains(' ') => (what, None),
                None => ("", Some(what.to_string())),
            };
            let (kind, name) = match what.find('\'') {
                Some(at) => (what[..at].trim_end(), &what[at..]),
                None => ("", if what.is_empty() { "HEAD" } else { what }),
            };
            match (what, &origin) {
                ("", Some(o)) => fetched.push((String::new(), o.clone(), None)),
                _ => fetched.push((kind.into(), name.into(), origin)),
            }
            heads.push(Head {
                name: name.trim_matches('\'').into(),
                oid: repo.peel_commit(oid).await?,
                tag: (repo.peel(oid).await? != oid).then_some(oid),
            });
        }
        if heads.is_empty() {
            bail!("no head to merge in FETCH_HEAD");
        }
    } else {
        for name in &names {
            let found = repo.try_rev(name).await?;
            let oid = match found {
                Some(oid) => repo.peel_commit(oid).await.ok(),
                None => None,
            };
            let (Some(oid), Some(object)) = (oid, found) else {
                let mut text = format!("merge: {name} - not something we can merge\n");
                let near: Vec<String> = repo
                    .list_refs("refs/remotes/")
                    .await?
                    .into_iter()
                    .filter(|(full, _)| full.ends_with(&format!("/{name}")))
                    .map(|(full, _)| format!("\t{}\n", short(&full)))
                    .collect();
                if !near.is_empty() {
                    text.push_str(&format!(
                        "\nDid you mean {}?\n{}",
                        if near.len() == 1 {
                            "this"
                        } else {
                            "one of these"
                        },
                        near.concat()
                    ));
                }
                return Err(GitError::Exit {
                    code: 1,
                    message: text,
                });
            };
            heads.push(Head {
                name: name.clone(),
                oid,
                tag: (repo.peel(object).await? != object).then_some(object),
            });
        }
    }
    let shown = names.join(" ");
    let mut action = match repo.host.var_set("GIT_REFLOG_ACTION") {
        Some(action) => action.to_string(),
        None => format!("merge {shown}"),
    };
    let Some(head) = head else {
        if squash {
            bail!("Squash commit into empty head not supported yet");
        }
        if ff == "no-ff" {
            bail!("Non-fast-forward commit does not make sense into an empty head");
        }
        let [one] = &heads[..] else {
            bail!("Can merge only exactly one commit into empty head");
        };
        let tree = repo.commit(&one.oid).await?.tree;
        repo.switch_tree(&mut index, None, Some(tree), Local::Keep, "merge")
            .await?;
        index.save(repo).await?;
        repo.update_ref("HEAD", one.oid, Expect::Missing, "initial pull")
            .await?;
        return Ok(0);
    };
    let show_stat = match given.last_of(&[
        "n",
        "stat",
        "no-stat",
        "summary",
        "no-summary",
        "compact-summary",
    ]) {
        Some("stat" | "summary" | "compact-summary") => true,
        Some(_) => false,
        None => repo.config.bool("merge.stat") != Some(false),
    };
    let compact = given.has("compact-summary") || repo.config.get("merge.stat") == Some("compact");
    // Drop heads that others contain.
    if heads.len() > 1 {
        let mut keep: Vec<Head> = Vec::new();
        let all: Vec<Oid> = heads.iter().map(|h| h.oid).collect();
        for (n, h) in heads.into_iter().enumerate() {
            let mut covered = repo.is_ancestor(h.oid, head).await?;
            for (m, other) in all.iter().enumerate() {
                covered |=
                    m != n && (*other != h.oid || m < n) && repo.is_ancestor(h.oid, *other).await?;
            }
            if !covered {
                keep.push(h);
            }
        }
        heads = keep;
        if repo.host.var_set("GIT_REFLOG_ACTION").is_none() {
            let names: Vec<&str> = heads.iter().map(|h| h.name.as_str()).collect();
            action = format!("merge {}", names.join(" "));
        }
    }
    let up_to_date =
        heads.is_empty() || heads.len() == 1 && repo.is_ancestor(heads[0].oid, head).await?;
    if up_to_date {
        if !quiet {
            repo.host
                .out(if squash {
                    "Already up to date. (nothing to squash)\n"
                } else {
                    "Already up to date.\n"
                })
                .await?;
        }
        return Ok(0);
    }
    let bases = repo
        .merge_bases(head, &heads.iter().map(|h| h.oid).collect::<Vec<_>>())
        .await?;
    if bases.is_empty() && !given.has("allow-unrelated-histories") {
        bail!("refusing to merge unrelated histories");
    }
    put_file(repo, "ORIG_HEAD", &format!("{head}\n")).await?;
    let stash_first = given
        .flag("autostash")
        .or(repo.config.bool("merge.autostash"))
        .unwrap_or(false);
    let edit = given.flag("edit").unwrap_or(false);
    let into = match given.value("into-name") {
        Some(name) => name.to_string(),
        None => repo.branch().await?.unwrap_or("HEAD".into()),
    };
    // Fast-forward.
    if heads.len() == 1 && ff != "no-ff" && bases == [head] {
        let new = heads[0].oid;
        if !quiet {
            repo.host
                .out(format!(
                    "Updating {}..{}\n",
                    repo.short(&head).await?,
                    repo.short(&new).await?
                ))
                .await?;
        }
        let saved = if stash_first {
            autostash(repo).await?
        } else {
            None
        };
        index = Index::load(repo).await?;
        let (a, b) = (
            repo.commit(&head).await?.tree,
            repo.commit(&new).await?.tree,
        );
        if let Err(e) = repo
            .switch_tree(&mut index, Some(a), Some(b), Local::Keep, "merge")
            .await
        {
            if let Some(oid) = saved {
                unstash(repo, oid, true).await?;
            }
            return Err(e);
        }
        index.save(repo).await?;
        if squash {
            let text = squash_message(repo, &heads, head).await?;
            put_file(repo, "SQUASH_MSG", &text).await?;
            if !quiet {
                repo.host
                    .out("Fast-forward\nSquash commit -- not updating HEAD\n")
                    .await?;
            }
        } else {
            let note = if given.has("message") || given.has("file") {
                " (no commit created; -m option ignored)"
            } else {
                ""
            };
            if !quiet {
                repo.host.out(format!("Fast-forward{note}\n")).await?;
            }
            repo.update_ref(
                "HEAD",
                new,
                Expect::Value(head),
                &format!("{action}: Fast-forward"),
            )
            .await?;
        }
        if show_stat && !quiet {
            repo.host.out(stat(repo, head, new, compact).await?).await?;
        }
        repo.host
            .hook(repo, "post-merge", &[if squash { "1" } else { "0" }])
            .await?;
        if let Some(oid) = saved {
            unstash(repo, oid, true).await?;
        }
        return Ok(0);
    }
    if ff == "ff-only" {
        hint(repo, "diverging", "Diverging branches can't be fast-forwarded, you need to either:\n\n\tgit merge --no-ff\n\nor:\n\n\tgit rebase\n").await?;
        bail!("Not possible to fast-forward, aborting.");
    }
    // The message.
    let mut message = given.values("message").join("\n\n");
    let has_message = given.has("message") || given.has("file");
    if let Some(text) = from_file {
        message = text;
    }
    if has_message && !message.is_empty() && !message.ends_with('\n') {
        message.push('\n');
    }
    if !has_message {
        let mut what = fetched.clone();
        if what.is_empty() {
            for h in &heads {
                let (kind, name) = describe(repo, h).await?;
                what.push((kind.to_string(), name, None));
            }
        }
        message = title(repo, &what, &into);
        for h in &heads {
            if let Some(tag) = h.tag
                && let Ok(tag) = repo.odb.tag(&tag).await
            {
                let text = tag
                    .message
                    .split("-----BEGIN ")
                    .next()
                    .unwrap_or("")
                    .trim_end();
                if !text.is_empty() {
                    message.push_str(&format!("\n{text}\n"));
                }
            }
        }
    }
    let log = match given
        .given
        .iter()
        .rev()
        .find(|g| g.0 == "log" || g.0 == "no-log")
    {
        Some((n, _)) if n == "no-log" => 0,
        Some((_, Some(n))) => n.parse().unwrap_or(20),
        Some(_) => 20,
        None => match repo.config.get("merge.log") {
            Some(v) => crate::config::parse_int(v)
                .map(|n| n.max(0) as usize)
                .unwrap_or(if crate::config::parse_bool(v) == Some(true) {
                    20
                } else {
                    0
                }),
            None => 0,
        },
    };
    if log > 0 {
        for h in &heads {
            let (_, name) = describe(repo, h).await?;
            message.push_str(&shortlog(repo, name.trim_matches('\''), h.oid, head, log).await?);
        }
    }
    let committer = repo.ident("committer")?;
    if given.has("signoff") {
        let line = format!("Signed-off-by: {}", committer.person());
        message = crate::trailer::sign(repo, &message, &line, true)?;
    }
    let saved = if stash_first {
        autostash(repo).await?
    } else {
        None
    };
    index = Index::load(repo).await?;
    let head_tree = repo.commit(&head).await?.tree;
    let staged = repo
        .diff_tree_index(Some(head_tree), &index, &Pathspec::default())
        .await?;
    let strategy = match strategy {
        Some(one) => one,
        None if heads.len() > 1 => "octopus".to_string(),
        None => "ort".to_string(),
    };
    // An octopus leaves the old head out when a new one contains it.
    let mut contained = false;
    if heads.len() > 1 && ff != "no-ff" {
        for h in &heads {
            contained |= repo.is_ancestor(head, h.oid).await?;
        }
    }
    let parents: Vec<Oid> = std::iter::once(head)
        .filter(|_| !contained)
        .chain(heads.iter().map(|h| h.oid))
        .collect();
    let failed = |text: String| GitError::Exit {
        code: 2,
        message: format!("{text}Merge with strategy {strategy} failed.\n"),
    };
    if !staged.is_empty() && strategy != "ours" {
        let list: Vec<&str> = staged.iter().map(|c| c.path()).collect();
        if let Some(oid) = saved {
            unstash(repo, oid, true).await?;
        }
        return Err(failed(format!(
            "error: Your local changes to the following files would be overwritten by merge:\n  {}\n",
            list.join(" ")
        )));
    }
    let mut tree = head_tree;
    let mut conflicts = None;
    let mut how = format!("Merge made by the '{strategy}' strategy.");
    let mut trivial = None;
    let mut stuck = false;
    if let ([one], [base], "octopus" | "resolve") = (&heads[..], &bases[..], &*strategy) {
        repo.host
            .out("Trying really trivial in-index merge...\n")
            .await?;
        trivial = one_sided(repo, *base, head, one.oid).await?;
        if trivial.is_none() {
            repo.host.out("Nope.\n").await?;
            repo.host
                .err("error: Merge requires file-level merging\n")
                .await?;
        }
        if strategy == "octopus" && trivial.is_none() {
            return Err(failed(String::new()));
        }
    }
    if strategy == "ours" {
    } else if let Some(merged) = trivial {
        tree = merged;
        repo.switch_tree(
            &mut index,
            Some(head_tree),
            Some(tree),
            Local::Keep,
            "merge",
        )
        .await?;
        repo.host.out("Wonderful.\n").await?;
        how = "In-index merge".into();
    } else if heads.len() > 1 {
        // One after the other; a conflict ends it.
        let mut done = vec![head];
        let mut fast = true;
        let last = heads.len() - 1;
        for (n, h) in heads.iter().enumerate() {
            let mut skip = false;
            for d in &done {
                skip |= repo.is_ancestor(h.oid, *d).await?;
            }
            if skip {
                repo.host
                    .out(format!("Already up to date with {}\n", h.name))
                    .await?;
                continue;
            }
            let bases = repo.merge_bases(h.oid, &done).await?;
            if bases.is_empty() {
                // Also with `--allow-unrelated-histories`, as in git's script.
                repo.host
                    .err(format!("Unable to find common commit with {}\n", h.name))
                    .await?;
                stuck = true;
                break;
            }
            let theirs = repo.commit(&h.oid).await?.tree;
            if fast && bases == done {
                repo.host
                    .out(format!("Fast-forwarding to: {}\n", h.name))
                    .await?;
                (tree, done) = (theirs, vec![h.oid]);
                continue;
            }
            fast = false;
            repo.host
                .out(format!("Trying simple merge with {}\n", h.name))
                .await?;
            let base = repo.commit(&bases[0]).await?.tree;
            let merged = by_file(
                repo,
                [base, tree, theirs],
                &h.name,
                "Simple merge did not work, trying automatic merge.\n",
            )
            .await?;
            if !merged.conflicts.is_empty() {
                if n < last {
                    repo.host
                        .out("Automated merge did not work.\nShould not be doing an octopus.\n")
                        .await?;
                    return Err(failed(String::new()));
                }
                put_merged(repo, &mut index, head_tree, &merged, "merge").await?;
                index.save(repo).await?;
                stuck = true;
            }
            tree = merged.tree;
            done.push(h.oid);
        }
        if !stuck {
            repo.switch_tree(
                &mut index,
                Some(head_tree),
                Some(tree),
                Local::Keep,
                "merge",
            )
            .await
            .map_err(|e| match e {
                GitError::Exit { message, .. } => failed(message),
                e => e,
            })?;
        }
    } else {
        let h = &heads[0];
        let mut options = MergeOptions::from_config(repo, ["base", "HEAD", &h.name])?;
        for option in given.values("strategy-option") {
            options.strategy(&option)?;
        }
        let merged = match (&*strategy, &bases[..]) {
            ("resolve", [base]) => {
                let trees = [
                    repo.commit(base).await?.tree,
                    head_tree,
                    repo.commit(&h.oid).await?.tree,
                ];
                repo.host.out("Trying simple merge.\n").await?;
                let note = "Simple merge failed, trying Automatic merge.\n";
                let mut merged = by_file(repo, trees, &h.name, note).await?;
                merged.messages.clear();
                merged
            }
            _ => repo.merge_commits(head, h.oid, &options).await?,
        };
        let put = put_merged(repo, &mut index, head_tree, &merged, "merge").await;
        for message in &merged.messages {
            if put.is_ok() {
                repo.host.out(format!("{message}\n")).await?;
            }
        }
        if put.is_ok()
            && let Some(hint) = merged.submodule_hint(repo)
        {
            repo.host.err(hint).await?;
        }
        if let Err(e) = put {
            if let Some(oid) = saved {
                unstash(repo, oid, true).await?;
            }
            return Err(match e {
                GitError::Exit { message, .. } => failed(message),
                e => e,
            });
        }
        tree = merged.tree;
        if !merged.conflicts.is_empty() {
            conflicts = Some(merged);
        }
    }
    index.save(repo).await?;
    let state = async |repo: &Repo, message: &str| -> Res<()> {
        if squash {
            put_file(
                repo,
                "SQUASH_MSG",
                &squash_message(repo, &heads, head).await?,
            )
            .await?;
            if !quiet {
                repo.host
                    .out("Squash commit -- not updating HEAD\n")
                    .await?;
            }
            return Ok(());
        }
        let list: String = heads
            .iter()
            .map(|h| format!("{}\n", h.tag.unwrap_or(h.oid)))
            .collect();
        put_file(repo, "MERGE_HEAD", &list).await?;
        put_file(repo, "MERGE_MSG", message).await?;
        put_file(repo, "MERGE_MODE", if ff == "no-ff" { "no-ff" } else { "" }).await?;
        if let Some(oid) = saved {
            put_file(repo, "MERGE_AUTOSTASH", &format!("{oid}\n")).await?;
        }
        Ok(())
    };
    if let Some(merged) = conflicts {
        state(repo, &format!("{message}{}", conflict_note(repo, &merged))).await?;
        if squash {
            let text = file(repo, "SQUASH_MSG").await?.unwrap_or_default();
            put_file(repo, "SQUASH_MSG", &text).await?;
            put_file(repo, "MERGE_MSG", &conflict_note(repo, &merged)).await?;
        }
        repo.host.out(NOT_MERGED).await?;
        return Ok(1);
    }
    if stuck {
        state(repo, &message).await?;
        repo.host.out(NOT_MERGED).await?;
        return Ok(1);
    }
    if !commit_it {
        state(repo, &message).await?;
        repo.host
            .err("Automatic merge went well; stopped before committing as requested\n")
            .await?;
        if squash {
            repo.host.hook(repo, "post-merge", &["1"]).await?;
        }
        return Ok(0);
    }
    let verify = !given.has("no-verify") && given.flag("verify") != Some(false);
    if verify && repo.host.hook(repo, "pre-merge-commit", &[]).await? != 0 {
        state(repo, &message).await?;
        repo.host
            .err("Not committing merge; use 'git commit' to complete the merge.\n")
            .await?;
        return Ok(1);
    }
    let path = vfs_join(&repo.git_dir, "MERGE_MSG");
    let shown_path = path.display().to_string();
    let c = comment_char(repo);
    let mode = cleanup_mode(
        repo,
        given.value("cleanup").or(repo.config.get("commit.cleanup")),
        edit,
    )?;
    if edit {
        message.push_str(&format!(
            "{c} Please enter a commit message to explain why this merge is necessary,\n\
             {c} especially if it merges an updated upstream into a topic branch.\n{c}\n\
             {c} Lines starting with '{c}' will be ignored, and an empty message aborts\n{c} the commit.\n"
        ));
    }
    put_file(repo, "MERGE_MSG", &message).await?;
    repo.host
        .hook(repo, "prepare-commit-msg", &[&shown_path, "merge"])
        .await?;
    if edit {
        state(repo, &message).await?;
        repo.host.edit(repo, &path).await?;
    }
    if verify && repo.host.hook(repo, "commit-msg", &[&shown_path]).await? != 0 {
        state(repo, &message).await?;
        return Ok(1);
    }
    message = clean_message(
        &file(repo, "MERGE_MSG").await?.unwrap_or_default(),
        mode,
        &c,
    );
    if message.trim().is_empty() {
        repo.host.err("error: Empty commit message.\nNot committing merge; use 'git commit' to complete the merge.\n").await?;
        return Ok(1);
    }
    let author = repo.ident("author")?;
    // The log says how, not what.
    let commit = crate::object::Commit {
        tree,
        parents,
        author,
        committer,
        extra: Vec::new(),
        message,
    };
    let new = repo.write_commit(&commit).await?;
    repo.update_ref(
        "HEAD",
        new,
        Expect::Value(head),
        &format!("{action}: {how}"),
    )
    .await?;
    end_operation(repo).await?;
    if !quiet {
        repo.host.out(format!("{how}\n")).await?;
        if show_stat {
            repo.host.out(stat(repo, head, new, compact).await?).await?;
        }
    }
    repo.host.hook(repo, "post-merge", &["0"]).await?;
    if let Some(oid) = saved {
        unstash(repo, oid, true).await?;
    }
    Ok(0)
}
