//! `clone`.
//!
//! A local source has its objects copied as they are, so that no history has
//! to be walked. Submodules and sparse checkouts are refused, a filter for a
//! partial clone is ignored: the clone is then a full one.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use bashkit::vfs_join;

use super::branch::{Upstream, follow};
use super::checkout::detached_advice;
use super::configure::{store, store_more};
use super::fetch::is_commit;
use super::remotes::valid_remote;
use crate::args::{Parsed, Unknown, parse, usage};
use crate::config::{Config, canonical_key};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::Host;
use crate::index::Index;
use crate::refs::{Expect, Packed, valid_name};
use crate::remote::{Remote, shown_url};
use crate::repo::{Globals, LINKS_ARE_FILES, LINKS_MAY_BE_FILES, Repo, create};
use crate::transport::{Depth, Listing, Peer, Ref, find_local};
use crate::work::Local;

const SPEC: &str = "v|verbose q|quiet progress reject-shallow n|no-checkout checkout bare naked mirror l|local no-hardlinks \
    hardlinks s|shared recurse-submodules? recursive? j|jobs= template= reference= reference-if-able= dissociate \
    o|origin= b|branch= revision= u|upload-pack= depth= shallow-since= shallow-exclude= single-branch tags \
    shallow-submodules separate-git-dir= ref-storage-format= ref-format= object-storage-format= c|config= server-option= \
    4|ipv4 6|ipv6 filter= also-filter-submodules remote-submodules sparse bundle-uri=";

/// `x` for `https://example.com/a/x.git`.
fn guess_dir(url: &str, bare: bool) -> Res<String> {
    let mut rest = url.split_once("://").map_or(url, |u| u.1);
    let host = rest.split('/').next().unwrap_or("");
    if let Some((user, _)) = host.rsplit_once('@') {
        rest = &rest[user.len() + 1..];
    }
    let space = |c: char| c == '/' || c.is_ascii_whitespace();
    rest = rest.trim_end_matches(space);
    if rest.len() > 5
        && let Some(short) = rest.strip_suffix("/.git")
    {
        rest = short.trim_end_matches('/');
    }
    if !rest.contains('/')
        && let Some((name, port)) = rest.rsplit_once(':')
        && port.bytes().all(|b| b.is_ascii_digit())
    {
        rest = name;
    }
    let last = rest.rsplit(['/', ':']).next().unwrap_or("");
    let last = last.strip_suffix(".git").unwrap_or(last);
    if last.is_empty() {
        bail!(
            "No directory name could be guessed.\nPlease specify a directory on the command line"
        );
    }
    let name = if bare {
        format!("{last}.git")
    } else {
        last.into()
    };
    let words: Vec<&str> = name
        .split(|c: char| c.is_ascii_whitespace() || c < ' ')
        .filter(|w| !w.is_empty())
        .collect();
    Ok(words.join(" "))
}

/// Something is there, other than an empty directory.
async fn is_taken(host: &Host, path: &Path) -> Res<bool> {
    Ok(
        host.exists(path).await?
            && !(host.is_dir(path).await? && host.list(path).await?.is_empty()),
    )
}

/// Where the parts of a clone go, and what to take away when it fails.
struct Place {
    /// As typed.
    shown: String,
    work_tree: Option<PathBuf>,
    git_dir: PathBuf,
    /// Paths, and whether they were there before, empty.
    made: Vec<(PathBuf, bool)>,
}

impl Place {
    async fn clear(&self, host: &Host) -> Res<()> {
        for (path, was_there) in &self.made {
            if !*was_there {
                host.remove_all(path).await?;
            } else if host.is_dir(path).await? {
                for entry in host.list(path).await? {
                    host.remove_all(&vfs_join(path, &entry.name)).await?;
                }
            }
        }
        Ok(())
    }
}

struct Run<'a> {
    given: &'a Parsed,
    globals: &'a Globals,
    /// The URL for the configuration.
    url: String,
    /// The repository, when it is a path.
    source: Option<PathBuf>,
    depth: Depth,
    bare: bool,
    mirror: bool,
    single: bool,
    tags: bool,
    quiet: bool,
}

