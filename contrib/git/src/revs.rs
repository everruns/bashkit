//! Names of revisions (`HEAD~2`, `main@{1}`, `v1^{tree}`, `HEAD:file`) and
//! walks over history.

use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::object::{Commit, Kind};
use crate::pathspec::Pathspec;
use crate::refs::valid_name;
use crate::repo::Repo;

/// The places where a short reference name is looked for.
pub(crate) const RULES: [&str; 6] = [
    "",
    "refs/",
    "refs/tags/",
    "refs/heads/",
    "refs/remotes/",
    "",
];

impl Repo {
    /// The full name of a short reference: `main` gives `refs/heads/main`.
    pub(crate) async fn full_ref(&self, name: &str) -> Res<Option<String>> {
        if name == "@" {
            return Ok(Some("HEAD".into()));
        }
        if !valid_name(name) {
            return Ok(None);
        }
        for (n, rule) in RULES.iter().enumerate() {
            let full = match n {
                5 => format!("refs/remotes/{name}/HEAD"),
                _ => format!("{rule}{name}"),
            };
            // Without a prefix only names like HEAD, not files such as config.
            if n == 0
                && !name.starts_with("refs/")
                && !name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            {
                // `git update-ref` makes others too, if asked to.
                let other = !name.contains(['.', '/'])
                    || name.starts_with("worktrees/")
                    || name.starts_with("main-worktree/");
                if other && let Ok(Some(_)) = self.ref_target(&full).await {
                    return Ok(Some(full));
                }
                continue;
            }
            if self.ref_target(&full).await?.is_some() {
                return Ok(Some(full));
            }
        }
        Ok(None)
    }

    /// Resolve a revision. `Ok(None)`: it names nothing.
    pub(crate) async fn try_rev(&self, spec: &str) -> Res<Option<Oid>> {
        match self.rev_inner(spec, 0).await {
            Err(e) if !e.is_recoverable() => Err(e),
            Err(e) if e.text().contains("ambiguous") || e.no_such_entry() => Err(e),
            Err(_) => Ok(None),
            Ok(found) => Ok(found),
        }
    }

    pub(crate) async fn rev(&self, spec: &str) -> Res<Oid> {
        self.rev_inner(spec, 0)
            .await?
            .ok_or_else(|| crate::error::fatal!("Not a valid object name {spec}"))
    }

    /// Resolve to a commit.
    pub(crate) async fn rev_commit(&self, spec: &str) -> Res<Oid> {
        let oid = self.rev(spec).await?;
        self.peel_commit(oid).await
    }

