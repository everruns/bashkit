//! `remote` and `ls-remote`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use super::configure::{store, store_more};
use super::fetch::{base, head_branches, stale_refs, warn_dangling};
use super::reflist::version_cmp;
use crate::args::{Parsed, Unknown, parse, usage};
use crate::config::{Config, Scope, parse_bool};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::Host;
use crate::refs::{Expect, LogEntry, Target, valid_name};
use crate::remote::{Refspec, Remote};
use crate::repo::{Globals, Repo};
use crate::transport::{Listing, Peer};

pub(super) fn valid_remote(name: &str) -> bool {
    valid_name(&format!("refs/remotes/{name}/test"))
}

fn branch_of(name: &str) -> &str {
    name.strip_prefix("refs/heads/").unwrap_or(name)
}

/// The remote, or the exit with 2 that says there is none.
fn known(repo: &Repo, name: &str, sign: &str) -> Res<Remote> {
    let remote = Remote::get(&repo.config, name)?;
    if !remote.configured {
        return Err(GitError::error(2, format!("No such remote{sign} '{name}'")));
    }
    Ok(remote)
}

pub(crate) async fn remote(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("remote", "v|verbose", args, Unknown::StopAtArg)?;
    let verbose = given.has("verbose");
    let Some((word, rest)) = given.args.split_first() else {
        return show_all(repo, verbose).await;
    };
    match word.as_str() {
        "add" => add(repo, rest, verbose).await,
        "rename" => rename(repo, rest).await,
        "rm" | "remove" => remove(repo, rest).await,
        "set-head" => set_head(repo, rest).await,
        "set-branches" => set_branches(repo, rest).await,
        "get-url" => get_url(repo, rest).await,
        "set-url" => set_url(repo, rest).await,
        "show" => show(repo, rest, verbose).await,
        "prune" => prune(repo, rest).await,
        "update" => update(repo, rest, verbose).await,
        word => Err(usage(
            "remote",
            &format!("error: unknown subcommand: `{word}'\n"),
        )),
    }
}

async fn show_all(repo: &Repo, verbose: bool) -> Res<i32> {
    let mut names = repo.config.subsections("remote");
    names.retain(|n| !n.is_empty());
    names.sort();
    names.dedup();
    let mut text = String::new();
    for name in names {
        if !verbose {
            text.push_str(&format!("{name}\n"));
            continue;
        }
        let remote = Remote::get(&repo.config, &name)?;
        let filter = repo
            .config
            .get(&format!("remote.{name}.partialclonefilter"))
            .map_or(String::new(), |f| format!(" [{f}]"));
        text.push_str(&format!("{name}\t{} (fetch){filter}\n", remote.urls[0]));
        for url in remote.push_urls() {
            text.push_str(&format!("{name}\t{url} (push)\n"));
        }
    }
    repo.host.out(text).await?;
    Ok(0)
}

fn spec_for(branch: &str, remote: &str, mirror: bool) -> String {
    match mirror {
        true => format!("+refs/{branch}:refs/{branch}"),
        false => format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}"),
    }
}