pub(crate) async fn clone(host: &Arc<Host>, globals: &Globals, args: &[String]) -> Res<i32> {
    let given = parse("clone", SPEC, args, Unknown::Error)?;
    let what = match given.args.len() {
        0 => "fatal: You must specify a repository to clone.\n\n",
        1 | 2 => "",
        _ => "fatal: Too many arguments.\n\n",
    };
    if !what.is_empty() {
        return Err(usage("clone", what));
    }
    for name in [
        "sparse",
        "bundle-uri",
        "shallow-submodules",
        "remote-submodules",
        "also-filter-submodules",
    ] {
        if given.has(name) {
            bail!("option '--{name}' is not supported");
        }
    }
    match given
        .value("ref-storage-format")
        .or(given.value("ref-format"))
    {
        None | Some("files") => {}
        Some("reftable") => bail!("the ref storage format 'reftable' is not supported"),
        Some(other) => bail!("unknown ref storage format '{other}'"),
    }
    match given.value("object-storage-format") {
        None | Some("files") => {}
        Some(other) => bail!("unknown object storage format '{other}'"),
    }
    let mirror = given.has("mirror");
    let bare = given.has("bare") || given.has("naked") || mirror;
    if bare && given.has("separate-git-dir") {
        bail!("options '--bare' and '--separate-git-dir' cannot be used together");
    }
    let name = &given.args[0];
    let source = find_local(host, name).await?;
    let url = if source.is_some() {
        match name.starts_with('/') {
            true => name.clone(),
            false => format!(
                "{}/{name}",
                host.cwd.display().to_string().trim_end_matches('/')
            ),
        }
    } else if name.contains(':') {
        name.clone()
    } else {
        if host.is_file(&host.resolve(name)).await? {
            bail!("'{name}' is a file; cloning from bundles is not supported");
        }
        bail!("repository '{name}' does not exist");
    };
    let mut depth = Depth::default();
    if let Some(n) = given.value("depth") {
        match n.parse::<u64>() {
            Ok(n) if n > 0 => depth.commits = Some(n),
            _ => bail!("depth {n} is not a positive number"),
        }
    }
    let mut dir = match given.args.get(1) {
        Some(dir) => dir.clone(),
        None => guess_dir(name, bare)?,
    };
    while dir.len() > 1 && dir.ends_with('/') {
        dir.pop();
    }
    let top = host.resolve(&dir);
    let was_there = host.exists(&top).await?;
    if is_taken(host, &top).await? {
        bail!("destination path '{dir}' already exists and is not an empty directory.");
    }
    let mut place = Place {
        shown: dir,
        work_tree: None,
        git_dir: top.clone(),
        made: vec![(top.clone(), was_there)],
    };
    if !bare {
        match host.var_set("GIT_WORK_TREE") {
            Some(tree) => {
                let tree = host.resolve(tree);
                if host.exists(&tree).await? {
                    bail!("working tree '{}' already exists.", tree.display());
                }
                place.made.push((tree.clone(), false));
                place.work_tree = Some(tree);
            }
            None => {
                place.work_tree = Some(top.clone());
                place.git_dir = vfs_join(&top, ".git");
            }
        }
    }
    if let Some(real) = given.value("separate-git-dir") {
        let path = host.resolve(real);
        if is_taken(host, &path).await? {
            bail!("repository path '{real}' already exists and is not an empty directory.");
        }
        place
            .made
            .push((path, host.exists(&host.resolve(real)).await?));
    }
    let mut run = Run {
        given: &given,
        globals,
        url,
        source,
        depth,
        bare,
        mirror,
        single: false,
        tags: given.flag("tags").unwrap_or(true) || mirror,
        quiet: given.verbosity() < 0,
    };
    run.single = given.flag("single-branch").unwrap_or(
        ["depth", "shallow-since", "shallow-exclude"]
            .iter()
            .any(|d| given.has(d)),
    );
    if mirror {
        run.tags = false;
    }
    if !run.quiet {
        let what = if bare { "bare repository " } else { "" };
        host.err(format!("Cloning into {what}'{}'...\n", place.shown))
            .await?;
    }
    let mut repo = match get(host, &mut run, &place).await {
        Ok(repo) => repo,
        Err(e) => {
            // The first problem is the one to report.
            let _ = place.clear(host).await;
            return Err(e);
        }
    };
    if repo.bare || given.has("no-checkout") {
        return Ok(0);
    }
    repo.refused_links.store(LINKS_MAY_BE_FILES, Relaxed);
    let done = checkout(&mut repo, &run).await;
    if repo.refused_links.load(Relaxed) == LINKS_ARE_FILES {
        store(&mut repo, "core.symlinks", Some("false")).await?;
        repo.host.err("warning: this folder does not allow some of the symlinks, they are plain files here\n").await?;
    }
    match done {
        Err(GitError::Exit { code, message }) => Err(GitError::Exit {
            code,
            message: format!(
                "{message}warning: Clone succeeded, but checkout failed.\n\
                 You can inspect what was checked out with 'git status'\n\
                 and retry with 'git restore --source=HEAD :/'\n\n"
            ),
        }),
        done => done,
    }
}

