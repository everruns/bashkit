//! The receiving side of a push into another directory: what
//! `git receive-pack` checks, and the hooks it runs.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::error::{GitError, Res};
use crate::hash::Oid;
use crate::host::Host;
use crate::index::Index;
use crate::pathspec::Pathspec;
use crate::refs::{Expect, valid_name};
use crate::repo::Repo;
use crate::transport::{Messages, PushOptions};

/// One change of a reference. A zero id: it does not exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Command {
    pub(crate) name: String,
    pub(crate) old: Oid,
    pub(crate) new: Oid,
}

/// How it went: for each reference, why it was refused.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) unpack: Option<String>,
    pub(crate) refs: BTreeMap<String, Option<String>>,
}

const DENY_CURRENT: &str = "By default, updating the current branch in a non-bare repository
is denied, because it will make the index and work tree inconsistent
with what you pushed, and will require 'git reset --hard' to match
the work tree to HEAD.

You can set the 'receive.denyCurrentBranch' configuration variable
to 'ignore' or 'warn' in the remote repository to allow pushing into
its current branch; however, this is not recommended unless you
arranged to update its work tree to match what you pushed in some
other way.

To squelch this message and still keep the default behaviour, set
'receive.denyCurrentBranch' configuration variable to 'refuse'.";

const DENY_DELETE: &str = "By default, deleting the current branch is denied, because the next
'git clone' won't result in any file checked out, causing confusion.

You can set 'receive.denyDeleteCurrent' configuration variable to
'warn' or 'ignore' in the remote repository to allow deleting the
current branch, with or without a warning message.

To squelch this message, you can set it to 'refuse'.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Deny {
    Unset,
    Ignore,
    Warn,
    Refuse,
    UpdateInstead,
}

fn deny(value: Option<&str>) -> Deny {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None => Deny::Unset,
        Some("ignore") => Deny::Ignore,
        Some("warn") => Deny::Warn,
        Some("refuse") => Deny::Refuse,
        Some("updateinstead") => Deny::UpdateInstead,
        Some(other) => match crate::config::parse_bool(other) {
            Some(true) => Deny::Refuse,
            _ => Deny::Ignore,
        },
    }
}

async fn say(host: &Host, kind: &str, text: &str) -> Res<()> {
    let mut messages = Messages::default();
    messages.add(host, &format!("{kind}: {text}\n")).await
}

async fn run_hook(
    there: &Repo,
    name: &str,
    args: &[&str],
    stdin: Option<String>,
    options: &PushOptions,
) -> Res<bool> {
    let mut env = vec![(
        "GIT_PUSH_OPTION_COUNT".to_string(),
        options.options.len().to_string(),
    )];
    for (n, option) in options.options.iter().enumerate() {
        env.push((format!("GIT_PUSH_OPTION_{n}"), option.clone()));
    }
    let Some(done) = there
        .host
        .hook_with(there, name, args, stdin, Some(env))
        .await?
    else {
        return Ok(true);
    };
    let mut messages = Messages::default();
    messages
        .add(&there.host, &format!("{}{}", done.stdout, done.stderr))
        .await?;
    messages.end(&there.host).await?;
    Ok(done.exit_code == 0)
}