    async fn rev_inner(&self, spec: &str, depth: usize) -> Res<Option<Oid>> {
        if depth > 10 || spec.is_empty() {
            return Ok(None);
        }
        // `:path`, `:2:path` and `:/text` start with a colon; `rev:path` does not.
        if let Some(rest) = spec.strip_prefix(":/") {
            return self.find_message(rest, None).await;
        }
        if let Some(rest) = spec.strip_prefix(':') {
            let (stage, path) = match rest.as_bytes() {
                [n @ b'0'..=b'3', b':', ..] => (n - b'0', &rest[2..]),
                _ => (0, rest),
            };
            let index = crate::index::Index::load(self).await?;
            let path = self.path_in_tree(path);
            if let Some(entry) = index.stage(&path, stage) {
                return Ok(Some(entry.oid));
            }
            for other in (0..=3).filter(|n| *n != stage) {
                if index.stage(&path, other).is_some() {
                    bail!(
                        "path '{path}' is in the index, but not at stage {stage}\nhint: Did you mean ':{other}:{path}'?"
                    );
                }
            }
            if self.host.exists(&self.full(&path)).await? {
                bail!("path '{path}' exists on disk, but not in the index");
            }
            bail!("path '{path}' does not exist (neither on disk nor in the index)");
        }
        if let Some(at) = colon(spec) {
            let (rev, path) = (&spec[..at], &spec[at + 1..]);
            let Some(oid) = Box::pin(self.rev_inner(rev, depth + 1)).await? else {
                bail!("invalid object name '{rev}'.");
            };
            let tree = self.tree_of(oid).await?;
            let path = self.path_in_tree(path);
            if let Some((_, oid)) = self.lookup(tree, &path).await? {
                return Ok(Some(oid));
            }
            if self.work_tree.is_some() && self.host.exists(&self.full(&path)).await? {
                bail!("path '{path}' exists on disk, but not in '{rev}'");
            }
            bail!("path '{path}' does not exist in '{rev}'");
        }
        // Split off the first operator: `^`, `~`, `@{`.
        let base_end = operators(spec);
        let (base, mut ops) = spec.split_at(base_end);
        let mut oid = if let Some(rest) = ops.strip_prefix("@{") {
            let Some(end) = rest.find('}') else {
                return Ok(None);
            };
            let found = self.at_braces(base, &rest[..end]).await?;
            ops = &rest[end + 1..];
            match found {
                Some(oid) => oid,
                None => return Ok(None),
            }
        } else {
            match self.base_rev(base).await? {
                Some(oid) => oid,
                None => return Ok(None),
            }
        };
        while !ops.is_empty() {
            if let Some(rest) = ops.strip_prefix("^{") {
                let Some(end) = rest.find('}') else {
                    return Ok(None);
                };
                let what = &rest[..end];
                ops = &rest[end + 1..];
                oid = match what {
                    "" => self.peel(oid).await?,
                    "object" => {
                        if self.odb.header(&oid).await?.is_none() {
                            return Ok(None);
                        }
                        oid
                    }
                    "commit" => self.peel_commit(oid).await?,
                    "tree" => self.tree_of(oid).await?,
                    "blob" | "tag" => {
                        let to = if what == "tag" {
                            oid
                        } else {
                            self.peel(oid).await?
                        };
                        match self.odb.header(&to).await? {
                            Some((kind, _)) if kind.name() == what => to,
                            _ => return Ok(None),
                        }
                    }
                    text if text.starts_with('/') => {
                        let start = self.peel_commit(oid).await?;
                        match self.find_message(&text[1..], Some(start)).await? {
                            Some(oid) => oid,
                            None => return Ok(None),
                        }
                    }
                    _ => return Ok(None),
                };
                continue;
            }
            let op = ops.as_bytes()[0];
            if op != b'^' && op != b'~' {
                return Ok(None);
            }
            let digits = ops[1..].bytes().take_while(u8::is_ascii_digit).count();
            let n: Option<usize> = match digits {
                0 => Some(1),
                _ => ops[1..=digits].parse().ok(),
            };
            let Some(n) = n else { return Ok(None) };
            ops = &ops[1 + digits..];
            oid = self.peel_commit(oid).await?;
            if op == b'^' {
                if n > 0 {
                    match self.commit(&oid).await?.parents.get(n - 1) {
                        Some(parent) => oid = *parent,
                        None => return Ok(None),
                    }
                }
            } else {
                for _ in 0..n {
                    match self.commit(&oid).await?.parents.first() {
                        Some(parent) => oid = *parent,
                        None => return Ok(None),
                    }
                }
            }
        }
        Ok(Some(oid))
    }

    /// A path after a colon: from the top, or from here with `./`.
    fn path_in_tree(&self, path: &str) -> String {
        if path.starts_with("./") || path.starts_with("../") || path == "." || path == ".." {
            let joined =
                crate::host::resolve(std::path::Path::new("/"), &format!("{}{path}", self.prefix));
            return joined.to_string_lossy().trim_start_matches('/').to_string();
        }
        path.trim_end_matches('/').to_string()
    }

    async fn base_rev(&self, base: &str) -> Res<Option<Oid>> {
        if base == "@" || base.is_empty() {
            return if base.is_empty() {
                Ok(None)
            } else {
                self.head().await
            };
        }
        if let Some(oid) = Oid::parse(base) {
            return Ok(Some(oid));
        }
        if base == "-" {
            return Ok(None);
        }
        if let Some(full) = self.full_ref(base).await? {
            return self.resolve_ref(&full).await;
        }
        // `v1.0-3-gabcdef`, as `git describe` prints it.
        let hex = match base.rfind("-g") {
            Some(at) if base.len() > at + 5 => &base[at + 2..],
            _ => base,
        };
        if hex.len() < 4 || hex.len() > 40 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let mut found = self.odb.with_prefix(hex).await?;
        if found.len() > 1 {
            // Prefer what can stand for a commit, as most uses want one.
            let mut commits = Vec::new();
            for oid in &found {
                if matches!(
                    self.odb.header(oid).await?,
                    Some((Kind::Commit | Kind::Tag, _))
                ) {
                    commits.push(*oid);
                }
            }
            if commits.len() == 1 {
                found = commits;
            } else {
                let mut text = format!(
                    "error: short object ID {hex} is ambiguous\nhint: The candidates are:\n"
                );
                for oid in found {
                    let kind = self.odb.header(&oid).await?.map_or("bad", |h| h.0.name());
                    text.push_str(&format!("hint:   {} {kind}\n", self.short(&oid).await?));
                }
                return Err(GitError::Exit {
                    code: 128,
                    message: format!("{text}fatal: ambiguous argument '{base}'\n"),
                });
            }
        }
        Ok(found.first().copied())
    }