/// `path` as a repository to borrow objects from.
async fn reference(host: &Host, path: &str, needed: bool) -> Res<Option<PathBuf>> {
    let why = match find_local(host, path).await? {
        None => format!("reference repository '{path}' is not a local repository."),
        Some(dir) if host.exists(&vfs_join(&dir, "shallow")).await? => {
            format!("reference repository '{path}' is shallow")
        }
        Some(dir) => match host.exists(&vfs_join(&dir, "commondir")).await? {
            true => {
                format!("reference repository '{path}' as a linked checkout is not supported yet.")
            }
            false => return Ok(Some(vfs_join(&dir, "objects"))),
        },
    };
    if needed {
        return Err(GitError::fatal(why));
    }
    host.err(format!(
        "info: Could not add alternate for '{path}': {why}\n"
    ))
    .await?;
    Ok(None)
}

/// Everything of a clone but the files in the working tree.
async fn get(host: &Arc<Host>, run: &mut Run<'_>, place: &Place) -> Res<Repo> {
    let given = run.given;
    let config = Config::everything(host, None, &run.globals.config).await?;
    let (default, _) = super::setup::first_branch(host, &config);
    let mut git_dir = place.git_dir.clone();
    if let Some(tree) = &place.work_tree {
        host.mkdirs(tree).await?;
    }
    if let Some(real) = given.value("separate-git-dir") {
        let real = host.resolve(real);
        host.write(&git_dir, format!("gitdir: {}\n", real.display()).as_bytes())
            .await?;
        git_dir = real;
    }
    host.mkdirs(&git_dir).await?;
    let templated =
        super::setup::template(host, given.value("template"), &config, &git_dir).await?;
    create(host, &git_dir, run.bare, &default, templated).await?;
    let globals = Globals {
        git_dir: None,
        work_tree: None,
        bare: false,
        ..run.globals.clone()
    };
    let at = Arc::new(host.elsewhere(place.work_tree.clone().unwrap_or(git_dir.clone())));
    let open = async || {
        Repo::open(
            &at,
            git_dir.clone(),
            place.work_tree.clone(),
            None,
            &globals,
        )
        .await
    };
    let mut repo = open().await?;
    if host.var_set("GIT_WORK_TREE").is_some()
        && let Some(tree) = &place.work_tree
    {
        store(
            &mut repo,
            "core.worktree",
            Some(&tree.display().to_string()),
        )
        .await?;
    }

    // From here on as configured.
    let mut extra = given.values("config");
    for list in ["recurse-submodules", "recursive"] {
        if given.has(list) {
            extra.push(format!(
                "submodule.active={}",
                given.value(list).unwrap_or(".")
            ));
        }
    }
    for text in &extra {
        let (key, value) = text.split_once('=').unwrap_or((text, "true"));
        if canonical_key(key).is_none() {
            let what = if key.contains('.') {
                format!("invalid key: {key}")
            } else {
                format!("key does not contain a section: {key}")
            };
            host.err(format!("error: {what}\n")).await?;
            bail!("unable to write parameters to config file");
        }
        store_more(&mut repo, &canonical_key(key).unwrap_or_default(), value).await?;
    }
    let name = given
        .value("origin")
        .or(repo.config.get("clone.defaultremotename"))
        .unwrap_or("origin")
        .to_string();
    if !valid_remote(&name) {
        bail!("'{name}' is not a valid remote name");
    }
    if run.bare {
        store(&mut repo, "core.bare", Some("true")).await?;
    }
    let url = run.url.clone();
    store(&mut repo, &format!("remote.{name}.url"), Some(&url)).await?;
    if !run.tags {
        store(
            &mut repo,
            &format!("remote.{name}.tagOpt"),
            Some("--no-tags"),
        )
        .await?;
    }
    let reject = given
        .flag("reject-shallow")
        .or(repo.config.bool("clone.rejectshallow"))
        .unwrap_or(false);
    let real_url = Remote::get(&repo.config, &name)?.urls[0].clone();
    if real_url != url {
        run.source = find_local(&at, &real_url).await?;
    }
    let mut copy = run.source.is_some() && given.flag("local") != Some(false);
    if copy {
        for option in ["depth", "shallow-since", "shallow-exclude", "filter"] {
            if given.has(option) {
                host.err(format!(
                    "warning: --{option} is ignored in local clones; use file:// instead.\n"
                ))
                .await?;
            }
        }
        run.depth = Depth::default();
    }
    let mut peer = match &run.source {
        Some(dir) => Peer::open_dir(host, dir.clone()).await?,
        None => Peer::open(host, &repo.config, &real_url).await?,
    };
    if copy
        && let Peer::Local(there) = &peer
        && !there.shallow.is_empty()
    {
        if reject {
            bail!("source repository is shallow, reject to clone.");
        }
        if given.has("local") {
            host.err("warning: source repository is shallow, ignoring --local\n")
                .await?;
        }
        copy = false;
    }
    if given.has("local") && !copy {
        host.err("warning: --local is ignored\n").await?;
    }
    if !copy {
        run.depth.since = given
            .value("shallow-since")
            .map(|t| crate::date::parse_loose(&repo, t).0);
        run.depth.exclude = given.values("shallow-exclude");
        if given.has("filter") {
            host.err("warning: filtering not recognized by server, ignoring\n")
                .await?;
        }
    }

    // Objects that stay where they are.
    let mut borrowed = Vec::new();
    for (option, needed) in [("reference", true), ("reference-if-able", false)] {
        for path in given.values(option) {
            borrowed.extend(reference(host, &path, needed).await?);
        }
    }
    if copy && let Peer::Local(there) = &peer {
        match given.has("shared") {
            true => borrowed.push(vfs_join(&there.common_dir, "objects")),
            false => borrowed.extend(there.odb.alternates().iter().cloned()),
        }
    }
    let mut once = std::collections::HashSet::new();
    borrowed.retain(|p| once.insert(p.clone()));
    if !borrowed.is_empty() {
        let text: String = borrowed
            .iter()
            .map(|p| format!("{}\n", p.display()))
            .collect();
        host.write(
            &vfs_join(&git_dir, "objects/info/alternates"),
            text.as_bytes(),
        )
        .await?;
        repo = open().await?;
    }

    for other in ["branch", "mirror"] {
        if given.has("revision") && given.has(other) {
            bail!("options '--revision' and '--{other}' cannot be used together");
        }
    }
    let list = peer.list(&[]).await?;
    let plan = plan(run, &list, &name, &default)?;
    if list.refs.is_empty() || plan.wanted.is_empty() && list.get("HEAD").is_none() {
        host.err("warning: You appear to have cloned an empty repository.\n")
            .await?;
    }
    if let Some(spec) = &plan.spec {
        store_more(&mut repo, &format!("remote.{name}.fetch"), spec).await?;
        if run.mirror {
            store(&mut repo, &format!("remote.{name}.mirror"), Some("true")).await?;
        }
    }
    if copy && let Peer::Local(there) = &peer {
        if !given.has("shared") {
            copy_objects(
                host,
                &vfs_join(&there.common_dir, "objects"),
                &vfs_join(&git_dir, "objects"),
            )
            .await?;
        }
        if !run.quiet {
            host.err("done.\n").await?;
        }
        repo.odb.refresh();
    } else {
        let wants: Vec<Oid> = plan.wanted.iter().map(|w| w.0).collect();
        let deep = !run.depth.is_set();
        peer.fetch(
            &mut repo,
            &wants,
            &list,
            &run.depth,
            run.single && run.tags,
            &real_url,
        )
        .await?;
        if reject && deep && !repo.shallow.is_empty() {
            bail!("source repository is shallow, reject to clone.");
        }
    }
    point(&mut repo, run, &plan, &list, &name).await?;
    if given.has("dissociate") && !borrowed.is_empty() {
        let all = crate::transport::reachable(&repo).await?;
        for chunk in all.chunks(2000) {
            let (pack, _leases) = crate::pack::build(&repo.odb, chunk).await?;
            crate::pack::store(&repo.odb, &pack, &Default::default()).await?;
        }
        host.remove(&vfs_join(&git_dir, "objects/info/alternates"))
            .await?;
        repo = open().await?;
    }
    Ok(repo)
}