pub(crate) async fn receive(
    there: &mut Repo,
    commands: &[Command],
    pack: &[u8],
    shallow: &HashSet<Oid>,
    options: &PushOptions,
) -> Res<Report> {
    let mut report = Report::default();
    if commands.iter().any(|c| !c.new.is_zero()) {
        let known: HashSet<Oid> = there.shallow.union(shallow).copied().collect();
        let got = crate::pack::store(&there.odb, pack, &known).await?;
        if let Some((from, to)) = got.missing.first() {
            say(
                &there.host,
                "error",
                &format!("{from} needs {to}, which is missing"),
            )
            .await?;
            for c in commands {
                report
                    .refs
                    .insert(c.name.clone(), Some("missing necessary objects".into()));
            }
            return Ok(report);
        }
        let mut cut = there.shallow.clone();
        for oid in shallow {
            if there.odb.contains(oid).await? && !there.shallow.contains(oid) {
                if there.config.bool("receive.shallowupdate") != Some(true) {
                    for c in commands {
                        report
                            .refs
                            .insert(c.name.clone(), Some("shallow update not allowed".into()));
                    }
                    return Ok(report);
                }
                cut.insert(*oid);
            }
        }
        crate::transport::set_shallow(there, cut).await?;
    }
    for c in commands {
        let hidden = crate::transport::is_hidden(&there.config, "receive", &c.name);
        let why = hidden.then(|| match c.new.is_zero() {
            true => "deny deleting a hidden ref".to_string(),
            false => "deny updating a hidden ref".into(),
        });
        report.refs.insert(c.name.clone(), why);
    }
    let lines = |report: &Report, all: bool| -> String {
        commands
            .iter()
            .filter(|c| all || report.refs.get(&c.name).is_some_and(Option::is_none))
            .map(|c| format!("{} {} {}\n", c.old, c.new, c.name))
            .collect()
    };
    if !run_hook(
        there,
        "pre-receive",
        &[],
        Some(lines(&report, true)),
        options,
    )
    .await?
    {
        for why in report.refs.values_mut().filter(|w| w.is_none()) {
            *why = Some("pre-receive hook declined".into());
        }
        return Ok(report);
    }
    // Deletions first, so that `a` can make room for `a/b`.
    let mut order: Vec<&Command> = commands.iter().collect();
    order.sort_by_key(|c| !c.new.is_zero());
    let mut planned = Vec::new();
    let mut failed = false;
    for c in order {
        if report.refs.get(&c.name).is_none_or(Option::is_some) {
            failed = true;
            continue;
        }
        let why = match check(there, c, options).await? {
            Some(why) => Some(why),
            // All or nothing: change them after every check has passed.
            None if options.atomic => match current(there, c).await? {
                true => {
                    planned.push(c);
                    None
                }
                false => Some("failed to update ref".into()),
            },
            None => apply(there, c).await?,
        };
        failed |= why.is_some();
        report.refs.insert(c.name.clone(), why);
        if failed && options.atomic {
            break;
        }
    }
    if options.atomic {
        if failed {
            for why in report.refs.values_mut().filter(|w| w.is_none()) {
                *why = Some("atomic push failure".into());
            }
        } else {
            for c in planned {
                let why = apply(there, c).await?;
                report.refs.insert(c.name.clone(), why);
            }
        }
    }
    let done = lines(&report, false);
    if !done.is_empty() {
        let names: Vec<&str> = done.lines().filter_map(|l| l.get(82..)).collect();
        run_hook(there, "post-receive", &[], Some(done.clone()), options).await?;
        run_hook(there, "post-update", &names, None, options).await?;
    }
    Ok(report)
}

/// Whether the reference still has the value that the pusher saw.
async fn current(there: &Repo, c: &Command) -> Res<bool> {
    Ok(there.resolve_ref(&c.name).await?.unwrap_or_default() == c.old)
}

/// Why this change is refused.
async fn check(there: &mut Repo, c: &Command, options: &PushOptions) -> Res<Option<String>> {
    let host = there.host.clone();
    let name = &c.name;
    if !name.starts_with("refs/")
        || !valid_name(name)
        || (!c.new.is_zero() && name.matches('/').count() < 2)
    {
        say(
            &host,
            "error",
            &format!("refusing to update funny ref '{name}' remotely"),
        )
        .await?;
        return Ok(Some("funny refname".into()));
    }
    let used = crate::cmd::setup::used_by(there, name, false).await?;
    let mut update = false;
    if used.is_some() {
        match deny(there.config.get("receive.denycurrentbranch")) {
            Deny::Ignore => {}
            Deny::Warn => say(&host, "warning", "updating the current branch").await?,
            Deny::UpdateInstead => update = true,
            how => {
                say(
                    &host,
                    "error",
                    &format!("refusing to update checked out branch: {name}"),
                )
                .await?;
                if how == Deny::Unset {
                    say(&host, "error", DENY_CURRENT).await?;
                }
                return Ok(Some("branch is currently checked out".into()));
            }
        }
    }
    let is_branch = name.starts_with("refs/heads/");
    if c.new.is_zero() && !c.old.is_zero() {
        if is_branch && there.config.bool("receive.denydeletes") == Some(true) {
            say(&host, "error", &format!("denying ref deletion for {name}")).await?;
            return Ok(Some("deletion prohibited".into()));
        }
        if used.is_some() || there.head_ref().await?.as_deref() == Some(name) {
            match deny(there.config.get("receive.denydeletecurrent")) {
                Deny::Ignore => {}
                Deny::Warn => say(&host, "warning", "deleting the current branch").await?,
                how => {
                    if how == Deny::Unset {
                        say(&host, "error", DENY_DELETE).await?;
                    }
                    say(
                        &host,
                        "error",
                        &format!("refusing to delete the current branch: {name}"),
                    )
                    .await?;
                    return Ok(Some("deletion of the current branch prohibited".into()));
                }
            }
        }
    }
    if is_branch
        && !c.new.is_zero()
        && !c.old.is_zero()
        && there.config.bool("receive.denynonfastforwards") == Some(true)
        && !there.is_ancestor(c.old, c.new).await?
    {
        say(
            &host,
            "error",
            &format!("denying non-fast-forward {name} (you should pull first)"),
        )
        .await?;
        return Ok(Some("non-fast-forward".into()));
    }
    let args = [name.as_str(), &c.old.hex(), &c.new.hex()];
    if !run_hook(there, "update", &args, None, options).await? {
        say(&host, "error", &format!("hook declined to update {name}")).await?;
        return Ok(Some("hook declined".into()));
    }
    if update && !c.new.is_zero() {
        return update_tree(there, used.as_deref().unwrap_or(""), c.new, options).await;
    }
    Ok(None)
}