    /// `ref@{...}`: an entry of its log, a date, or its upstream.
    async fn at_braces(&self, base: &str, inner: &str) -> Res<Option<Oid>> {
        if let Some(n) = inner
            .strip_prefix('-')
            .and_then(|n| n.parse::<usize>().ok())
        {
            if !base.is_empty() || n == 0 {
                return Ok(None);
            }
            return match self.previous_branch(n).await? {
                Some(name) => self.base_rev(&name).await,
                None => Ok(None),
            };
        }
        if matches!(
            inner.to_ascii_lowercase().as_str(),
            "u" | "upstream" | "push"
        ) {
            let found = match inner.eq_ignore_ascii_case("push") {
                true => self.push_target(base).await?,
                false => self.upstream_of(base).await?,
            };
            return match found {
                Some(full) => self.resolve_ref(&full).await,
                None => Ok(None),
            };
        }
        let name = if base.is_empty() {
            match self.head_ref().await? {
                Some(name) => name,
                None => "HEAD".into(),
            }
        } else {
            match self.full_ref(base).await? {
                Some(name) => name,
                None => return Ok(None),
            }
        };
        let log = match self.read_log(&name).await? {
            Some(log) => log,
            // The value of now needs no log.
            None if base.is_empty() || inner == "0" => Vec::new(),
            None => return Ok(None),
        };
        if let Ok(n) = inner.parse::<usize>()
            && inner.len() < 9
        {
            if log.is_empty() && n > 0 {
                bail!("log for {name} is empty");
            }
            if n == 0 {
                return self.resolve_ref(&name).await;
            }
            if n < log.len() {
                return Ok(Some(log[log.len() - 1 - n].new));
            }
            if n == log.len() && log.first().is_some_and(|e| !e.old.is_zero()) {
                return Ok(Some(log[0].old));
            }
            let shown = if base.is_empty() {
                name.strip_prefix("refs/heads/").unwrap_or(&name)
            } else {
                base
            };
            bail!("log for '{shown}' only has {} entries", log.len());
        }
        let (time, _) = crate::date::parse_loose(self, inner);
        for entry in log.iter().rev() {
            if entry.who.time <= time {
                return Ok(Some(entry.new));
            }
        }
        Ok(log
            .first()
            .map(|e| if e.old.is_zero() { e.new } else { e.old }))
    }

    /// The branch that was checked out `n` changes ago.
    pub(crate) async fn previous_branch(&self, n: usize) -> Res<Option<String>> {
        let log = self.read_log("HEAD").await?.unwrap_or_default();
        let mut left = n;
        for entry in log.iter().rev() {
            if let Some(rest) = entry.message.strip_prefix("checkout: moving from ")
                && let Some((from, _)) = rest.split_once(" to ")
            {
                left -= 1;
                if left == 0 {
                    return Ok(Some(from.to_string()));
                }
            }
        }
        Ok(None)
    }

