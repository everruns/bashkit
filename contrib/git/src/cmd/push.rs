//! `push`: which references go where, and what is said about it.

use std::collections::BTreeMap;

use super::branch::{Upstream, follow};
use super::fetch::{base, is_commit, summary_width};
use super::pick::hint;
use crate::args::{Parsed, Unknown, parse};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::object::Kind;
use crate::receive::Command;
use crate::refs::{Expect, Target, pretty, valid_name};
use crate::remote::{Refspec, Remote, full_names, shown_url};
use crate::repo::Repo;
use crate::transport::{Listing, Peer, PushOptions};

const SPEC: &str = "v|verbose q|quiet repo= all branches mirror d|delete tags n|dry-run porcelain f|force \
    force-with-lease? force-if-includes recurse-submodules= thin receive-pack= exec= u|set-upstream progress \
    prune verify follow-tags signed? atomic o|push-option= 4|ipv4 6|ipv6";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    /// Not looked at, or nothing to do.
    None,
    Ok,
    UpToDate,
    NotFastForward,
    Exists,
    FetchFirst,
    NeedsForce,
    Stale,
    RemoteUpdated,
    Atomic,
    Remote(String),
    NoReport,
}

impl Status {
    fn is_error(&self) -> bool {
        !matches!(self, Self::None | Self::Ok | Self::UpToDate)
    }

    /// The number that upstream's message about `--atomic` has.
    fn number(&self) -> u8 {
        match self {
            Self::NotFastForward => 2,
            Self::Exists => 3,
            Self::FetchFirst => 5,
            Self::NeedsForce => 6,
            Self::Stale => 7,
            _ => 9,
        }
    }
}

/// Our side of an update: a name or an expression, and its value. A zero
/// value deletes.
#[derive(Clone, Debug)]
struct Source {
    name: String,
    oid: Oid,
}

/// A reference over there, and what becomes of it.
#[derive(Clone, Debug)]
struct Item {
    name: String,
    old: Oid,
    new: Oid,
    from: Option<Source>,
    force: bool,
    forced: bool,
    status: Status,
    /// `--force-with-lease`: the value it has to have.
    lease: Option<Oid>,
    /// `--force-if-includes`: the value came from this tracking branch.
    tracking: Option<String>,
}

impl Item {
    fn new(name: &str, old: Oid) -> Self {
        Self {
            name: name.into(),
            old,
            new: Oid::ZERO,
            from: None,
            force: false,
            forced: false,
            status: Status::None,
            lease: None,
            tracking: None,
        }
    }
}

/// `None`: no match. `Err(())`: more than one.
fn find<'a>(
    names: impl Iterator<Item = &'a String> + Clone,
    pattern: &str,
) -> Result<Option<&'a String>, ()> {
    let (mut strong, mut weak) = (Vec::new(), Vec::new());
    for full in full_names(pattern) {
        if let Some(name) = names.clone().find(|n| **n == full) {
            let exact = name.len() == pattern.len() || name.len() == pattern.len() + 5;
            match exact || name.starts_with("refs/heads/") || name.starts_with("refs/tags/") {
                true => strong.push(name),
                false => weak.push(name),
            }
        }
    }
    match (&strong[..], &weak[..]) {
        ([one], _) | ([], [one]) => Ok(Some(one)),
        ([], []) => Ok(None),
        _ => Err(()),
    }
}

pub(crate) async fn push(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("push", SPEC, args, Unknown::Error)?;
    let all = given
        .flag("all")
        .or(given.flag("branches"))
        .unwrap_or(false);
    let modes = [
        ("--delete", given.has("delete")),
        ("--tags", given.has("tags")),
        ("--all/--branches", all),
        ("--mirror", given.has("mirror")),
    ];
    let on: Vec<&str> = modes.iter().filter(|m| m.1).map(|m| m.0).collect();
    match on[..] {
        [] | [_] => {}
        [a, b] => bail!("options '{a}' and '{b}' cannot be used together"),
        [a, b, c] => bail!("options '{a}', '{b}', and '{c}' cannot be used together"),
        _ => bail!(
            "options '--delete', '--tags', '--all/--branches', and '--mirror' cannot be used together"
        ),
    }
    if given.has("delete") && given.args.len() < 2 {
        bail!("--delete doesn't make sense without any refs");
    }
    if given.has("signed") && !matches!(given.value("signed"), Some("no" | "false" | "if-asked")) {
        bail!("signatures are not supported");
    }
    let mut options = given.values("push-option");
    if options.is_empty() {
        for option in repo.config.all("push.pushoption") {
            match option {
                "" => options.clear(),
                option => options.push(option.into()),
            }
        }
    }
    if options.iter().any(|o| o.contains('\n')) {
        bail!("push options must not have new line characters");
    }
    let name = match given
        .args
        .first()
        .cloned()
        .or(given.value("repo").map(str::to_string))
    {
        Some(name) => {
            let known = repo.config.subsections("remote");
            let group: Vec<String> = repo
                .config
                .all(&format!("remotes.{name}"))
                .flat_map(str::split_whitespace)
                .map(str::to_string)
                .collect();
            match &group[..] {
                [] => {}
                [one] => return push_one(repo, &given, one, all, options).await,
                _ => return several(repo, &given, &group).await,
            }
            if !known.contains(&name)
                && let Some((start, rest)) = name.split_once('/')
                && !rest.is_empty()
                && known.iter().any(|k| k == start)
                && !repo.host.exists(&base(repo).resolve(&name)).await?
            {
                repo.host
                    .err(format!("fatal: '{name}' is not a valid push target\n"))
                    .await?;
                hint(
                    repo,
                    "pushRepoLooksLikeRef",
                    &format!("Did you mean to use: git push {start} {rest}?"),
                )
                .await?;
                return Err(GitError::silent(128));
            }
            if name.is_empty() {
                bail!("bad repository ''");
            }
            name
        }
        None => {
            let name = repo.default_remote(true).await?;
            let branch = repo.branch().await?;
            let set = ["pushremote", "remote"].iter().any(|k| {
                branch
                    .as_ref()
                    .is_some_and(|b| repo.config.get(&format!("branch.{b}.{k}")).is_some())
            }) || repo.config.get("remote.pushdefault").is_some();
            if !set && !Remote::get(&repo.config, &name)?.configured {
                bail!(
                    "No configured push destination.\nEither specify the URL from the command-line or configure a remote repository using\n\n    \
                     git remote add <name> <url>\n\nand then push using the remote name\n\n    git push <name>\n\n\
                     To push to multiple remotes at once, configure a remote group using\n\n    \
                     git config remotes.<groupname> \"<remote1> <remote2>\"\n\nand then push using the group name\n\n    git push <groupname>\n"
                );
            }
            name
        }
    };
    push_one(repo, &given, &name, all, options).await
}