/// `receive.denyCurrentBranch = updateInstead`
async fn update_tree(
    there: &Repo,
    path: &str,
    new: Oid,
    options: &PushOptions,
) -> Res<Option<String>> {
    let host = Arc::new(there.host.elsewhere(path.into()));
    let Some(tree) = Repo::discover(&host, &Default::default()).await? else {
        return Ok(Some(
            "denyCurrentBranch = updateInstead needs a worktree".into(),
        ));
    };
    if tree.work_tree.is_none() {
        return Ok(Some(
            "denyCurrentBranch = updateInstead needs a worktree".into(),
        ));
    }
    if tree
        .host
        .find_hook(&tree, "push-to-checkout")
        .await?
        .is_some()
    {
        return Ok(
            (!run_hook(&tree, "push-to-checkout", &[&new.hex()], None, options).await?)
                .then(|| "push-to-checkout hook declined".into()),
        );
    }
    let head = tree.head_tree().await?;
    let mut index = Index::load(&tree).await?;
    let everything = Pathspec::default();
    if index.has_conflicts()
        || !tree
            .diff_index_work(&mut index, &everything)
            .await?
            .is_empty()
    {
        return Ok(Some("Working directory has unstaged changes".into()));
    }
    if !tree
        .diff_tree_index(head, &index, &everything)
        .await?
        .is_empty()
    {
        return Ok(Some("Working directory has staged changes".into()));
    }
    let target = tree.commit(&new).await?.tree;
    match tree
        .switch_tree(
            &mut index,
            head,
            Some(target),
            crate::work::Local::Keep,
            "checkout",
        )
        .await
    {
        Ok(_) => {}
        Err(e) if e.is_recoverable() => {
            return Ok(Some("Could not update working tree to new HEAD".into()));
        }
        Err(e) => return Err(e),
    }
    index.save(&tree).await?;
    Ok(None)
}

async fn apply(there: &Repo, c: &Command) -> Res<Option<String>> {
    let host = &there.host;
    if !c.new.is_zero() && !there.odb.contains(&c.new).await? {
        return Ok(Some("bad pack".into()));
    }
    let done = if c.new.is_zero() {
        if there.ref_target(&c.name).await?.is_none() {
            say(host, "warning", "deleting a non-existent ref").await?;
            return Ok(None);
        }
        there.delete_ref(&c.name, Expect::Value(c.old)).await
    } else {
        let expect = if c.old.is_zero() {
            Expect::Missing
        } else {
            Expect::Value(c.old)
        };
        there.update_ref(&c.name, c.new, expect, "push").await
    };
    match done {
        Ok(()) => Ok(None),
        Err(GitError::Exit { .. }) if c.new.is_zero() => Ok(Some("failed to delete".into())),
        Err(e @ GitError::Exit { .. }) => {
            let text = e.text();
            say(
                host,
                "error",
                text.split_once("': ").map_or(&text[..], |t| t.1),
            )
            .await?;
            Ok(Some("failed to update ref".into()))
        }
        Err(e) => Err(e),
    }
}