    /// The reference here that a plain `git push` of a branch updates.
    pub(crate) async fn push_target(&self, branch: &str) -> Res<Option<String>> {
        let branch = match branch {
            "" | "HEAD" | "@" => match self.branch().await? {
                Some(branch) => branch,
                None => bail!("HEAD does not point to a branch"),
            },
            name => name.strip_prefix("refs/heads/").unwrap_or(name).to_string(),
        };
        let full = format!("refs/heads/{branch}");
        let named = [
            format!("branch.{branch}.pushremote"),
            "remote.pushdefault".into(),
            format!("branch.{branch}.remote"),
        ];
        let remote = match named.iter().find_map(|k| self.config.get(k)) {
            Some(name) => name.to_string(),
            None => match &self.config.subsections("remote")[..] {
                [one] => one.clone(),
                _ => "origin".into(),
            },
        };
        let remote = crate::remote::Remote::get(&self.config, &remote)?;
        let tracked = |name: &str| match remote.tracking(name) {
            Some(here) => Ok(Some(here)),
            None => Err(crate::error::fatal!(
                "push destination '{name}' on remote '{}' has no local tracking branch",
                remote.name
            )),
        };
        if !remote.push.is_empty() {
            return match remote.push.iter().find_map(|s| s.map(&full)) {
                Some(there) => tracked(&there),
                None => bail!(
                    "push refspecs for '{}' do not include '{branch}'",
                    remote.name
                ),
            };
        }
        if remote.mirror {
            return tracked(&full);
        }
        match self.config.get("push.default").unwrap_or("simple") {
            "nothing" => bail!("push has no destination (push.default is 'nothing')"),
            "matching" | "current" => tracked(&full),
            "upstream" | "tracking" => self.upstream_of(&branch).await,
            _ => {
                let up = self.upstream_of(&branch).await?;
                let there = tracked(&full)?;
                if up != there {
                    bail!("cannot resolve 'simple' push to a single destination");
                }
                Ok(there)
            }
        }
    }

    /// The reference that a branch follows, in full.
    pub(crate) async fn upstream_of(&self, branch: &str) -> Res<Option<String>> {
        let branch = match branch {
            "" | "HEAD" | "@" => match self.branch().await? {
                Some(branch) => branch,
                None => bail!("HEAD does not point to a branch"),
            },
            name => name.strip_prefix("refs/heads/").unwrap_or(name).to_string(),
        };
        let Some(remote) = self.config.get(&format!("branch.{branch}.remote")) else {
            if self
                .resolve_ref(&format!("refs/heads/{branch}"))
                .await?
                .is_none()
            {
                bail!("no such branch: '{branch}'");
            }
            bail!("no upstream configured for branch '{branch}'");
        };
        let Some(merge) = self.config.get(&format!("branch.{branch}.merge")) else {
            bail!("no upstream configured for branch '{branch}'");
        };
        if remote == "." {
            return Ok(Some(merge.to_string()));
        }
        match self.tracking_ref(remote, merge) {
            Some(full) => Ok(Some(full)),
            None => bail!("upstream branch '{merge}' not stored as a remote-tracking branch"),
        }
    }

    /// Where a reference of a remote is kept here.
    pub(crate) fn tracking_ref(&self, remote: &str, name: &str) -> Option<String> {
        self.config
            .all(&format!("remote.{remote}.fetch"))
            .find_map(|spec| crate::remote::Refspec::parse(spec)?.map(name))
    }

    /// Whether two trees agree in some paths.
    pub(crate) async fn same_at(&self, old: Option<Oid>, new: Oid, paths: &Pathspec) -> Res<bool> {
        if old == Some(new) {
            return Ok(true);
        }
        if let Some(path) = paths.single() {
            let before = match old {
                Some(old) => self.lookup(old, path).await?,
                None => None,
            };
            return Ok(before == self.lookup(new, path).await?);
        }
        Ok(self.diff_trees(old, Some(new), paths).await?.is_empty())
    }