async fn add(repo: &mut Repo, args: &[String], verbose: bool) -> Res<i32> {
    let given = parse(
        "remote add",
        "f|fetch tags t|track= m|master= mirror?",
        args,
        Unknown::Error,
    )?;
    let (mut fetches, mut pushes) = (false, false);
    if given.has("mirror") {
        (fetches, pushes) = match given.value("mirror") {
            None => {
                repo.host
                    .err("warning: --mirror is dangerous and deprecated; please\n\t use --mirror=fetch or --mirror=push instead\n")
                    .await?;
                (true, true)
            }
            Some("fetch") => (true, false),
            Some("push") => (false, true),
            Some(other) => {
                return Err(GitError::error(
                    129,
                    format!("unknown --mirror argument: {other}"),
                ));
            }
        };
    }
    let [name, url] = &given.args[..] else {
        return Err(usage("remote add", ""));
    };
    let mirror = fetches || pushes;
    let mut track = given.values("track");
    if mirror && given.has("master") {
        bail!("specifying a master branch makes no sense with --mirror");
    }
    if mirror && !fetches && !track.is_empty() {
        bail!("specifying branches to track makes sense only with fetch mirrors");
    }
    let old = repo.config.subsections("remote");
    if old.contains(name) {
        return Err(GitError::error(3, format!("remote {name} already exists.")));
    }
    if !valid_remote(name) {
        bail!("'{name}' is not a valid remote name");
    }
    for other in &old {
        let below = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
        if below(name, other) {
            bail!("remote name '{name}' is a subset of existing remote '{other}'");
        }
        if below(other, name) {
            bail!("remote name '{name}' is a superset of existing remote '{other}'");
        }
    }
    store(repo, &format!("remote.{name}.url"), Some(url)).await?;
    if !mirror || fetches {
        if track.is_empty() {
            track.push("*".into());
        }
        for branch in &track {
            store_more(
                repo,
                &format!("remote.{name}.fetch"),
                &spec_for(branch, name, mirror),
            )
            .await?;
        }
    }
    if pushes {
        store(repo, &format!("remote.{name}.mirror"), Some("true")).await?;
    }
    if let Some(tags) = given.flag("tags") {
        store(
            repo,
            &format!("remote.{name}.tagOpt"),
            Some(if tags { "--tags" } else { "--no-tags" }),
        )
        .await?;
    }
    if given.has("fetch") {
        repo.host.out(format!("Updating {name}\n")).await?;
        let mut args = vec![name.clone()];
        if verbose {
            args.insert(0, "-v".into());
        }
        if run_fetch(repo, &args).await? != 0 {
            return Err(GitError::error(1, format!("Could not fetch {name}")));
        }
    }
    if let Some(master) = given.value("master") {
        let head = format!("refs/remotes/{name}/HEAD");
        repo.set_symbolic(
            &head,
            &format!("refs/remotes/{name}/{master}"),
            Some("remote add"),
        )
        .await?;
    }
    Ok(0)
}

/// `git fetch`, as a command of its own.
async fn run_fetch(repo: &mut Repo, args: &[String]) -> Res<i32> {
    match crate::roomy::roomy(|| super::fetch::fetch(repo, args)).await {
        Err(GitError::Exit { code, message }) => {
            repo.host.err(message).await?;
            Ok(code)
        }
        done => done,
    }
}

/// The branches, with a value under one of `keys` that is the remote.
fn branches_with(repo: &Repo, key: &str, remote: &str) -> Vec<String> {
    let mut names = repo.config.subsections("branch");
    names.sort();
    names.dedup();
    names.retain(|b| repo.config.get(&format!("branch.{b}.{key}")) == Some(remote));
    names
}

/// `remote.pushDefault` when a remote is no more.
async fn push_default(repo: &mut Repo, old: &str, new: Option<&str>) -> Res<()> {
    let entry = repo
        .config
        .entries
        .iter()
        .rev()
        .find(|e| e.key == "remote.pushdefault" && e.value.as_deref() == Some(old));
    let Some(entry) = entry else {
        return Ok(());
    };
    match entry.scope {
        Scope::Command => Ok(()),
        Scope::Local => store(repo, "remote.pushDefault", new).await,
        scope => {
            let what = if matches!(scope, Scope::System) {
                "system"
            } else {
                "global"
            };
            let path = match &entry.from {
                crate::config::Source::File(name) => name.as_str(),
                _ => "",
            };
            let line = entry.line;
            repo.host
                .err(format!(
                    "warning: The {what} configuration remote.pushDefault in:\n\t{path}:{line}\nnow names the non-existent remote '{old}'\n"
                ))
                .await
        }
    }
}