/// What a clone gets, and where `HEAD` goes.
struct Plan {
    /// Values to ask for, and the name here, if they get one.
    wanted: Vec<(Oid, Option<Oid>, Option<String>)>,
    /// `remote.<name>.fetch`
    spec: Option<String>,
    head: Head,
    /// The branch of `HEAD` over there, when it is among those we get.
    remote_head: Option<String>,
    /// The full name of what `HEAD` was made from.
    head_name: Option<String>,
}

enum Head {
    Branch(String, Oid),
    Detached(Oid),
    Unborn(String),
}

fn named<'a>(refs: &[&'a Ref], name: &str) -> Option<&'a Ref> {
    ["refs/heads/", "refs/tags/"].iter().find_map(|top| {
        refs.iter()
            .find(|r| r.name.strip_prefix(top) == Some(name))
            .copied()
    })
}

/// The branch that `HEAD` over there is, or most likely is.
fn head_of<'a>(list: &Listing, refs: &[&'a Ref], default: &str) -> Option<&'a Ref> {
    let head = list.get("HEAD")?;
    if let Some(name) = &head.symref {
        return refs.iter().find(|r| r.name == *name).copied();
    }
    let same = |r: &&&Ref| r.oid == head.oid && r.name.starts_with("refs/heads/");
    [default, "master"]
        .iter()
        .find_map(|b| refs.iter().filter(same).find(|r| r.name[11..] == **b))
        .or_else(|| refs.iter().find(same))
        .copied()
}