    /// The entry at a path of a tree: mode and object. "" is the tree itself.
    pub(crate) async fn lookup(&self, tree: Oid, path: &str) -> Res<Option<(u32, Oid)>> {
        let mut at = (crate::object::MODE_TREE, tree);
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if at.0 != crate::object::MODE_TREE {
                return Ok(None);
            }
            match self.odb.find_in_tree(&at.1, part).await? {
                Some(entry) => at = entry,
                None => return Ok(None),
            }
        }
        Ok(Some(at))
    }

    /// The youngest commit whose message matches.
    async fn find_message(&self, pattern: &str, start: Option<Oid>) -> Res<Option<Oid>> {
        let (pattern, not) = match pattern.strip_prefix('!') {
            Some(rest) if rest.starts_with('-') => (&rest[1..], true),
            Some(rest) => (rest, false),
            None => (pattern, false),
        };
        let regex = regex::Regex::new(pattern)
            .map_err(|_| crate::error::fatal!("Invalid search pattern: {pattern}"))?;
        let starts = match start {
            Some(oid) => vec![oid],
            None => {
                let mut all: Vec<Oid> = self.head().await?.into_iter().collect();
                for (_, oid) in self.list_refs("refs/").await? {
                    all.push(self.peel(oid).await?);
                }
                all
            }
        };
        let mut walk = Walk::new(self);
        for oid in starts {
            if matches!(self.odb.header(&oid).await?, Some((Kind::Commit, _))) {
                walk.push(oid, false).await?;
            }
        }
        while let Some(found) = walk.next().await? {
            if regex.is_match(&found.commit.message) != not {
                return Ok(Some(found.oid));
            }
        }
        Ok(None)
    }

    // ---- history ----

    /// Best common ancestors, best first.
    pub(crate) async fn merge_bases(&self, one: Oid, others: &[Oid]) -> Res<Vec<Oid>> {
        if others.contains(&one) {
            return Ok(vec![one]);
        }
        const ONE: u8 = 1;
        const TWO: u8 = 2;
        const STALE: u8 = 4;
        const RESULT: u8 = 8;
        let mut flags: HashMap<Oid, u8> = HashMap::new();
        let mut heap = BinaryHeap::new();
        let mut order = 0i64;
        let push = |heap: &mut BinaryHeap<_>, order: &mut i64, time: i64, oid: Oid| {
            *order -= 1;
            heap.push((time, *order, oid));
        };
        flags.insert(one, ONE);
        push(
            &mut heap,
            &mut order,
            self.commit(&one).await?.committer.time,
            one,
        );
        for other in others {
            if let Some(f) = flags.get_mut(other) {
                *f |= TWO;
                continue;
            }
            flags.insert(*other, TWO);
            push(
                &mut heap,
                &mut order,
                self.commit(other).await?.committer.time,
                *other,
            );
        }
        let mut found = Vec::new();
        // Commits in the heap that may still lead to a better answer.
        while heap
            .iter()
            .any(|(_, _, oid)| flags.get(oid).is_some_and(|f| f & STALE == 0))
        {
            // The check above is linear, so do several steps for each.
            for _ in 0..heap.len().max(16) {
                let Some((_, _, oid)) = heap.pop() else { break };
                self.host.tick(4).await?;
                let mut f = flags[&oid];
                if f & (ONE | TWO | STALE) == ONE | TWO {
                    if f & RESULT == 0 {
                        flags.insert(oid, f | RESULT);
                        found.push(oid);
                    }
                    f |= STALE;
                }
                f &= ONE | TWO | STALE;
                for parent in self.commit(&oid).await?.parents {
                    let p = flags.entry(parent).or_default();
                    if *p & f == f {
                        continue;
                    }
                    *p |= f;
                    push(
                        &mut heap,
                        &mut order,
                        self.commit(&parent).await?.committer.time,
                        parent,
                    );
                }
            }
        }
        found.retain(|oid| flags[oid] & STALE == 0);
        if found.len() > 1 {
            // With wrong clocks one can still be an ancestor of another.
            let mut keep = Vec::new();
            for (n, oid) in found.iter().enumerate() {
                let mut redundant = false;
                for (m, other) in found.iter().enumerate() {
                    if n != m && self.is_ancestor(*oid, *other).await? {
                        redundant = true;
                        break;
                    }
                }
                if !redundant {
                    keep.push(*oid);
                }
            }
            found = keep;
            let mut dated = Vec::new();
            for oid in found {
                dated.push((-self.commit(&oid).await?.committer.time, oid));
            }
            dated.sort_by_key(|d| d.0);
            return Ok(dated.into_iter().map(|d| d.1).collect());
        }
        Ok(found)
    }

    /// Whether `old` can be reached from `new`.
    pub(crate) async fn is_ancestor(&self, old: Oid, new: Oid) -> Res<bool> {
        if old == new {
            return Ok(true);
        }
        let floor = self.commit(&old).await?.committer.time;
        let mut seen = HashSet::from([new]);
        let mut heap = BinaryHeap::from([(i64::MAX, new)]);
        // Clocks can be wrong, so look some way past the date of `old`.
        let mut slack = 0;
        while let Some((time, oid)) = heap.pop() {
            self.host.tick(2).await?;
            if time < floor {
                slack += 1;
                if slack > 5000 {
                    return Ok(false);
                }
            }
            for parent in self.commit(&oid).await?.parents {
                if parent == old {
                    return Ok(true);
                }
                if seen.insert(parent) {
                    heap.push((self.commit(&parent).await?.committer.time, parent));
                }
            }
        }
        Ok(false)
    }

    /// Commits only in `one` and only in `two`.
    pub(crate) async fn ahead_behind(&self, one: Oid, two: Oid) -> Res<(usize, usize)> {
        if one == two {
            return Ok((0, 0));
        }
        let mut ahead = Walk::new(self);
        ahead.push(one, false).await?;
        ahead.push(two, true).await?;
        let mut behind = Walk::new(self);
        behind.push(two, false).await?;
        behind.push(one, true).await?;
        Ok((ahead.count().await?, behind.count().await?))
    }
}

