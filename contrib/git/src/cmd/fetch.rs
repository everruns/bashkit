//! `fetch` and `pull`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use bashkit::vfs_join;

use super::branch::{Upstream, follow};
use super::pick::{hint, in_env};
use crate::args::{Parsed, Unknown, parse};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::Host;
use crate::index::Index;
use crate::object::Kind;
use crate::pathspec::Pathspec;
use crate::refs::{Expect, Target, pretty, valid_name};
use crate::remote::{Refspec, Remote, full_names, shown_url, stands_for};
use crate::repo::Repo;
use crate::transport::{Depth, INFINITE, Listing, Peer};
use crate::work::Local;

const FETCH: &str = "v|verbose q|quiet all set-upstream a|append atomic upload-pack= f|force m|multiple t|tags n! \
    j|jobs= prefetch p|prune P|prune-tags recurse-submodules? dry-run porcelain write-fetch-head k|keep \
    u|update-head-ok progress depth= shallow-since= shallow-exclude= deepen= unshallow! refetch! update-shallow \
    refmap=! o|server-option= 4|ipv4 6|ipv6 negotiation-restrict= negotiation-tip= negotiation-include= \
    negotiate-only filter= auto-maintenance auto-gc show-forced-updates write-commit-graph stdin";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum For {
    Merge,
    NotMerge,
    /// Updates a tracking branch on the side, not in `FETCH_HEAD`.
    Ignore,
}

/// One reference to get, and where to keep it.
#[derive(Clone, Debug)]
struct Item {
    name: String,
    oid: Oid,
    local: Option<String>,
    force: bool,
    old: Option<Oid>,
    status: For,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tags {
    Follow,
    All,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Full,
    Compact,
    Porcelain,
}

/// The lines about what changed.
struct Display {
    url: String,
    shown_url: bool,
    column: usize,
    layout: Layout,
    quiet: bool,
}

struct Line {
    code: char,
    summary: String,
    why: Option<&'static str>,
    from: String,
    to: String,
    old: Oid,
    new: Oid,
}

/// The URL as lines and `FETCH_HEAD` show it.
fn plain(url: &str) -> String {
    let url = shown_url(url);
    let url = url.trim_end_matches('/');
    match url.strip_suffix(".git") {
        Some(rest) if !rest.is_empty() => rest.into(),
        _ => url.into(),
    }
}

impl Display {
    fn new(host: &Host, url: &str, items: &[Item], layout: Layout, verbose: i32) -> Self {
        let mut max: usize = host
            .var_set("COLUMNS")
            .and_then(|c| c.parse().ok())
            .unwrap_or(80);
        if layout == Layout::Compact {
            max = max * 2 / 3;
        }
        let mut column = 10;
        for item in items {
            let Some(local) = item.local.as_ref().filter(|_| item.name != "HEAD") else {
                continue;
            };
            if verbose <= 0 && item.old == Some(item.oid) {
                continue;
            }
            let from = crate::pretty::width(pretty(&item.name));
            let to = if layout == Layout::Compact {
                0
            } else {
                crate::pretty::width(pretty(local))
            };
            if 21 + from + 4 + to < max {
                column = column.max(from);
            }
        }
        Self {
            url: plain(url),
            shown_url: false,
            column,
            layout,
            quiet: verbose < 0,
        }
    }