async fn several(repo: &mut Repo, given: &Parsed, names: &[String]) -> Res<i32> {
    if given.has("atomic") {
        bail!("--atomic can only be used when pushing to one remote");
    }
    let mut code = 0;
    for name in names {
        let mut args = Vec::new();
        for (option, value) in &given.given {
            args.push(match value {
                Some(value) => format!("--{option}={value}"),
                None => format!("--{option}"),
            });
        }
        args.push(name.clone());
        args.extend(given.args.iter().skip(1).cloned());
        if !given.has("quiet") {
            repo.host.out(format!("Pushing to {name}\n")).await?;
        }
        let done = match crate::roomy::roomy(|| push(repo, &args)).await {
            Err(GitError::Exit { code, message }) => {
                repo.host.err(message).await?;
                code
            }
            done => done?,
        };
        if done != 0 {
            repo.host
                .err(format!("error: could not push to {name}\n"))
                .await?;
            code = 1;
        }
    }
    Ok(code)
}

struct Run<'a> {
    given: &'a Parsed,
    specs: Vec<Refspec>,
    all: bool,
    mirror: bool,
    force: bool,
    dry: bool,
    porcelain: bool,
    verbose: i32,
    upstream: bool,
    options: Vec<String>,
}

async fn push_one(
    repo: &mut Repo,
    given: &Parsed,
    name: &str,
    all: bool,
    options: Vec<String>,
) -> Res<i32> {
    let remote = Remote::get(&repo.config, name)?;
    let mirror = given.has("mirror") || remote.mirror;
    if all && given.args.len() > 1 {
        bail!("--all can't be combined with refspecs");
    }
    if mirror && given.args.len() > 1 {
        bail!("--mirror can't be combined with refspecs");
    }
    let locals: BTreeMap<String, Oid> = repo.list_refs("refs/").await?.into_iter().collect();
    let mut specs = Vec::new();
    if given.has("tags") {
        specs.push(Refspec::for_push("refs/tags/*")?);
    }
    let mut rest = given.args.iter().skip(1);
    while let Some(arg) = rest.next() {
        let text = if arg == "tag" {
            let Some(tag) = rest.next() else {
                bail!("tag shorthand without <tag>");
            };
            format!(
                "{}refs/tags/{tag}",
                if given.has("delete") { ":" } else { "" }
            )
        } else if given.has("delete") {
            if arg.contains(':') || arg.is_empty() {
                bail!("--delete only accepts plain target ref names");
            }
            format!(":{arg}")
        } else if arg.contains(':') {
            arg.clone()
        } else {
            match find(locals.keys(), arg) {
                Ok(Some(full)) => mapped(repo, &remote, arg, full),
                _ => arg.clone(),
            }
        };
        specs.push(Refspec::for_push(&text)?);
    }
    let mut upstream = given.has("set-upstream");
    if specs.is_empty() && !all {
        if !remote.push.is_empty() {
            specs = remote.push.clone();
        } else if !mirror {
            specs.push(default_spec(repo, &remote, &mut upstream).await?);
        }
    }
    let mut run = Run {
        given,
        specs,
        all,
        mirror,
        force: given.has("force") || mirror,
        dry: given.has("dry-run"),
        porcelain: given.has("porcelain"),
        verbose: given.verbosity(),
        upstream,
        options,
    };
    if run.specs.is_empty() {
        run.specs.push(Refspec::for_push(":")?);
    }
    let mut code = 0;
    for url in remote.push_urls().to_vec() {
        code |= to_url(repo, &run, &remote, &url, &locals).await?;
    }
    Ok(code)
}