/// Where the path starts in `rev:path`, not inside braces.
fn colon(spec: &str) -> Option<usize> {
    let mut depth = 0;
    for (at, c) in spec.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ':' if depth <= 0 => return Some(at),
            _ => {}
        }
    }
    None
}

fn operators(spec: &str) -> usize {
    let bytes = spec.as_bytes();
    for (at, b) in bytes.iter().enumerate() {
        match b {
            b'^' | b'~' => return at,
            b'@' if bytes.get(at + 1) == Some(&b'{') => return at,
            _ => {}
        }
    }
    spec.len()
}

/// One commit of a walk.
#[derive(Clone)]
pub(crate) struct Found {
    pub(crate) oid: Oid,
    pub(crate) commit: std::sync::Arc<Commit>,
    /// The parents that the walk goes on with. Paths leave some out.
    pub(crate) parents: Vec<Oid>,
    /// Did not change the paths that were asked for.
    pub(crate) same: bool,
    /// Reached from the left side of `a...b`.
    pub(crate) left: bool,
    /// Name of the tip that led here, where that is asked for.
    pub(crate) source: Option<std::sync::Arc<str>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum Order {
    /// Newest first among those that can be reached.
    #[default]
    Default,
    /// Children before parents, newest first.
    Date,
    AuthorDate,
    /// Children before parents, one line of history after the other.
    Topo,
}

const SEEN: u8 = 1;
const HIDDEN: u8 = 2;
const LEFT: u8 = 4;

/// A walk from some commits, leaving out what others reach.
pub(crate) struct Walk<'a> {
    repo: &'a Repo,
    heap: BinaryHeap<(i64, i64, Oid)>,
    flags: HashMap<Oid, u8>,
    commits: HashMap<Oid, std::sync::Arc<Commit>>,
    serial: i64,
    /// Commits in the heap that are not hidden.
    open: usize,
    pub(crate) first_parent: bool,
    /// Commits that are left out hide only the line of first parents.
    pub(crate) exclude_first_parent: bool,
    /// Merges that brought a change to the line of first parents count.
    pub(crate) show_pulls: bool,
    /// Commits that change nothing count too.
    pub(crate) sparse: bool,
    /// Hidden commits exist, so the walk has to be complete before the first
    /// result is known to be right.
    limited: bool,
    ready: Option<VecDeque<Found>>,
    pub(crate) order: Order,
    pub(crate) since: Option<i64>,
    pub(crate) paths: Pathspec,
    /// Follow all parents, also where one has the same content.
    pub(crate) full_history: bool,
    /// Look at everything before the first result.
    pub(crate) collect: bool,
    /// For `--source`: names of tips, handed down to parents.
    pub(crate) sources: Option<HashMap<Oid, std::sync::Arc<str>>>,
}

impl<'a> Walk<'a> {
    pub(crate) fn new(repo: &'a Repo) -> Self {
        Self {
            repo,
            heap: BinaryHeap::new(),
            flags: HashMap::new(),
            commits: HashMap::new(),
            serial: 0,
            open: 0,
            first_parent: false,
            exclude_first_parent: false,
            show_pulls: false,
            sparse: false,
            limited: false,
            ready: None,
            order: Order::Default,
            since: None,
            paths: Pathspec::default(),
            full_history: false,
            collect: false,
            sources: None,
        }
    }

