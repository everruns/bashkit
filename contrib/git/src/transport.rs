//! Repositories at the other end: over HTTP(S), or in another directory.
//!
//! Decisions:
//! - HTTP goes through the shell's own client, so its allowlist, size limits
//!   and credential rules hold for git too. A redirect is followed by hand,
//!   on the first request only, and each hop passes the allowlist again.
//! - Fetching speaks protocol version 2, with version 0 for old servers.
//!   Pushing has only version 0, in upstream git as well.
//! - A directory is opened as a second [`Repo`]; no helper programs run.
//! - ssh:// and git:// are refused: they need raw sockets.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use bashkit::vfs_join;

use crate::config::Config;
#[cfg(feature = "http_client")]
use crate::error::fatal;
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::{Host, Lease};
use crate::object::{Commit, Kind};
use crate::receive::{Command, Report};
use crate::refs::{Target, valid_name};
use crate::remote::shown_url;
use crate::repo::{Globals, Repo, git_dir_at};
use crate::revs::Walk;

/// A reference on the other side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ref {
    pub(crate) name: String,
    pub(crate) oid: Oid,
    pub(crate) peeled: Option<Oid>,
    pub(crate) symref: Option<String>,
}

/// What the other side has.
#[derive(Clone, Debug, Default)]
pub(crate) struct Listing {
    pub(crate) refs: Vec<Ref>,
    /// The branch `HEAD` names, also when it has no commit yet.
    pub(crate) head: Option<String>,
}

impl Listing {
    pub(crate) fn get(&self, name: &str) -> Option<&Ref> {
        self.refs.iter().find(|r| r.name == name)
    }
}

/// How much history to get.
#[derive(Clone, Debug, Default)]
pub(crate) struct Depth {
    pub(crate) commits: Option<u64>,
    /// `commits` counts from where our history ends now (`--deepen`).
    pub(crate) relative: bool,
    pub(crate) since: Option<i64>,
    pub(crate) exclude: Vec<String>,
}

/// `--unshallow`
pub(crate) const INFINITE: u64 = 0x7fff_ffff;

impl Depth {
    pub(crate) fn is_set(&self) -> bool {
        self.commits.is_some() || self.since.is_some() || !self.exclude.is_empty()
    }
}

pub(crate) enum Peer {
    Local(Box<Repo>),
    Http(Http),
}

/// `%2B` is `+`, in URLs but not in plain paths. `+` stays as it is, and so
/// does `%00`, as in git.
fn url_decode(text: &str) -> Cow<'_, str> {
    if !text.contains('%') {
        return Cow::Borrowed(text);
    }
    let (mut out, mut rest) = (Vec::with_capacity(text.len()), text.as_bytes());
    while let Some((&first, after)) = rest.split_first() {
        let digit = |at: usize| after.get(at).and_then(|b| char::from(*b).to_digit(16));
        match (first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) if high + low > 0 => {
                out.push((high * 16 + low) as u8);
                rest = &after[2..];
            }
            _ => {
                out.push(first);
                rest = after;
            }
        }
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

/// Whether a URL is a path in the file system, and which.
pub(crate) fn local_path(url: &str) -> Option<Cow<'_, str>> {
    if let Some(path) = url.strip_prefix("file://") {
        return Some(url_decode(path));
    }
    if url.contains("://") {
        return None;
    }
    // `host:path` is ssh, unless a slash comes first.
    match url.split_once(':') {
        Some((host, _)) if !host.contains('/') => None,
        _ => Some(Cow::Borrowed(url)),
    }
}