/// A name without a colon goes where `remote.<name>.push` or the upstream
/// says.
fn mapped(repo: &Repo, remote: &Remote, text: &str, full: &str) -> String {
    for spec in remote.push.iter().filter(|s| !s.is_matching()) {
        let dst = match &spec.dst {
            Some(_) => spec.map(full),
            None => spec.matches(full).then(|| full.to_string()),
        };
        if let Some(dst) = dst {
            return format!("{}{full}:{dst}", if spec.force { "+" } else { "" });
        }
    }
    if matches!(
        repo.config.get("push.default"),
        Some("upstream" | "tracking")
    ) && let Some(branch) = full.strip_prefix("refs/heads/")
    {
        let key = format!("branch.{branch}.merge");
        let mut merges = repo.config.all(&key);
        if let (Some(merge), None) = (merges.next(), merges.next()) {
            return format!("{text}:{merge}");
        }
    }
    text.into()
}

async fn default_spec(repo: &Repo, remote: &Remote, upstream: &mut bool) -> Res<Refspec> {
    let mode = repo.config.get("push.default");
    match mode {
        Some("matching") => return Refspec::for_push(":"),
        Some("nothing") => {
            bail!("You didn't specify any refspecs to push, and push.default is \"nothing\".")
        }
        None | Some("simple" | "upstream" | "tracking" | "current") => {}
        Some(other) => {
            return Err(GitError::Exit {
                code: 128,
                message: format!(
                    "error: malformed value for push.default: {other}\n\
                     error: must be one of nothing, matching, simple, upstream or current\nfatal: unable to parse 'push.default' from command-line config\n"
                ),
            });
        }
    }
    let name = &remote.name;
    let Some(branch) = repo.branch().await? else {
        bail!(
            "You are not currently on a branch.\nTo push the history leading to the current (detached HEAD)\nstate now, use\n\n    \
             git push {name} HEAD:<name-of-remote-branch>\n"
        );
    };
    let full = format!("refs/heads/{branch}");
    let auto = repo.config.bool("push.autosetupremote") == Some(true);
    let merges: Vec<String> = repo
        .config
        .all(&format!("branch.{branch}.merge"))
        .map(str::to_string)
        .collect();
    let of_branch = repo
        .config
        .get(&format!("branch.{branch}.remote"))
        .map(str::to_string);
    let same = match &of_branch {
        Some(remote) => remote == name,
        None => match &repo.config.subsections("remote")[..] {
            [one] => one == name,
            _ => name == "origin",
        },
    };
    let theirs = || -> Res<String> {
        if merges.is_empty() && auto {
            return Ok(full.clone());
        }
        if merges.is_empty() || of_branch.is_none() {
            let more = if auto {
                ""
            } else {
                "\nTo have this happen automatically for branches without a tracking\nupstream, see 'push.autoSetupRemote' in 'git help config'.\n"
            };
            bail!(
                "The current branch {branch} has no upstream branch.\nTo push the current branch and set the remote as upstream, use\n\n    \
                 git push --set-upstream {name} {branch}\n{more}"
            );
        }
        match &merges[..] {
            [one] => Ok(one.clone()),
            _ => bail!(
                "The current branch {branch} has multiple upstream branches, refusing to push."
            ),
        }
    };
    let mut dst = full.clone();
    match mode {
        Some("current") => {}
        Some("upstream" | "tracking") => {
            if !same {
                bail!(
                    "You are pushing to remote '{name}', which is not the upstream of\nyour current branch '{branch}', without telling me what to push\n\
                     to update which remote branch."
                );
            }
            dst = theirs()?;
        }
        _ if same => {
            let up = theirs()?;
            if up != full {
                let forever = if mode.is_none() {
                    "\nTo choose either option permanently, see push.default in 'git help config'.\n"
                } else {
                    ""
                };
                let avoid = if repo.config.get("branch.autosetupmerge") == Some("simple") {
                    ""
                } else {
                    "\nTo avoid automatically configuring an upstream branch when its name\nwon't match the local branch, see option 'simple' of branch.autoSetupMerge\nin 'git help config'.\n"
                };
                bail!(
                    "The upstream branch of your current branch does not match\nthe name of your current branch.  To push to the upstream branch\n\
                     on the remote, use\n\n    git push {name} HEAD:{}\n\nTo push to the branch of the same name on the remote, use\n\n    \
                     git push {name} HEAD\n{forever}{avoid}",
                    up.strip_prefix("refs/heads/").unwrap_or(&up)
                );
            }
        }
        _ => {}
    }
    if auto && merges.is_empty() {
        *upstream = true;
    }
    Refspec::for_push(&format!("{full}:{dst}"))
}

/// The left side of a refspec that is no pattern.
async fn source(repo: &Repo, locals: &BTreeMap<String, Oid>, src: &str) -> Res<Source> {
    match find(locals.keys(), src) {
        Ok(Some(name)) => Ok(Source {
            name: name.clone(),
            oid: locals[name],
        }),
        Err(()) => Err(GitError::error(
            1,
            format!("src refspec {src} matches more than one"),
        )),
        Ok(None) if src.is_empty() => Ok(Source {
            name: "(delete)".into(),
            oid: Oid::ZERO,
        }),
        Ok(None) => match repo.try_rev(src).await? {
            Some(oid) => Ok(Source {
                name: src.into(),
                oid,
            }),
            None => Err(GitError::error(
                1,
                format!("src refspec {src} does not match any"),
            )),
        },
    }
}