async fn rename(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("remote rename", "progress", args, Unknown::Error)?;
    let [old, new] = &given.args[..] else {
        return Err(usage("remote rename", ""));
    };
    let remote = known(repo, old, ":")?;
    if repo.config.subsections("remote").contains(new) {
        return Err(GitError::error(3, format!("remote {new} already exists.")));
    }
    if !valid_remote(new) {
        bail!("'{new}' is not a valid remote name");
    }
    let raw: Vec<String> = repo
        .config
        .all(&format!("remote.{old}.fetch"))
        .map(str::to_string)
        .collect();
    super::configure::move_section(
        repo,
        &format!("remote.{old}"),
        Some(&format!("remote.{new}")),
    )
    .await?;
    let (from, to) = (
        format!(":refs/remotes/{old}/"),
        format!(":refs/remotes/{new}/"),
    );
    let moves = raw.iter().any(|s| s.contains(&from));
    if !remote.fetch.is_empty() {
        store(repo, &format!("remote.{new}.fetch"), None).await?;
        for spec in &raw {
            if !spec.contains(&from) {
                repo.host
                    .err(format!(
                        "warning: Not updating non-default fetch refspec\n\t{spec}\n\tPlease update the configuration manually if necessary.\n"
                    ))
                    .await?;
            }
            store_more(
                repo,
                &format!("remote.{new}.fetch"),
                &spec.replacen(&from, &to, 1),
            )
            .await?;
        }
    }
    for branch in branches_with(repo, "remote", old) {
        store(repo, &format!("branch.{branch}.remote"), Some(new)).await?;
    }
    for branch in branches_with(repo, "pushremote", old) {
        store(repo, &format!("branch.{branch}.pushRemote"), Some(new)).await?;
    }
    if moves {
        move_refs(repo, &from[1..], &to[1..]).await?;
        push_default(repo, old, Some(new)).await?;
    }
    Ok(0)
}

async fn move_refs(repo: &Repo, from: &str, to: &str) -> Res<()> {
    let mut names: Vec<String> = repo
        .list_refs(from)
        .await?
        .into_iter()
        .map(|r| r.0)
        .collect();
    let head = format!("{from}HEAD");
    if !names.contains(&head) {
        names.push(head);
    }
    let mut moved = Vec::new();
    for name in names {
        repo.host.tick(4).await?;
        let Some(target) = repo.ref_target(&name).await? else {
            continue;
        };
        let new = format!("{to}{}", &name[from.len()..]);
        let mut log = repo.read_log(&name).await?;
        let target = match target {
            Target::Direct(oid) => {
                if let Some(log) = &mut log {
                    log.push(LogEntry {
                        old: oid,
                        new: oid,
                        who: repo.log_identity(),
                        message: format!("remote: renamed {name} to {new}"),
                    });
                }
                Target::Direct(oid)
            }
            Target::Symbolic(to_name) => Target::Symbolic(match to_name.strip_prefix(from) {
                Some(rest) => format!("{to}{rest}"),
                None => to_name,
            }),
        };
        moved.push((name, new, target, log));
    }
    // All of the old ones first: a new name can be below an old one.
    for (name, ..) in &moved {
        repo.delete_ref(name, Expect::Anything).await?;
    }
    for (_, new, target, log) in &moved {
        match target {
            Target::Direct(oid) => repo.update_ref(new, *oid, Expect::Anything, "").await?,
            Target::Symbolic(target) => repo.set_symbolic(new, target, None).await?,
        }
        match log {
            Some(log) => repo.write_log(new, log).await?,
            None => repo.host.remove(&repo.log_path(new)).await?,
        }
    }
    Ok(())
}

async fn remove(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("remote remove", "", args, Unknown::Error)?;
    let [name] = &given.args[..] else {
        return Err(usage("remote remove", ""));
    };
    let remote = known(repo, name, ":")?;
    let mut others = Vec::new();
    for other in repo.config.subsections("remote") {
        if other != *name {
            others.push(Remote::get(&repo.config, &other)?);
        }
    }
    for branch in branches_with(repo, "remote", name) {
        store(repo, &format!("branch.{branch}.remote"), None).await?;
        store(repo, &format!("branch.{branch}.merge"), None).await?;
    }
    for branch in branches_with(repo, "pushremote", name) {
        store(repo, &format!("branch.{branch}.pushremote"), None).await?;
    }
    let mut refs: Vec<String> = repo
        .list_refs("refs/")
        .await?
        .into_iter()
        .map(|r| r.0)
        .collect();
    // One that points nowhere is not in the list.
    let head = format!("refs/remotes/{name}/HEAD");
    if !refs.contains(&head) && repo.ref_target(&head).await?.is_some() {
        refs.push(head);
    }
    let mut kept = Vec::new();
    for full in refs {
        if remote.tracked_by(&full).is_none()
            || others.iter().any(|o| o.tracked_by(&full).is_some())
        {
            continue;
        }
        if full.starts_with("refs/remotes/") {
            repo.delete_ref(&full, Expect::Anything).await?;
        } else if let Some(branch) = full.strip_prefix("refs/heads/") {
            kept.push(format!("  git branch -d {branch}\n"));
        }
    }
    if !kept.is_empty() {
        let text = match kept.len() {
            1 => {
                "Note: A branch outside the refs/remotes/ hierarchy was not removed;\nto delete it, use:\n"
            }
            _ => {
                "Note: Some branches outside the refs/remotes/ hierarchy were not removed;\nto delete them, use:\n"
            }
        };
        repo.host.err(format!("{text}{}", kept.concat())).await?;
    }
    if !super::configure::move_section(repo, &format!("remote.{name}"), None).await? {
        return Err(GitError::error(
            1,
            format!("Could not remove config section 'remote.{name}'"),
        ));
    }
    push_default(repo, name, None).await?;
    Ok(0)
}