fn plan(run: &Run<'_>, list: &Listing, remote: &str, default: &str) -> Res<Plan> {
    let given = run.given;
    if let Some(rev) = given.value("revision") {
        let found = Oid::parse(rev).or_else(|| {
            crate::remote::full_names(rev)
                .find_map(|n| list.get(&n))
                .map(|r| r.oid)
        });
        let Some(oid) = found else {
            bail!("Remote revision {rev} not found in upstream {remote}");
        };
        return Ok(Plan {
            wanted: vec![(oid, None, None)],
            spec: None,
            head: Head::Detached(oid),
            remote_head: None,
            head_name: None,
        });
    }
    let (from, to) = match (run.bare, run.mirror) {
        (_, true) => ("refs/", "refs/".to_string()),
        (true, _) => ("refs/heads/", "refs/heads/".into()),
        _ => ("refs/heads/", format!("refs/remotes/{remote}/")),
    };
    let branch = given.value("branch");
    let all: Vec<&Ref> = list.refs.iter().filter(|r| r.name != "HEAD").collect();
    let head = list.get("HEAD");
    let mut wanted: Vec<(Oid, Option<Oid>, Option<String>)> = Vec::new();
    let refs = match (run.single, branch) {
        (false, _) => all,
        (true, None) => head_of(list, &all, default).into_iter().collect(),
        (true, Some(name)) => named(&all, name).into_iter().collect(),
    };
    if let Some(head) = head.filter(|_| !(run.single && branch.is_some())) {
        wanted.push((head.oid, None, None));
    }
    let mut mapped: Vec<&Ref> = Vec::new();
    let mut names = std::collections::HashSet::new();
    for (from, to, on) in [
        (from, to.as_str(), true),
        ("refs/tags/", "refs/tags/", run.tags || branch.is_some()),
    ] {
        for item in refs.iter().filter(|_| on) {
            let Some(rest) = item.name.strip_prefix(from) else {
                continue;
            };
            let name = format!("{to}{rest}");
            if valid_name(&name) && names.insert(name.clone()) {
                mapped.push(item);
                wanted.push((item.oid, item.peeled, Some(name)));
            }
        }
    }
    let theirs = head_of(list, &mapped, default);
    let as_head = |r: &Ref| match r.name.strip_prefix("refs/heads/") {
        Some(branch) => Head::Branch(branch.into(), r.oid),
        None => Head::Detached(r.oid),
    };
    let ours = match branch {
        Some(name) => match named(&mapped, name) {
            Some(found) => Some(found),
            None => bail!("Remote branch {name} not found in upstream {remote}"),
        },
        None => theirs,
    };
    let go = match (ours, head) {
        (Some(ours), _) => as_head(ours),
        (None, Some(head)) => Head::Detached(head.oid),
        (None, None) => {
            let unborn = list
                .head
                .as_deref()
                .and_then(|h| h.strip_prefix("refs/heads/"))
                .filter(|b| crate::refs::valid_branch(b));
            let name = unborn.unwrap_or(default);
            match named(&mapped, name) {
                Some(found) => as_head(found),
                None => Head::Unborn(name.into()),
            }
        }
    };
    let spec = if run.bare && !run.mirror {
        None
    } else if run.single && !run.mirror {
        match (branch, ours, theirs) {
            (Some(name), Some(ours), _) => Some(match ours.name.starts_with("refs/tags/") {
                true => format!("+{0}:{0}", ours.name),
                false => format!("+{}:{to}{name}", ours.name),
            }),
            (None, _, Some(theirs)) => Some(format!("+{}:{to}{}", theirs.name, &theirs.name[11..])),
            _ => None,
        }
    } else {
        Some(format!("+{from}*:{to}*"))
    };
    Ok(Plan {
        wanted,
        spec,
        head: go,
        head_name: ours.map(|o| o.name.clone()),
        remote_head: theirs
            .and_then(|t| t.name.strip_prefix("refs/heads/"))
            .map(str::to_string),
    })
}

