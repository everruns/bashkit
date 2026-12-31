//! `diff` and its plumbing.

use std::sync::{Arc, LazyLock};

use super::revargs::{RevArgs, Role};
use crate::args::{Parsed, Spec, Unknown, parse, usage};
use crate::combine::combined;
use crate::diff::{Change, Side, Source, Status, entry_side, list_tree};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::Host;
use crate::index::{INTENT, Index};
use crate::object::{Kind, MODE_FILE};
use crate::patch::{DIFF_OPTIONS, DiffOptions};
use crate::pathspec::Pathspec;
use crate::repo::{Globals, Repo};

static DIFF: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{DIFF_OPTIONS} {} cached! staged! merge-base! no-index! 0! 1|base! 2|ours! 3|theirs! c! cc! combined-all-paths! q! no-walk?!",
        super::revargs::REV_OPTIONS
    )
});
static TREE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{DIFF_OPTIONS} {} r! t! m! c! cc! root! stdin! pretty? format= v! no-commit-id! merge-base! cached! 0! 1! 2! 3! q! always! combined-all-paths!",
        super::revargs::REV_OPTIONS.replace("stdin!", "")
    )
});

fn read_options(command: &str, spec: Spec, args: &[String]) -> Res<Parsed> {
    parse(command, spec, args, Unknown::Error).map_err(|e| match e {
        // `diff` names the option as it was given.
        GitError::Exit { code: 129, message } if message.starts_with("error: unknown option `") => {
            let name = message.split(['`', '\'']).nth(1).unwrap_or("").to_string();
            let given = args
                .iter()
                .find(|a| a.trim_start_matches('-') == name)
                .cloned()
                .unwrap_or(name);
            crate::args::usage(command, &format!("error: invalid option: {given}\n"))
        }
        e => e,
    })
}

/// Options for `diff`-like commands that print a patch unless told otherwise.
pub(crate) fn options(repo: &Repo, given: &Parsed) -> Res<DiffOptions> {
    let mut options = DiffOptions::from_config(repo, false)?;
    options.apply(repo, given)?;
    if !options.formats.set {
        options.formats.patch = true;
        if repo.config.get("diff.statnamewidth").is_some() {
            options.stat_name_width = repo
                .config
                .int("diff.statnamewidth")
                .map(|n| n.max(0) as usize);
        }
    }
    Ok(options)
}

/// Print changes and give the exit code. Conflicts become combined diffs of
/// both sides and the working tree.
async fn finish(
    repo: &Repo,
    changes: Vec<Change>,
    options: &DiffOptions,
    index: Option<&Index>,
    unchanged: &[Side],
    raw_abbrev: bool,
) -> Res<i32> {
    let changes = repo.refine(changes, options, unchanged).await?;
    if options.quiet {
        return Ok(i32::from(real(repo, &changes, options).await?));
    }
    let code = show(repo, changes, options, index, raw_abbrev).await?;
    match repo.rename_limit.load(std::sync::atomic::Ordering::Relaxed) {
        0 => {}
        wanted => {
            repo.host
                .err(format!(
                    "warning: exhaustive rename detection was skipped due to too many files.\n\
                     warning: you may want to set your diff.renameLimit variable to at least \
                     {wanted} and retry the command.\n"
                ))
                .await?;
        }
    }
    Ok(code)
}

async fn show(
    repo: &Repo,
    changes: Vec<Change>,
    options: &DiffOptions,
    index: Option<&Index>,
    raw_abbrev: bool,
) -> Res<i32> {
    let mut problem = false;
    let conflicts = index.is_some()
        && options.formats.patch
        && changes.iter().any(|c| c.status == Status::Unmerged);
    if conflicts {
        let mut rest = options.clone();
        rest.formats.patch = false;
        if rest.formats.any() {
            problem |= repo.print_changes(&changes, &rest, raw_abbrev).await?;
            repo.host.out("\n").await?;
        }
        let mut told = "";
        for change in &changes {
            if change.path() == told {
                continue;
            }
            let sides = index.map(|i| [i.stage(change.path(), 2), i.stage(change.path(), 3)]);
            let patch = match (change.status, sides, &change.new) {
                (Status::Unmerged, Some([Some(ours), Some(theirs)]), Some(new)) => {
                    told = change.path();
                    let parents = [Some(entry_side(ours)), Some(entry_side(theirs))];
                    combined(
                        repo,
                        change.path(),
                        &parents,
                        Some(new),
                        options,
                        options.dense,
                    )
                    .await?
                }
                _ => repo.patch(change, options).await?,
            };
            repo.host.out(patch).await?;
        }
    } else {
        problem |= repo.print_changes(&changes, options, raw_abbrev).await?;
    }
    if options.formats.check {
        let differs = options.exit_code && !changes.is_empty();
        return Ok(if problem { 2 } else { 0 } | i32::from(differs));
    }
    if options.exit_code {
        return Ok(i32::from(real(repo, &changes, options).await?));
    }
    Ok(0)
}