async fn listing(repo: &Repo, remote: &Remote) -> Res<Listing> {
    let mut peer = Peer::open(&base(repo), &repo.config, &remote.urls[0]).await?;
    peer.list(&[]).await
}

async fn set_head(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("remote set-head", "a|auto d|delete", args, Unknown::Error)?;
    let (auto, delete) = (given.has("auto"), given.has("delete"));
    let bad = || usage("remote set-head", "");
    let Some(name) = given.args.first() else {
        return Err(bad());
    };
    let head = format!("refs/remotes/{name}/HEAD");
    let host = repo.host.clone();
    let branch = match (auto, delete, given.args.len()) {
        (false, false, 2) => given.args[1].clone(),
        (true, false, 1) => {
            let remote = Remote::get(&repo.config, name)?;
            let found = head_branches(&listing(repo, &remote).await?);
            match &found[..] {
                [] => return Err(GitError::error(1, "Cannot determine remote HEAD")),
                [one] => one.clone(),
                many => {
                    let lines: String = many
                        .iter()
                        .map(|b| format!("  git remote set-head {name} {b}\n"))
                        .collect();
                    host.err(format!("error: Multiple remote HEAD branches. Please choose one explicitly with:\n{lines}")).await?;
                    return Ok(1);
                }
            }
        }
        (false, true, 1) => {
            repo.delete_ref(&head, Expect::Anything).await?;
            return Ok(0);
        }
        _ => return Err(bad()),
    };
    let target = format!("refs/remotes/{name}/{branch}");
    if !valid_name(&target) || repo.resolve_ref(&target).await?.is_none() {
        return Err(GitError::error(1, format!("Not a valid ref: {target}")));
    }
    let old = repo.ref_target(&head).await?;
    repo.set_symbolic(&head, &target, Some("remote set-head"))
        .await?;
    if auto {
        let top = format!("refs/remotes/{name}/");
        host.out(match &old {
            None => format!("'{name}/HEAD' is now created and points to '{branch}'\n"),
            Some(Target::Direct(oid)) => format!("'{name}/HEAD' was detached at '{oid}' and now points to '{branch}'\n"),
            Some(Target::Symbolic(old)) => match old.strip_prefix(&top) {
                Some(old) if old == branch => format!("'{name}/HEAD' is unchanged and points to '{branch}'\n"),
                Some(old) => format!("'{name}/HEAD' has changed from '{old}' and now points to '{branch}'\n"),
                None => format!("'{name}/HEAD' used to point to '{old}' (which is not a remote branch), but now points to '{branch}'\n"),
            },
        })
        .await?;
    }
    let key = format!("remote.{name}.followRemoteHEAD");
    if repo
        .config
        .get(&key.to_lowercase())
        .or(repo.config.get(&format!("remote.{name}.followremotehead")))
        == Some("always")
    {
        store(
            repo,
            &format!("remote.{name}.followremotehead"),
            Some("warn"),
        )
        .await?;
    }
    Ok(0)
}

async fn set_branches(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("remote set-branches", "add", args, Unknown::Error)?;
    let Some((name, branches)) = given.args.split_first() else {
        return Err(usage("remote set-branches", "error: no remote specified\n"));
    };
    let remote = known(repo, name, "")?;
    let key = format!("remote.{name}.fetch");
    if !given.has("add") {
        store(repo, &key, None).await?;
    }
    for branch in branches {
        store_more(repo, &key, &spec_for(branch, name, remote.mirror)).await?;
    }
    Ok(0)
}