/// The repository at a path, with the endings git tries.
pub(crate) async fn find_local(host: &Host, path: &str) -> Res<Option<PathBuf>> {
    let base = host.resolve(&crate::config::expand_home(host, path));
    for end in ["/.git", "", ".git/.git", ".git"] {
        let at = match end.strip_prefix('/') {
            Some(end) => vfs_join(&base, end),
            None => crate::host::with_suffix(&base, end),
        };
        if host.exists(&at).await?
            && let Some(dir) = match host.is_dir(&at).await? {
                true => crate::repo::is_git_dir(host, &at).await?.then_some(at),
                // A `.git` file of a linked working tree.
                false => match end.ends_with(".git") && at.parent().is_some() {
                    true => git_dir_at(host, at.parent().unwrap_or(&at)).await?,
                    false => None,
                },
            }
        {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

pub(crate) fn unreadable(name: &str) -> GitError {
    GitError::Exit {
        code: 128,
        message: format!(
            "fatal: '{name}' does not appear to be a git repository\n\
             fatal: Could not read from remote repository.\n\n\
             Please make sure you have the correct access rights\nand the repository exists.\n"
        ),
    }
}

impl Peer {
    pub(crate) async fn open(host: &Arc<Host>, config: &Config, url: &str) -> Res<Self> {
        if let Some(path) = local_path(url) {
            let Some(dir) = find_local(host, &path).await? else {
                return Err(unreadable(&path));
            };
            return Self::open_dir(host, dir).await;
        }
        // `ext::command` would start one: like real git, not without a setting,
        // and there is none here.
        if let Some((helper, _)) = url.split_once("::")
            && !helper.is_empty()
            && helper.chars().all(|c| c.is_ascii_alphanumeric())
        {
            match helper {
                "ext" | "fd" => bail!("transport '{helper}' not allowed"),
                _ => bail!("unable to find remote helper for '{helper}'"),
            }
        }
        let scheme = url.split_once("://").map_or("ssh", |u| u.0);
        match scheme {
            "http" | "https" => Ok(Self::Http(Http::new(host, config, url)?)),
            "ssh" | "git" | "git+ssh" | "ssh+git" => {
                let path = url.split_once("://").map_or(url, |u| u.1);
                let path = path.rsplit_once('@').map_or(path, |p| p.1).replacen(
                    ':',
                    "/",
                    usize::from(!url.contains("://")),
                );
                bail!(
                    "transport '{scheme}' is not supported; use https://{path}\n\
                     hint: To use https:// for all of them, run\n\
                     hint:   git config --global url.\"https://<host>/\".insteadOf \"<the start of the URL>\""
                )
            }
            other => Err(GitError::Exit {
                code: 128,
                message: format!(
                    "git: 'remote-{other}' is not a git command. See 'git --help'.\n\
                     fatal: remote helper '{other}' aborted session\n"
                ),
            }),
        }
    }

    pub(crate) async fn open_dir(host: &Arc<Host>, dir: PathBuf) -> Res<Self> {
        let there = Arc::new(host.elsewhere(dir.clone()));
        // The working tree matters to `receive.denyCurrentBranch`.
        let top = match dir.file_name().is_some_and(|n| n == ".git") {
            true => dir.parent().map(PathBuf::from),
            false => match host.read_opt(&vfs_join(&dir, "gitdir")).await? {
                Some(text) => PathBuf::from(String::from_utf8_lossy(&text).trim())
                    .parent()
                    .map(PathBuf::from),
                None => None,
            },
        };
        let repo = Repo::open(&there, dir, top, None, &Globals::default()).await?;
        Ok(Self::Local(Box::new(repo)))
    }

    /// The references, for fetching. `prefixes`: only those that start with
    /// one of these are needed; the other side may send more.
    pub(crate) async fn list(&mut self, prefixes: &[String]) -> Res<Listing> {
        match self {
            Self::Local(repo) => list_local(repo, "uploadpack").await,
            Self::Http(http) => http.list(prefixes).await,
        }
    }

    /// The references, for pushing.
    pub(crate) async fn list_for_push(&mut self) -> Res<Listing> {
        match self {
            Self::Local(repo) => {
                let mut list = list_local(repo, "receive").await?;
                list.refs.retain(|r| r.name != "HEAD");
                Ok(list)
            }
            Self::Http(http) => http.list_for_push().await,
        }
    }

    /// Get `wants` and what they need into `repo`.
    pub(crate) async fn fetch(
        &mut self,
        repo: &mut Repo,
        wants: &[Oid],
        listing: &Listing,
        depth: &Depth,
        tags: bool,
        url: &str,
    ) -> Res<()> {
        let mut wants = wants.to_vec();
        wants.sort_unstable();
        wants.dedup();
        if !depth.is_set() {
            let mut left = Vec::new();
            for want in wants {
                if !repo.odb.contains(&want).await? {
                    left.push(want);
                }
            }
            wants = left;
        }
        if wants.is_empty() {
            return Ok(());
        }
        let got = match self {
            Self::Local(there) => {
                fetch_local(there, repo, &wants, depth, tags.then_some(listing)).await?
            }
            Self::Http(http) => http.fetch(repo, &wants, listing, depth, tags).await?,
        };
        let mut shallow = repo.shallow.clone();
        for oid in &got.unshallow {
            shallow.remove(oid);
        }
        shallow.extend(&got.shallow);
        let new = crate::pack::store(&repo.odb, &got.pack, &shallow).await?;
        let mut whole = new.missing.is_empty();
        for want in &wants {
            whole = whole && repo.odb.contains(want).await?;
        }
        if !whole {
            return Err(GitError::error(
                1,
                format!("{} did not send all necessary objects\n", shown_url(url)),
            ));
        }
        set_shallow(repo, shallow).await
    }

    /// Send objects and ask for the changes of references.
    pub(crate) async fn push(
        &mut self,
        repo: &Repo,
        commands: &[Command],
        listing: &Listing,
        options: &PushOptions,
    ) -> Res<Report> {
        let news: Vec<Oid> = commands
            .iter()
            .map(|c| c.new)
            .filter(|o| !o.is_zero())
            .collect();
        let mut haves = Vec::new();
        for have in listing.refs.iter().map(|r| r.oid) {
            if repo.odb.contains(&have).await? {
                haves.push(have);
            }
        }
        let objects = match news.is_empty() {
            true => Vec::new(),
            false => objects_between(repo, &news, &haves, None).await?,
        };
        match self {
            Self::Local(there) => {
                if !options.options.is_empty()
                    && there.config.bool("receive.advertisepushoptions") != Some(true)
                {
                    return Err(GitError::Exit {
                        code: 128,
                        message: "fatal: the receiving end does not support push options\nfatal: the remote end hung up unexpectedly\n".into(),
                    });
                }
                let (pack, _leases) = crate::pack::build(&repo.odb, &objects).await?;
                crate::receive::receive(there, commands, &pack, &repo.shallow, options).await
            }
            Self::Http(http) => {
                let pack = match news.is_empty() {
                    true => None,
                    false => Some(crate::pack::build(&repo.odb, &objects).await?),
                };
                http.push(repo, commands, pack.as_ref().map(|p| &p.0[..]), options)
                    .await
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PushOptions {
    pub(crate) atomic: bool,
    pub(crate) quiet: bool,
    pub(crate) options: Vec<String>,
}

pub(crate) async fn set_shallow(repo: &mut Repo, shallow: HashSet<Oid>) -> Res<()> {
    if shallow == repo.shallow {
        return Ok(());
    }
    let path = vfs_join(&repo.common_dir, "shallow");
    if shallow.is_empty() {
        repo.host.remove(&path).await?;
    } else {
        let mut lines: Vec<String> = shallow.iter().map(|o| format!("{o}\n")).collect();
        lines.sort_unstable();
        repo.host
            .replace_locked(&path, lines.concat().as_bytes())
            .await?;
    }
    repo.shallow = shallow;
    Ok(())
}

// ---- another directory ----

/// `transfer.hideRefs` and its two siblings.
pub(crate) fn is_hidden(config: &Config, section: &str, name: &str) -> bool {
    let mut hidden = false;
    for entry in config
        .all("transfer.hiderefs")
        .chain(config.all(&format!("{section}.hiderefs")))
    {
        let (hide, prefix) = match entry.strip_prefix('!') {
            Some(prefix) => (false, prefix),
            None => (true, entry),
        };
        let prefix = prefix.trim_start_matches('^').trim_end_matches('/');
        if name
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        {
            hidden = hide;
        }
    }
    hidden
}

pub(crate) async fn list_local(repo: &Repo, section: &str) -> Res<Listing> {
    let mut out = Listing::default();
    let packed = repo.packed_refs().await?;
    if let Some(Target::Symbolic(name)) = repo.ref_target("HEAD").await? {
        out.head = Some(name);
    }
    if let Some(oid) = repo.head().await? {
        out.refs.push(Ref {
            name: "HEAD".into(),
            oid,
            peeled: None,
            symref: out.head.clone(),
        });
    }
    for (name, oid) in repo.list_refs("refs/").await? {
        repo.host.tick(2).await?;
        if is_hidden(&repo.config, section, &name) {
            continue;
        }
        let peeled = match packed.get(&name) {
            Some((at, Some(peeled))) if *at == oid => Some(*peeled),
            _ => match repo.odb.header(&oid).await? {
                Some((Kind::Tag, _)) => Some(repo.peel(oid).await?),
                Some(_) => None,
                None => {
                    repo.host
                        .err(format!("error: {name} does not point to a valid object!\n"))
                        .await?;
                    continue;
                }
            },
        };
        let symref = match repo.ref_target(&name).await? {
            Some(Target::Symbolic(target)) => Some(target),
            _ => None,
        };
        out.refs.push(Ref {
            name,
            oid,
            peeled,
            symref,
        });
    }
    Ok(out)
}

struct Got {
    pack: Vec<u8>,
    _leases: Vec<Lease>,
    shallow: Vec<Oid>,
    unshallow: Vec<Oid>,
}

/// Commits reachable from `starts`, not going past `stop`.
async fn closure(
    repo: &Repo,
    starts: &[Oid],
    stop: &HashSet<Oid>,
) -> Res<(HashMap<Oid, Commit>, Vec<Lease>)> {
    let mut out: HashMap<Oid, Commit> = HashMap::new();
    let mut leases = Vec::new();
    let mut waiting = starts.to_vec();
    while let Some(oid) = waiting.pop() {
        if out.contains_key(&oid) {
            continue;
        }
        repo.host.tick(4).await?;
        let commit = repo.commit(&oid).await?;
        if !stop.contains(&oid) {
            waiting.extend(&commit.parents);
        }
        leases.push(repo.host.lease(256 + commit.message.len())?);
        out.insert(oid, commit);
    }
    Ok((out, leases))
}

/// The commits to send for a history that is cut somewhere.
struct Cut {
    commits: HashMap<Oid, Commit>,
    /// Trees that the other side has already.
    had: Vec<Oid>,
}

/// Objects that `wants` need and `haves` do not. All of them are in `repo`.
async fn objects_between(
    repo: &Repo,
    wants: &[Oid],
    haves: &[Oid],
    cut: Option<&Cut>,
) -> Res<Vec<Oid>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut trees = Vec::new();
    let mut hidden = Vec::new();
    let mut commits = Vec::new();
    let had: HashSet<Oid> = haves.iter().copied().collect();
    for want in wants {
        let mut oid = *want;
        loop {
            if had.contains(&oid) {
                break;
            }
            let Some((kind, _)) = repo.odb.header(&oid).await? else {
                bail!("bad object {oid}");
            };
            match kind {
                Kind::Commit => commits.push(oid),
                Kind::Tree | Kind::Blob => trees.push(oid),
                Kind::Tag => {
                    if seen.insert(oid) {
                        out.push(oid);
                    }
                    oid = repo.odb.tag(&oid).await?.target;
                    continue;
                }
            }
            break;
        }
    }
    let mut have_commits = Vec::new();
    for have in haves {
        let have = repo.peel(*have).await?;
        match repo.odb.header(&have).await? {
            Some((Kind::Commit, _)) => have_commits.push(have),
            Some((Kind::Tree | Kind::Blob, _)) => hidden.push(have),
            _ => {}
        }
    }
    match cut {
        Some(cut) => {
            hidden.extend(&cut.had);
            for (oid, commit) in &cut.commits {
                out.push(*oid);
                trees.push(commit.tree);
            }
        }
        None if !commits.is_empty() => {
            let mut edge = HashSet::new();
            let mut walk = Walk::new(repo);
            for oid in &have_commits {
                walk.push(*oid, true).await?;
                edge.insert(*oid);
            }
            for oid in &commits {
                walk.push(*oid, false).await?;
            }
            while let Some(found) = walk.next().await? {
                out.push(found.oid);
                seen.insert(found.oid);
                trees.push(found.commit.tree);
                edge.extend(&found.commit.parents);
            }
            for oid in edge {
                if !seen.contains(&oid) && repo.odb.contains(&oid).await? {
                    hidden.push(repo.commit(&oid).await?.tree);
                }
            }
        }
        None => {}
    }
    let _lease = repo.host.lease((out.len() + trees.len()) * 40)?;
    // A wanted blob goes through as it is: only trees are opened.
    let mut blobs = Vec::new();
    let mut real = Vec::new();
    for oid in trees {
        match repo.odb.header(&oid).await? {
            Some((Kind::Blob, _)) => blobs.push(oid),
            _ => real.push(oid),
        }
    }
    hidden.sort_unstable();
    hidden.dedup();
    out.extend(
        crate::cmd::log::objects_of(repo, &real, &hidden, &crate::pathspec::Pathspec::default())
            .await?
            .into_iter()
            .map(|o| o.0),
    );
    out.extend(blobs);
    let mut once = HashSet::new();
    out.retain(|o| once.insert(*o));
    Ok(out)
}

async fn commits_of(repo: &Repo, oids: &[Oid]) -> Res<Vec<Oid>> {
    let mut out = Vec::new();
    for oid in oids {
        let oid = repo.peel(*oid).await?;
        if matches!(repo.odb.header(&oid).await?, Some((Kind::Commit, _))) {
            out.push(oid);
        }
    }
    Ok(out)
}

/// What `git upload-pack` does.
async fn fetch_local(
    there: &Repo,
    here: &Repo,
    wants: &[Oid],
    depth: &Depth,
    tags: Option<&Listing>,
) -> Res<Got> {
    for want in wants {
        if !there.odb.contains(want).await? {
            return Err(GitError::Exit {
                code: 128,
                message: format!(
                    "fatal: git upload-pack: not our ref {want}\nfatal: remote error: upload-pack: not our ref {want}\n"
                ),
            });
        }
    }
    let mut haves = Vec::new();
    for tip in our_tips(here).await? {
        if there.odb.contains(&tip).await? {
            haves.push(tip);
        }
    }
    let (mut shallow, mut unshallow) = (Vec::new(), Vec::new());
    let mut _held = Vec::new();
    let cut = if depth.is_set() || !here.shallow.is_empty() || !there.shallow.is_empty() {
        let starts = commits_of(there, wants).await?;
        let (commits, edge) = shallow_part(there, here, &starts, depth).await?;
        let (had, leases) =
            closure(there, &commits_of(there, &haves).await?, &here.shallow).await?;
        _held = leases;
        for oid in &edge {
            if !here.shallow.contains(oid) {
                shallow.push(*oid);
            }
        }
        for oid in &here.shallow {
            if commits.contains_key(oid) && !edge.contains(oid) {
                unshallow.push(*oid);
            }
        }
        Some(Cut {
            commits: commits
                .into_iter()
                .filter(|(oid, _)| !had.contains_key(oid))
                .collect(),
            had: had.values().map(|c| c.tree).collect(),
        })
    } else {
        None
    };
    let mut objects = objects_between(there, wants, &haves, cut.as_ref()).await?;
    if let Some(list) = tags {
        // Tags of what is sent come along.
        let sent: HashSet<Oid> = objects.iter().copied().collect();
        for item in list
            .refs
            .iter()
            .filter(|r| r.peeled.is_some_and(|p| sent.contains(&p)))
        {
            let mut oid = item.oid;
            while matches!(there.odb.header(&oid).await?, Some((Kind::Tag, _))) {
                if !sent.contains(&oid) && !objects.contains(&oid) {
                    objects.push(oid);
                }
                oid = there.odb.tag(&oid).await?.target;
            }
        }
    }
    let (pack, leases) = crate::pack::build(&there.odb, &objects).await?;
    Ok(Got {
        pack,
        _leases: leases,
        shallow,
        unshallow,
    })
}

/// How far the nearest of `ends` is from `starts`, which count as 1.
async fn levels(there: &Repo, starts: &[Oid], ends: &HashSet<Oid>) -> Res<Option<u64>> {
    let mut seen: HashSet<Oid> = starts.iter().copied().collect();
    let (mut level, mut now) = (1, starts.to_vec());
    while !now.is_empty() {
        if now.iter().any(|oid| ends.contains(oid)) {
            return Ok(Some(level));
        }
        let mut next = Vec::new();
        for oid in now {
            there.host.tick(4).await?;
            next.extend(
                there
                    .commit(&oid)
                    .await?
                    .parents
                    .into_iter()
                    .filter(|p| seen.insert(*p)),
            );
        }
        now = next;
        level += 1;
    }
    Ok(None)
}

/// The commits within `depth`, and those among them whose parents are not.
async fn shallow_part(
    there: &Repo,
    here: &Repo,
    starts: &[Oid],
    depth: &Depth,
) -> Res<(HashMap<Oid, Commit>, HashSet<Oid>)> {
    if depth.since.is_some() || !depth.exclude.is_empty() {
        let mut walk = Walk::new(there);
        walk.since = depth.since;
        for name in &depth.exclude {
            let mut found = None;
            for full in crate::remote::full_names(name) {
                if valid_name(&full)
                    && let Some(oid) = there.resolve_ref(&full).await?
                {
                    found = Some(oid);
                    break;
                }
            }
            let Some(oid) = found else {
                bail!("git upload-pack: deepen-not is not a ref: {name}");
            };
            walk.push(there.peel_commit(oid).await?, true).await?;
        }
        for oid in starts {
            walk.push(*oid, false).await?;
        }
        let mut commits = HashMap::new();
        while let Some(found) = walk.next().await? {
            if depth
                .since
                .is_none_or(|since| found.commit.committer.time >= since)
            {
                commits.insert(found.oid, (*found.commit).clone());
            }
        }
        if commits.is_empty() {
            bail!("no commits selected for shallow requests");
        }
        let edge = commits
            .iter()
            .filter(|(oid, c)| {
                there.shallow.contains(oid) || c.parents.iter().any(|p| !commits.contains_key(p))
            })
            .map(|(oid, _)| *oid)
            .collect();
        return Ok((commits, edge));
    }
    let mut edge: HashSet<Oid> = there.shallow.clone();
    if let Some(limit) = depth.commits {
        let mut level: HashMap<Oid, u64> = HashMap::new();
        let mut waiting = VecDeque::new();
        let mut limit = limit;
        if depth.relative {
            // Counted from the first commit where our history stops now.
            let near = levels(there, starts, &here.shallow).await?;
            limit = near.map_or(u64::MAX, |near| near.saturating_add(limit));
            if near.is_none() {
                edge.extend(&here.shallow);
            }
        }
        for oid in starts.iter().copied() {
            if level.insert(oid, 1).is_none() {
                waiting.push_back(oid);
            }
        }
        while let Some(oid) = waiting.pop_front() {
            there.host.tick(4).await?;
            let at = level[&oid];
            let commit = there.commit(&oid).await?;
            if at >= limit {
                edge.insert(oid);
                continue;
            }
            for parent in commit.parents {
                if !level.contains_key(&parent) {
                    level.insert(parent, at + 1);
                    waiting.push_back(parent);
                }
            }
        }
    } else {
        edge.extend(&here.shallow);
    }
    let (commits, _) = closure(there, starts, &edge).await?;
    edge.retain(|oid| commits.contains_key(oid));
    Ok((commits, edge))
}

/// All that the references of a repository need.
pub(crate) async fn reachable(repo: &Repo) -> Res<Vec<Oid>> {
    let tips: Vec<Oid> = repo
        .list_refs("refs/")
        .await?
        .into_iter()
        .map(|r| r.1)
        .chain(repo.head().await?)
        .collect();
    objects_between(repo, &tips, &[], None).await
}

/// Everything our references point at.
async fn our_tips(repo: &Repo) -> Res<Vec<Oid>> {
    let mut tips: Vec<Oid> = repo
        .list_refs("refs/")
        .await?
        .into_iter()
        .map(|r| r.1)
        .collect();
    tips.extend(repo.head().await?);
    for dir in repo.odb.alternates() {
        // The references of a repository that we borrow objects from.
        if let Some(git_dir) = dir.parent()
            && crate::repo::is_git_dir(&repo.host, git_dir).await?
        {
            let host = Arc::new(repo.host.elsewhere(git_dir.into()));
            let other = Repo::open(&host, git_dir.into(), None, None, &Globals::default()).await?;
            tips.extend(other.list_refs("refs/").await?.into_iter().map(|r| r.1));
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for tip in tips {
        if seen.insert(tip) && repo.odb.contains(&tip).await? {
            out.push(tip);
        }
    }
    Ok(out)
}

// ---- packets ----

#[derive(Debug, PartialEq, Eq)]
enum Packet<'a> {
    Data(&'a [u8]),
    Flush,
    Delim,
    End,
}

/// Reads length-prefixed packets.
///
/// THREAT[TM-GIT-023]: everything here is written by the server. Lengths are
/// checked against what arrived, and nothing is allocated from a length.
struct Packets<'a>(&'a [u8]);

impl<'a> Packets<'a> {
    fn next(&mut self) -> Res<Option<Packet<'a>>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let len = self
            .0
            .get(..4)
            .and_then(|l| std::str::from_utf8(l).ok())
            .filter(|l| l.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|l| usize::from_str_radix(l, 16).ok());
        let Some(len) = len else {
            let start = String::from_utf8_lossy(&self.0[..self.0.len().min(4)]).into_owned();
            bail!(
                "protocol error: bad line length character: {}",
                start.escape_debug()
            );
        };
        let (packet, used) = match len {
            0 => (Packet::Flush, 4),
            1 => (Packet::Delim, 4),
            2 => (Packet::End, 4),
            3 => bail!("protocol error: bad line length 3"),
            _ => match self.0.get(4..len) {
                Some(data) => (Packet::Data(data), len),
                None => bail!("the remote end hung up unexpectedly"),
            },
        };
        self.0 = &self.0[used..];
        Ok(Some(packet))
    }

    /// The next line, or `None` at the end of a list.
    fn line(&mut self) -> Res<Option<String>> {
        Ok(match self.next()? {
            Some(Packet::Data(data)) => {
                let text = String::from_utf8_lossy(data)
                    .trim_end_matches('\n')
                    .to_string();
                if let Some(error) = text.strip_prefix("ERR ") {
                    bail!("remote error: {error}");
                }
                Some(text)
            }
            _ => None,
        })
    }
}

fn packet(out: &mut Vec<u8>, data: impl AsRef<[u8]>) {
    let data = data.as_ref();
    out.extend(format!("{:04x}", data.len() + 4).as_bytes());
    out.extend(data);
}

/// Messages of the other side, with `remote: ` before each line.
#[derive(Default)]
pub(crate) struct Messages(String);

impl Messages {
    /// Upstream clears the rest of the line this way on a plain terminal.
    const SUFFIX: &str = "        ";

    pub(crate) async fn add(&mut self, host: &Host, text: &str) -> Res<()> {
        let mut rest = text;
        while let Some(at) = rest.find(['\n', '\r']) {
            let line = &rest[..at];
            if !self.0.is_empty() && line.is_empty() {
                self.0.push_str(Self::SUFFIX);
            }
            if self.0.is_empty() {
                self.0.push_str("remote: ");
            }
            if !line.is_empty() {
                self.0.push_str(&clean(line));
                self.0.push_str(Self::SUFFIX);
            }
            self.0.push_str(&rest[at..=at]);
            host.err(std::mem::take(&mut self.0)).await?;
            rest = &rest[at + 1..];
        }
        if !rest.is_empty() {
            if self.0.is_empty() {
                self.0.push_str("remote: ");
            }
            self.0.push_str(&clean(rest));
        }
        Ok(())
    }

    pub(crate) async fn end(&mut self, host: &Host) -> Res<()> {
        if !self.0.is_empty() {
            self.0.push('\n');
            host.err(std::mem::take(&mut self.0)).await?;
        }
        Ok(())
    }
}

/// Control characters of the server do not reach the terminal, except color.
fn clean(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\x1b' {
            let rest = &line[at + 1..];
            let len = rest
                .strip_prefix('[')
                .and_then(|r| r.find(|c: char| !c.is_ascii_digit() && c != ';' && c != ':'));
            if let Some(len) = len
                && rest[1 + len..].starts_with('m')
            {
                out.push_str(&line[at..at + len + 3]);
                for _ in 0..len + 2 {
                    chars.next();
                }
                continue;
            }
        }
        match c {
            '\t' => out.push(c),
            c if c.is_ascii_control() => {
                out.push('^');
                out.push((c as u8 ^ 0x40) as char);
            }
            c => out.push(c),
        }
    }
    out
}

/// Take a stream with bands apart: messages are shown, data is returned.
async fn unband(host: &Host, packets: &mut Packets<'_>) -> Res<(Vec<u8>, Vec<Lease>)> {
    let (mut out, mut leases) = (Vec::new(), Vec::new());
    let mut messages = Messages::default();
    while let Some(Packet::Data(data)) = packets.next()? {
        host.tick(1).await?;
        match data.split_first() {
            Some((1, data)) => {
                leases.push(host.lease(data.len())?);
                out.extend(data);
            }
            Some((2, text)) => messages.add(host, &String::from_utf8_lossy(text)).await?,
            Some((3, text)) => {
                messages.end(host).await?;
                bail!(
                    "remote error: {}",
                    clean(String::from_utf8_lossy(text).trim_end())
                );
            }
            Some((band, _)) => bail!("protocol error: bad band #{band}"),
            None => bail!("protocol error: missing sideband designator"),
        }
    }
    messages.end(host).await?;
    Ok((out, leases))
}

// ---- HTTP ----

const V2: &str = "version=2";

pub(crate) struct Http {
    host: Arc<Host>,
    /// Ends with a slash, holds no password.
    base: String,
    auth: Option<Login>,
    headers: Vec<(String, String)>,
    helpers: Vec<String>,
    /// The user name in the URL.
    user: Option<String>,
    askpass: Option<String>,
    follow: bool,
    use_path: bool,
    /// Capabilities of version 2, or of version 0.
    caps: Vec<String>,
    version2: bool,
    /// Version 0 sends the references first.
    early: Option<Listing>,
    /// Objects the server has besides those of its references.
    extra: Vec<Oid>,
}

#[derive(Clone)]
struct Login {
    user: String,
    password: String,
    /// Came from a helper or a question, so helpers hear how it went.
    ask: bool,
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    _lease: Lease,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.0.eq_ignore_ascii_case(name))
            .map(|h| h.1.as_str())
    }
}

fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten();
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02x}"),
        })
        .collect()
}