/// Whether anything is left when whitespace that does not count is left out.
async fn real(repo: &Repo, changes: &[Change], options: &DiffOptions) -> Res<bool> {
    let ws = options.lines.whitespace;
    if !(ws.all || ws.amount || ws.at_eol || ws.cr_at_eol || ws.blank_lines) {
        return Ok(!changes.is_empty());
    }
    for change in changes {
        if change.status != Status::Modified {
            return Ok(true);
        }
        let compared = repo.compare_sides(change, options).await?;
        if compared.binary || !compared.edits.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Files of a side that did not change, as sources for `-C -C`.
async fn all_files(repo: &Repo, tree: Option<Oid>, options: &DiffOptions) -> Res<Vec<Side>> {
    match (options.renames, tree) {
        (Some(r), Some(tree)) if r.harder => list_tree(repo, tree, "").await,
        _ => Ok(Vec::new()),
    }
}

pub(crate) async fn diff(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = read_options("diff", &DIFF, args)?;
    if given.has("no-index") {
        return no_index(&repo.host.clone(), args, &repo.globals).await;
    }
    let repo = &*repo;
    let mut options = options(repo, &given)?;
    options.dense = given.last_of(&["c", "cc"]) != Some("c");
    options.strict_begin = true;
    let Some(file) = given.value("output") else {
        return compare(repo, &given, options).await;
    };
    options.color &= given.value("color") == Some("always") || given.has("color");
    repo.host.capture();
    let code = compare(repo, &given, options).await;
    let text = repo.host.end_capture();
    repo.host.write(&repo.host.resolve(file), &text).await?;
    code
}

async fn compare(repo: &Repo, given: &Parsed, mut options: DiffOptions) -> Res<i32> {
    let mut revs = RevArgs::read(repo, given).await?;
    let spec = repo.pathspec(&revs.paths)?;
    let cached = given.has("cached") || given.has("staged");
    let stage = given
        .last_of(&["0", "base", "ours", "theirs"])
        .map(|s| match s {
            "base" => 1,
            "ours" => 2,
            "theirs" => 3,
            _ => 0,
        });
    if given.has("merge-base") && !revs.revs.is_empty() {
        let two = match revs.revs.get(1) {
            Some(rev) => rev.oid,
            None => match repo.head().await? {
                Some(head) => head,
                None => bail!("no merge base found"),
            },
        };
        let two = repo.peel_commit(two).await?;
        let one = repo.peel_commit(revs.revs[0].oid).await?;
        match repo.merge_bases(one, &[two]).await?[..] {
            [base] => revs.revs[0].oid = base,
            [] => bail!("no merge base found"),
            _ => bail!("multiple merge bases found"),
        }
    }
    if cached {
        if revs.revs.len() > 1 {
            return Err(usage("diff", ""));
        }
        let index = Index::load(repo).await?;
        let tree = match revs.revs.first() {
            Some(rev) => Some(repo.tree_of(rev.oid).await?),
            None => repo.head_tree().await?,
        };
        options.name_sides("c/", "i/");
        let changes = repo.diff_tree_index(tree, &index, &spec).await?;
        let more = all_files(repo, tree, &options).await?;
        return finish(repo, changes, &options, None, &more, true).await;
    }
    // Blobs compare as files of the names that were given.
    let mut kinds = Vec::new();
    for rev in &revs.revs {
        kinds.push(repo.odb.header(&rev.oid).await?.map(|h| h.0));
    }
    let blob = |rev: &super::revargs::Rev| {
        let path = rev
            .name
            .split_once(':')
            .map(|p| p.1)
            .filter(|p| !p.is_empty());
        let path = path.map_or_else(|| rev.oid.hex(), |p| p.trim_start_matches("./").to_string());
        Side::object(&path, MODE_FILE, rev.oid)
    };
    if stage.is_some() && !revs.revs.is_empty() {
        return Err(usage("diff", ""));
    }
    match (&revs.revs[..], &kinds[..]) {
        ([], _) => {
            options.name_sides("i/", "w/");
            let mut index = Index::load(repo).await?;
            if let Some(stage) = stage.filter(|s| *s > 0) {
                let changes = repo.diff_index_work(&mut index, &spec).await?;
                return finish(
                    repo,
                    unfold(changes, &index, stage),
                    &options,
                    None,
                    &[],
                    true,
                )
                .await;
            }
            let changes = repo.diff_index_work(&mut index, &spec).await?;
            let mut changes = unfold(changes, &index, 2);
            if given.last_of(&["ita-visible-in-index", "ita-invisible-in-index"])
                == Some("ita-visible-in-index")
            {
                // What is only planned is there with nothing in it.
                for change in &mut changes {
                    let entry = index.get(change.path()).filter(|e| e.has(INTENT));
                    if let Some(entry) = entry.filter(|_| change.old.is_none()) {
                        *change = Change::new(Some(entry_side(entry)), change.new.take());
                    }
                }
            }
            let more = match options.renames {
                Some(r) if r.harder => index.entries.iter().map(entry_side).collect(),
                _ => Vec::new(),
            };
            let code = finish(repo, changes, &options, Some(&index), &more, true).await?;
            if index.refreshed && !repo.globals.no_optional_locks {
                let _ = index.save(repo).await;
            }
            Ok(code)
        }
        ([one], [Some(Kind::Blob)]) => {
            // A blob against a file.
            let Some(path) = revs.paths.first() else {
                return Err(usage("diff", ""));
            };
            let path = repo.repo_path(path)?;
            let Some(meta) = repo.work_stat(&path).await? else {
                bail!("failed to stat '{path}': No such file or directory");
            };
            options.name_sides("o/", "w/");
            let mode = crate::work::mode_of(&meta, repo.keeps(), None);
            let mut old = blob(one);
            old.mode = mode;
            let new = Side {
                path,
                mode,
                oid: Oid::ZERO,
                source: Source::WorkFile,
            };
            finish(
                repo,
                vec![Change::new(Some(old), Some(new))],
                &options,
                None,
                &[],
                true,
            )
            .await
        }
        ([one, two], [Some(Kind::Blob), Some(Kind::Blob)]) => {
            let changes = if one.oid == two.oid {
                Vec::new()
            } else {
                vec![Change::new(Some(blob(one)), Some(blob(two)))]
            };
            finish(
                repo,
                changes,
                &DiffOptions {
                    renames: None,
                    ..options
                },
                None,
                &[],
                true,
            )
            .await
        }
        (_, kinds) if kinds.contains(&Some(Kind::Blob)) => Err(usage("diff", "")),
        ([one], _) => {
            options.name_sides("c/", "w/");
            let mut index = Index::load(repo).await?;
            let tree = repo.tree_of(one.oid).await?;
            let changes = repo.diff_tree_work(Some(tree), &mut index, &spec).await?;
            let more = all_files(repo, Some(tree), &options).await?;
            finish(repo, changes, &options, None, &more, true).await
        }
        (all, _) => {
            let base: Vec<_> = all.iter().filter(|r| r.role == Role::Base).collect();
            let rest: Vec<_> = all.iter().filter(|r| r.role != Role::Base).collect();
            let (old, new) = if all.iter().any(|r| r.role == Role::Left) {
                let [_, new] = rest[..] else {
                    return Err(usage("diff", ""));
                };
                let Some(old) = base.first() else {
                    bail!("{}...{}: no merge base", rest[0].name, rest[1].name);
                };
                if base.len() > 1 {
                    let (a, b) = (&rest[0].name, &rest[1].name);
                    repo.host
                        .err(format!(
                            "warning: {a}...{b}: multiple merge bases, using {}\n",
                            old.oid
                        ))
                        .await?;
                }
                (old.oid, new.oid)
            } else if let [a, b] = rest[..] {
                // `git diff b ^a` is `git diff a..b`.
                if b.role == Role::Hidden && a.role != Role::Hidden {
                    (b.oid, a.oid)
                } else {
                    (a.oid, b.oid)
                }
            } else {
                return many(
                    repo,
                    &rest.iter().map(|r| r.oid).collect::<Vec<_>>(),
                    &spec,
                    &options,
                )
                .await;
            };
            let (old, new) = (repo.tree_of(old).await?, repo.tree_of(new).await?);
            let changes = repo.diff_trees(Some(old), Some(new), &spec).await?;
            let more = all_files(repo, Some(old), &options).await?;
            finish(repo, changes, &options, None, &more, true).await
        }
    }
}

/// `git diff merge parent1 parent2`: the first against all others.
async fn many(repo: &Repo, oids: &[Oid], spec: &Pathspec, options: &DiffOptions) -> Res<i32> {
    let result = repo.tree_of(oids[0]).await?;
    let mut parents = Vec::new();
    for oid in &oids[1..] {
        parents.push(repo.tree_of(*oid).await?);
    }
    merge_diff(repo, &parents, result, spec, options, true).await?;
    Ok(0)
}

/// Files that differ from every parent, with their versions there.
pub(crate) async fn merge_changes(
    repo: &Repo,
    parents: &[Oid],
    result: Oid,
    spec: &Pathspec,
) -> Res<Vec<(String, Vec<Option<Side>>, Option<Side>)>> {
    let mut out: Vec<(String, Vec<Option<Side>>, Option<Side>)> = Vec::new();
    for (n, parent) in parents.iter().enumerate() {
        let changes = repo.diff_trees(Some(*parent), Some(result), spec).await?;
        if n == 0 {
            out = changes
                .into_iter()
                .map(|c| (c.path().to_string(), vec![c.old], c.new))
                .collect();
            continue;
        }
        let mut by_path: std::collections::HashMap<String, Option<Side>> = changes
            .into_iter()
            .map(|c| (c.path().to_string(), c.old))
            .collect();
        out.retain_mut(|(path, olds, _)| match by_path.remove(path) {
            Some(old) => {
                olds.push(old);
                true
            }
            None => false,
        });
    }
    Ok(out)
}

/// The diff of a merge in all formats. Returns whether something was shown.
pub(crate) async fn merge_diff(
    repo: &Repo,
    parents: &[Oid],
    result: Oid,
    spec: &Pathspec,
    options: &DiffOptions,
    dense: bool,
) -> Res<bool> {
    let f = options.formats;
    let files = merge_changes(repo, parents, result, spec).await?;
    let end = if options.nul { '\0' } else { '\n' };
    let mut shown = false;
    if f.raw || f.name_only || f.name_status {
        for (path, olds, new) in &files {
            let letters: String = olds
                .iter()
                .map(|old| Change::new(old.clone(), new.clone()).status.letter())
                .collect();
            let name = if options.nul {
                path.clone()
            } else {
                repo.quote(path)
            };
            let line = if f.raw {
                let mut line = ":".repeat(olds.len());
                let side =
                    |s: &Option<Side>| s.as_ref().map_or((0, Oid::ZERO), |s| (s.mode, s.oid));
                for old in olds.iter().chain([new]) {
                    line.push_str(&format!("{:06o} ", side(old).0));
                }
                for old in olds.iter().chain([new]) {
                    let oid = side(old).1;
                    let text = if options.full_index {
                        oid.hex()
                    } else if oid.is_zero() {
                        "0".repeat(repo.abbrev_len().await?)
                    } else {
                        repo.short(&oid).await?
                    };
                    line.push_str(&format!("{text} "));
                }
                format!("{line}{letters}\t{name}")
            } else if f.name_status {
                format!("{letters}\t{name}")
            } else {
                name
            };
            repo.host.out(format!("{line}{end}")).await?;
            shown = true;
        }
    }
    if f.stat || f.numstat || f.shortstat || f.summary {
        // Statistics are those against the first parent.
        let mut first = options.clone();
        first.formats.patch = false;
        first.formats.raw = false;
        first.formats.name_only = false;
        first.formats.name_status = false;
        let changes = repo
            .diff_trees(parents.first().copied(), Some(result), spec)
            .await?;
        let changes = repo.refine(changes, &first, &[]).await?;
        repo.print_changes(&changes, &first, true).await?;
        shown |= !changes.is_empty();
    }
    if f.patch {
        let mut first = shown;
        for (path, olds, new) in &files {
            let patch = combined(repo, path, olds, new.as_ref(), options, dense).await?;
            if patch.is_empty() {
                continue;
            }
            if std::mem::take(&mut first) {
                repo.host.out("\n").await?;
            }
            repo.host.out(patch).await?;
            shown = true;
        }
    }
    Ok(shown)
}

fn plumbing(repo: &Repo, given: &Parsed) -> Res<DiffOptions> {
    let mut options = DiffOptions::from_config(repo, true)?;
    options.apply(repo, given)?;
    if !options.formats.set {
        options.formats.raw = true;
    }
    Ok(options)
}

pub(crate) async fn diff_files(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("diff-files", &TREE, args, Unknown::Error)?;
    let options = plumbing(repo, &given)?;
    let spec = repo.pathspec(&given.args)?;
    let mut index = Index::load(repo).await?;
    let changes = repo.diff_index_work(&mut index, &spec).await?;
    finish(
        repo,
        unfold(changes, &index, 2),
        &options,
        Some(&index),
        &[],
        false,
    )
    .await
}

/// A conflict is a change of its own, and one from a side to the file.
fn unfold(changes: Vec<Change>, index: &Index, stage: u8) -> Vec<Change> {
    let mut out = Vec::new();
    for change in changes {
        if change.status != Status::Unmerged {
            out.push(change);
            continue;
        }
        let path = change.path().to_string();
        let mode = change.new.as_ref().map_or(0, |s| s.mode);
        let mark = Side {
            path: path.clone(),
            mode,
            oid: Oid::ZERO,
            source: Source::WorkFile,
        };
        out.push(Change {
            status: Status::Unmerged,
            old: None,
            new: Some(mark),
            score: 0,
        });
        let old = index.stage(&path, stage).map(entry_side);
        if old.is_some() {
            out.push(Change::new(old, change.new));
        }
    }
    out
}

pub(crate) async fn diff_index(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("diff-index", &TREE, args, Unknown::Error)?;
    let options = plumbing(repo, &given)?;
    let mut revs = RevArgs::read(repo, &given).await?;
    let [rev] = &mut revs.revs[..] else {
        return Err(usage("diff-index", ""));
    };
    if given.has("merge-base") {
        let head = repo.head().await?.unwrap_or_default();
        match repo.merge_bases(rev.oid, &[head]).await?[..] {
            [base] => rev.oid = base,
            _ => bail!("no merge base found"),
        }
    }
    let spec = repo.pathspec(&revs.paths)?;
    let mut index = Index::load(repo).await?;
    let tree = repo.tree_of(rev.oid).await?;
    let changes = match given.has("cached") {
        true => repo.diff_tree_index(Some(tree), &index, &spec).await?,
        false => repo.diff_tree_work(Some(tree), &mut index, &spec).await?,
    };
    finish(repo, changes, &options, None, &[], false).await
}

pub(crate) async fn diff_tree(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("diff-tree", &TREE, args, Unknown::Error)?;
    let mut options = plumbing(repo, &given)?;
    if given.has("find-renames") || given.has("find-copies") {
        options.renames = options.renames.or(Some(Default::default()));
    }
    let repo = &*repo;
    let mut plain = given.clone();
    while let Some(n) = plain.given.iter().position(|g| g.0 == "stdin") {
        plain.given.remove(n);
        plain.before.remove(n);
    }
    let revs = RevArgs::read(repo, &plain).await?;
    let spec = repo.pathspec(&revs.paths)?;
    if given.has("stdin") {
        let input = repo.host.read_stdin().await?;
        for line in String::from_utf8_lossy(&input).lines() {
            let mut words = line.split_whitespace();
            let Some(first) = words.next().and_then(Oid::parse) else {
                repo.host.out(format!("{line}\n")).await?;
                continue;
            };
            match (
                repo.odb.header(&first).await?.map(|h| h.0),
                words.next().and_then(Oid::parse),
            ) {
                (Some(Kind::Tree), Some(second)) => {
                    repo.host.out(format!("{first} {second}\n")).await?;
                    two_trees(repo, first, second, &spec, &options, &given).await?;
                }
                _ => one_commit(repo, first, &spec, &options, &given).await?,
            }
        }
        return Ok(0);
    }
    match &revs.revs[..] {
        [one] => {
            one_commit(
                repo,
                repo.peel_commit(one.oid).await?,
                &spec,
                &options,
                &given,
            )
            .await?;
            Ok(0)
        }
        [a, b] => {
            let (a, b) = if b.is_hidden() { (b, a) } else { (a, b) };
            let mut old = a.oid;
            if given.has("merge-base") {
                match repo.merge_bases(a.oid, &[b.oid]).await?[..] {
                    [base] => old = base,
                    _ => bail!("no merge base found"),
                }
            }
            two_trees(
                repo,
                repo.tree_of(old).await?,
                repo.tree_of(b.oid).await?,
                &spec,
                &options,
                &given,
            )
            .await
        }
        _ => Err(usage("diff-tree", "")),
    }
}

async fn two_trees(
    repo: &Repo,
    old: Oid,
    new: Oid,
    spec: &Pathspec,
    options: &DiffOptions,
    given: &Parsed,
) -> Res<i32> {
    let recurse = given.has("r")
        || given.has("t")
        || options.formats
            != crate::patch::Formats {
                raw: options.formats.raw,
                name_only: options.formats.name_only,
                name_status: options.formats.name_status,
                set: options.formats.set,
                ..Default::default()
            };
    let changes = repo
        .diff_trees_opt(Some(old), Some(new), spec, recurse, given.has("t"))
        .await?;
    finish(repo, changes, options, None, &[], false).await
}

async fn one_commit(
    repo: &Repo,
    oid: Oid,
    spec: &Pathspec,
    options: &DiffOptions,
    given: &Parsed,
) -> Res<()> {
    let commit = repo.commit(&oid).await?;
    let style =
        given
            .last_of(&["pretty", "format", "v"])
            .map(|name| match (name, given.value(name)) {
                ("format", Some(text)) => format!("tformat:{text}"),
                (_, Some(text)) => text.to_string(),
                _ => "medium".into(),
            });
    let header = async || -> Res<()> {
        if let Some(style) = &style {
            let printer =
                super::log::printer(repo, crate::pretty::Style::parse(repo, style)?, given).await?;
            let mut text = printer.show(&oid, &commit, "", None).await?;
            if !text.ends_with('\n') {
                text.push('\n');
            }
            repo.host.out(text).await?;
            if options.formats.any() {
                repo.host.out("\n").await?;
            }
        } else if !given.has("no-commit-id") {
            let end = if options.nul { '\0' } else { '\n' };
            repo.host.out(format!("{oid}{end}")).await?;
        }
        Ok(())
    };
    let recurse = given.has("r")
        || given.has("t")
        || options.formats.patch
        || options.formats.stat
        || options.formats.numstat
        || options.formats.shortstat
        || options.formats.summary;
    let olds: Vec<Option<Oid>> = match &commit.parents[..] {
        [] if given.has("root") => vec![None],
        [] => return Ok(()),
        [one] => vec![Some(repo.commit(one).await?.tree)],
        many => {
            let mut trees = Vec::new();
            for parent in many {
                trees.push(repo.commit(parent).await?.tree);
            }
            if given.has("c") || given.has("cc") {
                let mut options = options.clone();
                if given.has("cc") && !options.formats.any()
                    || given.has("cc") && options.formats.raw && !given.has("raw")
                {
                    options.formats = crate::patch::Formats {
                        patch: true,
                        set: true,
                        ..Default::default()
                    };
                }
                if !merge_changes(repo, &trees, commit.tree, spec)
                    .await?
                    .is_empty()
                    || given.has("always")
                {
                    header().await?;
                    options.full_index |= !options.formats.patch && options.abbrev.is_none();
                    merge_diff(repo, &trees, commit.tree, spec, &options, given.has("cc")).await?;
                }
                return Ok(());
            }
            if !given.has("m") {
                return Ok(());
            }
            trees.into_iter().map(Some).collect()
        }
    };
    for old in olds {
        let changes = repo
            .diff_trees_opt(old, Some(commit.tree), spec, recurse, given.has("t"))
            .await?;
        if changes.is_empty() && !given.has("always") {
            continue;
        }
        header().await?;
        finish(repo, changes, options, None, &[], false).await?;
    }
    Ok(())
}

// ---- without a repository ----

pub(crate) async fn no_index(host: &Arc<Host>, args: &[String], globals: &Globals) -> Res<i32> {
    let given = read_options("diff", &DIFF, args)?;
    let [a, b] = &given.args[..] else {
        return Err(GitError::Exit {
            code: 129,
            message: if matches!(Repo::discover(host, globals).await, Ok(Some(_))) {
                "usage: git diff --no-index [<options>] <path> <path>\n".into()
            } else {
                "error: Not a git repository\nTo compare two paths outside a working tree:\nusage: git diff --no-index [<options>] <path> <path>\n".into()
            },
        });
    };
    let repo = scratch(host, globals).await?;
    let mut options = options(&repo, &given)?;
    options.exit_code = true;
    let (mut left, mut right) = (host.resolve(a), host.resolve(b));
    let (mut a, mut b) = (a.clone(), b.clone());
    let dirs = (host.is_dir(&left).await?, host.is_dir(&right).await?);
    // A file against a directory: the file of that name in it.
    if dirs.0 != dirs.1 {
        let name = |p: &str| p.rsplit('/').next().unwrap_or("").to_string();
        if dirs.0 {
            a = format!("{}/{}", a.trim_end_matches('/'), name(&b));
            left = host.resolve(&a);
        } else {
            b = format!("{}/{}", b.trim_end_matches('/'), name(&a));
            right = host.resolve(&b);
        }
    }
    let mut changes = Vec::new();
    if dirs == (true, true) {
        let (one, two) = (
            files_below(host, &left).await?,
            files_below(host, &right).await?,
        );
        let mut names: Vec<&String> = one.iter().chain(&two).collect();
        names.sort();
        names.dedup();
        for name in names {
            let join = |dir: &str| format!("{}/{name}", dir.trim_end_matches('/'));
            changes.extend(pair(host, &join(&a), &join(&b)).await?);
        }
    } else {
        if a != "/dev/null" && b != "/dev/null" {
            for (path, name) in [(&left, &a), (&right, &b)] {
                if !host.exists(path).await? && name != "-" {
                    return Err(GitError::error(1, format!("Could not access '{name}'")));
                }
            }
        }
        changes.extend(pair(host, &a, &b).await?);
    }
    options.renames = options.renames.filter(|_| dirs == (true, true));
    for side in changes
        .iter_mut()
        .flat_map(|c| [&mut c.old, &mut c.new])
        .flatten()
    {
        // `diff --git a/x b/y`, also for `/x`.
        side.path = side.path.trim_start_matches('/').to_string();
    }
    finish(&repo, changes, &options, None, &[], true).await
}

/// A repository without content, for commands that need its settings.
pub(crate) async fn scratch(host: &Arc<Host>, globals: &Globals) -> Res<Repo> {
    let nowhere = bashkit::vfs_join(&host.cwd, ".git-none");
    Repo::open(host, nowhere, Some(host.cwd.clone()), None, globals).await
}

async fn files_below(host: &Host, dir: &std::path::Path) -> Res<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((path, prefix)) = stack.pop() {
        for entry in host.list(&path).await? {
            host.tick(1).await?;
            let name = format!("{prefix}{}", entry.name);
            match entry.metadata.file_type.is_dir() {
                true => stack.push((bashkit::vfs_join(&path, &entry.name), name + "/")),
                false => out.push(name),
            }
        }
    }
    out.sort();
    Ok(out)
}

async fn pair(host: &Host, a: &str, b: &str) -> Res<Option<Change>> {
    let mut sides = Vec::new();
    for name in [a, b] {
        let path = host.resolve(name);
        let meta = if name == "/dev/null" {
            None
        } else {
            host.lstat(&path).await?
        };
        sides.push(match meta {
            _ if name == "-" => Some(memory("-", MODE_FILE, host.read_stdin().await?)),
            Some(meta) => {
                let data = match meta.file_type.is_symlink() {
                    true => host
                        .fs
                        .read_link(&path)
                        .await?
                        .to_string_lossy()
                        .into_owned()
                        .into_bytes(),
                    false => host.read(&path).await?,
                };
                Some(memory(
                    name,
                    crate::work::mode_of(&meta, crate::work::Keeps::ALL, None),
                    data,
                ))
            }
            None => None,
        });
    }
    let (new, old) = (sides.pop().flatten(), sides.pop().flatten());
    if let (Some(x), Some(y)) = (&old, &new)
        && let (Source::Memory(d), Source::Memory(e)) = (&x.source, &y.source)
        && d == e
        && x.mode == y.mode
    {
        return Ok(None);
    }
    Ok(match (&old, &new) {
        (None, None) => None,
        _ => Some(Change::new(old, new)),
    })
}

fn memory(name: &str, mode: u32, data: Vec<u8>) -> Side {
    Side {
        path: name.to_string(),
        mode,
        oid: Oid::ZERO,
        source: Source::Memory(Arc::new(data)),
    }
}