async fn get_url(repo: &Repo, args: &[String]) -> Res<i32> {
    let given = parse("remote get-url", "push all", args, Unknown::Error)?;
    let [name] = &given.args[..] else {
        return Err(usage("remote get-url", ""));
    };
    let remote = known(repo, name, "")?;
    let urls = if given.has("push") {
        remote.push_urls()
    } else {
        &remote.urls
    };
    let count = if given.has("all") { urls.len() } else { 1 };
    let text: String = urls.iter().take(count).map(|u| format!("{u}\n")).collect();
    repo.host.out(text).await?;
    Ok(0)
}

async fn set_url(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("remote set-url", "push add delete", args, Unknown::Error)?;
    let (add, delete) = (given.has("add"), given.has("delete"));
    if add && delete {
        bail!("--add --delete doesn't make sense");
    }
    let (name, new, old) = match &given.args[..] {
        [name, new] => (name, new, delete.then_some(new)),
        [name, new, old] if !add && !delete => (name, new, Some(old)),
        _ => return Err(usage("remote set-url", "")),
    };
    known(repo, name, "")?;
    let key = format!(
        "remote.{name}.{}",
        if given.has("push") { "pushurl" } else { "url" }
    );
    let Some(old) = old else {
        match add {
            true => store_more(repo, &key, new).await?,
            false => {
                if repo
                    .config
                    .entries
                    .iter()
                    .filter(|e| e.key == key && matches!(e.scope, Scope::Local))
                    .count()
                    > 1
                {
                    repo.host
                        .err(format!("warning: {key} has multiple values\n"))
                        .await?;
                    bail!("could not set '{key}' to '{new}'");
                }
                store(repo, &key, Some(new)).await?;
            }
        }
        return Ok(0);
    };
    let Ok(pattern) = regex::RegexBuilder::new(old).size_limit(1 << 20).build() else {
        bail!("Invalid old URL pattern: {old}");
    };
    let urls: Vec<String> = repo.config.all(&key).map(str::to_string).collect();
    let hits = urls.iter().filter(|u| pattern.is_match(u)).count();
    if !delete && hits == 0 {
        bail!("No such URL found: {old}");
    }
    if delete && hits == urls.len() && !given.has("push") {
        bail!("Will not delete all non-push URLs");
    }
    if !delete && hits > 1 {
        repo.host
            .err(format!("warning: {key} has multiple values\n"))
            .await?;
        bail!("could not set '{key}' to '{new}'");
    }
    let mut done = false;
    let mut left = Vec::new();
    for url in urls {
        if !pattern.is_match(&url) {
            left.push(url);
        } else if !delete && !done {
            done = true;
            left.push(new.clone());
        }
    }
    store(repo, &key, None).await?;
    for url in left {
        store_more(repo, &key, &url).await?;
    }
    Ok(0)
}

/// What a remote has, next to what we have of it.
#[derive(Default)]
struct States {
    new: BTreeSet<String>,
    skipped: BTreeSet<String>,
    tracked: BTreeSet<String>,
    /// As shown, and the full name here.
    stale: BTreeMap<String, String>,
}

async fn states(repo: &Repo, remote: &Remote, list: &Listing) -> Res<States> {
    let mut out = States::default();
    let ours: BTreeMap<String, Oid> = repo.list_refs("refs/").await?.into_iter().collect();
    let mut seen = HashSet::new();
    for spec in remote.fetch.iter().filter(|s| !s.negative) {
        for item in &list.refs {
            repo.host.tick(1).await?;
            if !spec.matches(&item.name)
                && !(!spec.is_pattern() && crate::remote::stands_for(&spec.src, &item.name))
            {
                continue;
            }
            seen.insert(item.name.as_str());
            let shown = branch_of(&item.name).to_string();
            let to = if spec.is_pattern() {
                spec.map(&item.name)
            } else {
                spec.dst.clone()
            };
            if remote
                .fetch
                .iter()
                .any(|s| s.negative && s.matches(&item.name))
            {
                out.skipped.insert(shown);
            } else if to.is_some_and(|to| ours.contains_key(&to)) {
                out.tracked.insert(shown);
            } else {
                out.new.insert(shown);
            }
        }
    }
    for name in stale_refs(repo, &remote.fetch, &seen, &ours).await? {
        out.stale.insert(branch_of(&name).to_string(), name);
    }
    Ok(out)
}