/// The values of `<section>.<key>`, and of `<section>.<url>.<key>` where the
/// URL is a start of ours.
fn for_url(config: &Config, section: &str, key: &str, url: &str) -> Vec<String> {
    let mut out: Vec<String> = config
        .all(&format!("{section}.{key}"))
        .map(str::to_string)
        .collect();
    let mut subs = config.subsections(section);
    subs.sort_by_key(String::len);
    for sub in subs {
        let start = sub.trim_end_matches('/');
        if url
            .strip_prefix(start)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        {
            out.extend(
                config
                    .all(&format!("{section}.{sub}.{key}"))
                    .map(str::to_string),
            );
        }
    }
    // An empty value drops those before it.
    match out.iter().rposition(String::is_empty) {
        Some(at) => out.split_off(at + 1),
        None => out,
    }
}

impl Http {
    fn new(host: &Arc<Host>, config: &Config, url: &str) -> Res<Self> {
        let mut base = shown_url(url);
        let mut auth = None;
        let mut user = None;
        if base != url {
            let start = url.find("://").map_or(0, |at| at + 3);
            let end = url.len() - (base.len() - start) - 1;
            let (name, password) = match url[start..end].split_once(':') {
                Some((name, password)) => (name, Some(password)),
                None => (&url[start..end], None),
            };
            user = Some(unescape(name));
            auth = password.map(|p| Login {
                user: unescape(name),
                password: unescape(p),
                ask: false,
            });
        }
        if !base.ends_with('/') {
            base.push('/');
        }
        let user = user.or_else(|| for_url(config, "credential", "username", &base).pop());
        let mut headers = vec![];
        for header in for_url(config, "http", "extraheader", &base) {
            if let Some((name, value)) = header.split_once(':') {
                headers.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
        let agent = host
            .var_set("GIT_HTTP_USER_AGENT")
            .map(str::to_string)
            .or_else(|| for_url(config, "http", "useragent", &base).pop())
            .unwrap_or_else(|| format!("git/{} (bashkit)", crate::UPSTREAM_VERSION));
        headers.push(("User-Agent".into(), agent));
        Ok(Self {
            host: host.clone(),
            auth,
            headers,
            helpers: for_url(config, "credential", "helper", &base),
            user,
            askpass: host
                .var_set("GIT_ASKPASS")
                .or_else(|| config.get("core.askpass"))
                .or_else(|| host.var_set("SSH_ASKPASS"))
                .map(str::to_string),
            follow: for_url(config, "http", "followredirects", &base)
                .pop()
                .is_none_or(|v| crate::config::parse_bool(&v) != Some(false)),
            use_path: for_url(config, "credential", "usehttppath", &base)
                .pop()
                .is_some_and(|v| crate::config::parse_bool(&v) == Some(true)),
            base,
            caps: Vec::new(),
            version2: false,
            early: None,
            extra: Vec::new(),
        })
    }

    #[cfg(not(feature = "http_client"))]
    async fn once(&self, _: bool, _: &str, _: Option<&[u8]>, _: &[(&str, &str)]) -> Res<Reply> {
        bail!(
            "unable to access '{}': network access is not built in",
            self.base
        )
    }

    #[cfg(feature = "http_client")]
    async fn once(
        &self,
        slow: bool,
        url: &str,
        body: Option<&[u8]>,
        more: &[(&str, &str)],
    ) -> Res<Reply> {
        use base64::Engine;
        let Some(client) = self.host.http.clone() else {
            bail!(
                "unable to access '{}': network access is not configured",
                self.base
            );
        };
        let mut headers = self.headers.clone();
        headers.extend(more.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        if let Some(auth) = &self.auth {
            let text = format!("{}:{}", auth.user, auth.password);
            let text = base64::engine::general_purpose::STANDARD.encode(text);
            headers.push(("Authorization".into(), format!("Basic {text}")));
        }
        let method = if body.is_some() {
            bashkit::HttpMethod::Post
        } else {
            bashkit::HttpMethod::Get
        };
        // Large repositories take longer than a page; the script's own
        // deadline still holds.
        let timeout = slow.then_some(600);
        self.host.flush().await?;
        let reply = client
            .request_with_timeout(method, url, body, &headers, timeout)
            .await
            .map_err(|e| match e {
                bashkit::Error::Network(why) => fatal!("unable to access '{}': {why}", self.base),
                other => other.into(),
            })?;
        self.host.received(reply.body.len())?;
        Ok(Reply {
            status: reply.status,
            _lease: self.host.lease(reply.body.len())?,
            headers: reply.headers,
            body: reply.body,
        })
    }

    /// One request, with redirects and passwords.
    async fn send(
        &mut self,
        first: bool,
        path: &str,
        body: Option<&[u8]>,
        more: &[(&str, &str)],
    ) -> Res<Reply> {
        let mut hops = 0;
        loop {
            let url = format!("{}{path}", self.base);
            let reply = self.once(!first, &url, body, more).await?;
            match reply.status {
                200 => {
                    if let Some(login) = self.auth.clone().filter(|l| l.ask) {
                        self.tell_helpers("store", &login).await?;
                        self.auth = Some(Login {
                            ask: false,
                            ..login
                        });
                    }
                    return Ok(reply);
                }
                301 | 302 | 303 | 307 | 308 if first && self.follow && hops < 20 => {
                    hops += 1;
                    let Some(next) = reply.header("location") else {
                        bail!(
                            "unable to access '{}': The requested URL returned error: {}",
                            self.base,
                            reply.status
                        );
                    };
                    let next = match next.starts_with('/') && !next.starts_with("//") {
                        true => format!("{}{next}", self.origin()),
                        false => next.to_string(),
                    };
                    let next = shown_url(&next);
                    let Some(base) = next.strip_suffix(path) else {
                        bail!(
                            "unable to update url base from redirection:\n  asked for: {url}\n   redirect: {next}"
                        );
                    };
                    let old = self.origin();
                    self.base = base.to_string();
                    if self.origin() != old {
                        // THREAT[TM-GIT-024]: a password goes only to the
                        // server it is for.
                        self.auth = None;
                        self.headers.retain(|h| {
                            !h.0.eq_ignore_ascii_case("authorization")
                                && !h.0.eq_ignore_ascii_case("cookie")
                        });
                    }
                    self.host
                        .err(format!("warning: redirecting to {}\n", self.base))
                        .await?;
                }
                401 => {
                    if let Some(login) = self.auth.take() {
                        self.show(&reply).await?;
                        if login.ask {
                            self.tell_helpers("erase", &login).await?;
                        }
                        bail!("Authentication failed for '{}'", self.base);
                    }
                    self.auth = Some(self.login().await?);
                }
                404 | 410 => {
                    self.show(&reply).await?;
                    bail!("repository '{}' not found", self.base);
                }
                429 => {
                    self.show(&reply).await?;
                    match reply
                        .header("retry-after")
                        .and_then(|v| v.trim().parse::<u32>().ok())
                        .filter(|s| *s > 0)
                    {
                        Some(seconds) => bail!(
                            "rate limited by '{}', please try again in {seconds} seconds",
                            self.base
                        ),
                        None => bail!("rate limited by '{}', please try again later", self.base),
                    }
                }
                status => {
                    self.show(&reply).await?;
                    bail!(
                        "unable to access '{}': The requested URL returned error: {status}",
                        self.base
                    );
                }
            }
        }
    }

    /// What the server says about an error, when it is plain text.
    async fn show(&self, reply: &Reply) -> Res<()> {
        let kind = reply
            .header("content-type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let text = String::from_utf8_lossy(&reply.body[..reply.body.len().min(8192)])
            .trim()
            .to_string();
        if kind == "text/plain" && !text.is_empty() {
            for line in text.lines() {
                self.host.err(format!("remote: {}\n", clean(line))).await?;
            }
        }
        Ok(())
    }

    /// `https://host:port`
    fn origin(&self) -> String {
        let start = self.base.find("://").map_or(0, |at| at + 3);
        let end = self.base[start..]
            .find('/')
            .map_or(self.base.len(), |at| at + start);
        self.base[..end].into()
    }

    async fn login(&self) -> Res<Login> {
        let (scheme, server) = self
            .origin()
            .split_once("://")
            .map(|(s, h)| (s.to_string(), h.to_string()))
            .unwrap_or_default();
        let mut user = self.user.clone();
        for helper in &self.helpers {
            let given = self.helper_input(user.as_deref(), None);
            let Some(text) = self.run_helper(helper, "get", &given).await? else {
                continue;
            };
            let mut password = None;
            for line in text.lines() {
                match line.split_once('=') {
                    Some(("username", value)) => user = Some(value.into()),
                    Some(("password", value)) => password = Some(value.to_string()),
                    Some(("quit", "1" | "true")) => {
                        bail!("credential helper '{helper}' told us to quit")
                    }
                    _ => {}
                }
            }
            if let (Some(user), Some(password)) = (&user, password) {
                return Ok(Login {
                    user: user.clone(),
                    password,
                    ask: true,
                });
            }
        }
        let user = match user {
            Some(user) => user,
            None => {
                self.question("Username", &format!("{scheme}://{server}"))
                    .await?
            }
        };
        let password = self
            .question(
                "Password",
                &format!("{scheme}://{}@{server}", escape(&user)),
            )
            .await?;
        Ok(Login {
            user,
            password,
            ask: true,
        })
    }

    async fn question(&self, what: &str, url: &str) -> Res<String> {
        if let Some(program) = self.askpass.as_ref().filter(|p| !p.is_empty()) {
            let args = vec![format!("{what} for '{url}': ")];
            match self
                .host
                .shell(program, args, Vec::new(), &self.host.cwd, true)
                .await?
            {
                Some(done) if done.exit_code == 0 => {
                    return Ok(done.stdout.lines().next().unwrap_or("").to_string());
                }
                Some(_) => {
                    self.host
                        .err(format!(
                            "error: unable to read askpass response from '{program}'\n"
                        ))
                        .await?
                }
                None => {}
            }
        }
        // Nobody sits at this terminal.
        match self
            .host
            .var("GIT_TERMINAL_PROMPT")
            .and_then(crate::config::parse_bool)
        {
            Some(false) => bail!("could not read {what} for '{url}': terminal prompts disabled"),
            _ => bail!("could not read {what} for '{url}': No such device or address"),
        }
    }

    fn helper_input(&self, user: Option<&str>, password: Option<&str>) -> String {
        let origin = self.origin();
        let (scheme, server) = origin.split_once("://").unwrap_or(("", ""));
        let mut text = format!("protocol={scheme}\nhost={server}\n");
        if self.use_path {
            text.push_str(&format!(
                "path={}\n",
                self.base[origin.len()..].trim_matches('/')
            ));
        }
        if let Some(user) = user {
            text.push_str(&format!("username={user}\n"));
        }
        if let Some(password) = password {
            text.push_str(&format!("password={password}\n"));
        }
        text
    }

    async fn tell_helpers(&self, what: &str, login: &Login) -> Res<()> {
        let text = self.helper_input(Some(&login.user), Some(&login.password));
        for helper in &self.helpers {
            self.run_helper(helper, what, &text).await?;
        }
        Ok(())
    }

    async fn run_helper(&self, helper: &str, what: &str, input: &str) -> Res<Option<String>> {
        let mut words = helper.split_whitespace();
        let script = match words.next() {
            Some("store") => {
                let rest: Vec<&str> = words.collect();
                return self.stored(&rest, what, input).await;
            }
            // Would need a program that stays.
            Some("cache") | None => return Ok(None),
            Some(first) if first.starts_with('!') => format!("{} {what}", &helper[1..]),
            Some(first) if first.starts_with('/') => format!("{helper} {what}"),
            Some(_) => format!("git-credential-{helper} {what}"),
        };
        let args = vec!["-c".into(), script];
        let done = self
            .host
            .shell_with(
                "sh",
                args,
                Vec::new(),
                &self.host.cwd,
                true,
                Some(format!("{input}\n")),
            )
            .await?;
        let Some(done) = done else {
            return Ok(None);
        };
        self.host.err(done.stderr.as_bytes()).await?;
        Ok((done.exit_code == 0).then(|| done.stdout.to_string()))
    }

    /// `git credential-store`: a file with one URL on each line.
    async fn stored(&self, args: &[&str], what: &str, input: &str) -> Res<Option<String>> {
        let host = &self.host;
        let mut files: Vec<PathBuf> = Vec::new();
        for (n, arg) in args.iter().enumerate() {
            if let Some(file) = arg
                .strip_prefix("--file=")
                .or((n > 0 && args[n - 1] == "--file").then_some(arg))
            {
                files.push(host.resolve(&crate::config::expand_home(host, file)));
            }
        }
        if files.is_empty() {
            files.push(host.resolve(&crate::config::expand_home(host, "~/.git-credentials")));
        }
        let field = |name: &str| {
            input
                .lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
                .map(str::to_string)
        };
        let (scheme, server) = (
            field("protocol").unwrap_or_default(),
            field("host").unwrap_or_default(),
        );
        let (path, user, password) = (field("path"), field("username"), field("password"));
        let matching = |line: &str| -> Option<(String, String)> {
            let rest = line.trim().strip_prefix(&format!("{scheme}://"))?;
            let (login, rest) = rest.split_once('@')?;
            let (at, its_path) = rest.split_once('/').unwrap_or((rest, ""));
            let (its_user, its_password) = login.split_once(':')?;
            let its_user = unescape(its_user);
            let same = unescape(at) == server
                && path.as_ref().is_none_or(|p| unescape(its_path) == *p)
                && user.as_ref().is_none_or(|u| *u == its_user);
            same.then(|| (its_user, unescape(its_password)))
        };
        let file = &files[0];
        let text =
            String::from_utf8_lossy(&host.read_opt(file).await?.unwrap_or_default()).into_owned();
        match what {
            "get" => Ok(text
                .lines()
                .find_map(matching)
                .map(|(u, p)| format!("username={u}\npassword={p}\n"))),
            _ => {
                let mut new = String::new();
                if what == "store"
                    && let (Some(user), Some(password)) = (&user, &password)
                {
                    new = format!(
                        "{scheme}://{}:{}@{}",
                        escape(user),
                        escape(password),
                        server.replace(':', "%3a")
                    );
                    if let Some(path) = &path {
                        new.push_str(&format!("/{path}"));
                    }
                    new.push('\n');
                }
                for line in text.lines().filter(|l| matching(l).is_none()) {
                    new.push_str(&format!("{line}\n"));
                }
                if new != text {
                    host.replace_locked(file, new.as_bytes()).await?;
                    let _ = host.fs.chmod(file, 0o600).await;
                }
                Ok(None)
            }
        }
    }

    async fn discover(&mut self, service: &str) -> Res<Reply> {
        let more: &[(&str, &str)] = match service {
            "git-upload-pack" => &[
                ("Accept", "*/*"),
                ("Pragma", "no-cache"),
                ("Git-Protocol", V2),
            ],
            _ => &[("Accept", "*/*"), ("Pragma", "no-cache")],
        };
        let reply = self
            .send(true, &format!("info/refs?service={service}"), None, more)
            .await?;
        let kind = reply
            .header("content-type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        if kind != format!("application/x-{service}-advertisement") {
            // A plain file server, or no repository at all.
            let first = reply.body.split(|b| *b == b'\n').next().unwrap_or(b"");
            if first.len() > 41 && Oid::parse_bytes(&first[..40]).is_some() && first[40] == b'\t' {
                bail!(
                    "'{}' is served as plain files (the \"dumb\" protocol), which is not supported",
                    self.base
                );
            }
            return Err(GitError::fatal(format!(
                "{}info/refs not valid: is this a git repository?",
                self.base
            )));
        }
        let program = if service == "git-upload-pack" {
            "fetch"
        } else {
            "push"
        };
        crate::trace::packets(&self.host, program, '<', &reply.body).await?;
        Ok(reply)
    }

    async fn list(&mut self, prefixes: &[String]) -> Res<Listing> {
        if self.caps.is_empty() {
            let reply = self.discover("git-upload-pack").await?;
            self.read_advert(&reply.body).await?;
        }
        if !self.version2 {
            return Ok(self.early.clone().unwrap_or_default());
        }
        let mut body = Vec::new();
        packet(&mut body, "command=ls-refs\n");
        self.common_caps(&mut body);
        body.extend(b"0001");
        packet(&mut body, "peel\n");
        packet(&mut body, "symrefs\n");
        if self
            .cap("ls-refs")
            .is_some_and(|v| v.split(' ').any(|v| v == "unborn"))
        {
            packet(&mut body, "unborn\n");
        }
        // More than this and the server ignores them all.
        if prefixes.len() < 1000 {
            for prefix in prefixes {
                packet(&mut body, format!("ref-prefix {prefix}\n"));
            }
        }
        body.extend(b"0000");
        let reply = self.command("git-upload-pack", &body).await?;
        let mut packets = Packets(&reply.body);
        let mut out = Listing::default();
        let mut _leases = Vec::new();
        while let Some(line) = packets.line()? {
            self.host.tick(1).await?;
            let mut words = line.split(' ');
            let (Some(oid), Some(name)) = (words.next(), words.next()) else {
                bail!("invalid ls-refs response: {}", clean(&line));
            };
            let (mut peeled, mut symref) = (None, None);
            for word in words {
                if let Some(target) = word.strip_prefix("symref-target:") {
                    symref = Some(target.to_string());
                } else if let Some(oid) = word.strip_prefix("peeled:") {
                    peeled = Oid::parse(oid);
                }
            }
            if name == "HEAD" {
                out.head = symref.clone().filter(|s| valid_name(s));
            }
            if oid == "unborn" {
                continue;
            }
            let Some(oid) = Oid::parse(oid) else {
                bail!("invalid ls-refs response: {}", clean(&line));
            };
            _leases.push(self.host.lease(line.len())?);
            out.refs.push(Ref {
                name: name.into(),
                oid,
                peeled,
                symref,
            });
        }
        tidy(&self.host, &mut out).await?;
        Ok(out)
    }

    fn cap(&self, name: &str) -> Option<&str> {
        self.caps.iter().find_map(|c| match c.strip_prefix(name)? {
            "" => Some(""),
            rest => rest.strip_prefix('='),
        })
    }

    fn agent() -> String {
        format!("agent=git/{}-bashkit", crate::UPSTREAM_VERSION)
    }

    fn common_caps(&self, body: &mut Vec<u8>) {
        if self.cap("agent").is_some() {
            packet(body, Self::agent());
        }
        if self.cap("object-format").is_some() {
            packet(body, "object-format=sha1");
        }
    }

    async fn command(&mut self, service: &str, body: &[u8]) -> Res<Reply> {
        let sent = format!("application/x-{service}-request");
        let back = format!("application/x-{service}-result");
        let mut more = vec![("Content-Type", sent.as_str()), ("Accept", back.as_str())];
        if self.version2 && service == "git-upload-pack" {
            more.push(("Git-Protocol", V2));
        }
        let _lease = self.host.lease(body.len())?;
        let program = if service == "git-upload-pack" {
            "fetch"
        } else {
            "push"
        };
        crate::trace::packets(&self.host, program, '>', body).await?;
        let reply = self.send(false, service, Some(body), &more).await?;
        crate::trace::packets(&self.host, program, '<', &reply.body).await?;
        let kind = reply.header("content-type").unwrap_or("").to_string();
        if kind != back {
            bail!(
                "invalid content-type '{}' from '{}'",
                clean(&kind),
                self.base
            );
        }
        Ok(reply)
    }

    /// The first answer of the server: its capabilities, and in version 0 its
    /// references.
    async fn read_advert(&mut self, body: &[u8]) -> Res<()> {
        let mut packets = Packets(body);
        let mut first = packets.line()?;
        if first
            .as_deref()
            .is_some_and(|l| l.starts_with("# service="))
        {
            packets.line()?;
            first = packets.line()?;
        }
        if first.as_deref() == Some("version 2") {
            self.version2 = true;
            while let Some(cap) = packets.line()? {
                self.caps.push(cap);
            }
            if self.cap("object-format").is_some_and(|f| f != "sha1") {
                bail!(
                    "the repository uses object format '{}', which is not supported",
                    clean(self.cap("object-format").unwrap_or(""))
                );
            }
            return Ok(());
        }
        if first.as_deref() == Some("version 1") {
            first = packets.line()?;
        }
        let mut out = Listing::default();
        while let Some(line) = first {
            self.host.tick(1).await?;
            let line = match line.split_once('\0') {
                Some((line, caps)) => {
                    self.caps = caps
                        .split(' ')
                        .filter(|c| !c.is_empty())
                        .map(str::to_string)
                        .collect();
                    line.to_string()
                }
                None => line,
            };
            first = packets.line()?;
            if line.starts_with("shallow ") {
                continue;
            }
            let Some((Some(oid), name)) = line.split_once(' ').map(|(o, n)| (Oid::parse(o), n))
            else {
                bail!("protocol error: unexpected '{}'", clean(&line));
            };
            match (name, name.strip_suffix("^{}")) {
                ("capabilities^{}", _) => {}
                (".have", _) => self.extra.push(oid),
                (_, Some(name)) => {
                    if let Some(last) = out.refs.last_mut().filter(|l| l.name == name) {
                        last.peeled = Some(oid);
                    }
                }
                _ => out.refs.push(Ref {
                    name: name.into(),
                    oid,
                    peeled: None,
                    symref: None,
                }),
            }
        }
        if self.caps.is_empty() {
            // Not empty, so that nobody asks again.
            self.caps.push("none".into());
        }
        if self.cap("object-format").is_some_and(|f| f != "sha1") {
            bail!("the repository uses an object format that is not supported");
        }
        for cap in &self.caps {
            if let Some((name, target)) =
                cap.strip_prefix("symref=").and_then(|s| s.split_once(':'))
                && valid_name(target)
            {
                if name == "HEAD" {
                    out.head = Some(target.into());
                }
                if let Some(found) = out.refs.iter_mut().find(|r| r.name == name) {
                    found.symref = Some(target.into());
                }
            }
        }
        tidy(&self.host, &mut out).await?;
        self.early = Some(out);
        Ok(())
    }

    async fn list_for_push(&mut self) -> Res<Listing> {
        let reply = self.discover("git-receive-pack").await?;
        self.read_advert(&reply.body).await?;
        let mut list = self.early.take().unwrap_or_default();
        list.refs.retain(|r| r.name != "HEAD");
        Ok(list)
    }

    /// Commits to tell the server about: first those it named itself, then
    /// our history, newest first.
    async fn haves(&self, repo: &Repo, listing: &Listing) -> Res<Vec<Oid>> {
        let tips = our_tips(repo).await?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let theirs: HashSet<Oid> = listing.refs.iter().map(|r| r.oid).collect();
        for tip in tips.iter().filter(|t| theirs.contains(t)) {
            if seen.insert(*tip) {
                out.push(*tip);
            }
        }
        let mut walk = Walk::new(repo);
        for tip in commits_of(repo, &tips).await? {
            walk.push(tip, false).await?;
        }
        // Upstream gives up after 256 that the server does not know; the
        // rounds below look at the answers.
        while out.len() < 4096
            && let Some(found) = walk.next().await?
        {
            if seen.insert(found.oid) {
                out.push(found.oid);
            }
        }
        Ok(out)
    }

    async fn fetch(
        &mut self,
        repo: &Repo,
        wants: &[Oid],
        listing: &Listing,
        depth: &Depth,
        tags: bool,
    ) -> Res<Got> {
        let haves = self.haves(repo, listing).await?;
        if !self.version2 {
            return self.fetch_v0(repo, wants, &haves, depth, tags).await;
        }
        let mut head = Vec::new();
        packet(&mut head, "command=fetch");
        self.common_caps(&mut head);
        head.extend(b"0001");
        packet(&mut head, "no-progress");
        if tags {
            packet(&mut head, "include-tag");
        }
        packet(&mut head, "ofs-delta");
        let can = self.cap("fetch").unwrap_or("").to_string();
        if depth.is_set() && !can.split(' ').any(|f| f == "shallow") {
            bail!("Server does not support shallow requests");
        }
        shallow_lines(&mut head, repo, depth);
        for want in wants {
            packet(&mut head, format!("want {want}\n"));
        }
        let (mut sent, mut batch, mut in_vain) = (0, 16, 0);
        let mut common = false;
        loop {
            let mut body = head.clone();
            let end = (sent + batch).min(haves.len());
            for have in &haves[..end] {
                packet(&mut body, format!("have {have}\n"));
            }
            let done = end == haves.len() || (common && in_vain >= 256);
            if done {
                packet(&mut body, "done\n");
            }
            body.extend(b"0000");
            let reply = self.command("git-upload-pack", &body).await?;
            let mut packets = Packets(&reply.body);
            let (mut shallow, mut unshallow) = (Vec::new(), Vec::new());
            while let Some(section) = packets.line()? {
                match section.as_str() {
                    "acknowledgments" => {
                        while let Some(line) = packets.line()? {
                            if line.starts_with("ACK ") {
                                common = true;
                                in_vain = 0;
                            }
                        }
                    }
                    "shallow-info" => read_shallow(&mut packets, &mut shallow, &mut unshallow)?,
                    "packfile" => {
                        let (pack, leases) = unband(&self.host, &mut packets).await?;
                        return Ok(Got {
                            pack,
                            _leases: leases,
                            shallow,
                            unshallow,
                        });
                    }
                    "wanted-refs" => while packets.line()?.is_some() {},
                    other => bail!("expected 'packfile', received '{}'", clean(other)),
                }
            }
            if done {
                bail!("the remote end hung up unexpectedly");
            }
            in_vain += end - sent;
            sent = end;
            batch = (batch * 2).min(1024);
        }
    }

    /// Version 0, in one round: everything we have, then `done`.
    async fn fetch_v0(
        &mut self,
        repo: &Repo,
        wants: &[Oid],
        haves: &[Oid],
        depth: &Depth,
        tags: bool,
    ) -> Res<Got> {
        let mut caps = Vec::new();
        for (cap, use_it) in [
            ("side-band-64k", true),
            ("ofs-delta", true),
            ("no-progress", true),
            ("include-tag", tags),
            ("deepen-since", depth.since.is_some()),
            ("deepen-not", !depth.exclude.is_empty()),
            ("deepen-relative", depth.relative),
        ] {
            if use_it && self.cap(cap).is_some() {
                caps.push(cap.to_string());
            }
        }
        if self.cap("side-band-64k").is_none() {
            bail!(
                "the server at '{}' is too old: it does not support side-band-64k",
                self.base
            );
        }
        if depth.is_set() && self.cap("shallow").is_none() {
            bail!("Server does not support shallow clients");
        }
        if self.cap("agent").is_some() {
            caps.push(Self::agent());
        }
        let mut body = Vec::new();
        for (n, want) in wants.iter().enumerate() {
            match n {
                0 => packet(&mut body, format!("want {want} {}\n", caps.join(" "))),
                _ => packet(&mut body, format!("want {want}\n")),
            }
        }
        shallow_lines(&mut body, repo, depth);
        body.extend(b"0000");
        for have in haves.iter().take(256) {
            packet(&mut body, format!("have {have}\n"));
        }
        packet(&mut body, "done\n");
        let reply = self.command("git-upload-pack", &body).await?;
        let mut packets = Packets(&reply.body);
        let (mut shallow, mut unshallow) = (Vec::new(), Vec::new());
        if depth.is_set() {
            read_shallow(&mut packets, &mut shallow, &mut unshallow)?;
        }
        // Without multi_ack there is one answer: the first commit both have.
        if let Some(line) = packets.line()?
            && line != "NAK"
            && !line.starts_with("ACK ")
        {
            bail!("expected ACK/NAK, got '{}'", clean(&line));
        }
        let (pack, leases) = unband(&self.host, &mut packets).await?;
        Ok(Got {
            pack,
            _leases: leases,
            shallow,
            unshallow,
        })
    }

    async fn push(
        &mut self,
        repo: &Repo,
        commands: &[Command],
        pack: Option<&[u8]>,
        options: &PushOptions,
    ) -> Res<Report> {
        if self.cap("report-status").is_none() || self.cap("side-band-64k").is_none() {
            bail!(
                "the server at '{}' is too old: it does not report how a push went",
                self.base
            );
        }
        if options.atomic && self.cap("atomic").is_none() {
            bail!("the receiving end does not support --atomic push");
        }
        if !options.options.is_empty() && self.cap("push-options").is_none() {
            bail!("the receiving end does not support push options");
        }
        let mut caps = vec!["report-status".to_string(), "side-band-64k".into()];
        if self.cap("object-format").is_some() {
            caps.push("object-format=sha1".into());
        }
        if options.quiet && self.cap("quiet").is_some() {
            caps.push("quiet".into());
        }
        if options.atomic {
            caps.push("atomic".into());
        }
        if !options.options.is_empty() {
            caps.push("push-options".into());
        }
        if self.cap("agent").is_some() {
            caps.push(Self::agent());
        }
        let mut body = Vec::new();
        for oid in &repo.shallow {
            // GitHub answers 500 without the end of line.
            packet(&mut body, format!("shallow {oid}\n"));
        }
        for (n, c) in commands.iter().enumerate() {
            let caps = if n == 0 {
                format!("\0 {}", caps.join(" "))
            } else {
                String::new()
            };
            packet(&mut body, format!("{} {} {}{caps}", c.old, c.new, c.name));
        }
        body.extend(b"0000");
        if !options.options.is_empty() {
            for option in &options.options {
                packet(&mut body, option);
            }
            body.extend(b"0000");
        }
        let _lease = self.host.lease(pack.map_or(0, <[u8]>::len))?;
        body.extend(pack.unwrap_or_default());
        let reply = self.command("git-receive-pack", &body).await?;
        let (text, _leases) = unband(&self.host, &mut Packets(&reply.body)).await?;
        let mut packets = Packets(&text);
        let mut report = Report::default();
        match packets.line()? {
            Some(line) if line == "unpack ok" => {}
            Some(line) => {
                report.unpack = Some(clean(line.strip_prefix("unpack ").unwrap_or(&line)))
            }
            None => bail!("the remote end hung up unexpectedly"),
        }
        while let Some(line) = packets.line()? {
            if let Some(name) = line.strip_prefix("ok ") {
                report.refs.insert(name.into(), None);
            } else if let Some((name, why)) =
                line.strip_prefix("ng ").and_then(|l| l.split_once(' '))
            {
                report.refs.insert(name.into(), Some(clean(why)));
            }
        }
        Ok(report)
    }
}

fn shallow_lines(body: &mut Vec<u8>, repo: &Repo, depth: &Depth) {
    for oid in &repo.shallow {
        packet(body, format!("shallow {oid}\n"));
    }
    if let Some(commits) = depth.commits {
        packet(body, format!("deepen {commits}\n"));
        if depth.relative {
            packet(body, "deepen-relative\n");
        }
    }
    if let Some(since) = depth.since {
        packet(body, format!("deepen-since {since}\n"));
    }
    for name in &depth.exclude {
        packet(body, format!("deepen-not {name}\n"));
    }
}

fn read_shallow(
    packets: &mut Packets<'_>,
    shallow: &mut Vec<Oid>,
    unshallow: &mut Vec<Oid>,
) -> Res<()> {
    while let Some(line) = packets.line()? {
        match line
            .split_once(' ')
            .map(|(what, oid)| (what, Oid::parse(oid)))
        {
            Some(("shallow", Some(oid))) => shallow.push(oid),
            Some(("unshallow", Some(oid))) => unshallow.push(oid),
            _ => bail!("expected shallow/unshallow, got '{}'", clean(&line)),
        }
    }
    Ok(())
}

/// Leave out names that could do harm here.
async fn tidy(host: &Host, list: &mut Listing) -> Res<()> {
    let mut bad = Vec::new();
    let mut seen = HashSet::new();
    list.refs.retain(|r| {
        let good = r.name == "HEAD" || (r.name.starts_with("refs/") && valid_name(&r.name));
        if !good {
            bad.push(clean(&r.name));
        }
        good && seen.insert(r.name.clone())
    });
    for name in bad.iter().take(10) {
        host.err(format!("warning: ignoring ref with broken name {name}\n"))
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets() {
        let mut body = Vec::new();
        packet(&mut body, "hello\n");
        body.extend(b"00010000");
        let mut p = Packets(&body);
        assert_eq!(p.next().unwrap(), Some(Packet::Data(b"hello\n")));
        assert_eq!(p.next().unwrap(), Some(Packet::Delim));
        assert_eq!(p.next().unwrap(), Some(Packet::Flush));
        assert_eq!(p.next().unwrap(), None);
        for bad in [
            &b"00"[..],
            b"zzzz",
            b"0003",
            b"00ffabc",
            b"+123abc",
            b"\xff\xff\xff\xff",
        ] {
            assert!(Packets(bad).next().is_err(), "{bad:?}");
        }
        assert!(
            Packets(b"000cERR nope")
                .line()
                .unwrap_err()
                .text()
                .contains("nope")
        );
    }

    #[test]
    fn local_or_not() {
        let path = |url| local_path(url).map(Cow::into_owned);
        assert_eq!(path("../a:b/c").as_deref(), Some("../a:b/c"));
        assert_eq!(path("a%2Bb").as_deref(), Some("a%2Bb"));
        assert_eq!(path("file:///x").as_deref(), Some("/x"));
        assert_eq!(path("file:///x%2by+z%20").as_deref(), Some("/x+y+z "));
        assert_eq!(path("file:///%").as_deref(), Some("/%"));
        assert_eq!(path("file:///%4").as_deref(), Some("/%4"));
        assert_eq!(path("file:///%zz%00%é").as_deref(), Some("/%zz%00%é"));
        assert_eq!(path("file:///%C3%A9").as_deref(), Some("/é"));
        assert_eq!(local_path("host:x"), None);
        assert_eq!(local_path("https://x/y"), None);
    }

    #[test]
    fn server_text_is_harmless() {
        assert_eq!(
            clean("a\x1b[31mred\x1b[m\x1b[2Jb\x07"),
            "a\x1b[31mred\x1b[m^[[2Jb^G"
        );
        assert_eq!(clean("\x1b"), "^[");
        assert_eq!(clean("\x1b[é"), "^[[é");
    }

    #[test]
    fn urls() {
        assert_eq!(unescape("a%40b%2"), "a@b%2");
        assert_eq!(unescape("%é"), "%é");
        assert_eq!(escape("a@b c"), "a%40b%20c");
    }
}