/// The files of an object store, but for the list of others.
async fn copy_objects(host: &Host, from: &Path, to: &Path) -> Res<()> {
    let mut dirs = vec![String::new()];
    if host
        .lstat(from)
        .await?
        .is_some_and(|m| m.file_type.is_symlink())
    {
        bail!(
            "'{}' is a symlink, refusing to clone with --local",
            from.display()
        );
    }
    while let Some(dir) = dirs.pop() {
        let (source, target) = match dir.is_empty() {
            true => (from.to_path_buf(), to.to_path_buf()),
            false => (vfs_join(from, &dir), vfs_join(to, &dir)),
        };
        host.mkdirs(&target).await?;
        for entry in host.list(&source).await? {
            host.tick(4 + entry.metadata.size / 4096).await?;
            let name = if dir.is_empty() {
                entry.name.clone()
            } else {
                format!("{dir}/{}", entry.name)
            };
            let kind = entry.metadata.file_type;
            // A link could lead out of the repository.
            if kind.is_symlink() {
                bail!("symlink '{name}' exists, refusing to clone with --local");
            }
            if kind.is_dir() {
                dirs.push(name);
            } else if name != "info/alternates" {
                host.fs
                    .copy(
                        &vfs_join(&source, &entry.name),
                        &vfs_join(&target, &entry.name),
                    )
                    .await?;
            }
        }
    }
    Ok(())
}