async fn show(repo: &mut Repo, args: &[String], verbose: bool) -> Res<i32> {
    let given = parse("remote show", "n", args, Unknown::Error)?;
    if given.args.is_empty() {
        return show_all(repo, verbose).await;
    }
    for name in &given.args {
        let text = describe(repo, name, !given.has("n")).await?;
        repo.host.out(text).await?;
    }
    Ok(0)
}

fn plural(count: usize, one: &str, many: &str, end: &str) -> String {
    match count {
        0 => String::new(),
        1 => format!("  {one}{end}:\n"),
        _ => format!("  {many}{end}:\n"),
    }
}

async fn describe(repo: &Repo, name: &str, ask: bool) -> Res<String> {
    let remote = Remote::get(&repo.config, name)?;
    let list = match ask {
        true => Some(listing(repo, &remote).await?),
        false => None,
    };
    let mut out = format!("* remote {name}\n  Fetch URL: {}\n", remote.urls[0]);
    for url in remote.push_urls() {
        out.push_str(&format!("  Push  URL: {url}\n"));
    }
    let end = if ask { "" } else { " (status not queried)" };
    let mut rows: BTreeMap<String, String> = BTreeMap::new();
    if let Some(list) = &list {
        match &head_branches(list)[..] {
            [] => out.push_str("  HEAD branch: (unknown)\n"),
            [one] => out.push_str(&format!("  HEAD branch: {one}\n")),
            many => {
                out.push_str(
                    "  HEAD branch (remote HEAD is ambiguous, may be one of the following):\n",
                );
                many.iter()
                    .for_each(|b| out.push_str(&format!("    {b}\n")));
            }
        }
        let states = states(repo, &remote, list).await?;
        rows.extend(
            states
                .stale
                .into_keys()
                .map(|n| (n, " stale (use 'git remote prune' to remove)".into())),
        );
        rows.extend(states.skipped.into_iter().map(|n| (n, " skipped".into())));
        rows.extend(states.tracked.into_iter().map(|n| (n, " tracked".into())));
        rows.extend(
            states
                .new
                .into_iter()
                .map(|n| (n, format!(" new (next fetch will store in remotes/{name})"))),
        );
    } else {
        out.push_str("  HEAD branch: (not queried)\n");
        for (full, _) in repo.list_refs("refs/").await? {
            if let Some(src) = remote.tracked_by(&full)
                && matches!(repo.ref_target(&full).await?, Some(Target::Direct(_)))
            {
                rows.insert(branch_of(&src).to_string(), String::new());
            }
        }
    }
    out.push_str(
        &plural(rows.len(), "Remote branch", "Remote branches", "")
            .replace(":\n", &format!(":{end}\n")),
    );
    let width = rows.keys().map(String::len).max().unwrap_or(0);
    for (branch, what) in rows {
        match ask {
            true => out.push_str(&format!("    {branch:<width$}{what}\n")),
            false => out.push_str(&format!("    {branch}\n")),
        }
    }

    // What `git pull` does.
    let mut pulls = Vec::new();
    for branch in branches_with(repo, "remote", name) {
        let merges: Vec<String> = repo
            .config
            .all(&format!("branch.{branch}.merge"))
            .flat_map(|m| m.split(' '))
            .map(|m| branch_of(m).to_string())
            .collect();
        if !merges.is_empty() {
            let rebase = repo
                .config
                .get(&format!("branch.{branch}.rebase"))
                .and_then(|v| match v {
                    "merges" | "m" => Some("rebases interactively (with merges) onto remote"),
                    "interactive" | "i" => Some("rebases interactively onto remote"),
                    v if parse_bool(v) == Some(false) => None,
                    _ => Some("rebases onto remote"),
                });
            pulls.push((branch, merges, rebase));
        }
    }
    out.push_str(&plural(
        pulls.len(),
        "Local branch configured for 'git pull'",
        "Local branches configured for 'git pull'",
        "",
    ));
    let width = pulls.iter().map(|p| p.0.len()).max().unwrap_or(0);
    let any = pulls.iter().any(|p| p.2.is_some());
    for (branch, merges, rebase) in pulls {
        if let Some(how) = rebase {
            if merges.len() > 1 {
                repo.host
                    .err(format!(
                        "error: invalid branch.{branch}.merge; cannot rebase onto > 1 branch\n"
                    ))
                    .await?;
                continue;
            }
            out.push_str(&format!("    {branch:<width$} {how} {}\n", merges[0]));
            continue;
        }
        let gap = if any { " " } else { "" };
        out.push_str(&format!(
            "    {branch:<width$} {gap}merges with remote {}\n",
            merges[0]
        ));
        for more in &merges[1..] {
            out.push_str(&format!(
                "{:1$}    and with remote {more}\n",
                "",
                width + 4 + gap.len()
            ));
        }
    }

    // What `git push` does.
    if remote.mirror {
        out.push_str("  Local refs will be mirrored by 'git push'\n");
        return Ok(out);
    }
    let mut pushes: Vec<(String, String, bool, &str)> = match &list {
        Some(list) => super::push::planned(repo, &remote, list).await?,
        None => match remote.push.is_empty() {
            true => vec![("(matching)".into(), "(matching)".into(), false, "")],
            false => remote.push.iter().map(noted).collect(),
        },
    };
    for push in &mut pushes {
        push.0 = branch_of(&push.0).to_string();
        push.1 = branch_of(&push.1).to_string();
    }
    pushes.sort();
    out.push_str(&plural(
        pushes.len(),
        "Local ref configured for 'git push'",
        "Local refs configured for 'git push'",
        end,
    ));
    let width = pushes.iter().map(|p| p.0.len()).max().unwrap_or(0);
    let wide = pushes.iter().map(|p| p.1.len()).max().unwrap_or(0);
    for (from, to, force, what) in pushes {
        let from = if what == "delete" {
            "(none)".into()
        } else {
            from
        };
        let how = if force { "forces to" } else { "pushes to" };
        match what {
            "" => out.push_str(&format!("    {from:<width$} {how} {to}\n")),
            what => out.push_str(&format!("    {from:<width$} {how} {to:<wide$} ({what})\n")),
        }
    }
    Ok(out)
}