    async fn load(&mut self, oid: Oid) -> Res<std::sync::Arc<Commit>> {
        if let Some(commit) = self.commits.get(&oid) {
            return Ok(commit.clone());
        }
        let commit = std::sync::Arc::new(self.repo.commit(&oid).await?);
        self.commits.insert(oid, commit.clone());
        Ok(commit)
    }

    pub(crate) async fn push(&mut self, oid: Oid, hidden: bool) -> Res<()> {
        self.limited |= hidden;
        self.add(oid, hidden, false).await
    }

    pub(crate) async fn push_left(&mut self, oid: Oid) -> Res<()> {
        self.add(oid, false, true).await
    }

    /// Whether the walk found that this commit is left out.
    pub(crate) fn is_hidden(&self, oid: &Oid) -> bool {
        self.flags.get(oid).is_some_and(|f| f & HIDDEN != 0)
    }

    async fn add(&mut self, oid: Oid, hidden: bool, left: bool) -> Res<()> {
        let old = self.flags.get(&oid).copied().unwrap_or(0);
        let new = old | SEEN | if hidden { HIDDEN } else { 0 } | if left { LEFT } else { 0 };
        if old == new {
            return Ok(());
        }
        self.flags.insert(oid, new);
        if old != 0 && (old ^ new) & HIDDEN == 0 {
            return Ok(());
        }
        if old == 0 {
            let commit = self.load(oid).await?;
            self.serial -= 1;
            self.heap.push((commit.committer.time, self.serial, oid));
            if !hidden {
                self.open += 1;
            }
        } else {
            // Seen before and hidden now: everything below is hidden too.
            let mut stack = vec![oid];
            let mut waiting: HashSet<Oid> = HashSet::new();
            if self.heap.len() < 4096 {
                waiting = self.heap.iter().map(|h| h.2).collect();
            }
            while let Some(oid) = stack.pop() {
                self.repo.host.tick(1).await?;
                if waiting.contains(&oid) {
                    self.open = self.open.saturating_sub(1);
                    continue;
                }
                let Some(commit) = self.commits.get(&oid).cloned() else {
                    continue;
                };
                for parent in &commit.parents {
                    if let Some(flags) = self.flags.get_mut(parent)
                        && *flags & HIDDEN == 0
                    {
                        *flags |= HIDDEN;
                        stack.push(*parent);
                    }
                }
            }
        }
        Ok(())
    }

    /// Take the newest commit and add its parents.
    async fn step(&mut self) -> Res<Option<(Found, bool)>> {
        let Some((_, _, oid)) = self.heap.pop() else {
            return Ok(None);
        };
        self.repo.host.tick(4).await?;
        let hidden = self.flags[&oid] & HIDDEN != 0;
        if !hidden {
            self.open = self.open.saturating_sub(1);
        }
        let commit = self.load(oid).await?;
        let mut parents = match if hidden {
            self.exclude_first_parent
        } else {
            self.first_parent
        } {
            true => commit.parents[..commit.parents.len().min(1)].to_vec(),
            false => commit.parents.clone(),
        };
        let mut same = false;
        if !hidden && !self.paths.is_empty() {
            same = self.simplify(&commit, &mut parents).await? && !self.sparse;
        }
        let old = self
            .since
            .is_some_and(|since| commit.committer.time < since);
        let left = self.flags[&oid] & LEFT != 0;
        let source = self.sources.as_mut().and_then(|s| s.remove(&oid));
        if let (Some(sources), Some(name)) = (&mut self.sources, &source) {
            for parent in parents.iter().filter(|p| !self.flags.contains_key(*p)) {
                sources.entry(*parent).or_insert_with(|| name.clone());
            }
        }
        for parent in &parents {
            if !old || hidden {
                self.add(*parent, hidden, left).await?;
            }
        }
        Ok(Some((
            Found {
                oid,
                commit,
                parents,
                same,
                left,
                source,
            },
            hidden,
        )))
    }

