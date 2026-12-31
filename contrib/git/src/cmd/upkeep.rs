//! `fsck`, `gc`, `prune`, `pack-refs`, `archive`.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;

use bashkit::vfs_join;

use crate::args::{Unknown, parse, usage};
use crate::diff::list_tree;
use crate::error::{Res, bail};
use crate::hash::Oid;
use crate::index::Index;
use crate::object::{Commit, Kind, MODE_EXEC, MODE_GITLINK, MODE_LINK, Tag, parse_tree};
use crate::repo::Repo;

/// Packs that we write stay below this size, so that they fit a file.
const PACK_BYTES: u64 = 4 << 20;

/// What refers to objects from outside: references, their logs, the index,
/// and operations that wait to be continued.
async fn roots(repo: &Repo, logs: bool) -> Res<Vec<Oid>> {
    let mut out: Vec<Oid> = repo
        .list_refs("refs/")
        .await?
        .into_iter()
        .map(|r| r.1)
        .collect();
    let mut dirs = vec![repo.common_dir.clone()];
    let trees = vfs_join(&repo.common_dir, "worktrees");
    dirs.extend(
        repo.host
            .list(&trees)
            .await?
            .into_iter()
            .map(|e| vfs_join(&trees, e.name)),
    );
    for dir in dirs {
        for name in [
            "HEAD",
            "ORIG_HEAD",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "REBASE_HEAD",
            "FETCH_HEAD",
            "BISECT_HEAD",
            "rebase-merge/onto",
            "rebase-merge/orig-head",
            "rebase-merge/autostash",
            "MERGE_AUTOSTASH",
        ] {
            if let Some(text) = repo.host.read_opt(&vfs_join(&dir, name)).await? {
                for line in String::from_utf8_lossy(&text).lines() {
                    out.extend(line.get(..40).and_then(Oid::parse));
                }
            }
        }
        for name in ["rebase-merge/git-rebase-todo", "sequencer/todo"] {
            if let Some(text) = repo.host.read_opt(&vfs_join(&dir, name)).await? {
                out.extend(
                    String::from_utf8_lossy(&text)
                        .split_whitespace()
                        .filter_map(Oid::parse),
                );
            }
        }
        if let Some(data) = repo.host.read_opt(&vfs_join(&dir, "index")).await? {
            let index = Index::parse(&data)?;
            out.extend(
                index
                    .entries
                    .iter()
                    .filter(|e| e.mode != MODE_GITLINK)
                    .map(|e| e.oid),
            );
            out.extend(index.known_tree(""));
        }
        if logs {
            let mut stack = vec![vfs_join(&dir, "logs")];
            while let Some(dir) = stack.pop() {
                for entry in repo.host.list(&dir).await? {
                    let path = vfs_join(&dir, &entry.name);
                    if entry.metadata.file_type.is_dir() {
                        stack.push(path);
                        continue;
                    }
                    for line in repo.host.read(&path).await?.split(|b| *b == b'\n') {
                        repo.host.tick(1).await?;
                        for at in [0, 41] {
                            out.extend(
                                line.get(at..at + 40)
                                    .and_then(Oid::parse_bytes)
                                    .filter(|o| !o.is_zero()),
                            );
                        }
                    }
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

fn links(kind: Kind, data: &[u8]) -> Res<Vec<(Oid, Option<Kind>)>> {
    Ok(match kind {
        Kind::Blob => Vec::new(),
        Kind::Tree => parse_tree(data)?
            .iter()
            .filter(|e| e.mode != MODE_GITLINK)
            .map(|e| {
                (
                    e.oid,
                    Some(if e.is_tree() { Kind::Tree } else { Kind::Blob }),
                )
            })
            .collect(),
        Kind::Commit => {
            let commit = Commit::parse(data)?;
            let mut out = vec![(commit.tree, Some(Kind::Tree))];
            out.extend(commit.parents.iter().map(|p| (*p, Some(Kind::Commit))));
            out
        }
        Kind::Tag => {
            let tag = Tag::parse(data)?;
            vec![(tag.target, Some(tag.kind))]
        }
    })
}

/// Everything that can be reached. What is missing is left out.
async fn reachable(repo: &Repo, from: Vec<Oid>) -> Res<HashSet<Oid>> {
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut leases = Vec::new();
    let mut stack: Vec<(Oid, Option<Kind>)> = from.into_iter().map(|o| (o, None)).collect();
    while let Some((oid, kind)) = stack.pop() {
        repo.host.tick(1).await?;
        if !seen.insert(oid) {
            continue;
        }
        if seen.len().is_multiple_of(4096) {
            leases.push(repo.host.lease(4096 * 48)?);
        }
        if kind == Some(Kind::Blob) {
            continue;
        }
        let Some((kind, _)) = repo.odb.header(&oid).await? else {
            seen.remove(&oid);
            continue;
        };
        if kind == Kind::Blob {
            continue;
        }
        let object = repo.odb.read(&oid).await?;
        let mut next = links(kind, &object.data)?;
        if kind == Kind::Commit && repo.shallow.contains(&oid) {
            next.truncate(1);
        }
        stack.extend(next.into_iter().filter(|n| !seen.contains(&n.0)));
    }
    Ok(seen)
}

/// `now`, `never`, `2.weeks.ago`
fn cutoff(repo: &Repo, text: &str) -> Option<i64> {
    match text {
        "never" | "false" => None,
        "now" | "all" => Some(i64::MAX),
        other => Some(crate::date::parse_loose(repo, other).0),
    }
}

async fn loose_time(repo: &Repo, oid: &Oid) -> Res<i64> {
    let hex = oid.hex();
    let path = vfs_join(repo.odb.dir(), format!("{}/{}", &hex[..2], &hex[2..]));
    Ok(repo
        .host
        .lstat(&path)
        .await?
        .map_or(0, |m| crate::host::epoch(m.modified).0))
}

async fn drop_loose(repo: &Repo, oid: &Oid) -> Res<()> {
    let hex = oid.hex();
    let dir = vfs_join(repo.odb.dir(), &hex[..2]);
    repo.host.remove(&vfs_join(&dir, &hex[2..])).await?;
    repo.host.prune_empty(&dir, repo.odb.dir()).await
}

pub(crate) async fn prune(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "prune",
        "n|dry-run v|verbose progress expire= exclude-promisor-objects",
        args,
        Unknown::Error,
    )?;
    let Some(limit) = cutoff(repo, given.value("expire").unwrap_or("now")) else {
        return Ok(0);
    };
    let mut from = roots(repo, true).await?;
    for name in &given.args {
        from.push(repo.rev(name).await?);
    }
    let keep = reachable(repo, from).await?;
    for (oid, _) in repo.odb.loose_objects().await? {
        repo.host.tick(1).await?;
        if keep.contains(&oid) || loose_time(repo, &oid).await? > limit {
            continue;
        }
        if given.has("dry-run") || given.has("verbose") {
            let kind = repo
                .odb
                .header(&oid)
                .await?
                .map_or("unknown", |h| h.0.name());
            repo.host.out(format!("{oid} {kind}\n")).await?;
        }
        if !given.has("dry-run") {
            drop_loose(repo, &oid).await?;
        }
    }
    repo.odb.refresh();
    Ok(0)
}

pub(crate) async fn pack_refs(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "pack-refs",
        "all prune auto include= exclude=",
        args,
        Unknown::Error,
    )?;
    let mut include = given.values("include");
    if given.has("all") {
        include.push("*".into());
    }
    if include.is_empty() {
        include.push("refs/tags/*".into());
    }
    let exclude = given.values("exclude");
    let hit = |list: &[String], name: &str| {
        list.iter()
            .any(|p| crate::ignore::wildmatch(p, name, false, false))
    };
    let mut packed = (*repo.packed_refs().await?).clone();
    let mut done = Vec::new();
    for (name, oid) in repo.list_refs("refs/").await? {
        repo.host.tick(1).await?;
        let own = crate::refs::is_own(&name);
        if own || !hit(&include, &name) || hit(&exclude, &name) {
            continue;
        }
        if matches!(
            repo.ref_target(&name).await?,
            Some(crate::refs::Target::Symbolic(_))
        ) {
            continue;
        }
        let Some((kind, _)) = repo.odb.header(&oid).await? else {
            repo.host
                .err(format!("error: {name} does not point to a valid object!\n"))
                .await?;
            continue;
        };
        let peeled = match kind {
            Kind::Tag => Some(repo.peel(oid).await?),
            _ => None,
        };
        packed.insert(name.clone(), (oid, peeled));
        done.push(name);
    }
    repo.write_packed(packed).await?;
    if given.flag("prune") != Some(false) {
        for name in done {
            let path = repo.ref_path(&name);
            if repo.host.exists(&path).await? {
                repo.host.remove(&path).await?;
                if let Some(dir) = path.parent() {
                    let top: std::path::PathBuf = vfs_join(
                        &repo.common_dir,
                        name.splitn(3, '/').take(2).collect::<Vec<_>>().join("/"),
                    );
                    repo.host.prune_empty(dir, &top).await?;
                }
            }
        }
    }
    Ok(0)
}

/// Put loose objects into packs. Existing packs stay as they are: they may
/// hold deltas, which we do not make.
async fn pack_loose(repo: &Repo, keep: Option<&HashSet<Oid>>) -> Res<()> {
    let mut group = Vec::new();
    let mut size = 0;
    let mut groups = Vec::new();
    for (oid, bytes) in repo.odb.loose_objects().await? {
        if keep.is_some_and(|k| !k.contains(&oid)) {
            continue;
        }
        if size + bytes > PACK_BYTES && !group.is_empty() {
            groups.push(std::mem::take(&mut group));
            size = 0;
        }
        size += bytes;
        group.push(oid);
    }
    if !group.is_empty() {
        groups.push(group);
    }
    for group in groups {
        {
            let (pack, _leases) = crate::pack::build(&repo.odb, &group).await?;
            crate::pack::store(&repo.odb, &pack, &repo.shallow).await?;
        }
        for oid in &group {
            drop_loose(repo, oid).await?;
        }
        repo.odb.refresh();
    }
    Ok(())
}

pub(crate) async fn gc(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "q|quiet prune? cruft max-cruft-size= aggressive auto detach force keep-largest-pack expire-to= \
        a A d l f F n window= depth= threads= window-memory= max-pack-size= b|write-bitmap-index i|delta-islands k|keep-unreachable g|geometric= m|write-midx";
    let given = parse("gc", spec, args, Unknown::Error)?;
    if !given.args.is_empty() {
        return Err(usage("gc", ""));
    }
    if given.has("auto") {
        let limit = repo.config.int("gc.auto").unwrap_or(6700);
        if limit <= 0 || (repo.odb.loose_objects().await?.len() as i64) < limit {
            return Ok(0);
        }
        if !given.has("quiet") {
            repo.host.err("Auto packing the repository for optimum performance.\nSee \"git help gc\" for manual housekeeping.\n").await?;
        }
    }
    pack_refs(repo, &["--all".to_string(), "--prune".into()]).await?;
    super::log::reflog(repo, &["expire".to_string(), "--all".into()]).await?;
    let keep = reachable(repo, roots(repo, true).await?).await?;
    pack_loose(repo, Some(&keep)).await?;
    let when = given
        .value("prune")
        .or(repo.config.get("gc.pruneexpire"))
        .unwrap_or("2.weeks.ago")
        .to_string();
    if given.flag("prune") != Some(false)
        && let Some(limit) = cutoff(repo, &when)
    {
        for (oid, _) in repo.odb.loose_objects().await? {
            repo.host.tick(1).await?;
            if !keep.contains(&oid) && loose_time(repo, &oid).await? <= limit {
                drop_loose(repo, &oid).await?;
            }
        }
        repo.odb.refresh();
    }
    Ok(0)
}

pub(crate) async fn repack(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "a A d l f F q|quiet n window= depth= threads= window-memory= max-pack-size= b|write-bitmap-index i|delta-islands \
        k|keep-unreachable g|geometric= m|write-midx cruft cruft-expiration= max-cruft-size= unpack-unreachable= keep-pack= pack-kept-objects filter= expire-to=";
    let given = parse("repack", spec, args, Unknown::Error)?;
    if !given.args.is_empty() {
        return Err(usage("repack", ""));
    }
    if given.has("filter") {
        bail!("--filter is not supported");
    }
    if given.has("A") && given.has("keep-unreachable") {
        bail!("options '-A' and '-k/--keep-unreachable' cannot be used together");
    }
    let keep = reachable(repo, roots(repo, true).await?).await?;
    if !repo
        .odb
        .loose_objects()
        .await?
        .iter()
        .any(|o| keep.contains(&o.0))
    {
        if !given.has("quiet") && !given.has("a") && !given.has("A") {
            repo.host.out("Nothing new to pack.\n").await?;
        }
        return Ok(0);
    }
    pack_loose(repo, Some(&keep)).await?;
    Ok(0)
}

/// The order of upstream's table of objects: by the first four bytes, cut to
/// the size that the table has grown to.
pub(super) fn table_order(oids: &mut [Oid]) {
    let mut size = 32usize;
    while size - 1 <= oids.len() * 2 {
        size *= 2;
    }
    oids.sort_by_key(|oid| {
        u32::from_le_bytes([oid.0[0], oid.0[1], oid.0[2], oid.0[3]]) as usize & (size - 1)
    });
}

/// Problems with the form of an object: whether each is an error, and id and
/// text of upstream's messages.
pub(super) fn problems(
    kind: Kind,
    data: &[u8],
    strict: bool,
) -> Vec<(bool, &'static str, &'static str)> {
    let mut out = Vec::new();
    match kind {
        Kind::Tree => {
            let mut rest = data;
            let mut last: Option<Vec<u8>> = None;
            let mut names = HashSet::new();
            let mut seen = [false; 10];
            while !rest.is_empty() {
                let parts = rest
                    .iter()
                    .position(|b| *b == b' ')
                    .and_then(|s| Some((s, s + 1 + rest[s + 1..].iter().position(|b| *b == 0)?)))
                    .filter(|(_, n)| rest.len() >= n + 21);
                let Some((space, nul)) = parts else {
                    return vec![(true, "badTree", "cannot be parsed as a tree")];
                };
                let (mode, name, oid) = (
                    &rest[..space],
                    &rest[space + 1..nul],
                    &rest[nul + 1..nul + 21],
                );
                rest = &rest[nul + 21..];
                seen[0] |= oid.iter().all(|b| *b == 0);
                seen[1] |= name.contains(&b'/');
                seen[2] |= name.is_empty();
                seen[3] |= name == b".";
                seen[4] |= name == b"..";
                seen[5] |= !crate::index::safe_path(&crate::object::name_from_bytes(name))
                    && name != b"."
                    && name != b".."
                    && !name.is_empty()
                    && !name.contains(&b'/');
                seen[6] |= mode.first() == Some(&b'0');
                let number = std::str::from_utf8(mode)
                    .ok()
                    .and_then(|m| u32::from_str_radix(m, 8).ok())
                    .unwrap_or(0);
                seen[7] |= !matches!(number, 0o100644 | 0o100755 | 0o120000 | 0o040000 | 0o160000)
                    && !(number == 0o100664 && !strict);
                seen[8] |= !names.insert(name.to_vec());
                let mut key = name.to_vec();
                key.push(if number == 0o040000 { b'/' } else { 0 });
                seen[9] |= last.as_ref().is_some_and(|l| *l > key);
                last = Some(key);
            }
            let all = [
                (strict, "nullSha1", "contains entries pointing to null sha1"),
                (strict, "fullPathname", "contains full pathnames"),
                (strict, "emptyName", "contains empty pathname"),
                (strict, "hasDot", "contains '.'"),
                (strict, "hasDotdot", "contains '..'"),
                (strict, "hasDotgit", "contains '.git'"),
                (
                    strict,
                    "zeroPaddedFilemode",
                    "contains zero-padded file modes",
                ),
                (strict, "badFilemode", "contains bad file modes"),
                (true, "duplicateEntries", "contains duplicate file entries"),
                (true, "treeNotSorted", "not properly sorted"),
            ];
            out.extend(all.into_iter().zip(seen).filter(|x| x.1).map(|x| x.0));
        }
        Kind::Commit => {
            let head = data.split(|b| *b == b'\n').take_while(|l| !l.is_empty());
            let lines: Vec<&[u8]> = head.collect();
            if !lines.first().is_some_and(|l| l.starts_with(b"tree ")) {
                return vec![(true, "missingTree", "invalid format - expected 'tree' line")];
            }
            if Oid::parse_bytes(&lines[0][5..]).is_none() {
                return vec![(true, "badTreeSha1", "invalid 'tree' line format - bad sha1")];
            }
            if lines
                .iter()
                .skip(1)
                .take_while(|l| l.starts_with(b"parent "))
                .any(|l| Oid::parse_bytes(&l[7..]).is_none())
            {
                return vec![(
                    true,
                    "badParentSha1",
                    "invalid 'parent' line format - bad sha1",
                )];
            }
            for (word, missing, text) in [
                (
                    "author ",
                    "missingAuthor",
                    "invalid format - expected 'author' line",
                ),
                (
                    "committer ",
                    "missingCommitter",
                    "invalid format - expected 'committer' line",
                ),
            ] {
                match lines.iter().find(|l| l.starts_with(word.as_bytes())) {
                    None => out.push((true, missing, text)),
                    Some(line) => out.extend(person(&line[word.len()..])),
                }
            }
            if lines.iter().filter(|l| l.starts_with(b"author ")).count() > 1 {
                out.push((
                    true,
                    "multipleAuthors",
                    "invalid format - multiple 'author' lines",
                ));
            }
            if data.contains(&0) {
                out.push((strict, "nulInCommit", "NUL byte in the commit object body"));
            }
        }
        Kind::Tag => {
            let mut lines = data.split(|b| *b == b'\n');
            for (word, id, text) in [
                (
                    "object ",
                    "missingObject",
                    "invalid format - expected 'object' line",
                ),
                (
                    "type ",
                    "missingTypeEntry",
                    "invalid format - expected 'type' line",
                ),
                (
                    "tag ",
                    "missingTagEntry",
                    "invalid format - expected 'tag' line",
                ),
            ] {
                let Some(line) = lines.next().filter(|l| l.starts_with(word.as_bytes())) else {
                    return vec![(true, id, text)];
                };
                if word == "object " && Oid::parse_bytes(&line[7..]).is_none() {
                    return vec![(
                        true,
                        "badObjectSha1",
                        "invalid 'object' line format - bad sha1",
                    )];
                }
            }
        }
        Kind::Blob => {}
    }
    out
}

fn person(line: &[u8]) -> Option<(bool, &'static str, &'static str)> {
    let open = line.iter().position(|b| *b == b'<');
    let Some(open) = open else {
        return Some((
            true,
            "missingEmail",
            "invalid author/committer line - missing email",
        ));
    };
    if open == 0 {
        return Some((
            true,
            "missingNameBeforeEmail",
            "invalid author/committer line - missing space before email",
        ));
    }
    if line[open - 1] != b' ' {
        return Some((
            true,
            "missingSpaceBeforeEmail",
            "invalid author/committer line - missing space before email",
        ));
    }
    let rest = &line[open + 1..];
    let Some(close) = rest
        .iter()
        .position(|b| *b == b'>' || *b == b'<')
        .filter(|n| rest[*n] == b'>')
    else {
        return Some((
            true,
            "badEmail",
            "invalid author/committer line - bad email",
        ));
    };
    let Some(date) = rest[close + 1..].strip_prefix(b" ") else {
        return Some((
            true,
            "missingSpaceBeforeDate",
            "invalid author/committer line - missing space before date",
        ));
    };
    if date.starts_with(b"0") && !date.starts_with(b"0 ") {
        return Some((
            true,
            "zeroPaddedDate",
            "invalid author/committer line - zero-padded date",
        ));
    }
    let text = String::from_utf8_lossy(date);
    let Some((time, zone)) = text.split_once(' ') else {
        return Some((true, "badDate", "invalid author/committer line - bad date"));
    };
    if time.is_empty() || !time.bytes().all(|b| b.is_ascii_digit()) {
        return Some((true, "badDate", "invalid author/committer line - bad date"));
    }
    if time.parse::<i64>().is_err() {
        return Some((
            true,
            "badDateOverflow",
            "invalid author/committer line - date causes integer overflow",
        ));
    }
    if zone.len() != 5
        || !zone.starts_with(['+', '-'])
        || !zone[1..].bytes().all(|b| b.is_ascii_digit())
    {
        return Some((
            true,
            "badTimezone",
            "invalid author/committer line - bad time zone",
        ));
    }
    None
}

pub(crate) async fn fsck(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "v|verbose unreachable dangling tags root cache reflogs full connectivity-only strict lost-found progress name-objects references";
    let given = parse("fsck", spec, args, Unknown::Error)?;
    let strict = given.has("strict");
    let mut code = 0;
    let mut known: HashMap<Oid, Kind> = HashMap::new();
    let mut used: HashSet<Oid> = HashSet::new();
    let all = repo.odb.all().await?;
    let _lease = repo.host.lease(all.len() * 100)?;
    let mut wanted: HashMap<Oid, (Kind, Oid, Option<Kind>)> = HashMap::new();
    for oid in &all {
        repo.host.tick(1).await?;
        let object = match repo.odb.read(oid).await {
            Ok(object) => object,
            Err(e) if e.is_recoverable() => {
                repo.host
                    .err(format!("error: {oid}: object corrupt or missing\n"))
                    .await?;
                code |= 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        repo.host.tick(object.data.len() as u64 / 512).await?;
        if !given.has("connectivity-only")
            && crate::hash::object_id(object.kind.name(), &object.data) != Some(*oid)
        {
            repo.host
                .err(format!("error: {oid}: hash-path mismatch\n"))
                .await?;
            code |= 1;
            continue;
        }
        known.insert(*oid, object.kind);
        let kind = object.kind.name();
        for (error, id, text) in problems(object.kind, &object.data, strict) {
            let what = if error { "error" } else { "warning" };
            repo.host
                .err(format!("{what} in {kind} {oid}: {id}: {text}\n"))
                .await?;
            code |= i32::from(error);
            if error && object.kind != Kind::Tree {
                // The first one ends the look at a commit or tag.
                break;
            }
        }
        let Ok(mut next) = links(object.kind, &object.data) else {
            code |= 1;
            continue;
        };
        if object.kind == Kind::Commit {
            if next.len() == 1 && given.has("root") {
                repo.host.out(format!("root {oid}\n")).await?;
            }
            if repo.shallow.contains(oid) {
                next.truncate(1);
            }
        }
        if object.kind == Kind::Tag && given.has("tags") {
            let tag = Tag::parse(&object.data)?;
            repo.host
                .out(format!(
                    "tagged {} {} ({}) in {oid}\n",
                    tag.kind.name(),
                    tag.target,
                    tag.name
                ))
                .await?;
        }
        for (target, kind) in next {
            used.insert(target);
            wanted.entry(target).or_insert((object.kind, *oid, kind));
        }
    }
    let mut from = Vec::new();
    for (name, oid) in repo.list_refs("refs/").await? {
        if !known.contains_key(&oid) {
            repo.host
                .err(format!("error: {name}: invalid sha1 pointer {oid}\n"))
                .await?;
            code |= 2;
        }
        from.push(oid);
    }
    if !given.args.is_empty() {
        from.clear();
    }
    for name in &given.args {
        match repo.try_rev(name).await? {
            Some(oid) => from.push(oid),
            None => {
                repo.host
                    .err(format!(
                        "error: invalid parameter: expected sha1, got '{name}'\n"
                    ))
                    .await?;
                code |= 1;
            }
        }
    }
    if from.is_empty() {
        repo.host.err("notice: No default references\n").await?;
    }
    if given.args.is_empty() {
        from = roots(repo, given.flag("reflogs") != Some(false)).await?;
    }
    let seen = reachable(repo, from).await?;
    let mut missing: Vec<(&Oid, &(Kind, Oid, Option<Kind>))> =
        wanted.iter().filter(|w| !known.contains_key(w.0)).collect();
    missing.sort_by_key(|m| *m.0);
    let word = |k: Option<Kind>| k.map_or("unknown", Kind::name);
    for (oid, (kind, parent, want)) in &missing {
        if !seen.contains(parent) {
            continue;
        }
        repo.host
            .out(format!(
                "broken link from {:>7} {parent}\n              to {:>7} {oid}\nmissing {} {oid}\n",
                kind.name(),
                word(*want),
                word(*want)
            ))
            .await?;
        code |= 2;
    }
    if given.flag("dangling") != Some(false) || given.has("unreachable") || given.has("lost-found")
    {
        let mut all: Vec<Oid> = all.into_iter().collect();
        table_order(&mut all);
        for oid in all {
            let Some(kind) = known.get(&oid).filter(|_| !seen.contains(&oid)) else {
                continue;
            };
            if given.has("unreachable") {
                repo.host
                    .out(format!("unreachable {} {oid}\n", kind.name()))
                    .await?;
            } else if !used.contains(&oid) {
                if given.flag("dangling") != Some(false) {
                    repo.host
                        .out(format!("dangling {} {oid}\n", kind.name()))
                        .await?;
                }
                if given.has("lost-found") {
                    let dir = if *kind == Kind::Commit {
                        "commit"
                    } else {
                        "other"
                    };
                    let path = vfs_join(&repo.git_dir, format!("lost-found/{dir}/{oid}"));
                    let object = repo.odb.read(&oid).await?;
                    match kind {
                        Kind::Blob => repo.host.write(&path, &object.data).await?,
                        _ => {
                            repo.host
                                .write(&path, format!("{oid}\n").as_bytes())
                                .await?
                        }
                    }
                }
            }
        }
    }
    Ok(code)
}

// ------------------------------------------------------------------ archive

struct Member {
    path: String,
    mode: u32,
    data: Vec<u8>,
}

fn tar_header(
    name: &[u8],
    prefix: &[u8],
    kind: u8,
    mode: u32,
    size: usize,
    time: i64,
    link: &[u8],
) -> Vec<u8> {
    let mut h = vec![0u8; 512];
    let mut put = |at: usize, bytes: &[u8]| h[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, &name[..name.len().min(100)]);
    put(100, format!("{:07o}", mode & 0o7777).as_bytes());
    put(108, b"0000000");
    put(116, b"0000000");
    put(124, format!("{size:011o}").as_bytes());
    put(
        136,
        format!("{:011o}", time.clamp(0, 0o77777777777)).as_bytes(),
    );
    put(148, b"        ");
    put(156, &[kind]);
    put(157, &link[..link.len().min(100)]);
    put(257, b"ustar\x0000");
    put(265, b"root");
    put(297, b"root");
    put(329, b"0000000");
    put(337, b"0000000");
    put(345, &prefix[..prefix.len().min(155)]);
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    h[148..155].copy_from_slice(format!("{sum:07o}").as_bytes());
    h[155] = 0;
    h
}

/// `52 comment=…`: the length counts itself.
fn pax(key: &str, value: &[u8]) -> Vec<u8> {
    let rest = key.len() + value.len() + 3;
    let mut len = rest + 1;
    while rest + len.to_string().len() != len {
        len = rest + len.to_string().len();
    }
    let mut out = format!("{len} {key}=").into_bytes();
    out.extend_from_slice(value);
    out.push(b'\n');
    out
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

fn tar_member(out: &mut Vec<u8>, member: &Member, time: i64, umask: u32) {
    let name = crate::object::name_to_bytes(&member.path);
    let (kind, mode) = match member.mode {
        MODE_LINK => (b'2', 0o120777),
        m if m == MODE_EXEC => (b'0', 0o100777 & !umask),
        crate::object::MODE_TREE | MODE_GITLINK => (b'5', 0o40777 & !umask),
        _ => (b'0', 0o100666 & !umask),
    };
    let mut extra = Vec::new();
    let (mut prefix, mut short): (&[u8], &[u8]) = (b"", &name);
    if name.len() > 100 {
        // Split at a slash, when both parts fit.
        let end = name.len().min(156).min(name.len() - 1);
        match name[..end]
            .iter()
            .rposition(|b| *b == b'/')
            .filter(|n| name.len() - n - 1 <= 100 && *n > 0)
        {
            Some(n) => (prefix, short) = (&name[..n], &name[n + 1..]),
            None => extra.extend(pax("path", &name)),
        }
    }
    let link: &[u8] = if kind == b'2' { &member.data } else { b"" };
    if link.len() > 100 {
        extra.extend(pax("linkpath", link));
    }
    let own = b"extended.header";
    if !extra.is_empty() {
        out.extend(tar_header(
            own,
            b"",
            b'x',
            0o100666 & !umask,
            extra.len(),
            time,
            b"",
        ));
        out.extend(extra);
        pad(out, 512);
        if name.len() > 100 && prefix.is_empty() {
            short = own;
        }
    }
    let data: &[u8] = if kind == b'0' { &member.data } else { b"" };
    out.extend(tar_header(
        short,
        prefix,
        kind,
        mode,
        data.len(),
        time,
        link,
    ));
    out.extend_from_slice(data);
    pad(out, 512);
}

fn zip(members: &[Member], time: i64, zone: i32, comment: Option<&str>) -> Res<Vec<u8>> {
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    let c = crate::date::Civil::from_epoch(time + i64::from(zone) * 60);
    let date = ((c.year - 1980).clamp(0, 127) as u16) << 9 | (c.month as u16) << 5 | c.day as u16;
    let clock = (c.hour as u16) << 11 | (c.minute as u16) << 5 | (c.second as u16 / 2);
    for m in members {
        let name = crate::object::name_to_bytes(&m.path);
        let is_dir = m.path.ends_with('/');
        let mut crc = flate2::Crc::new();
        crc.update(&m.data);
        let mut packed = Vec::new();
        let mut method = 0u16;
        if !is_dir && m.mode != MODE_LINK && !m.data.is_empty() {
            let mut z =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&m.data)
                .map_err(crate::error::GitError::fatal)?;
            packed = z.finish().map_err(crate::error::GitError::fatal)?;
            method = 8;
        }
        if method == 0 || packed.len() >= m.data.len() {
            packed = m.data.clone();
            method = 0;
        }
        let mode: u32 = match m.mode {
            MODE_LINK => 0o120777,
            MODE_EXEC => 0o100755,
            _ => 0,
        };
        let at = out.len() as u32;
        let extra: Vec<u8> = [
            b"UT\x05\x00\x01".to_vec(),
            (time as u32).to_le_bytes().to_vec(),
        ]
        .concat();
        let mut common = Vec::new();
        for v in [10u16, 0, method, clock, date] {
            common.extend(v.to_le_bytes());
        }
        for v in [crc.sum(), packed.len() as u32, m.data.len() as u32] {
            common.extend(v.to_le_bytes());
        }
        common.extend((name.len() as u16).to_le_bytes());
        common.extend((extra.len() as u16).to_le_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(&*name);
        out.extend(&extra);
        out.extend(&packed);
        dir.extend(b"PK\x01\x02");
        dir.extend(if mode == 0 { 0u16 } else { 0x0317 }.to_le_bytes());
        dir.extend(&common);
        dir.extend([0u8; 6]);
        let attributes = if mode != 0 {
            mode << 16
        } else if is_dir {
            16
        } else {
            0
        };
        dir.extend(attributes.to_le_bytes());
        dir.extend(at.to_le_bytes());
        dir.extend(&*name);
        dir.extend(&extra);
    }
    let at = out.len() as u32;
    out.extend(&dir);
    out.extend(b"PK\x05\x06\0\0\0\0");
    for _ in 0..2 {
        out.extend((members.len() as u16).to_le_bytes());
    }
    out.extend((dir.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    let comment = comment.unwrap_or("");
    out.extend((comment.len() as u16).to_le_bytes());
    out.extend(comment.as_bytes());
    Ok(out)
}

pub(crate) async fn archive(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "format= prefix= add-file= add-virtual-file= o|output= worktree-attributes v|verbose mtime= l|list remote= exec= #";
    let given = parse("archive", spec, args, Unknown::Error)?;
    if given.has("list") {
        repo.host.out("tar\ntgz\ntar.gz\nzip\n").await?;
        return Ok(0);
    }
    if given.has("remote") {
        bail!("'git archive --remote' is not supported");
    }
    let output = given.value("output");
    let format = given
        .value("format")
        .map(str::to_string)
        .or_else(|| {
            let name = output?;
            ["tar.gz", "tgz", "zip", "tar"]
                .iter()
                .find(|f| name.ends_with(&format!(".{f}")))
                .map(|f| f.to_string())
        })
        .unwrap_or("tar".into());
    if !["tar", "tgz", "tar.gz", "zip"].contains(&format.as_str()) {
        bail!("Unknown archive format '{format}'");
    }
    let Some(name) = given.args.first() else {
        return Err(usage("archive", ""));
    };
    let Some(oid) = repo.try_rev(name).await? else {
        bail!("not a valid object name: {name}");
    };
    let commit = repo.peel_commit(oid).await.ok();
    let mut time = match commit {
        Some(oid) => repo.commit(&oid).await?.committer.time,
        None => repo.host.now(),
    };
    if let Some(text) = given.value("mtime") {
        time = crate::date::parse_loose(repo, text).0;
    }
    let tree = repo.tree_of(oid).await?;
    let paths = given.args[1..].to_vec();
    let spec = repo.pathspec(&paths)?;
    let prefix = given.value("prefix").unwrap_or("");
    let mut members: Vec<Member> = Vec::new();
    let mut leases = Vec::new();
    if !prefix.is_empty() && prefix.ends_with('/') {
        members.push(Member {
            path: prefix.into(),
            mode: crate::object::MODE_TREE,
            data: Vec::new(),
        });
    }
    let own = repo.prefix.clone();
    let sides = list_tree(repo, tree, "").await?;
    let missing = spec.unmatched(sides.iter().map(|s| &*s.path));
    if !missing.is_empty() {
        bail!("pathspec '{}' did not match any files", missing[0]);
    }
    let mut dirs: HashSet<String> = HashSet::new();
    for side in sides {
        if !spec.matches(&side.path) || !side.path.starts_with(&own) {
            continue;
        }
        let attrs = repo.attrs_of(&side.path).await?;
        if matches!(attrs.get("export-ignore"), Some(crate::ignore::Attr::Set)) {
            continue;
        }
        let path = &side.path[own.len()..];
        for (n, _) in path.match_indices('/') {
            if dirs.insert(path[..n].to_string()) {
                members.push(Member {
                    path: format!("{prefix}{}/", &path[..n]),
                    mode: crate::object::MODE_TREE,
                    data: Vec::new(),
                });
                if given.has("verbose") {
                    repo.host.err(format!("{prefix}{}/\n", &path[..n])).await?;
                }
            }
        }
        if given.has("verbose") {
            repo.host.err(format!("{prefix}{path}\n")).await?;
        }
        let mut data = Vec::new();
        let mut full = format!("{prefix}{path}");
        if side.mode == MODE_GITLINK {
            full.push('/');
        } else {
            let blob = repo.odb.blob(&side.oid).await?;
            leases.push(repo.host.lease(blob.data.len() * 2)?);
            repo.host.tick(blob.data.len() as u64 / 1024 + 1).await?;
            data = match side.mode {
                MODE_LINK => blob.data.clone(),
                _ => repo
                    .smudge(&side.path, &blob.data)
                    .await?
                    .unwrap_or_else(|| blob.data.clone()),
            };
            if matches!(attrs.get("export-subst"), Some(crate::ignore::Attr::Set))
                && let Some(commit) = commit
            {
                data = substitute(repo, commit, &data).await?;
            }
        }
        members.push(Member {
            path: full,
            mode: side.mode,
            data,
        });
    }
    for (option, value) in &given.given {
        let value = value.as_deref().unwrap_or("");
        match option.as_str() {
            "add-file" => {
                let data = repo.host.read(&repo.host.resolve(value)).await?;
                let name = value.rsplit('/').next().unwrap_or(value);
                members.push(Member {
                    path: format!("{prefix}{name}"),
                    mode: crate::object::MODE_FILE,
                    data,
                });
            }
            "add-virtual-file" => {
                let Some((path, text)) = value.split_once(':') else {
                    bail!("missing colon: '{value}'");
                };
                members.push(Member {
                    path: path.into(),
                    mode: crate::object::MODE_FILE,
                    data: text.as_bytes().to_vec(),
                });
            }
            _ => {}
        }
    }
    let hex = commit.map(|c| c.hex());
    let data = if format == "zip" {
        let zone = crate::date::local_zone(repo, time);
        zip(&members, time, zone, hex.as_deref())?
    } else {
        let umask = match repo.config.get("tar.umask") {
            Some("user") => 0o022,
            Some(text) => u32::from_str_radix(text, 8).unwrap_or(0o002),
            None => 0o002,
        };
        let mut out = Vec::new();
        if let Some(hex) = &hex {
            let body = pax("comment", hex.as_bytes());
            out.extend(tar_header(
                b"pax_global_header",
                b"",
                b'g',
                0o100666,
                body.len(),
                time,
                b"",
            ));
            out.extend(body);
            pad(&mut out, 512);
        }
        for member in &members {
            tar_member(&mut out, member, time, umask);
        }
        out.extend([0; 1024]);
        pad(&mut out, 10240);
        if format != "tar" {
            let level = given
                .number("#")?
                .map_or(flate2::Compression::default(), |n| {
                    flate2::Compression::new(n.clamp(0, 9) as u32)
                });
            let mut z = flate2::GzBuilder::new()
                .operating_system(3)
                .write(Vec::new(), level);
            z.write_all(&out).map_err(crate::error::GitError::fatal)?;
            out = z.finish().map_err(crate::error::GitError::fatal)?;
        }
        out
    };
    let _all = repo.host.lease(data.len())?;
    match output {
        Some(name) => repo.host.write(&repo.host.resolve(name), &data).await?,
        None => repo.host.out(&data).await?,
    }
    Ok(0)
}

/// `prune-packed`: loose objects that a pack has too.
pub(crate) async fn prune_packed(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("prune-packed", "n|dry-run q|quiet", args, Unknown::Error)?;
    if !given.args.is_empty() {
        return Err(usage("prune-packed", "error: too many arguments\n"));
    }
    for (oid, _) in repo.odb.loose_objects().await? {
        repo.host.tick(1).await?;
        if !repo.odb.in_pack(&oid).await? {
            continue;
        }
        if given.has("dry-run") {
            let hex = oid.hex();
            let path = format!("objects/{}/{}", &hex[..2], &hex[2..]);
            repo.host
                .out(format!(
                    "rm -f {}\n",
                    vfs_join(&repo.git_dir, &path).display()
                ))
                .await?;
        } else {
            drop_loose(repo, &oid).await?;
        }
    }
    repo.odb.refresh();
    Ok(0)
}

/// `get-tar-commit-id`
pub(crate) async fn tar_commit_id(host: &crate::host::Host, args: &[String]) -> Res<i32> {
    if !args.is_empty() {
        return Err(usage("get-tar-commit-id", ""));
    }
    let bytes = host.read_stdin().await?;
    if bytes.len() < 1024 {
        bail!("git get-tar-commit-id: EOF before reading tar header");
    }
    let id = bytes[512..1024]
        .strip_prefix(b"52 comment=")
        .and_then(|r| std::str::from_utf8(r.get(..40)?).ok())
        .filter(|_| bytes[156] == b'g');
    let Some(id) = id else {
        return Ok(1);
    };
    host.out(format!("{id}\n")).await?;
    Ok(0)
}

/// `$Format:%H$` in files marked with `export-subst`.
async fn substitute(repo: &Repo, oid: Oid, data: &[u8]) -> Res<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = data;
    let mark = b"$Format:";
    let given = parse("log", "x", &[], Unknown::Error)?;
    while let Some(at) = rest.windows(mark.len()).position(|w| w == mark) {
        let Some(end) = rest[at + mark.len()..].iter().position(|b| *b == b'$') else {
            break;
        };
        repo.host.tick(20).await?;
        out.extend_from_slice(&rest[..at]);
        let format =
            String::from_utf8_lossy(&rest[at + mark.len()..at + mark.len() + end]).into_owned();
        let printer =
            super::log::printer(repo, crate::pretty::Style::User(format, false), &given).await?;
        out.extend_from_slice(
            printer
                .show(&oid, &repo.commit(&oid).await?, "", None)
                .await?
                .as_bytes(),
        );
        rest = &rest[at + mark.len() + end + 1..];
    }
    out.extend_from_slice(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pax_length_counts_itself() {
        assert_eq!(pax("comment", &[b'a'; 40]).len(), 52);
        for n in [1usize, 88, 89, 90, 985, 986, 990] {
            let line = pax("path", &vec![b'x'; n]);
            let text = String::from_utf8(line.clone()).unwrap();
            assert_eq!(text.split(' ').next().unwrap(), line.len().to_string());
        }
    }

    #[test]
    fn people_in_commits() {
        assert!(person(b"A <a@b> 1 +0000").is_none());
        assert_eq!(person(b"A a@b 1 +0000").unwrap().1, "missingEmail");
        assert_eq!(person(b"A <a@b> 01 +0000").unwrap().1, "zeroPaddedDate");
        assert_eq!(person(b"A <a@b> 1 0000").unwrap().1, "badTimezone");
        assert_eq!(
            person(b"A<a@b> 1 +0000").unwrap().1,
            "missingSpaceBeforeEmail"
        );
    }
}