fn noted(spec: &Refspec) -> (String, String, bool, &'static str) {
    let from = if spec.is_matching() {
        "(matching)"
    } else if spec.src.is_empty() {
        "(delete)"
    } else {
        &spec.src
    };
    let to = spec.dst.clone().unwrap_or(from.into());
    (from.into(), to, spec.force, "")
}

async fn prune(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("remote prune", "n|dry-run", args, Unknown::Error)?;
    if given.args.is_empty() {
        return Err(usage("remote prune", ""));
    }
    let dry = given.has("dry-run");
    for name in &given.args {
        let remote = Remote::get(&repo.config, name)?;
        let list = listing(repo, &remote).await?;
        let stale = states(repo, &remote, &list).await?.stale;
        if stale.is_empty() {
            continue;
        }
        let mut text = format!("Pruning {name}\nURL: {}\n", remote.urls[0]);
        for full in stale.values() {
            if !dry {
                repo.delete_ref(full, Expect::Anything).await?;
            }
            let shown = full.strip_prefix("refs/remotes/").unwrap_or(full);
            text.push_str(&format!(
                " * [{}] {shown}\n",
                if dry { "would prune" } else { "pruned" }
            ));
        }
        repo.host.out(text).await?;
        let gone: Vec<String> = stale.into_values().collect();
        warn_dangling(repo, &gone, dry, " ", true).await?;
    }
    Ok(0)
}

async fn update(repo: &mut Repo, args: &[String], verbose: bool) -> Res<i32> {
    let given = parse("remote update", "p|prune", args, Unknown::Error)?;
    let mut run = Vec::new();
    if let Some(prune) = given.flag("prune") {
        run.push(if prune { "--prune" } else { "--no-prune" }.to_string());
    }
    if verbose {
        run.push("-v".into());
    }
    run.push("--multiple".into());
    let mut names = given.args.clone();
    if names.is_empty() {
        names.push("default".into());
    }
    if names.last().is_some_and(|n| n == "default") && repo.config.get("remotes.default").is_none()
    {
        names.pop();
        names.push("--all".into());
    }
    run.extend(names);
    Ok(i32::from(run_fetch(repo, &run).await? != 0))
}