fn is_explicit(spec: &Refspec) -> bool {
    !spec.is_pattern() && !spec.is_matching() && !spec.negative
}

/// Give one reference over there its new value. `false`: said why not.
async fn explicit(
    repo: &Repo,
    locals: &BTreeMap<String, Oid>,
    items: &mut Vec<Item>,
    spec: &Refspec,
) -> Res<bool> {
    let host = &repo.host;
    let from = match source(repo, locals, &spec.src).await {
        Ok(from) => from,
        Err(GitError::Exit { message, .. }) => {
            host.err(message).await?;
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    let dst = match &spec.dst {
        Some(dst) => dst.clone(),
        None => match repo.ref_target(&from.name).await.unwrap_or(None) {
            Some(Target::Symbolic(name)) if name.starts_with("refs/heads/") => name,
            Some(Target::Direct(_)) => from.name.clone(),
            _ => bail!("{} cannot be resolved to branch", from.name),
        },
    };
    let names: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
    let at = match find(names.iter(), &dst) {
        Ok(Some(name)) => items.iter().position(|i| i.name == *name),
        Err(()) => {
            host.err(format!("error: dst refspec {dst} matches more than one\n"))
                .await?;
            return Ok(false);
        }
        Ok(None) => {
            let full = if dst.starts_with("refs/") {
                dst.clone()
            } else if from.oid.is_zero() {
                host.err(format!(
                    "error: unable to delete '{dst}': remote ref does not exist\n"
                ))
                .await?;
                return Ok(false);
            } else {
                // As the source: a branch, or a tag.
                let real = match valid_name(&from.name) {
                    true => repo
                        .follow_ref(&from.name)
                        .await
                        .map(|f| f.0)
                        .unwrap_or_default(),
                    false => String::new(),
                };
                match ["refs/heads/", "refs/tags/"]
                    .iter()
                    .find(|p| real.starts_with(**p))
                {
                    Some(start) => format!("{start}{dst}"),
                    None => {
                        unqualified(repo, &dst, &from).await?;
                        return Ok(false);
                    }
                }
            };
            items.push(Item::new(&full, Oid::ZERO));
            Some(items.len() - 1)
        }
    };
    let Some(item) = at.and_then(|at| items.get_mut(at)) else {
        return Ok(false);
    };
    if item.from.is_some() {
        host.err(format!(
            "error: dst ref {} receives from more than one src\n",
            item.name
        ))
        .await?;
        return Ok(false);
    }
    item.from = Some(from);
    item.force = spec.force;
    Ok(true)
}

async fn unqualified(repo: &Repo, dst: &str, from: &Source) -> Res<()> {
    let src = &from.name;
    repo.host
        .err(format!(
            "error: The destination you provided is not a full refname (i.e.,\nstarting with \"refs/\"). We tried to guess what you meant by:\n\n\
             - Looking for a ref that matches '{dst}' on the remote side.\n- Checking if the <src> being pushed ('{src}')\n  \
             is a ref in \"refs/{{heads,tags}}/\". If so we add a corresponding\n  refs/{{heads,tags}}/ prefix on the remote side.\n\n\
             Neither worked, so we gave up. You must fully qualify the ref.\n"
        ))
        .await?;
    if repo.config.bool("advice.pushunqualifiedrefname") == Some(false) {
        return Ok(());
    }
    let (what, make, place) = match repo.odb.header(&from.oid).await? {
        Some((Kind::Commit, _)) => ("commit", "create a new branch", "heads"),
        Some((Kind::Tag, _)) => ("tag", "create a new tag", "tags"),
        Some((Kind::Tree, _)) => ("tree", "tag a new tree", "tags"),
        _ => ("blob", "tag a new blob", "tags"),
    };
    repo.host
        .err(format!(
            "hint: The <src> part of the refspec is a {what} object.\nhint: Did you mean to {make} by pushing to\nhint: '{src}:refs/{place}/{dst}'?\n"
        ))
        .await
}

/// Match both sides. `false`: something was wrong with the refspecs.
async fn matching(
    repo: &Repo,
    run: &Run<'_>,
    locals: &BTreeMap<String, Oid>,
    items: &mut Vec<Item>,
) -> Res<bool> {
    let mut good = true;
    for spec in run.specs.iter().filter(|s| is_explicit(s)) {
        good &= explicit(repo, locals, items, spec).await?;
    }
    // The rest, by pattern or by having the same name.
    let pick = |name: &str, back: bool| -> Option<(String, &Refspec)> {
        for spec in run.specs.iter().filter(|s| s.is_pattern() && !s.negative) {
            let other = match (&spec.dst, back) {
                (None, _) => spec.matches(name).then(|| name.to_string()),
                (Some(_), false) => spec.map(name),
                (Some(_), true) => spec.map_back(name),
            };
            if let Some(other) = other {
                return Some((other, spec));
            }
        }
        let matching = run.specs.iter().filter(|s| s.is_matching());
        let spec = matching.max_by_key(|s| s.force)?;
        (run.mirror || name.starts_with("refs/heads/")).then(|| (name.to_string(), spec))
    };
    for (name, oid) in locals {
        repo.host.tick(2).await?;
        let Some((dst, spec)) = pick(name, false) else {
            continue;
        };
        let at = match items.iter().position(|i| i.name == dst) {
            Some(at) if items[at].from.is_some() => continue,
            Some(at) => at,
            None if spec.is_matching() && !run.all && !run.mirror => continue,
            None => {
                items.push(Item::new(&dst, Oid::ZERO));
                items.len() - 1
            }
        };
        items[at].from = Some(Source {
            name: name.clone(),
            oid: *oid,
        });
        items[at].force = spec.force;
    }
    if run
        .given
        .flag("follow-tags")
        .or(repo.config.bool("push.followtags"))
        .unwrap_or(false)
    {
        let mut tips = Vec::new();
        for item in items.iter() {
            let tip = item
                .from
                .as_ref()
                .map(|f| f.oid)
                .filter(|o| !o.is_zero())
                .unwrap_or(item.old);
            if is_commit(repo, tip).await? {
                tips.push(repo.peel_commit(tip).await?);
            }
        }
        tips.sort_unstable();
        tips.dedup();
        for (name, oid) in locals
            .range("refs/tags/".to_string()..)
            .take_while(|(n, _)| n.starts_with("refs/tags/"))
        {
            if items.iter().any(|i| i.name == *name)
                || !matches!(repo.odb.header(oid).await?, Some((Kind::Tag, _)))
                || !is_commit(repo, *oid).await?
            {
                continue;
            }
            let commit = repo.peel_commit(*oid).await?;
            for tip in &tips {
                if repo.is_ancestor(commit, *tip).await? {
                    let mut item = Item::new(name, Oid::ZERO);
                    item.from = Some(Source {
                        name: name.clone(),
                        oid: *oid,
                    });
                    items.push(item);
                    break;
                }
            }
        }
    }
    if run.given.has("prune") {
        for item in items.iter_mut().filter(|i| i.from.is_none()) {
            if let Some((src, _)) = pick(&item.name, true)
                && !locals.contains_key(&src)
            {
                item.from = Some(Source {
                    name: "(delete)".into(),
                    oid: Oid::ZERO,
                });
            }
        }
    }
    for spec in run.specs.iter().filter(|s| s.negative) {
        items.retain(|i| !i.from.as_ref().is_some_and(|f| spec.matches(&f.name)));
    }
    Ok(good)
}

/// What `git push` would do for a remote as it is configured: our name,
/// theirs, whether it is forced, and what for.
pub(super) async fn planned(
    repo: &Repo,
    remote: &Remote,
    listing: &Listing,
) -> Res<Vec<(String, String, bool, &'static str)>> {
    let given = Parsed::default();
    let mut specs = remote.push.clone();
    if specs.is_empty() {
        specs.push(Refspec::for_push(":")?);
    }
    let run = Run {
        given: &given,
        specs,
        all: false,
        mirror: false,
        force: false,
        dry: true,
        porcelain: false,
        verbose: 0,
        upstream: false,
        options: Vec::new(),
    };
    let locals: BTreeMap<String, Oid> = repo.list_refs("refs/").await?.into_iter().collect();
    let mut items: Vec<Item> = listing
        .refs
        .iter()
        .filter(|r| r.name != "HEAD")
        .map(|r| Item::new(&r.name, r.oid))
        .collect();
    matching(repo, &run, &locals, &mut items).await?;
    let mut out = Vec::new();
    for item in items {
        let Some(from) = &item.from else {
            continue;
        };
        let what = if from.oid.is_zero() {
            "delete"
        } else if from.oid == item.old {
            "up to date"
        } else if item.old.is_zero() {
            "create"
        } else if is_commit(repo, item.old).await?
            && is_commit(repo, from.oid).await?
            && repo.is_ancestor(item.old, from.oid).await?
        {
            "fast-forwardable"
        } else {
            "local out of date"
        };
        out.push((from.name.clone(), item.name.clone(), item.force, what));
    }
    Ok(out)
}

/// `--force-with-lease`
async fn leases(repo: &Repo, run: &Run<'_>, remote: &Remote, items: &mut [Item]) -> Res<()> {
    let includes = run
        .given
        .flag("force-if-includes")
        .or(repo.config.bool("push.useforceifincludes"))
        .unwrap_or(false);
    let mut rest = false;
    let mut entries: Vec<(String, Option<Oid>)> = Vec::new();
    for (name, value) in &run.given.given {
        match (name.as_str(), value) {
            ("no-force-with-lease", _) => {
                rest = false;
                entries.clear();
            }
            ("force-with-lease", None) => rest = true,
            ("force-with-lease", Some(value)) => {
                let (name, expect) = value
                    .split_once(':')
                    .map_or((value.as_str(), None), |(n, e)| (n, Some(e)));
                if !valid_name(name) {
                    return Err(GitError::error(
                        129,
                        format!("'{name}' is not a valid refname"),
                    ));
                }
                let expect = match expect {
                    None => None,
                    Some("") => Some(Oid::ZERO),
                    Some(text) => match repo.try_rev(text).await? {
                        Some(oid) => Some(oid),
                        None => {
                            return Err(GitError::error(
                                129,
                                format!("cannot parse expected object name '{text}'"),
                            ));
                        }
                    },
                };
                entries.push((name.into(), expect));
            }
            _ => {}
        }
    }
    let track = async |item: &mut Item| -> Res<()> {
        let tracking = remote.tracking(&item.name);
        let value = match &tracking {
            Some(name) => repo.resolve_ref(name).await?,
            None => None,
        };
        item.lease = Some(value.unwrap_or_default());
        if includes && value.is_some() {
            item.tracking = tracking;
        }
        Ok(())
    };
    for (name, expect) in entries {
        for item in items
            .iter_mut()
            .filter(|i| i.lease.is_none() && crate::remote::stands_for(&name, &i.name))
        {
            match expect {
                Some(oid) => item.lease = Some(oid),
                None => track(item).await?,
            }
        }
    }
    if rest {
        for item in items.iter_mut().filter(|i| i.lease.is_none()) {
            track(item).await?;
        }
    }
    Ok(())
}

/// Whether what the other side has was part of our branch at some time.
async fn included(repo: &Repo, item: &Item) -> Res<bool> {
    if !item.name.starts_with("refs/heads/") || !is_commit(repo, item.old).await? {
        return Ok(false);
    }
    for entry in repo
        .read_log(&item.name)
        .await?
        .unwrap_or_default()
        .iter()
        .rev()
        .take(1000)
    {
        if entry.new == item.old
            || (is_commit(repo, entry.new).await? && repo.is_ancestor(item.old, entry.new).await?)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn decide(repo: &Repo, run: &Run<'_>, items: &mut [Item]) -> Res<()> {
    for item in items.iter_mut() {
        repo.host.tick(2).await?;
        match &item.from {
            Some(from) => item.new = from.oid,
            None if run.mirror => {}
            None => continue,
        }
        if !item.new.is_zero() && item.old == item.new {
            item.status = Status::UpToDate;
            continue;
        }
        let mut force = item.force || run.force;
        let mut why = None;
        if let Some(lease) = item.lease {
            if lease != item.old {
                why = Some(Status::Stale);
            } else if item.tracking.is_some() && !included(repo, item).await? {
                why = Some(Status::RemoteUpdated);
            } else {
                force = true;
            }
        }
        if why.is_none() && !item.new.is_zero() && !item.old.is_zero() {
            if item.name.starts_with("refs/tags/") {
                why = Some(Status::Exists);
            } else if !repo.odb.contains(&item.old).await? {
                why = Some(Status::FetchFirst);
            } else if !is_commit(repo, item.old).await? || !is_commit(repo, item.new).await? {
                why = Some(Status::NeedsForce);
            } else if !repo
                .is_ancestor(
                    repo.peel_commit(item.old).await?,
                    repo.peel_commit(item.new).await?,
                )
                .await?
            {
                why = Some(Status::NotFastForward);
            }
        }
        match why {
            Some(why) if !force => item.status = why,
            why => item.forced = why.is_some(),
        }
    }
    Ok(())
}

async fn to_url(
    repo: &mut Repo,
    run: &Run<'_>,
    remote: &Remote,
    url: &str,
    locals: &BTreeMap<String, Oid>,
) -> Res<i32> {
    let shown = shown_url(url);
    if run.verbose > 0 {
        repo.host.err(format!("Pushing to {shown}\n")).await?;
    }
    let failed = format!("error: failed to push some refs to '{shown}'\n");
    // Look at our side first, before the network.
    let mut good = true;
    for spec in run.specs.iter().filter(|s| is_explicit(s)) {
        if let Err(e) = source(repo, locals, &spec.src).await {
            let GitError::Exit { message, .. } = e else {
                return Err(e);
            };
            repo.host.err(message).await?;
            good = false;
        }
    }
    if !good {
        repo.host.err(failed).await?;
        return Ok(1);
    }
    let mut peer = Peer::open(&base(repo), &repo.config, url).await?;
    let listing = peer.list_for_push().await?;
    let mut items: Vec<Item> = listing
        .refs
        .iter()
        .map(|r| Item::new(&r.name, r.oid))
        .collect();
    if !matching(repo, run, locals, &mut items).await? {
        repo.host.err(failed).await?;
        return Ok(1);
    }
    leases(repo, run, remote, &mut items).await?;
    decide(repo, run, &mut items).await?;
    if run.given.flag("verify") != Some(false)
        && repo.host.find_hook(repo, "pre-push").await?.is_some()
    {
        let lines: String = items
            .iter()
            .filter(|i| {
                !matches!(
                    i.status,
                    Status::NotFastForward
                        | Status::RemoteUpdated
                        | Status::Stale
                        | Status::UpToDate
                )
            })
            .filter_map(|i| {
                Some(format!(
                    "{} {} {} {}\n",
                    i.from.as_ref()?.name,
                    i.new,
                    i.name,
                    i.old
                ))
            })
            .collect();
        let done = repo
            .host
            .hook_with(repo, "pre-push", &[&remote.name, url], Some(lines), None)
            .await?;
        if done.is_some_and(|d| d.exit_code != 0) {
            repo.host.err(failed).await?;
            return Ok(1);
        }
    }
    send(repo, run, &mut peer, &listing, &mut items).await?;

    let error = items.iter().any(|i| i.status.is_error());
    if run.verbose >= 0 || error {
        report(repo, run, &shown, &items).await?;
    }
    if run.upstream {
        set_upstreams(repo, run, remote, &items).await?;
    }
    if !run.dry {
        track(repo, run, remote, url, &items).await?;
    }
    let answered = !items.iter().any(|i| {
        matches!(
            i.status,
            Status::Remote(_) | Status::NoReport | Status::Atomic
        )
    });
    if run.porcelain && answered {
        repo.host.out("Done\n").await?;
    } else if run.verbose >= 0
        && !error
        && items
            .iter()
            .all(|i| matches!(i.status, Status::None | Status::UpToDate))
    {
        repo.host.err("Everything up-to-date\n").await?;
    }
    if !error {
        return Ok(0);
    }
    repo.host.err(failed).await?;
    advise(repo, &items).await?;
    Ok(1)
}

async fn send(
    repo: &Repo,
    run: &Run<'_>,
    peer: &mut Peer,
    listing: &Listing,
    items: &mut [Item],
) -> Res<()> {
    let ready = |i: &Item| i.status == Status::None && (i.from.is_some() || run.mirror);
    let atomic = run.given.has("atomic");
    if atomic && let Some(bad) = items.iter().find(|i| i.status.is_error()) {
        repo.host
            .err(format!(
                "error: atomic push failed for ref {}. status: {}\n",
                bad.name,
                bad.status.number()
            ))
            .await?;
        for item in items.iter_mut().filter(|i| ready(i)) {
            item.status = Status::Atomic;
        }
        return Ok(());
    }
    if run.dry {
        for item in items.iter_mut().filter(|i| ready(i)) {
            item.status = Status::Ok;
        }
        return Ok(());
    }
    let commands: Vec<Command> = items
        .iter()
        .filter(|i| ready(i))
        .map(|i| Command {
            name: i.name.clone(),
            old: i.old,
            new: i.new,
        })
        .collect();
    if commands.is_empty() {
        return Ok(());
    }
    let options = PushOptions {
        atomic,
        quiet: run.verbose < 0,
        options: run.options.clone(),
    };
    let result = peer.push(repo, &commands, listing, &options).await?;
    if let Some(why) = &result.unpack {
        repo.host
            .err(format!("error: remote unpack failed: {why}\n"))
            .await?;
    }
    for item in items.iter_mut().filter(|i| ready(i)) {
        item.status = match result.refs.get(&item.name) {
            Some(None) => Status::Ok,
            Some(Some(why)) => Status::Remote(why.clone()),
            None => Status::NoReport,
        };
    }
    Ok(())
}

async fn report(repo: &Repo, run: &Run<'_>, url: &str, items: &[Item]) -> Res<()> {
    let width = summary_width(repo, items.iter().flat_map(|i| [i.old, i.new])).await?;
    let first = if run.verbose > 0 || run.porcelain {
        Some(Status::UpToDate)
    } else {
        None
    };
    let order = items
        .iter()
        .filter(|i| Some(&i.status) == first.as_ref())
        .chain(items.iter().filter(|i| i.status == Status::Ok))
        .chain(items.iter().filter(|i| i.status.is_error()));
    let mut text = String::new();
    for item in order {
        if text.is_empty() {
            text = format!("To {url}\n");
        }
        let gone = item.new.is_zero();
        let from = item.from.as_ref().map(|f| f.name.as_str());
        let mut remote_from = from;
        if gone {
            remote_from = None;
        }
        let (flag, summary, from, why): (char, String, Option<&str>, Option<&str>) =
            match &item.status {
                Status::None => continue,
                Status::UpToDate => ('=', "[up to date]".into(), from, None),
                Status::Ok if gone => ('-', "[deleted]".into(), None, None),
                Status::Ok if item.old.is_zero() => {
                    let what = if item.name.starts_with("refs/tags/") {
                        "[new tag]"
                    } else if item.name.starts_with("refs/heads/") {
                        "[new branch]"
                    } else {
                        "[new reference]"
                    };
                    ('*', what.into(), from, None)
                }
                Status::Ok => {
                    let (a, b) = (repo.short(&item.old).await?, repo.short(&item.new).await?);
                    match item.forced {
                        true => ('+', format!("{a}...{b}"), from, Some("forced update")),
                        false => (' ', format!("{a}..{b}"), from, None),
                    }
                }
                Status::Remote(why) => ('!', "[remote rejected]".into(), remote_from, Some(why)),
                Status::NoReport => (
                    '!',
                    "[remote failure]".into(),
                    remote_from,
                    Some("remote failed to report status"),
                ),
                status => {
                    let why = match status {
                        Status::NotFastForward => "non-fast-forward",
                        Status::Exists => "already exists",
                        Status::FetchFirst => "fetch first",
                        Status::NeedsForce => "needs force",
                        Status::Stale => "stale info",
                        Status::RemoteUpdated => "remote ref updated since checkout",
                        _ => "atomic push failed",
                    };
                    ('!', "[rejected]".into(), from, Some(why))
                }
            };
        if run.porcelain {
            text.push_str(&format!(
                "{flag}\t{}:{}\t{summary}",
                from.unwrap_or(""),
                item.name
            ));
        } else {
            text.push_str(&format!(" {flag} {summary:<width$} "));
            if let Some(from) = from {
                text.push_str(&format!("{} -> ", pretty(from)));
            }
            text.push_str(pretty(&item.name));
        }
        if let Some(why) = why {
            text.push_str(&format!(" ({why})"));
        }
        text.push('\n');
    }
    match run.porcelain {
        true => repo.host.out(text).await,
        false => repo.host.err(text).await,
    }
}

async fn set_upstreams(repo: &mut Repo, run: &Run<'_>, remote: &Remote, items: &[Item]) -> Res<()> {
    for item in items
        .iter()
        .filter(|i| matches!(i.status, Status::Ok | Status::UpToDate) && !i.new.is_zero())
    {
        let Some(from) = &item.from else {
            continue;
        };
        let local = match valid_name(&from.name) {
            true => repo.follow_ref(&from.name).await?.0,
            false => continue,
        };
        let (Some(local), Some(theirs)) = (
            local.strip_prefix("refs/heads/"),
            item.name.strip_prefix("refs/heads/"),
        ) else {
            continue;
        };
        if run.dry {
            if run.verbose >= 0 {
                repo.host
                    .out(format!(
                        "Would set upstream of '{local}' to '{theirs}' of '{}'\n",
                        remote.name
                    ))
                    .await?;
            }
            continue;
        }
        let full = remote
            .tracking(&item.name)
            .unwrap_or_else(|| item.name.clone());
        let up = Upstream {
            remote: remote.name.clone(),
            merge: item.name.clone(),
            full,
        };
        follow(repo, local, &up, run.verbose < 0).await?;
    }
    Ok(())
}

/// Our copies of what the other side has now.
async fn track(repo: &Repo, run: &Run<'_>, remote: &Remote, url: &str, items: &[Item]) -> Res<()> {
    let mut known = remote.clone();
    if !remote.configured && remote.push_urls().len() == 1 {
        // A plain URL that belongs to one of the remotes.
        let mut found = Vec::new();
        for name in repo.config.subsections("remote") {
            let other = Remote::get(&repo.config, &name)?;
            if other.configured && other.push_urls().iter().any(|u| u == url) {
                found.push(other);
            }
        }
        match found.pop() {
            Some(one) if found.is_empty() => known = one,
            _ => {}
        }
    }
    for item in items
        .iter()
        .filter(|i| matches!(i.status, Status::Ok | Status::UpToDate))
    {
        let Some(name) = known.tracking(&item.name) else {
            continue;
        };
        if run.verbose > 0 {
            repo.host
                .err(format!("updating local tracking ref '{name}'\n"))
                .await?;
        }
        let old = repo.resolve_ref(&name).await?;
        if item.new.is_zero() {
            if old.is_some() {
                repo.delete_ref(&name, Expect::Anything).await?;
            }
        } else if old != Some(item.new) {
            match repo
                .update_ref(&name, item.new, Expect::Anything, "update by push")
                .await
            {
                Err(e) if e.is_recoverable() => {
                    repo.host.err(format!("error: {}\n", e.text())).await?
                }
                done => done?,
            }
        }
    }
    Ok(())
}

async fn advise(repo: &Repo, items: &[Item]) -> Res<()> {
    let head = repo.head_ref().await?;
    let has = |status: Status| items.iter().any(|i| i.status == status);
    let on_head = items
        .iter()
        .any(|i| i.status == Status::NotFastForward && Some(&i.name) == head.as_ref());
    let (key, text) = if on_head {
        (
            "pushnonffcurrent",
            "Updates were rejected because the tip of your current branch is behind\nits remote counterpart. If you want to integrate the remote changes,\nuse 'git pull' before pushing again.\nSee the 'Note about fast-forwards' in 'git push --help' for details.",
        )
    } else if has(Status::NotFastForward) {
        (
            "pushnonffmatching",
            "Updates were rejected because a pushed branch tip is behind its remote\ncounterpart. If you want to integrate the remote changes, use 'git pull'\nbefore pushing again.\nSee the 'Note about fast-forwards' in 'git push --help' for details.",
        )
    } else if has(Status::Exists) {
        (
            "pushalreadyexists",
            "Updates were rejected because the tag already exists in the remote.",
        )
    } else if has(Status::FetchFirst) {
        (
            "pushfetchfirst",
            "Updates were rejected because the remote contains work that you do not\nhave locally. This is usually caused by another repository pushing to\nthe same ref. If you want to integrate the remote changes, use\n'git pull' before pushing again.\nSee the 'Note about fast-forwards' in 'git push --help' for details.",
        )
    } else if has(Status::NeedsForce) {
        (
            "pushneedsforce",
            "You cannot update a remote ref that points at a non-commit object,\nor update a remote ref to make it point at a non-commit object,\nwithout using the '--force' option.\n",
        )
    } else if has(Status::RemoteUpdated) {
        (
            "pushrefneedsupdate",
            "Updates were rejected because the tip of the remote-tracking branch has\nbeen updated since the last checkout. If you want to integrate the\nremote changes, use 'git pull' before pushing again.\nSee the 'Note about fast-forwards' in 'git push --help' for details.",
        )
    } else {
        return Ok(());
    };
    if repo.config.bool(&format!("advice.{key}")) == Some(false)
        || repo.config.bool("advice.pushupdaterejected") == Some(false)
    {
        return Ok(());
    }
    let lines: String = text.lines().map(|l| format!("hint: {l}\n")).collect();
    repo.host.err(lines).await
}