    /// Whether a commit leaves the paths as they were. A merge follows only
    /// the first parent that has the same content.
    async fn simplify(&self, commit: &Commit, parents: &mut Vec<Oid>) -> Res<bool> {
        if parents.is_empty() {
            return self.repo.same_at(None, commit.tree, &self.paths).await;
        }
        let mut same = true;
        for (n, parent) in parents.iter().enumerate() {
            let tree = self.repo.commit(parent).await?.tree;
            if self
                .repo
                .same_at(Some(tree), commit.tree, &self.paths)
                .await?
            {
                if !self.full_history {
                    *parents = vec![*parent];
                    return Ok(!(self.show_pulls && n > 0));
                }
            } else {
                same = false;
            }
        }
        Ok(same)
    }

    pub(crate) async fn next(&mut self) -> Res<Option<Found>> {
        if self.ready.is_none() && (self.limited || self.collect || self.order != Order::Default) {
            self.finish().await?;
        }
        if let Some(ready) = &mut self.ready {
            return Ok(ready.pop_front());
        }
        let Some((found, _)) = self.step().await? else {
            return Ok(None);
        };
        // Not needed again without hidden commits.
        self.commits.remove(&found.oid);
        Ok(Some(found))
    }

    async fn finish(&mut self) -> Res<()> {
        let mut out = Vec::new();
        // After the last open commit, look a little further in case clocks
        // are wrong, as git does.
        let mut slack = 5;
        let mut leases = Vec::new();
        loop {
            if self.open == 0 {
                let oldest = out.last().map(|f: &Found| f.commit.committer.time);
                let newest = self.heap.peek().map(|h| h.0);
                if newest.is_none() || oldest.is_none() {
                    break;
                }
                if newest < oldest {
                    slack -= 1;
                    if slack == 0 {
                        break;
                    }
                }
            }
            let Some((found, hidden)) = self.step().await? else {
                break;
            };
            leases.push(self.repo.host.lease(200 + found.commit.message.len())?);
            if !hidden {
                out.push(found);
            }
        }
        out.retain(|f| self.flags[&f.oid] & HIDDEN == 0);
        self.commits.clear();
        self.ready = Some(match self.order {
            Order::Default => out.into(),
            order => sort_topo(self.repo, out, order).await?.into(),
        });
        Ok(())
    }

    pub(crate) async fn count(mut self) -> Res<usize> {
        let mut n = 0;
        while self.next().await?.is_some() {
            n += 1;
        }
        Ok(n)
    }
}

/// Order commits so that no parent comes before all its children.
pub(crate) async fn sort_topo(repo: &Repo, commits: Vec<Found>, order: Order) -> Res<Vec<Found>> {
    let mut children: HashMap<Oid, usize> = commits.iter().map(|f| (f.oid, 0)).collect();
    for found in &commits {
        for parent in &found.parents {
            if let Some(n) = children.get_mut(parent) {
                *n += 1;
            }
        }
    }
    let time = |f: &Found| match order {
        Order::AuthorDate => f.commit.author.time,
        _ => f.commit.committer.time,
    };
    let by_oid: HashMap<Oid, usize> = commits
        .iter()
        .enumerate()
        .map(|(n, f)| (f.oid, n))
        .collect();
    let mut out = Vec::with_capacity(commits.len());
    let tips: Vec<usize> = (0..commits.len())
        .filter(|n| children[&commits[*n].oid] == 0)
        .collect();
    let mut stack: Vec<usize> = Vec::new();
    let mut heap: BinaryHeap<(i64, i64, usize)> = BinaryHeap::new();
    let mut serial = 0;
    let topo = order == Order::Topo;
    if topo {
        stack.extend(tips.iter().rev());
    } else {
        for tip in tips {
            serial -= 1;
            heap.push((time(&commits[tip]), serial, tip));
        }
    }
    while let Some(n) = if topo {
        stack.pop()
    } else {
        heap.pop().map(|h| h.2)
    } {
        repo.host.tick(1).await?;
        out.push(n);
        for parent in &commits[n].parents {
            if let Some(left) = children.get_mut(parent) {
                *left -= 1;
                if *left == 0 {
                    let p = by_oid[parent];
                    if topo {
                        stack.push(p);
                    } else {
                        serial -= 1;
                        heap.push((time(&commits[p]), serial, p));
                    }
                }
            }
        }
    }
    let mut commits: Vec<Option<Found>> = commits.into_iter().map(Some).collect();
    Ok(out.into_iter().filter_map(|n| commits[n].take()).collect())
}