/// Write the references.
async fn point(
    repo: &mut Repo,
    run: &Run<'_>,
    plan: &Plan,
    list: &Listing,
    remote: &str,
) -> Res<()> {
    let from = match run.source {
        Some(_) => run.url.clone(),
        None => shown_url(&run.url),
    };
    let reason = format!("clone: from {from}");
    let mut packed = Packed::new();
    for (oid, peeled, name) in &plan.wanted {
        if let Some(name) = name {
            packed.insert(name.clone(), (*oid, *peeled));
        }
    }
    if run.single && run.tags {
        for item in list
            .refs
            .iter()
            .filter(|r| r.name.starts_with("refs/tags/") && valid_name(&r.name))
        {
            if !packed.contains_key(&item.name) && repo.odb.contains(&item.oid).await? {
                repo.update_ref(&item.name, item.oid, Expect::Anything, &reason)
                    .await?;
            }
        }
    }
    if !packed.is_empty() {
        repo.write_packed(packed).await?;
    }
    if !run.bare
        && let Some(branch) = &plan.remote_head
    {
        let top = format!("refs/remotes/{remote}");
        repo.set_symbolic(
            &format!("{top}/HEAD"),
            &format!("{top}/{branch}"),
            Some(&reason),
        )
        .await?;
    }
    let mut branch = None;
    match &plan.head {
        Head::Branch(name, oid) => {
            let full = format!("refs/heads/{name}");
            repo.set_symbolic("HEAD", &full, None).await?;
            if !run.bare {
                repo.update_ref("HEAD", *oid, Expect::Anything, &reason)
                    .await?;
            }
            branch = Some(name);
        }
        Head::Detached(oid) => {
            if !is_commit(repo, *oid).await? {
                bail!("{oid} is not a commit!");
            }
            let commit = repo.peel_commit(*oid).await?;
            if commit != *oid {
                let name = plan.head_name.as_deref().unwrap_or("HEAD");
                repo.host
                    .err(format!("warning: {name} {oid} is not a commit!\n"))
                    .await?;
            }
            repo.detach_head(commit, &reason).await?;
        }
        Head::Unborn(name) => {
            repo.set_symbolic("HEAD", &format!("refs/heads/{name}"), None)
                .await?;
            branch = Some(name);
        }
    }
    if let Some(name) = branch.filter(|_| !run.bare) {
        let up = Upstream {
            remote: remote.into(),
            merge: format!("refs/heads/{name}"),
            full: String::new(),
        };
        follow(repo, name, &up, true).await?;
    }
    Ok(())
}

async fn checkout(repo: &mut Repo, run: &Run<'_>) -> Res<i32> {
    let Some(head) = repo.head().await? else {
        if repo.list_refs("refs/").await?.is_empty() {
            return Ok(0);
        }
        repo.host
            .err("warning: remote HEAD refers to nonexistent ref, unable to checkout\n")
            .await?;
        return Ok(0);
    };
    if repo.head_ref().await?.is_none() && repo.config.bool("advice.detachedhead") != Some(false) {
        repo.host.err(detached_advice(&head.hex())).await?;
    }
    let tree = repo.tree_of(head).await?;
    let mut index = Index::default();
    repo.switch_tree(&mut index, None, Some(tree), Local::Discard, "clone")
        .await?;
    index.save(repo).await?;
    let code = repo
        .host
        .hook(repo, "post-checkout", &[&Oid::ZERO.hex(), &head.hex(), "1"])
        .await?;
    let modules = run.given.has("recurse-submodules") || run.given.has("recursive");
    if modules && index.entries.iter().any(|e| e.mode == 0o160000) {
        return Err(GitError::error(
            1,
            "cloning submodules is not supported; their directories are empty",
        ));
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories() {
        for (url, dir) in [
            ("https://example.com/a/x.git", "x"),
            ("https://example.com/a/x/", "x"),
            ("https://u:p@example.com:8080/", "example.com"),
            ("host:foo/bar.git", "bar"),
            ("host:bar", "bar"),
            ("/a/b/.git", "b"),
            ("../x y", "x y"),
        ] {
            assert_eq!(guess_dir(url, false).unwrap(), dir, "{url}");
        }
        assert_eq!(guess_dir("/a/b.git", true).unwrap(), "b.git");
        assert!(guess_dir("https:///", false).is_err());
    }
}