    async fn show(&mut self, host: &Host, line: &Line, width: usize) -> Res<()> {
        if self.quiet {
            return Ok(());
        }
        if self.layout == Layout::Porcelain {
            return host
                .out(format!(
                    "{} {} {} {}\n",
                    line.code, line.old, line.new, line.to
                ))
                .await;
        }
        let mut out = String::new();
        if !self.shown_url {
            self.shown_url = true;
            out.push_str(&format!("From {}\n", self.url));
        }
        let (from, to) = (pretty(&line.from), pretty(&line.to));
        out.push_str(&format!(" {} {:<width$} ", line.code, line.summary));
        let pair = |from: &str, to: &str| {
            let pad = self.column.saturating_sub(crate::pretty::width(from));
            format!("{from}{} -> {to}", " ".repeat(pad))
        };
        if self.layout == Layout::Compact {
            // What both names share becomes a star.
            if from == to {
                out.push_str(&pair(from, "*"));
            } else if let Some(from) = starred(from, to) {
                out.push_str(&pair(&from, to));
            } else {
                out.push_str(&pair(from, starred(to, from).as_deref().unwrap_or(to)));
            }
        } else {
            out.push_str(&pair(from, to));
        }
        if let Some(why) = line.why {
            out.push_str(&format!("  ({why})"));
        }
        out.push('\n');
        host.err(out).await
    }
}

/// `text` with `part`, one or more whole components, as a star.
fn starred(text: &str, part: &str) -> Option<String> {
    let at = if text.ends_with(part) {
        text.len() - part.len()
    } else {
        text.find(part)?
    };
    let (before, after) = (&text[..at], &text[at + part.len()..]);
    let whole = (before.is_empty() || before.ends_with('/'))
        && (after.is_empty() || after.starts_with('/'));
    whole.then(|| format!("{before}*{after}"))
}

/// The room for `old..new`.
pub(super) async fn summary_width(repo: &Repo, oids: impl Iterator<Item = Oid>) -> Res<usize> {
    let mut max = 0;
    for oid in oids {
        max = max.max(repo.short(&oid).await?.len());
    }
    Ok(2 * if max == 0 { 7 } else { max } + 3)
}

/// Where relative paths of a remote start: the top of the working tree.
pub(super) fn base(repo: &Repo) -> Arc<Host> {
    Arc::new(
        repo.host
            .at(repo.work_tree.clone().unwrap_or(repo.git_dir.clone())),
    )
}

/// The local name that the right side of a refspec stands for.
fn local_name(dst: &str) -> Option<String> {
    match dst {
        "" => None,
        d if d.starts_with("refs/") => Some(d.into()),
        d if ["heads/", "tags/", "remotes/"]
            .iter()
            .any(|p| d.starts_with(p)) =>
        {
            Some(format!("refs/{d}"))
        }
        d => Some(format!("refs/heads/{d}")),
    }
}

/// What one refspec asks for.
async fn matching(
    host: &Host,
    theirs: &[Item],
    spec: &Refspec,
    missing_ok: bool,
) -> Res<Vec<Item>> {
    let mut out: Vec<Item> = Vec::new();
    if spec.negative {
        return Ok(out);
    }
    if spec.is_pattern() {
        for item in theirs {
            if spec.matches(&item.name) {
                out.push(Item {
                    local: spec.map(&item.name),
                    force: spec.force,
                    old: None,
                    status: For::NotMerge,
                    ..item.clone()
                });
            }
        }
    } else {
        let name = if spec.src.is_empty() {
            "HEAD"
        } else {
            &spec.src
        };
        let found = match Oid::parse(name) {
            Some(oid) => Some((name.to_string(), oid)),
            None => {
                let mut found = None;
                for full in full_names(name) {
                    if let Some(item) = theirs.iter().find(|i| i.name == full) {
                        found = Some((item.name.clone(), item.oid));
                        break;
                    }
                }
                found
            }
        };
        match found {
            Some((name, oid)) => out.push(Item {
                name,
                oid,
                local: spec.dst.as_deref().and_then(local_name),
                force: spec.force,
                old: None,
                status: For::NotMerge,
            }),
            None if missing_ok => {}
            None => bail!("couldn't find remote ref {name}"),
        }
    }
    let mut good = Vec::new();
    for item in out {
        match &item.local {
            Some(local) if !local.starts_with("refs/") || !valid_name(local) => {
                host.err(format!("error: * Ignoring funny ref '{local}' locally\n"))
                    .await?;
            }
            _ => good.push(item),
        }
    }
    Ok(good)
}

/// Tags that point into what we have or get.
async fn new_tags(
    repo: &Repo,
    listing: &Listing,
    items: &[Item],
    known: &HashSet<String>,
) -> Res<Vec<Item>> {
    let coming: HashSet<Oid> = items.iter().map(|i| i.oid).collect();
    let mut out = Vec::new();
    for tag in listing
        .refs
        .iter()
        .filter(|r| r.name.starts_with("refs/tags/"))
    {
        if known.contains(&tag.name) {
            continue;
        }
        let mut wanted = coming.contains(&tag.oid) || repo.odb.contains(&tag.oid).await?;
        if let Some(peeled) = &tag.peeled {
            wanted = wanted || coming.contains(peeled) || repo.odb.contains(peeled).await?;
        }
        if wanted {
            out.push(Item {
                name: tag.name.clone(),
                oid: tag.oid,
                local: Some(tag.name.clone()),
                force: false,
                old: None,
                status: For::NotMerge,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// One local name can have one source only.
async fn without_twins(host: &Host, items: Vec<Item>) -> Res<Vec<Item>> {
    let mut out: Vec<Item> = Vec::new();
    let mut at: BTreeMap<String, usize> = BTreeMap::new();
    for item in items {
        let Some(local) = &item.local else {
            out.push(item);
            continue;
        };
        let Some(n) = at.get(local) else {
            at.insert(local.clone(), out.len());
            out.push(item);
            continue;
        };
        let first = &out[*n];
        if first.name == item.name {
            continue;
        }
        match (first.status == For::Ignore, item.status == For::Ignore) {
            (_, false) => bail!(
                "Cannot fetch both {} and {} to {local}",
                first.name,
                item.name
            ),
            (false, true) => {
                host.err(format!(
                    "warning: {local} usually tracks {}, not {}\n",
                    item.name, first.name
                ))
                .await?
            }
            (true, true) => bail!("{local} tracks both {} and {}", first.name, item.name),
        }
    }
    Ok(out)
}

struct Run<'a> {
    given: &'a Parsed,
    verbose: i32,
    layout: Layout,
    dry: bool,
    write_head: bool,
    append: bool,
    force: bool,
    depth: Depth,
    /// For the reflog.
    action: String,
}

pub(crate) async fn fetch(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("fetch", FETCH, args, Unknown::Error)?;
    for name in ["filter", "negotiate-only", "prefetch", "refetch"] {
        if given.has(name) {
            bail!("option '--{name}' is not supported");
        }
    }
    let verbose = given.verbosity();
    let layout = match given.has("porcelain") {
        true => Layout::Porcelain,
        false => match repo
            .config
            .get("fetch.output")
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("full") => Layout::Full,
            Some("compact") => Layout::Compact,
            Some(other) => bail!("invalid value for 'fetch.output': '{other}'"),
        },
    };
    let mut depth = Depth::default();
    if let Some(more) = given.value("deepen") {
        let n = more.parse::<i64>().map_err(|_| {
            GitError::error(
                129,
                "option `deepen' expects an integer value with an optional k/m/g suffix",
            )
        })?;
        if n < 0 {
            bail!("negative depth in --deepen is not supported");
        }
        if given.has("depth") {
            bail!("options '--deepen' and '--depth' cannot be used together");
        }
        depth.commits = (n > 0).then_some(n as u64);
        depth.relative = true;
    }
    if let Some(n) = given.value("depth") {
        if given.has("unshallow") {
            bail!("options '--depth' and '--unshallow' cannot be used together");
        }
        match n.parse::<u64>() {
            Ok(n) if n > 0 => depth.commits = Some(n),
            _ => bail!("depth {n} is not a positive number"),
        }
    }
    if given.has("unshallow") {
        if repo.shallow.is_empty() {
            bail!("--unshallow on a complete repository does not make sense");
        }
        depth.commits = Some(INFINITE);
    }
    depth.since = given
        .value("shallow-since")
        .map(|t| crate::date::parse_loose(repo, t).0);
    depth.exclude = given.values("shallow-exclude");

    let mut words = vec!["fetch".to_string()];
    words.extend(args.iter().map(|a| shown_url(a)));
    let run = Run {
        given: &given,
        verbose,
        layout,
        dry: given.has("dry-run"),
        write_head: given.flag("write-fetch-head").unwrap_or(true) && !given.has("dry-run"),
        append: given.has("append"),
        force: given.has("force"),
        depth,
        action: repo
            .host
            .var_set("GIT_REFLOG_ACTION")
            .map(str::to_string)
            .unwrap_or(words.join(" ")),
    };

    let mut names: Vec<String> = Vec::new();
    let mut rest = &given.args[..];
    let all = given
        .flag("all")
        .unwrap_or(rest.is_empty() && repo.config.bool("fetch.all") == Some(true));
    let mut one = None;
    if all {
        match rest.len() {
            0 => {}
            1 => bail!("fetch --all does not take a repository argument"),
            _ => bail!("fetch --all does not make sense with refspecs"),
        }
        for name in repo.config.subsections("remote") {
            let skip = |key: &str| repo.config.bool(&format!("remote.{name}.{key}")) == Some(true);
            if !skip("skipdefaultupdate") && !skip("skipfetchall") {
                names.push(name);
            }
        }
        if names.len() == 1 {
            one = names.pop();
        }
    } else if rest.is_empty() {
        one = Some(repo.default_remote(false).await?);
        let branch_remote = repo
            .branch()
            .await?
            .and_then(|b| repo.config.get(&format!("branch.{b}.remote")));
        if let Some(name) = &one
            && branch_remote.is_none()
            && !Remote::get(&repo.config, name)?.configured
        {
            // Upstream finds nothing there, and says nothing.
            return Ok(0);
        }
    } else if given.has("multiple") {
        for arg in rest {
            let group = group(repo, arg);
            if group.is_empty() {
                bail!("no such remote or remote group: {arg}");
            }
            names.extend(group);
        }
    } else {
        let group = group(repo, &rest[0]);
        if group.len() > 1 {
            if rest.len() > 1 {
                bail!("fetching a group and specifying refspecs does not make sense");
            }
            names = group;
        } else {
            one = Some(group.into_iter().next().unwrap_or(rest[0].clone()));
            rest = &rest[1..];
        }
    }
    let code = match one {
        Some(name) => {
            if name.is_empty() {
                bail!("bad repository ''");
            }
            fetch_one(repo, &run, &name, rest, given.args.len()).await?
        }
        None => several(repo, &run, names).await?,
    };
    Ok(code)
}

/// The remotes that a name stands for.
fn group(repo: &Repo, name: &str) -> Vec<String> {
    let members: Vec<String> = repo
        .config
        .all(&format!("remotes.{name}"))
        .flat_map(str::split_whitespace)
        .map(str::to_string)
        .collect();
    if !members.is_empty() {
        return members;
    }
    let known = repo.config.subsections("remote").iter().any(|r| r == name);
    if known { vec![name.into()] } else { Vec::new() }
}

async fn several(repo: &mut Repo, run: &Run<'_>, names: Vec<String>) -> Res<i32> {
    if run.given.has("atomic") {
        bail!("--atomic can only be used when fetching from one remote");
    }
    if run.given.has("stdin") {
        bail!("--stdin can only be used when fetching from one remote");
    }
    if run.write_head && !run.append {
        repo.host
            .write(&vfs_join(&repo.git_dir, "FETCH_HEAD"), b"")
            .await?;
    }
    let mut options: Vec<String> = ["--append", "--no-auto-gc", "--no-write-commit-graph"]
        .map(str::to_string)
        .into();
    for (name, value) in &run.given.given {
        let plain = name.strip_prefix("no-").unwrap_or(name);
        if ["all", "multiple", "append", "jobs"].contains(&plain) {
            continue;
        }
        let dash = if name.chars().count() == 1 { "-" } else { "--" };
        options.push(match value {
            Some(value) => format!("{dash}{name}={value}"),
            None => format!("{dash}{name}"),
        });
    }
    let mut code = 0;
    let mut seen = HashSet::new();
    for name in names {
        if !seen.insert(name.clone()) {
            continue;
        }
        if run.verbose >= 0 && run.layout != Layout::Porcelain {
            repo.host.out(format!("Fetching {name}\n")).await?;
        }
        let mut args = options.clone();
        args.push(name.clone());
        let done = match crate::roomy::roomy(|| fetch(repo, &args)).await {
            Err(GitError::Exit { code, message }) => {
                repo.host.err(message).await?;
                code
            }
            other => other?,
        };
        if done != 0 {
            repo.host
                .err(format!("error: could not fetch {name}\n"))
                .await?;
            code = 1;
        }
    }
    Ok(code)
}

async fn fetch_one(
    repo: &mut Repo,
    run: &Run<'_>,
    name: &str,
    args: &[String],
    words: usize,
) -> Res<i32> {
    let given = run.given;
    let mut remote = Remote::get(&repo.config, name)?;
    let of_remote = |key: &str| repo.config.bool(&format!("remote.{name}.{key}"));
    let prune = given
        .flag("prune")
        .or(of_remote("prune"))
        .or(repo.config.bool("fetch.prune"))
        .unwrap_or(false);
    let prune_tags = given
        .flag("prune-tags")
        .or(of_remote("prunetags"))
        .or(repo.config.bool("fetch.prunetags"))
        .unwrap_or(false)
        && words <= 1;
    let mut specs = Vec::new();
    let all_tags = Refspec::for_fetch("refs/tags/*:refs/tags/*")?;
    if prune_tags {
        if remote.configured {
            remote.fetch.push(all_tags.clone());
        }
        if !remote.configured || !args.is_empty() {
            specs.push(all_tags.clone());
        }
    }
    let mut args = args.to_vec();
    if given.has("stdin") {
        let text = repo.host.read_stdin().await?;
        args.extend(String::from_utf8_lossy(&text).lines().map(str::to_string));
    }
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "tag" {
            let Some(tag) = rest.next() else {
                bail!("you need to specify a tag name");
            };
            specs.push(Refspec::for_fetch(&format!(
                "refs/tags/{tag}:refs/tags/{tag}"
            ))?);
        } else {
            specs.push(Refspec::for_fetch(arg)?);
        }
    }
    let tags = match given.last_of(&["tags", "no-tags", "n"]) {
        Some("tags") => Tags::All,
        Some(_) => Tags::None,
        None => match repo.config.get(&format!("remote.{name}.tagopt")) {
            Some("--tags") => Tags::All,
            Some("--no-tags") => Tags::None,
            _ => Tags::Follow,
        },
    };
    let head_file = vfs_join(&repo.git_dir, "FETCH_HEAD");
    if run.write_head && !run.append {
        repo.host.write(&head_file, b"").await?;
    }

    // Which references to ask for.
    let branch = repo.branch().await?;
    let merges: Vec<String> = match &branch {
        Some(branch)
            if repo
                .config
                .get(&format!("branch.{branch}.remote"))
                .unwrap_or("origin")
                == name =>
        {
            repo.config
                .all(&format!("branch.{branch}.merge"))
                .map(str::to_string)
                .collect()
        }
        _ => Vec::new(),
    };
    let mut prefixes: Vec<String> = Vec::new();
    let of_spec = |spec: &Refspec, out: &mut Vec<String>| {
        if spec.negative || Oid::parse(&spec.src).is_some() {
            return;
        }
        match spec.src.split_once('*') {
            Some((start, _)) => out.push(start.into()),
            None if spec.src.is_empty() => out.push("HEAD".into()),
            None => out.extend(full_names(&spec.src)),
        }
    };
    for spec in if specs.is_empty() {
        &remote.fetch
    } else {
        &specs
    } {
        of_spec(spec, &mut prefixes);
    }
    if specs.is_empty() {
        for merge in &merges {
            prefixes.extend(full_names(merge));
        }
        if prefixes.is_empty() {
            prefixes.push("HEAD".into());
        }
    }
    let ask = !prefixes.is_empty() || tags != Tags::None;
    if tags != Tags::None {
        prefixes.push("refs/tags/".into());
    }
    let follow_head = match specs.is_empty() && !remote.fetch.is_empty() {
        true => {
            let how = repo
                .config
                .get(&format!("remote.{name}.followremotehead"))
                .or(repo.config.get("fetch.followremotehead"))
                .unwrap_or("create")
                .to_string();
            Some(how).filter(|h| h != "never")
        }
        false => None,
    };
    if follow_head.is_some() {
        prefixes.push("HEAD".into());
    }
    let url = remote.urls[0].clone();
    let host = base(repo);
    let mut peer = Peer::open(&host, &repo.config, &url).await?;
    let listing = if ask {
        peer.list(&prefixes).await?
    } else {
        Listing::default()
    };
    let theirs: Vec<Item> = listing
        .refs
        .iter()
        .map(|r| Item {
            name: r.name.clone(),
            oid: r.oid,
            local: None,
            force: false,
            old: None,
            status: For::NotMerge,
        })
        .collect();

    // What to get.
    let mut items: Vec<Item> = Vec::new();
    let mut side: Vec<Item> = Vec::new();
    let mut follow_tags = false;
    let ours: BTreeMap<String, Oid> = repo.list_refs("refs/").await?.into_iter().collect();
    let known: HashSet<String> = ours.keys().cloned().collect();
    if !specs.is_empty() {
        for spec in &specs {
            items.extend(matching(&host, &theirs, spec, false).await?);
            follow_tags |= spec.dst.as_ref().is_some_and(|d| !d.is_empty());
        }
        for item in &mut items {
            item.status = For::Merge;
        }
        let map = match given.has("refmap") {
            true => {
                let mut map = Vec::new();
                for spec in given.values("refmap").iter().filter(|s| !s.is_empty()) {
                    map.push(Refspec::for_fetch(spec)?);
                }
                map
            }
            false => remote.fetch.clone(),
        };
        for spec in &map {
            side.extend(matching(&host, &items, spec, true).await?);
        }
        for item in &mut side {
            item.status = For::Ignore;
        }
    } else if given.has("refmap") {
        bail!("--refmap option is only meaningful with command-line refspec(s)");
    } else if !remote.fetch.is_empty() || !merges.is_empty() {
        for (n, spec) in remote.fetch.iter().enumerate() {
            items.extend(matching(&host, &theirs, spec, false).await?);
            follow_tags |= spec.dst.as_ref().is_some_and(|d| !d.is_empty());
            if n == 0
                && merges.is_empty()
                && !spec.is_pattern()
                && let Some(first) = items.first_mut()
            {
                first.status = For::Merge;
            }
        }
        for merge in &merges {
            match items.iter_mut().find(|i| stands_for(merge, &i.name)) {
                Some(item) => item.status = For::Merge,
                None => {
                    let spec = Refspec {
                        force: false,
                        negative: false,
                        src: merge.clone(),
                        dst: None,
                    };
                    let mut more = matching(&host, &theirs, &spec, true).await?;
                    more.iter_mut().for_each(|i| i.status = For::Merge);
                    items.extend(more);
                }
            }
        }
    } else {
        let Some(head) = theirs.iter().find(|i| i.name == "HEAD") else {
            bail!("couldn't find remote ref HEAD");
        };
        items.push(Item {
            status: For::Merge,
            ..head.clone()
        });
    }
    match tags {
        Tags::All => items.extend(
            matching(
                &host,
                &theirs,
                &Refspec {
                    force: false,
                    ..all_tags
                },
                false,
            )
            .await?,
        ),
        Tags::Follow if follow_tags => {
            items.extend(new_tags(repo, &listing, &items, &known).await?)
        }
        _ => {}
    }
    items.extend(side);
    let negative: Vec<&Refspec> = if specs.is_empty() {
        &remote.fetch
    } else {
        &specs
    }
    .iter()
    .filter(|s| s.negative)
    .collect();
    items.retain(|i| !negative.iter().any(|s| s.matches(&i.name)));
    let mut items = without_twins(&host, items).await?;
    for item in &mut items {
        item.old = item.local.as_ref().and_then(|l| ours.get(l)).copied();
    }
    let head_ok = given.has("update-head-ok");
    if !head_ok {
        for local in items
            .iter()
            .filter_map(|i| i.local.as_ref())
            .filter(|l| l.starts_with("refs/heads/"))
        {
            if let Some(path) = super::setup::used_by(repo, local, false).await? {
                bail!("refusing to fetch into branch '{local}' checked out at '{path}'");
            }
        }
    }

    let mut display = Display::new(&host, &url, &items, run.layout, run.verbose);
    if prune {
        let specs = if specs.is_empty() {
            &remote.fetch
        } else {
            &specs
        };
        let gone = stale(repo, specs, &items, &ours).await?;
        drop_stale(repo, run, &mut display, &gone, &ours).await?;
    }

    let mut lines = Vec::new();
    let mut updates = Vec::new();
    let mut heads = String::new();
    let wants: Vec<Oid> = items.iter().map(|i| i.oid).collect();
    let got = peer
        .fetch(
            repo,
            &wants,
            &listing,
            &run.depth,
            tags == Tags::Follow && follow_tags,
            &url,
        )
        .await;
    let mut code = 0;
    match got {
        Ok(()) => {
            code |= consider(
                repo,
                run,
                &mut items,
                &display,
                &mut lines,
                &mut updates,
                &mut heads,
            )
            .await?;
            if tags == Tags::Follow && follow_tags && code == 0 {
                let mut known = known;
                known.extend(items.iter().filter_map(|i| i.local.clone()));
                let mut more = new_tags(repo, &listing, &[], &known).await?;
                if !more.is_empty() {
                    let wants: Vec<Oid> = more.iter().map(|i| i.oid).collect();
                    peer.fetch(repo, &wants, &listing, &Depth::default(), false, &url)
                        .await?;
                    code |= consider(
                        repo,
                        run,
                        &mut more,
                        &display,
                        &mut lines,
                        &mut updates,
                        &mut heads,
                    )
                    .await?;
                    items.extend(more);
                }
            }
        }
        Err(GitError::Exit { code: 1, message }) => {
            repo.host
                .err(message.trim_end_matches('\n').to_string() + "\n")
                .await?;
            code = 1;
        }
        Err(e) => return Err(e),
    }
    let refused = code != 0;
    let atomic = given.has("atomic");
    let write = run.write_head && !(atomic && code != 0);
    if write && !heads.is_empty() {
        repo.host.append(&head_file, heads.as_bytes()).await?;
    }
    let mut failed = HashSet::new();
    if !run.dry && !(atomic && code != 0) {
        let mut shown = false;
        for (name, old, new, reason) in updates {
            let expect = old.map_or(Expect::Missing, Expect::Value);
            match repo
                .update_ref(&name, new, expect, &format!("{}: {reason}", run.action))
                .await
            {
                Ok(()) => {}
                Err(e) if e.is_recoverable() => {
                    let text = e.text();
                    if shown || !text.contains("exists; cannot create") {
                        repo.host
                            .err(format!(
                                "error: {}\n",
                                text.split_once("': ").map_or(&text[..], |t| t.1)
                            ))
                            .await?;
                    } else {
                        shown = true;
                        repo.host
                            .err(format!("error: some local refs could not be updated; try running\n 'git remote prune {name}' to remove any old, conflicting branches\n", name = remote.name))
                            .await?;
                    }
                    failed.insert(name);
                    code = 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
    let width = if refused {
        0
    } else {
        summary_width(repo, items.iter().map(|i| i.oid)).await?
    };
    for line in &mut lines {
        if failed.contains(&line.to) {
            line.code = '!';
            line.why = Some("unable to update local ref");
        }
        display.show(&repo.host, line, width).await?;
    }
    if code != 0 {
        return Ok(1);
    }
    if given.has("set-upstream") {
        set_upstream(repo, &items, name).await?;
    }
    if let Some(how) = follow_head.filter(|_| !run.dry) {
        follow_remote_head(repo, run, &remote, &listing, &how).await?;
    }
    Ok(0)
}

/// Decide about each reference: the line to show and the change to make.
async fn consider(
    repo: &Repo,
    run: &Run<'_>,
    items: &mut [Item],
    display: &Display,
    lines: &mut Vec<Line>,
    updates: &mut Vec<(String, Option<Oid>, Oid, &'static str)>,
    heads: &mut String,
) -> Res<i32> {
    let mut code = 0;
    if run.write_head {
        for item in items.iter_mut() {
            if !is_commit(repo, item.oid).await? {
                item.status = For::NotMerge;
            }
        }
    }
    for status in [For::Merge, For::NotMerge, For::Ignore] {
        for item in items.iter().filter(|i| i.status == status) {
            repo.host.tick(4).await?;
            let (kind, what) = if item.name == "HEAD" {
                ("", "")
            } else if let Some(name) = item.name.strip_prefix("refs/heads/") {
                ("branch", name)
            } else if let Some(name) = item.name.strip_prefix("refs/tags/") {
                ("tag", name)
            } else if let Some(name) = item.name.strip_prefix("refs/remotes/") {
                ("remote-tracking branch", name)
            } else {
                ("", item.name.as_str())
            };
            if status != For::Ignore {
                heads.push_str(&format!(
                    "{}\t{}\t",
                    item.oid,
                    if status == For::Merge {
                        ""
                    } else {
                        "not-for-merge"
                    }
                ));
                if !what.is_empty() {
                    if !kind.is_empty() {
                        heads.push_str(&format!("{kind} "));
                    }
                    heads.push_str(&format!("'{what}' of "));
                }
                heads.push_str(&display.url.replace('\n', "\\n"));
                heads.push('\n');
            }
            let line = |code: char, summary: &str, why: Option<&'static str>, to: &str| Line {
                code,
                summary: summary.into(),
                why,
                from: item.name.clone(),
                to: to.into(),
                old: item.old.unwrap_or_default(),
                new: item.oid,
            };
            let Some(local) = &item.local else {
                if run.write_head || run.dry {
                    lines.push(line(
                        '*',
                        if kind.is_empty() { "branch" } else { kind },
                        None,
                        "FETCH_HEAD",
                    ));
                }
                continue;
            };
            let mut change = |reason| updates.push((local.clone(), item.old, item.oid, reason));
            let Some(old) = item.old else {
                let (reason, what) = if item.name.starts_with("refs/tags/") {
                    ("storing tag", "[new tag]")
                } else if item.name.starts_with("refs/heads/") {
                    ("storing head", "[new branch]")
                } else {
                    ("storing ref", "[new ref]")
                };
                change(reason);
                lines.push(line('*', what, None, local));
                continue;
            };
            if old == item.oid {
                if run.verbose > 0 {
                    lines.push(line('=', "[up to date]", None, local));
                }
                continue;
            }
            let force = item.force || run.force;
            if local.starts_with("refs/tags/") {
                if force {
                    change("updating tag");
                    lines.push(line('t', "[tag update]", None, local));
                } else {
                    code = 1;
                    lines.push(line(
                        '!',
                        "[rejected]",
                        Some("would clobber existing tag"),
                        local,
                    ));
                }
                continue;
            }
            if !is_commit(repo, old).await? || !is_commit(repo, item.oid).await? {
                change("storing ref");
                lines.push(line('*', "[new ref]", None, local));
                continue;
            }
            let (a, b) = (repo.short(&old).await?, repo.short(&item.oid).await?);
            let check = run
                .given
                .flag("show-forced-updates")
                .or(repo.config.bool("fetch.showforcedupdates"))
                .unwrap_or(true);
            if !check
                || repo
                    .is_ancestor(
                        repo.peel_commit(old).await?,
                        repo.peel_commit(item.oid).await?,
                    )
                    .await?
            {
                change("fast-forward");
                lines.push(line(' ', &format!("{a}..{b}"), None, local));
            } else if force {
                change("forced-update");
                lines.push(line(
                    '+',
                    &format!("{a}...{b}"),
                    Some("forced update"),
                    local,
                ));
            } else {
                code = 1;
                lines.push(line('!', "[rejected]", Some("non-fast-forward"), local));
            }
        }
    }
    Ok(code)
}

pub(super) async fn is_commit(repo: &Repo, oid: Oid) -> Res<bool> {
    if !repo.odb.contains(&oid).await? {
        return Ok(false);
    }
    let oid = repo.peel(oid).await?;
    Ok(matches!(
        repo.odb.header(&oid).await?,
        Some((Kind::Commit, _))
    ))
}

/// References here whose source over there is gone.
async fn stale(
    repo: &Repo,
    specs: &[Refspec],
    items: &[Item],
    ours: &BTreeMap<String, Oid>,
) -> Res<Vec<String>> {
    let names: HashSet<&str> = items.iter().map(|i| i.name.as_str()).collect();
    stale_refs(repo, specs, &names, ours).await
}

pub(super) async fn stale_refs(
    repo: &Repo,
    specs: &[Refspec],
    names: &HashSet<&str>,
    ours: &BTreeMap<String, Oid>,
) -> Res<Vec<String>> {
    let mut out = Vec::new();
    for name in ours.keys() {
        let sources: Vec<String> = specs
            .iter()
            .filter_map(|s| s.map_back(name))
            .filter(|src| !specs.iter().any(|s| s.negative && s.matches(src)))
            .collect();
        if sources.is_empty() || sources.iter().any(|s| names.contains(s.as_str())) {
            continue;
        }
        if matches!(repo.ref_target(name).await?, Some(Target::Direct(_))) {
            out.push(name.clone());
        }
    }
    Ok(out)
}

/// Names that point at references that are gone, or will be.
pub(super) async fn warn_dangling(
    repo: &Repo,
    gone: &[String],
    dry: bool,
    indent: &str,
    out: bool,
) -> Res<()> {
    let mut dirs = vec!["refs/remotes".to_string()];
    let mut found = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in repo.host.list(&repo.ref_path(&dir)).await? {
            let name = format!("{dir}/{}", entry.name);
            if entry.metadata.file_type.is_dir() {
                dirs.push(name);
            } else if valid_name(&name)
                && let Some(Target::Symbolic(to)) = repo.ref_target(&name).await?
                && gone.contains(&to)
            {
                found.push((name, to));
            }
        }
    }
    found.sort();
    for (name, to) in found {
        let text = match dry {
            true => format!("{indent}{name} will become dangling after {to} is deleted\n"),
            false => format!("{indent}{name} has become dangling after {to} was deleted\n"),
        };
        if out {
            repo.host.out(text).await?;
        } else {
            repo.host.err(text).await?;
        }
    }
    Ok(())
}

async fn drop_stale(
    repo: &Repo,
    run: &Run<'_>,
    display: &mut Display,
    gone: &[String],
    ours: &BTreeMap<String, Oid>,
) -> Res<()> {
    if !run.dry {
        for name in gone {
            repo.delete_ref(name, Expect::Anything).await?;
        }
    }
    if run.verbose < 0 {
        return Ok(());
    }
    let width = summary_width(repo, gone.iter().filter_map(|n| ours.get(n)).copied()).await?;
    for name in gone {
        let old = ours.get(name).copied().unwrap_or_default();
        let line = Line {
            code: '-',
            summary: "[deleted]".into(),
            why: None,
            from: "(none)".into(),
            to: name.clone(),
            old,
            new: Oid::ZERO,
        };
        display.show(&repo.host, &line, width).await?;
    }
    warn_dangling(repo, gone, run.dry, "   ", false).await
}

async fn set_upstream(repo: &mut Repo, items: &[Item], remote: &str) -> Res<()> {
    let warn = async |text: &str| repo.host.err(format!("warning: {text}\n")).await;
    let mut found = items.iter().filter(|i| i.local.is_none());
    let (Some(source), None) = (found.next(), found.next()) else {
        return match items.iter().any(|i| i.local.is_none()) {
            true => warn("multiple branches detected, incompatible with --set-upstream").await,
            false => warn("no source branch found;\nyou need to specify exactly one branch with the --set-upstream option").await,
        };
    };
    let Some(branch) = repo.branch().await? else {
        let name = source
            .name
            .strip_prefix("refs/heads/")
            .unwrap_or(&source.name);
        return warn(&format!("could not set upstream of HEAD to '{name}' from '{remote}' when it does not point to any branch.")).await;
    };
    if source.name == "HEAD" || source.name.starts_with("refs/heads/") {
        let up = Upstream {
            remote: remote.into(),
            merge: source.name.clone(),
            full: source.name.clone(),
        };
        return follow(repo, &branch, &up, true).await;
    }
    warn(if source.name.starts_with("refs/remotes/") {
        "not setting upstream for a remote remote-tracking branch"
    } else if source.name.starts_with("refs/tags/") {
        "not setting upstream for a remote tag"
    } else {
        "unknown branch type"
    })
    .await
}

/// The branches that `HEAD` over there can be.
pub(super) fn head_branches(listing: &Listing) -> Vec<String> {
    let Some(head) = listing.get("HEAD") else {
        return Vec::new();
    };
    if let Some(name) = &head.symref {
        return listing
            .get(name)
            .and(name.strip_prefix("refs/heads/"))
            .map(str::to_string)
            .into_iter()
            .collect();
    }
    listing
        .refs
        .iter()
        .filter(|r| r.oid == head.oid)
        .filter_map(|r| r.name.strip_prefix("refs/heads/"))
        .map(str::to_string)
        .collect()
}

/// Keep `refs/remotes/<name>/HEAD`.
async fn follow_remote_head(
    repo: &Repo,
    run: &Run<'_>,
    remote: &Remote,
    listing: &Listing,
    how: &str,
) -> Res<()> {
    let [branch] = &head_branches(listing)[..] else {
        return Ok(());
    };
    let name = &remote.name;
    let mirror = repo.bare && remote.mirror;
    let (head, target) = match mirror {
        true => ("HEAD".to_string(), format!("refs/heads/{branch}")),
        false => (
            format!("refs/remotes/{name}/HEAD"),
            format!("refs/remotes/{name}/{branch}"),
        ),
    };
    if !valid_name(&target) || !mirror && repo.resolve_ref(&target).await?.is_none() {
        return Ok(());
    }
    let old = repo.ref_target(&head).await?;
    if old == Some(Target::Symbolic(target.clone())) {
        return Ok(());
    }
    if old.is_none() || mirror || how == "always" {
        return repo.set_symbolic(&head, &target, Some("fetch")).await;
    }
    let quiet = how == format!("warn-if-not-{branch}");
    if run.verbose < 0 || !how.starts_with("warn") || quiet {
        return Ok(());
    }
    let text = match old {
        Some(Target::Symbolic(old)) => {
            let old = old
                .strip_prefix(&format!("refs/remotes/{name}/"))
                .unwrap_or(&old)
                .to_string();
            format!("'HEAD' at '{name}' is '{branch}', but we have '{old}' locally.\n")
        }
        Some(Target::Direct(old)) => format!(
            "'HEAD' at '{name}' is '{branch}', but we have a detached HEAD pointing to '{old}' locally.\n"
        ),
        None => return Ok(()),
    };
    repo.host.out(text).await?;
    hint(
        repo,
        "fetchRemoteHEADWarn",
        &format!(
            "Run 'git remote set-head {name} {branch}' to follow the change, or modify\n\
             either of the 'remote.{name}.followRemoteHEAD' or 'fetch.followRemoteHEAD'\n\
             configuration variables to handle the situation differently.\n\n\
             Using this specific setting\n\n    git config set remote.{name}.followRemoteHEAD warn-if-not-{branch}\n\n\
             will suppress the warning until the remote changes HEAD to something else."
        ),
    )
    .await
}

// ---- pull ----

const PULL: &str = "v|verbose q|quiet progress recurse-submodules? r|rebase? n! stat summary compact-summary log? \
    signoff squash commit e|edit cleanup= ff ff-only! verify verify-signatures autostash s|strategy= \
    X|strategy-option= S|gpg-sign? allow-unrelated-histories all a|append upload-pack= f|force t|tags p|prune \
    j|jobs? dry-run k|keep depth= shallow-since= shallow-exclude= deepen= unshallow! update-shallow refmap=! \
    o|server-option= 4|ipv4 6|ipv6 negotiation-restrict= negotiation-tip= negotiation-include= \
    show-forced-updates set-upstream";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rebase {
    No,
    Yes,
    Merges,
    Interactive,
}

fn rebase_kind(key: &str, value: &str) -> Res<Rebase> {
    Ok(match value {
        "merges" | "m" => Rebase::Merges,
        "interactive" | "i" => Rebase::Interactive,
        other => match crate::config::parse_bool(other) {
            Some(true) => Rebase::Yes,
            Some(false) => Rebase::No,
            None => bail!("invalid value for '{key}': '{value}'"),
        },
    })
}

pub(crate) async fn pull(repo: &mut Repo, args: &[String]) -> Res<i32> {
    repo.top()?;
    if repo.host.var("GIT_REFLOG_ACTION").is_some() {
        return pull_(repo, args).await;
    }
    let mut words = vec!["pull".to_string()];
    words.extend(args.iter().cloned());
    in_env(
        repo,
        &[("GIT_REFLOG_ACTION", &words.join(" "))],
        async |repo| pull_(repo, args).await,
    )
    .await
}

async fn pull_(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("pull", PULL, args, Unknown::Error)?;
    let mut ff = given
        .last_of(&["ff", "no-ff", "ff-only"])
        .map(str::to_string);
    let mut rebase = match given
        .given
        .iter()
        .rev()
        .find(|g| g.0 == "rebase" || g.0 == "no-rebase")
    {
        Some((name, _)) if name == "no-rebase" => Some(Rebase::No),
        Some((_, Some(value))) => Some(rebase_kind("--rebase", value)?),
        Some(_) => Some(Rebase::Yes),
        None => None,
    };
    if ff.is_none()
        && let Some(value) = repo.config.get("pull.ff")
    {
        ff = Some(match crate::config::parse_bool(value) {
            Some(true) => "ff".into(),
            Some(false) => "no-ff".into(),
            None if value == "only" => "ff-only".into(),
            None => bail!("invalid value for 'pull.ff': '{value}'"),
        });
        if rebase.is_some() && ff.as_deref() == Some("ff-only") {
            ff = Some("ff".into());
        }
    }
    let branch = repo.branch().await?;
    let unspecified;
    if rebase.is_none() {
        let key = branch.as_ref().map(|b| format!("branch.{b}.rebase"));
        rebase = match key
            .as_ref()
            .and_then(|k| Some((k.as_str(), repo.config.get(k)?)))
            .or(repo.config.get("pull.rebase").map(|v| ("pull.rebase", v)))
        {
            Some((key, value)) => Some(rebase_kind(key, value)?),
            None => None,
        };
        unspecified = rebase.is_none();
    } else {
        unspecified = false;
    }
    let mut rebase = rebase.unwrap_or(Rebase::No);
    let mut index = Index::load(repo).await?;
    if index.has_conflicts() {
        return Err(super::pick::unmerged(repo, "Pulling").await?);
    }
    if repo
        .host
        .exists(&vfs_join(&repo.git_dir, "MERGE_HEAD"))
        .await?
    {
        let advice = if repo.config.bool("advice.resolveconflict") != Some(false) {
            "hint: Please, commit your changes before merging.\n"
        } else {
            ""
        };
        return Err(GitError::Exit {
            code: 128,
            message: format!(
                "error: You have not concluded your merge (MERGE_HEAD exists).\n{advice}fatal: Exiting because of unfinished merge.\n"
            ),
        });
    }
    let orig = repo.head().await?;
    let mut autostash = given
        .flag("autostash")
        .or(repo.config.bool("pull.autostash"));
    let remote = given.args.first().cloned();
    let specs = given.args.get(1..).unwrap_or_default().to_vec();
    let mut fork = None;
    if rebase != Rebase::No {
        autostash = autostash.or(repo.config.bool("rebase.autostash"));
        if orig.is_none() && !index.entries.is_empty() {
            bail!("Updating an unborn branch with changes added to the index.");
        }
        if autostash != Some(true) {
            clean_or_die(repo, &mut index).await?;
        }
        if let (Some(orig), Some(branch)) = (orig, &branch) {
            let tracking = match specs.first() {
                Some(spec) => tracking_of(remote.as_deref().unwrap_or(""), spec)?,
                None => {
                    let of_branch = repo
                        .config
                        .get(&format!("branch.{branch}.remote"))
                        .unwrap_or("origin");
                    match remote.as_deref().is_none_or(|r| r == of_branch) {
                        true => repo.upstream_of(branch).await.unwrap_or(None),
                        false => None,
                    }
                }
            };
            if let Some(tracking) = tracking
                && repo.resolve_ref(&tracking).await?.is_some()
            {
                fork = super::log::fork_point(repo, &tracking, orig).await?;
            }
        }
    }

    // Get it.
    let mut words = vec!["--update-head-ok".to_string()];
    let pass = |names: &[&str], out: &mut Vec<String>| {
        for (name, value) in &given.given {
            let plain = name.strip_prefix("no-").unwrap_or(name);
            if names.contains(&plain) {
                let dash = if name.chars().count() == 1 { "-" } else { "--" };
                out.push(match value {
                    Some(value) => format!("{dash}{name}={value}"),
                    None => format!("{dash}{name}"),
                });
            }
        }
    };
    pass(
        &[
            "verbose",
            "quiet",
            "progress",
            "all",
            "append",
            "upload-pack",
            "force",
            "tags",
            "prune",
            "dry-run",
            "keep",
            "depth",
            "shallow-since",
            "shallow-exclude",
            "deepen",
            "unshallow",
            "update-shallow",
            "refmap",
            "server-option",
            "ipv4",
            "ipv6",
            "show-forced-updates",
            "set-upstream",
        ],
        &mut words,
    );
    words.extend(remote.clone());
    words.extend(specs.iter().cloned());
    match fetch(repo, &words).await {
        Ok(0) => {}
        Ok(_) => return Ok(1),
        Err(GitError::Exit { message, .. }) => return Err(GitError::Exit { code: 1, message }),
        Err(e) => return Err(e),
    }
    if given.has("dry-run") {
        return Ok(0);
    }
    let now = repo.head().await?;
    if let (Some(orig), Some(now)) = (orig, now)
        && orig != now
    {
        repo.host
            .err(format!("warning: fetch updated the current branch head.\nfast-forwarding your working tree from\ncommit {orig}.\n"))
            .await?;
        let mut index = Index::load(repo).await?;
        let (old, new) = (
            repo.commit(&orig).await?.tree,
            repo.commit(&now).await?.tree,
        );
        match repo
            .switch_tree(&mut index, Some(old), Some(new), Local::Keep, "merge")
            .await
        {
            Ok(()) => index.save(repo).await?,
            Err(GitError::Exit { message, .. }) => {
                repo.host.err(message).await?;
                bail!(
                    "Cannot fast-forward your working tree.\nAfter making sure that you saved anything precious from\n$ git diff {orig}\noutput, run\n$ git reset --hard\nto recover."
                );
            }
            Err(e) => return Err(e),
        }
    }
    let text = repo
        .host
        .read_opt(&vfs_join(&repo.git_dir, "FETCH_HEAD"))
        .await?
        .unwrap_or_default();
    let heads: Vec<Oid> = String::from_utf8_lossy(&text)
        .lines()
        .filter(|l| !l.contains("\tnot-for-merge\t"))
        .filter_map(|l| Oid::parse(l.get(..40)?))
        .collect();
    if heads.is_empty() {
        return Err(no_candidates(
            repo,
            remote.as_deref(),
            !specs.is_empty(),
            rebase != Rebase::No,
        )
        .await?);
    }
    let Some(head) = now else {
        if heads.len() > 1 {
            bail!("Cannot merge multiple branches into empty head.");
        }
        let new = repo.commit(&heads[0]).await?.tree;
        let mut index = Index::load(repo).await?;
        repo.switch_tree(&mut index, None, Some(new), Local::Keep, "merge")
            .await
            .map_err(|e| match e {
                GitError::Exit { message, .. } => GitError::Exit { code: 1, message },
                e => e,
            })?;
        index.save(repo).await?;
        repo.update_ref("HEAD", heads[0], Expect::Anything, "initial pull")
            .await?;
        return Ok(0);
    };
    if heads.len() > 1 {
        if rebase != Rebase::No {
            bail!("Cannot rebase onto multiple branches.");
        }
        if ff.as_deref() == Some("ff-only") {
            bail!("Cannot fast-forward to multiple branches.");
        }
    }
    let can_ff = heads.len() == 1
        && repo
            .is_ancestor(head, repo.peel_commit(heads[0]).await?)
            .await?;
    let mut behind = true;
    for theirs in &heads {
        behind = behind
            && repo
                .is_ancestor(repo.peel_commit(*theirs).await?, head)
                .await?;
    }
    let divergent = !can_ff && !behind;
    if ff.as_deref() == Some("ff-only") {
        if divergent {
            hint(repo, "diverging", "Diverging branches can't be fast-forwarded, you need to either:\n\n\tgit merge --no-ff\n\nor:\n\n\tgit rebase\n").await?;
            bail!("Not possible to fast-forward, aborting.");
        }
        rebase = Rebase::No;
    }
    if ff.is_none() && unspecified && divergent {
        let advice = "You have divergent branches and need to specify how to reconcile them.\n\
            You can do so by running one of the following commands sometime before\n\
            your next pull:\n\n  git config pull.rebase false  # merge\n  git config pull.rebase true   # rebase\n  \
            git config pull.ff only       # fast-forward only\n\n\
            You can replace \"git config\" with \"git config --global\" to set a default\n\
            preference for all repositories. You can also pass --rebase, --no-rebase,\n\
            or --ff-only on the command line to override the configured default per\n\
            invocation.\n";
        let text: String = advice
            .lines()
            .map(|l| {
                if l.is_empty() {
                    "hint:\n".into()
                } else {
                    format!("hint: {l}\n")
                }
            })
            .collect();
        repo.host.err(text).await?;
        bail!("Need to specify how to reconcile divergent branches.");
    }
    let mut words = Vec::new();
    pass(&["verbose", "quiet"], &mut words);
    if let Some(stash) = autostash {
        words.push(
            if stash {
                "--autostash"
            } else {
                "--no-autostash"
            }
            .into(),
        );
    }
    if rebase != Rebase::No && !can_ff {
        pass(
            &[
                "n",
                "stat",
                "summary",
                "compact-summary",
                "strategy",
                "strategy-option",
                "signoff",
                "gpg-sign",
            ],
            &mut words,
        );
        match rebase {
            Rebase::Merges => words.push("--rebase-merges".into()),
            Rebase::Interactive => words.push("--interactive".into()),
            _ => {}
        }
        // Commits that the other side dropped are not ours to replay.
        let theirs = repo.peel_commit(heads[0]).await?;
        let mut upstream = heads[0];
        if let Some(fork) = fork {
            let shared = repo.merge_bases(head, &[theirs]).await?;
            let lowest = match shared.first() {
                Some(shared) => repo.merge_bases(*shared, &[fork]).await?.first().copied(),
                None => None,
            };
            if lowest != Some(fork) {
                upstream = fork;
            }
        }
        words.extend(["--onto".to_string(), heads[0].hex(), upstream.hex()]);
        return crate::roomy::roomy(|| super::rebase::rebase(repo, &words)).await;
    }
    pass(
        &[
            "n",
            "stat",
            "summary",
            "compact-summary",
            "log",
            "signoff",
            "squash",
            "commit",
            "edit",
            "cleanup",
            "verify",
            "verify-signatures",
            "strategy",
            "strategy-option",
            "gpg-sign",
            "allow-unrelated-histories",
        ],
        &mut words,
    );
    if rebase != Rebase::No {
        ff = Some("ff-only".into());
    }
    words.extend(ff.map(|ff| format!("--{ff}")));
    words.push("FETCH_HEAD".into());
    crate::roomy::roomy(|| super::merging::merge(repo, &words)).await
}

async fn clean_or_die(repo: &Repo, index: &mut Index) -> Res<()> {
    let everything = Pathspec::default();
    let mut text = String::new();
    if !repo.diff_index_work(index, &everything).await?.is_empty() {
        text.push_str("error: cannot pull with rebase: You have unstaged changes.\n");
    }
    if !repo
        .diff_tree_index(repo.head_tree().await?, index, &everything)
        .await?
        .is_empty()
    {
        text.push_str(if text.is_empty() {
            "error: cannot pull with rebase: Your index contains uncommitted changes.\n"
        } else {
            "error: additionally, your index contains uncommitted changes.\n"
        });
    }
    if text.is_empty() {
        return Ok(());
    }
    text.push_str("error: Please commit or stash them.\n");
    Err(GitError::Exit {
        code: 128,
        message: text,
    })
}

/// The tracking branch that a refspec on the command line updates.
fn tracking_of(remote: &str, spec: &str) -> Res<Option<String>> {
    let spec = Refspec::for_fetch(spec)?;
    let src = match spec.src.as_str() {
        "" => "HEAD",
        s => s
            .strip_prefix("heads/")
            .or(s.strip_prefix("refs/heads/"))
            .unwrap_or(s),
    };
    if ["refs/", "tags/", "remotes/"]
        .iter()
        .any(|p| src.starts_with(p))
    {
        return Ok(None);
    }
    let name = match remote {
        "." => format!("refs/heads/{src}"),
        _ => format!("refs/remotes/{remote}/{src}"),
    };
    Ok(Some(name).filter(|n| valid_name(n)))
}

async fn no_candidates(
    repo: &Repo,
    remote: Option<&str>,
    specs: bool,
    rebase: bool,
) -> Res<GitError> {
    let branch = repo.branch().await?;
    let key = |k: &str| {
        branch
            .as_ref()
            .and_then(|b| repo.config.get(&format!("branch.{b}.{k}")))
    };
    let which = if rebase {
        "Please specify which branch you want to rebase against."
    } else {
        "Please specify which branch you want to merge with."
    };
    let how =
        format!("{which}\nSee git-pull(1) for details.\n\n    git pull <remote> <branch>\n\n");
    let text = if specs {
        let first = if rebase {
            "There is no candidate for rebasing against among the refs that you just fetched."
        } else {
            "There are no candidates for merging among the refs that you just fetched."
        };
        format!(
            "{first}\nGenerally this means that you provided a wildcard refspec which had no\nmatches on the remote end.\n"
        )
    } else if let Some(remote) = remote.filter(|r| branch.is_some() && key("remote") != Some(r)) {
        format!(
            "You asked to pull from the remote '{remote}', but did not specify\na branch. Because this is not the default configured remote\n\
             for your current branch, you must specify a branch on the command line.\n"
        )
    } else if let Some(branch) = &branch {
        match key("merge") {
            None => {
                let name = match &repo.config.subsections("remote")[..] {
                    [one] => one.clone(),
                    _ => "<remote>".into(),
                };
                format!(
                    "There is no tracking information for the current branch.\n{how}If you wish to set tracking information for this branch you can do so with:\n\n    \
                     git branch --set-upstream-to={name}/<branch> {branch}\n\n"
                )
            }
            Some(merge) => format!(
                "Your configuration specifies to merge with the ref '{merge}'\nfrom the remote, but no such ref was fetched.\n"
            ),
        }
    } else {
        format!("You are not currently on a branch.\n{how}")
    };
    Ok(GitError::Exit {
        code: 1,
        message: text,
    })
}