pub(crate) async fn ls_remote(
    host: &Arc<Host>,
    globals: &Globals,
    repo: Option<Repo>,
    args: &[String],
) -> Res<i32> {
    let spec = "q|quiet upload-pack= exec= t|tags b|branches h|heads refs get-url sort= exit-code symref \
        show-object-format o|server-option=";
    let given: Parsed = parse("ls-remote", spec, args, Unknown::StopAtArg)?;
    let (config, at) = match &repo {
        Some(repo) => (repo.config.clone(), base(repo)),
        None => (
            Config::everything(host, None, &globals.config).await?,
            host.clone(),
        ),
    };
    let name = match (given.args.first(), &repo) {
        (Some(name), _) if name.is_empty() => bail!("bad repository ''"),
        (Some(name), _) => name.clone(),
        (None, Some(repo)) => {
            let name = repo.default_remote(false).await?;
            let named = repo
                .branch()
                .await?
                .is_some_and(|b| repo.config.get(&format!("branch.{b}.remote")).is_some());
            if !named && !Remote::get(&config, &name)?.configured {
                bail!("No remote configured to list refs from.");
            }
            name
        }
        (None, None) => bail!("No remote configured to list refs from."),
    };
    let remote = Remote::get(&config, &name)?;
    let url = &remote.urls[0];
    if given.has("get-url") {
        host.out(format!("{url}\n")).await?;
        return Ok(0);
    }
    let mut prefixes = Vec::new();
    if given.has("tags") {
        prefixes.push("refs/tags/".to_string());
    }
    if given.has("branches") || given.has("heads") {
        prefixes.push("refs/heads/".into());
    }
    let list = Peer::open(&at, &config, url).await?.list(&prefixes).await?;
    if given.args.is_empty() && !given.has("quiet") {
        host.err(format!("From {url}\n")).await?;
    }
    if given.has("show-object-format") {
        host.out("object-format: sha1\n").await?;
    }
    let patterns: Vec<String> = given
        .args
        .iter()
        .skip(1)
        .map(|p| format!("*/{p}"))
        .collect();
    let mut rows: Vec<(String, Oid, Option<&str>)> = Vec::new();
    for item in &list.refs {
        host.tick(1).await?;
        if !prefixes.is_empty() && !prefixes.iter().any(|p| item.name.starts_with(p.as_str()))
            || given.has("refs") && !item.name.starts_with("refs/")
        {
            continue;
        }
        let peeled = item
            .peeled
            .filter(|_| !given.has("refs"))
            .map(|oid| (format!("{}^{{}}", item.name), oid, None));
        for row in
            std::iter::once((item.name.clone(), item.oid, item.symref.as_deref())).chain(peeled)
        {
            let path = format!("/{}", row.0);
            if patterns.is_empty()
                || patterns
                    .iter()
                    .any(|p| crate::ignore::wildmatch(p, &path, false, false))
            {
                rows.push(row);
            }
        }
    }
    for key in given.values("sort") {
        let (down, key) = match key.strip_prefix('-') {
            Some(key) => (true, key.to_string()),
            None => (false, key),
        };
        let suffixes: Vec<String> = config
            .all("versionsort.suffix")
            .map(str::to_string)
            .collect();
        let order =
            |a: &(String, Oid, Option<&str>), b: &(String, Oid, Option<&str>)| match key.as_str() {
                "refname" => a.0.cmp(&b.0),
                "v:refname" | "version:refname" => version_cmp(&a.0, &b.0, &suffixes),
                _ => a.1.cmp(&b.1),
            };
        if !matches!(
            key.as_str(),
            "refname" | "v:refname" | "version:refname" | "objectname"
        ) {
            bail!("sorting by '{key}' is not supported for the references of a remote");
        }
        rows.sort_by(|a, b| if down { order(b, a) } else { order(a, b) });
    }
    let mut text = String::new();
    for (name, oid, symref) in &rows {
        if let Some(to) = symref.filter(|_| given.has("symref")) {
            text.push_str(&format!("ref: {to}\t{name}\n"));
        }
        text.push_str(&format!("{oid}\t{name}\n"));
    }
    host.out(text).await?;
    Ok(if rows.is_empty() && given.has("exit-code") {
        2
    } else {
        0
    })
}
