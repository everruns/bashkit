//! What changed between trees, the index and the working tree, with renames;
//! and which lines changed between two texts.
//!
//! The algorithms follow what upstream documents (gitdiffcore, git-diff) and
//! what it does, so that the output is the same. See `upstream.toml`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use imara_diff::{Algorithm, Diff, Token};

use crate::lines::{Marks, myers, settle};

use crate::error::Res;
use crate::hash::{Oid, object_id};
use crate::index::{Entry, INTENT, Index, join};
use crate::object::{MODE_GITLINK, MODE_LINK, MODE_TREE, TreeEntry, canonical_mode};
use crate::pathspec::Pathspec;
use crate::repo::Repo;

/// Where the content of one side is.
#[derive(Clone, Debug)]
pub(crate) enum Source {
    Object,
    WorkFile,
    Memory(Arc<Vec<u8>>),
}

#[derive(Clone, Debug)]
pub(crate) struct Side {
    pub(crate) path: String,
    pub(crate) mode: u32,
    /// Zero when it was not computed.
    pub(crate) oid: Oid,
    pub(crate) source: Source,
}

impl Side {
    pub(crate) fn object(path: &str, mode: u32, oid: Oid) -> Self {
        Self {
            path: path.to_string(),
            mode,
            oid,
            source: Source::Object,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Status {
    Added,
    Deleted,
    Modified,
    TypeChanged,
    Renamed,
    Copied,
    Unmerged,
}

impl Status {
    pub(crate) fn letter(self) -> char {
        match self {
            Self::Added => 'A',
            Self::Deleted => 'D',
            Self::Modified => 'M',
            Self::TypeChanged => 'T',
            Self::Renamed => 'R',
            Self::Copied => 'C',
            Self::Unmerged => 'U',
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub(crate) status: Status,
    pub(crate) old: Option<Side>,
    pub(crate) new: Option<Side>,
    /// Similarity in percent, for renames, copies and `-B`.
    pub(crate) score: u32,
}

impl Change {
    pub(crate) fn new(old: Option<Side>, new: Option<Side>) -> Self {
        let status = match (&old, &new) {
            (None, _) => Status::Added,
            (_, None) => Status::Deleted,
            (Some(a), Some(b)) if a.mode & 0o170000 != b.mode & 0o170000 => Status::TypeChanged,
            _ => Status::Modified,
        };
        Self {
            status,
            old,
            new,
            score: 0,
        }
    }

    pub(crate) fn path(&self) -> &str {
        self.new
            .as_ref()
            .or(self.old.as_ref())
            .map_or("", |s| &s.path)
    }

    pub(crate) fn old_path(&self) -> &str {
        self.old
            .as_ref()
            .or(self.new.as_ref())
            .map_or("", |s| &s.path)
    }

    /// The same change the other way round.
    pub(crate) fn reversed(self) -> Self {
        let score = self.score;
        let status = match self.status {
            Status::Added => Status::Deleted,
            Status::Deleted => Status::Added,
            other => other,
        };
        Self {
            status,
            old: self.new,
            new: self.old,
            score,
        }
    }
}

/// The content of a file as a diff sees it.
pub(crate) type Bytes = Arc<Vec<u8>>;

impl Repo {
    pub(crate) async fn content(&self, side: &Side) -> Res<Bytes> {
        if let Source::Memory(bytes) = &side.source {
            return Ok(bytes.clone());
        }
        if side.mode == MODE_GITLINK {
            return Ok(Arc::new(
                format!("Subproject commit {}\n", side.oid).into_bytes(),
            ));
        }
        match &side.source {
            Source::WorkFile => Ok(Arc::new(self.read_work_file(&side.path, side.mode).await?)),
            _ => {
                let object = self.odb.blob(&side.oid).await?;
                Ok(Arc::new(object.data.clone()))
            }
        }
    }

    /// Changes from one tree to another. `None` is the empty tree.
    pub(crate) async fn diff_trees(
        &self,
        old: Option<Oid>,
        new: Option<Oid>,
        spec: &Pathspec,
    ) -> Res<Vec<Change>> {
        self.diff_trees_opt(old, new, spec, true, false).await
    }

    /// With `recurse` off only the entries at the top; with `show_trees`
    /// also the directories themselves.
    pub(crate) async fn diff_trees_opt(
        &self,
        old: Option<Oid>,
        new: Option<Oid>,
        spec: &Pathspec,
        recurse: bool,
        show_trees: bool,
    ) -> Res<Vec<Change>> {
        let mut out = Vec::new();
        let mut stack = vec![(String::new(), old, new)];
        while let Some((dir, old, new)) = stack.pop() {
            if old == new {
                continue;
            }
            let read = async |oid: Option<Oid>| match oid {
                Some(oid) => self.odb.tree(&oid).await,
                None => Ok(Vec::new()),
            };
            let (a, b) = (read(old).await?, read(new).await?);
            self.host.tick(1 + (a.len() + b.len()) as u64 / 8).await?;
            for (one, two) in pair_up(a, b) {
                if let (Some(x), Some(y)) = (&one, &two)
                    && x.oid == y.oid
                    && x.mode == y.mode
                {
                    continue;
                }
                let name = one.as_ref().or(two.as_ref()).map_or("", |e| &e.name);
                let path = format!("{dir}{name}");
                let tree =
                    |e: &Option<TreeEntry>| e.as_ref().filter(|e| e.is_tree()).map(|e| e.oid);
                let file = |e: Option<TreeEntry>| {
                    e.filter(|e| (!e.is_tree() || !recurse || show_trees) && spec.matches(&path))
                        .map(|e| Side::object(&path, e.mode, e.oid))
                };
                let (sub_a, sub_b) = (tree(&one), tree(&two));
                let below = format!("{path}/");
                if recurse && (sub_a.is_some() || sub_b.is_some()) && spec.may_match_below(&below) {
                    stack.push((below, sub_a, sub_b));
                }
                let (a, b) = (file(one), file(two));
                // A file that became a directory is two changes.
                match (a, b) {
                    (None, None) => {}
                    (Some(a), Some(b)) if (a.mode == MODE_TREE) != (b.mode == MODE_TREE) => {
                        out.push(Change::new(Some(a), None));
                        out.push(Change::new(None, Some(b)));
                    }
                    (a, b) => out.push(Change::new(a, b)),
                }
            }
        }
        sort_changes(&mut out);
        Ok(out)
    }

    /// Changes from a tree to the index.
    pub(crate) async fn diff_tree_index(
        &self,
        tree: Option<Oid>,
        index: &Index,
        spec: &Pathspec,
    ) -> Res<Vec<Change>> {
        let mut out = Vec::new();
        let mut stack = vec![(String::new(), tree)];
        while let Some((dir, tree)) = stack.pop() {
            if let (Some(tree), Some(known)) = (tree, index.known_tree(&dir))
                && tree == known
            {
                continue;
            }
            let a = match tree {
                Some(oid) => self.odb.tree(&oid).await?,
                None => Vec::new(),
            };
            let mut old: HashMap<String, TreeEntry> =
                a.into_iter().map(|e| (e.name.clone(), e)).collect();
            let below = index.below(&dir);
            self.host.tick(1 + below.len() as u64 / 8).await?;
            let mut at = 0;
            while at < below.len() {
                let entry = &below[at];
                let rest = &entry.path[dir.len()..];
                if let Some(slash) = rest.find('/') {
                    let sub = format!("{dir}{}/", &rest[..slash]);
                    at += below[at..].partition_point(|e| e.path.starts_with(&sub));
                    let name = &rest[..slash];
                    let tree = match old.get(name) {
                        Some(e) if e.is_tree() => old.remove(name).map(|e| e.oid),
                        _ => None,
                    };
                    if spec.may_match_below(&sub) {
                        stack.push((sub, tree));
                    }
                    continue;
                }
                at += 1;
                if entry.stage > 1 && at >= 2 && below[at - 2].path == entry.path {
                    continue;
                }
                let before = match old.get(rest) {
                    Some(e) if !e.is_tree() => old.remove(rest),
                    _ => None,
                };
                if !spec.matches(&entry.path) {
                    continue;
                }
                let before =
                    before.map(|e| Side::object(&entry.path, canonical_mode(e.mode), e.oid));
                if entry.stage > 0 {
                    out.push(Change {
                        status: Status::Unmerged,
                        old: before,
                        new: Some(Side::object(&entry.path, 0, Oid::ZERO)),
                        score: 0,
                    });
                    continue;
                }
                if entry.has(INTENT) {
                    if before.is_some() {
                        out.push(Change::new(before, None));
                    }
                    continue;
                }
                if before
                    .as_ref()
                    .is_some_and(|b| b.oid == entry.oid && b.mode == entry.mode)
                {
                    continue;
                }
                let after = Side::object(&entry.path, entry.mode, entry.oid);
                out.push(Change::new(before, Some(after)));
            }
            for (name, entry) in old {
                let path = format!("{dir}{name}");
                if entry.is_tree() {
                    stack.push((format!("{path}/"), Some(entry.oid)));
                } else if spec.matches(&path) {
                    let side = Side::object(&path, canonical_mode(entry.mode), entry.oid);
                    out.push(Change::new(Some(side), None));
                }
            }
        }
        sort_changes(&mut out);
        Ok(out)
    }

    /// Changes from a tree to the working tree, for tracked files.
    pub(crate) async fn diff_tree_work(
        &self,
        tree: Option<Oid>,
        index: &mut Index,
        spec: &Pathspec,
    ) -> Res<Vec<Change>> {
        let work = self.diff_index_work(index, spec).await?;
        let staged = self.diff_tree_index(tree, index, spec).await?;
        let mut by_path: HashMap<String, Change> = HashMap::new();
        for change in staged {
            by_path.insert(change.path().to_string(), change);
        }
        for change in work {
            let path = change.path().to_string();
            let before = match by_path.remove(&path) {
                Some(first) => first.old,
                None => change.old.clone(),
            };
            // Against a tree a conflict is a file like any other.
            if before.is_none() && change.new.is_none() {
                continue;
            }
            let mut change = Change::new(before, change.new);
            // Back to what the tree has?
            if let (Some(a), Some(b)) = (&change.old, &mut change.new)
                && a.mode == b.mode
                && a.mode != MODE_GITLINK
            {
                let content = self.content(b).await?;
                if object_id("blob", &content) == Some(a.oid) {
                    continue;
                }
            }
            by_path.insert(path, change);
        }
        let mut out: Vec<Change> = by_path.into_values().collect();
        sort_changes(&mut out);
        Ok(out)
    }
}

pub(crate) fn sort_changes(changes: &mut [Change]) {
    changes.sort_by(|a, b| {
        a.path()
            .cmp(b.path())
            .then_with(|| a.new.is_some().cmp(&b.new.is_some()))
    });
}

/// Match the entries of two trees by name.
fn pair_up(a: Vec<TreeEntry>, b: Vec<TreeEntry>) -> Vec<(Option<TreeEntry>, Option<TreeEntry>)> {
    let mut by_name: HashMap<String, TreeEntry> =
        b.into_iter().map(|e| (e.name.clone(), e)).collect();
    let mut out: Vec<_> = a
        .into_iter()
        .map(|e| {
            let other = by_name.remove(&e.name);
            (Some(e), other)
        })
        .collect();
    out.extend(by_name.into_values().map(|e| (None, Some(e))));
    out
}

// ---- renames ----

#[derive(Clone, Copy, Debug)]
pub(crate) struct RenameOptions {
    /// Lowest similarity, of 60000.
    pub(crate) threshold: u32,
    pub(crate) copies: bool,
    /// Look for the source of a copy also in files that did not change.
    pub(crate) harder: bool,
    pub(crate) limit: usize,
    /// `--no-rename-empty`
    pub(crate) skip_empty: bool,
}

const MAX_SCORE: u32 = 60000;

impl Default for RenameOptions {
    fn default() -> Self {
        Self {
            threshold: MAX_SCORE / 2,
            copies: false,
            harder: false,
            limit: 1000,
            skip_empty: false,
        }
    }
}

/// `50%`, `5` and `0.5` all mean one half.
pub(crate) fn parse_similarity(text: &str) -> Option<u32> {
    if text.is_empty() {
        return Some(MAX_SCORE / 2);
    }
    let (digits, percent) = match text.strip_suffix('%') {
        Some(d) => (d, true),
        None => (text, false),
    };
    let value: f64 = if percent {
        digits.parse::<f64>().ok()? / 100.0
    } else if digits.contains('.') {
        digits.parse().ok()?
    } else {
        format!("0.{digits}").parse().ok()?
    };
    // `-M100%` and `-M1`... only the first is all of it.
    Some(((value * MAX_SCORE as f64) as u32).min(MAX_SCORE))
}

/// How much of a file is in which line, for the similarity of two files.
struct Spans {
    counts: HashMap<u64, u32>,
    size: usize,
}

fn spans(data: &[u8]) -> Spans {
    use std::hash::{Hash, Hasher};
    let text = !is_binary(data);
    let mut counts: HashMap<u64, u32> = HashMap::new();
    let mut at = 0;
    while at < data.len() {
        let window = &data[at..data.len().min(at + 64)];
        let len = window
            .iter()
            .position(|b| *b == b'\n')
            .map_or(window.len(), |n| n + 1);
        let mut piece = &window[..len];
        let cut;
        // The end of a line counts the same with and without a CR.
        if text && piece.ends_with(b"\r\n") {
            cut = [&piece[..len - 2], b"\n"].concat();
            piece = &cut;
        }
        let mut hasher = std::hash::DefaultHasher::new();
        piece.hash(&mut hasher);
        *counts.entry(hasher.finish()).or_default() += piece.len() as u32;
        at += len;
    }
    Spans {
        counts,
        size: data.len(),
    }
}

fn similarity(a: &Spans, b: &Spans, threshold: u32) -> u32 {
    let (max, min) = (a.size.max(b.size), a.size.min(b.size));
    if max == 0 {
        return 0;
    }
    if (max as u64) * ((MAX_SCORE - threshold) as u64) < (max - min) as u64 * MAX_SCORE as u64 {
        return 0;
    }
    let copied: u64 = a
        .counts
        .iter()
        .filter_map(|(k, n)| b.counts.get(k).map(|m| *n.min(m) as u64))
        .sum();
    (copied * MAX_SCORE as u64 / max as u64) as u32
}

/// How many bytes of `new` come from `old`, and how many do not.
pub(crate) fn copied_and_added(old: &[u8], new: &[u8]) -> (usize, usize) {
    let (a, b) = (spans(old), spans(new));
    let copied: usize = a
        .counts
        .iter()
        .filter_map(|(k, n)| b.counts.get(k).map(|m| *n.min(m) as usize))
        .sum();
    let all: usize = b.counts.values().map(|n| *n as usize).sum();
    (copied, all - copied)
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Repo {
    /// Turn pairs of a deleted and an added file into renames.
    pub(crate) async fn find_renames(
        &self,
        changes: Vec<Change>,
        options: RenameOptions,
        unchanged: &[Side],
    ) -> Res<Vec<Change>> {
        let targets: Vec<usize> = (0..changes.len())
            .filter(|n| changes[*n].status == Status::Added)
            .filter(|n| {
                changes[*n]
                    .new
                    .as_ref()
                    .is_some_and(|s| s.mode != MODE_GITLINK && s.mode != MODE_TREE)
            })
            .collect();
        // Sources: deleted files and, for copies, changed ones.
        struct From {
            side: Side,
            /// The change that goes away when this is renamed.
            change: Option<usize>,
            used: bool,
        }
        let mut sources: Vec<From> = Vec::new();
        for (n, change) in changes.iter().enumerate() {
            let Some(old) = &change.old else { continue };
            if old.mode == MODE_GITLINK || old.mode == MODE_TREE {
                continue;
            }
            let gone = change.status == Status::Deleted;
            if gone || (options.copies && change.status != Status::Unmerged) {
                sources.push(From {
                    side: old.clone(),
                    change: gone.then_some(n),
                    used: false,
                });
            }
        }
        if options.copies && options.harder {
            sources.extend(unchanged.iter().map(|side| From {
                side: side.clone(),
                change: None,
                used: false,
            }));
            sources.sort_by(|a, b| a.side.path.cmp(&b.side.path));
        }
        if targets.is_empty() || sources.is_empty() {
            return Ok(changes);
        }
        // Added file -> source and score.
        let mut found: HashMap<usize, (usize, u32)> = HashMap::new();
        let mut names: HashMap<usize, Oid> = HashMap::new();
        for n in &targets {
            if let Some(side) = &changes[*n].new {
                let oid = if side.oid.is_zero() {
                    let content = self.content(side).await?;
                    object_id("blob", &content).unwrap_or_default()
                } else {
                    side.oid
                };
                names.insert(*n, oid);
            }
        }
        // The names are known from here on, and `--raw` shows them.
        let mut changes = changes;
        for (n, oid) in &names {
            if let Some(side) = &mut changes[*n].new {
                side.oid = *oid;
            }
        }
        let is_link = |mode: u32| mode & 0o170000 == MODE_LINK;
        let free = |s: &From| options.copies || !s.used;
        let mut by_oid: HashMap<Oid, Vec<usize>> = HashMap::new();
        for (n, source) in sources.iter().enumerate() {
            by_oid.entry(source.side.oid).or_default().push(n);
        }
        for n in &targets {
            let Some(side) = &changes[*n].new else {
                continue;
            };
            // An empty file says nothing about where it came from.
            if options.skip_empty && names[n] == Oid::EMPTY_BLOB {
                continue;
            }
            let mut best: Option<(usize, usize)> = None;
            for s in by_oid.get(&names[n]).into_iter().flatten() {
                let source = &sources[*s];
                if !free(source) || is_link(source.side.mode) != is_link(side.mode) {
                    continue;
                }
                let score = usize::from(!source.used)
                    + usize::from(base_name(&source.side.path) == base_name(&side.path));
                if best.is_none_or(|b| score > b.0) {
                    best = Some((score, *s));
                }
            }
            if let Some((_, s)) = best {
                sources[s].used = true;
                found.insert(*n, (s, MAX_SCORE));
            }
        }
        if options.threshold < MAX_SCORE {
            let left: Vec<usize> = targets
                .iter()
                .copied()
                .filter(|n| !found.contains_key(n))
                .collect();
            let open: Vec<usize> = (0..sources.len()).filter(|s| free(&sources[*s])).collect();
            let fits = left.len() * open.len() <= options.limit.saturating_mul(options.limit);
            if !fits {
                let wanted = left.len().max(open.len());
                self.rename_limit
                    .fetch_max(wanted, std::sync::atomic::Ordering::Relaxed);
            }
            if !left.is_empty() && !open.is_empty() && fits {
                let mut held = Vec::new();
                let mut from_spans: HashMap<usize, Spans> = HashMap::new();
                for s in &open {
                    let content = self.content(&sources[*s].side).await?;
                    self.host.tick(1 + content.len() as u64 / 256).await?;
                    let spans = spans(&content);
                    held.push(self.host.lease(spans.counts.len() * 16)?);
                    from_spans.insert(*s, spans);
                }
                let mut to_spans: HashMap<usize, Spans> = HashMap::new();
                for n in &left {
                    let Some(side) = &changes[*n].new else {
                        continue;
                    };
                    let content = self.content(side).await?;
                    self.host.tick(1 + content.len() as u64 / 256).await?;
                    let spans = spans(&content);
                    held.push(self.host.lease(spans.counts.len() * 16)?);
                    to_spans.insert(*n, spans);
                }
                let regular = |mode: u32| mode & 0o170000 == 0o100000;
                // Files that only moved to another directory come first, if
                // their name is unique on both sides.
                if !options.copies {
                    let mut from_names: HashMap<&str, Vec<usize>> = HashMap::new();
                    for s in &open {
                        from_names
                            .entry(base_name(&sources[*s].side.path))
                            .or_default()
                            .push(*s);
                    }
                    let mut to_names: HashMap<&str, Vec<usize>> = HashMap::new();
                    for n in &left {
                        to_names
                            .entry(base_name(changes[*n].path()))
                            .or_default()
                            .push(*n);
                    }
                    let high = options.threshold + (MAX_SCORE - options.threshold) / 2;
                    let mut taken = Vec::new();
                    for (name, from) in from_names {
                        if let ([s], Some([n])) = (&from[..], to_names.get(name).map(|v| &v[..])) {
                            let score = similarity(&from_spans[s], &to_spans[n], high);
                            let modes = regular(sources[*s].side.mode)
                                && changes[*n].new.as_ref().is_some_and(|x| regular(x.mode));
                            if modes && score >= high {
                                taken.push((*s, *n, score));
                            }
                        }
                    }
                    for (s, n, score) in taken {
                        sources[s].used = true;
                        found.insert(n, (s, score));
                    }
                }
                let mut scores: Vec<(u32, bool, usize, usize)> = Vec::new();
                for n in &left {
                    if found.contains_key(n) {
                        continue;
                    }
                    let to = &to_spans[n];
                    let Some(side) = &changes[*n].new else {
                        continue;
                    };
                    for s in &open {
                        self.host
                            .tick(1 + from_spans[s].counts.len() as u64 / 16)
                            .await?;
                        if !free(&sources[*s])
                            || !regular(side.mode)
                            || !regular(sources[*s].side.mode)
                        {
                            continue;
                        }
                        let score = similarity(&from_spans[s], to, options.threshold);
                        if score >= options.threshold {
                            let same = base_name(&sources[*s].side.path) == base_name(&side.path);
                            scores.push((score, same, *n, *s));
                        }
                    }
                }
                scores.sort_by_key(|a| std::cmp::Reverse((a.0, a.1)));
                // Renames first; a source can be copied from after that.
                for copies in [false, true] {
                    if copies && !options.copies {
                        break;
                    }
                    for (score, _, n, s) in &scores {
                        if found.contains_key(n) || (!copies && sources[*s].used) {
                            continue;
                        }
                        sources[*s].used = true;
                        found.insert(*n, (*s, *score));
                    }
                }
            }
        }
        if found.is_empty() {
            return Ok(changes);
        }
        // The last target of a deleted source is the rename, others copies.
        let mut last: HashMap<usize, usize> = HashMap::new();
        for n in &targets {
            if let Some((s, _)) = found.get(n) {
                last.insert(*s, *n);
            }
        }
        let gone: Vec<usize> = last.keys().filter_map(|s| sources[*s].change).collect();
        let mut out = Vec::new();
        for (n, change) in changes.into_iter().enumerate() {
            if let Some((s, score)) = found.get(&n) {
                let renamed = sources[*s].change.is_some() && last[s] == n;
                out.push(Change {
                    status: if renamed {
                        Status::Renamed
                    } else {
                        Status::Copied
                    },
                    old: Some(sources[*s].side.clone()),
                    new: change.new,
                    score: score * 100 / MAX_SCORE,
                });
            } else if !gone.contains(&n) {
                out.push(change);
            }
        }
        Ok(out)
    }
}

// ---- lines ----

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Whitespace {
    /// `-w`
    pub(crate) all: bool,
    /// `-b`
    pub(crate) amount: bool,
    pub(crate) at_eol: bool,
    pub(crate) cr_at_eol: bool,
    pub(crate) blank_lines: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum LineAlgorithm {
    #[default]
    Myers,
    Minimal,
    Histogram,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct LineOptions {
    pub(crate) whitespace: Whitespace,
    pub(crate) algorithm: LineAlgorithm,
    pub(crate) indent_heuristic: bool,
}

impl Default for LineOptions {
    fn default() -> Self {
        Self {
            whitespace: Whitespace::default(),
            algorithm: LineAlgorithm::Myers,
            indent_heuristic: true,
        }
    }
}

/// A run of changed lines: these of the old text became these of the new.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Edit {
    pub(crate) old: Range<usize>,
    pub(crate) new: Range<usize>,
}

/// Lines with their line ends.
pub(crate) fn split_lines(data: &[u8]) -> Vec<&[u8]> {
    data.split_inclusive(|b| *b == b'\n').collect()
}

fn is_space(b: u8) -> bool {
    b.is_ascii_whitespace() || b == 0x0b
}

fn line_key(line: &[u8], ws: Whitespace) -> Cow<'_, [u8]> {
    if ws.all {
        return Cow::Owned(line.iter().copied().filter(|b| !is_space(*b)).collect());
    }
    if ws.amount {
        let mut out = Vec::with_capacity(line.len());
        for part in line.split(|b| is_space(*b)).enumerate() {
            match part {
                (0, first) => out.extend_from_slice(first),
                (_, []) => {}
                (_, word) => {
                    out.push(b' ');
                    out.extend_from_slice(word);
                }
            }
        }
        return Cow::Owned(out);
    }
    if ws.at_eol {
        let end = line
            .iter()
            .rposition(|b| !is_space(*b))
            .map_or(0, |n| n + 1);
        return Cow::Borrowed(&line[..end]);
    }
    if ws.cr_at_eol {
        let end = line.strip_suffix(b"\n").unwrap_or(line);
        return Cow::Borrowed(end.strip_suffix(b"\r").unwrap_or(end));
    }
    Cow::Borrowed(line)
}

/// Lines as numbers: the same for lines that count as equal.
fn number_lines<'a>(
    lines: &[&'a [u8]],
    whitespace: Whitespace,
    numbers: &mut HashMap<Cow<'a, [u8]>, u32>,
) -> Vec<u32> {
    let one = |line: &&'a [u8]| {
        let next = numbers.len() as u32;
        *numbers.entry(line_key(line, whitespace)).or_insert(next)
    };
    lines.iter().map(one).collect()
}

/// The changed runs between two lists of lines, in order.
pub(crate) fn line_edits(old: &[&[u8]], new: &[&[u8]], options: LineOptions) -> Vec<Edit> {
    let mut numbers: HashMap<Cow<'_, [u8]>, u32> = HashMap::with_capacity(old.len());
    let a = number_lines(old, options.whitespace, &mut numbers);
    let b = number_lines(new, options.whitespace, &mut numbers);
    let kinds = numbers.len();
    let histogram = options.algorithm == LineAlgorithm::Histogram;
    let mut marks = if histogram {
        let (x, y): (Vec<_>, Vec<_>) = (
            a.iter().map(|n| Token(*n)).collect(),
            b.iter().map(|n| Token(*n)).collect(),
        );
        let mut diff = Diff::default();
        diff.compute_with(Algorithm::Histogram, &x, &y, kinds as u32);
        Marks {
            old: (0..a.len()).map(|n| diff.is_removed(n as u32)).collect(),
            new: (0..b.len()).map(|n| diff.is_added(n as u32)).collect(),
        }
    } else {
        myers(&a, &b, kinds, options.algorithm == LineAlgorithm::Minimal)
    };
    settle(
        &a,
        &b,
        kinds,
        &mut marks,
        options.indent_heuristic.then_some((old, new)),
        histogram,
    );
    let mut edits = Vec::new();
    let (mut x, mut y) = (0, 0);
    while x < a.len() || y < b.len() {
        let run =
            |marks: &[bool], from: usize| from + marks[from..].iter().take_while(|m| **m).count();
        let edit = Edit {
            old: x..run(&marks.old, x),
            new: y..run(&marks.new, y),
        };
        (x, y) = (edit.old.end + 1, edit.new.end + 1);
        if !edit.old.is_empty() || !edit.new.is_empty() {
            edits.push(edit);
        }
    }
    edits
}

/// Git's test: a NUL near the start.
pub(crate) fn is_binary(data: &[u8]) -> bool {
    data[..data.len().min(8000)].contains(&0)
}

pub(crate) fn entry_side(entry: &Entry) -> Side {
    Side::object(&entry.path, entry.mode, entry.oid)
}

/// Every file of a tree: path, mode, object.
pub(crate) async fn list_tree(repo: &Repo, tree: Oid, dir: &str) -> Res<Vec<Side>> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_string(), tree)];
    let mut held = Vec::new();
    while let Some((dir, oid)) = stack.pop() {
        let entries = repo.odb.tree(&oid).await?;
        held.push(repo.host.lease(entries.len() * 100)?);
        for entry in entries {
            let path = join(&dir, &entry.name);
            if entry.is_tree() {
                stack.push((path, entry.oid));
            } else {
                out.push(Side::object(&path, canonical_mode(entry.mode), entry.oid));
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edits(a: &str, b: &str, options: LineOptions) -> Vec<Edit> {
        line_edits(
            &split_lines(a.as_bytes()),
            &split_lines(b.as_bytes()),
            options,
        )
    }

    #[test]
    fn lines() {
        let e = edits("a\nb\nc\n", "a\nx\nc\n", LineOptions::default());
        assert_eq!(
            e,
            [Edit {
                old: 1..2,
                new: 1..2
            }]
        );
        assert!(edits("a\n", "a\n", LineOptions::default()).is_empty());
        // Without a line end it is another line.
        assert_eq!(edits("a", "a\n", LineOptions::default()).len(), 1);
        let all = LineOptions {
            whitespace: Whitespace {
                all: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(edits("a  b\n", " a b\n", all).is_empty());
        let amount = LineOptions {
            whitespace: Whitespace {
                amount: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(edits("a  b \n", "a b\n", amount).is_empty());
        assert_eq!(edits("ab\n", "a b\n", amount).len(), 1);
    }

    #[test]
    fn similarity_scores() {
        assert_eq!(parse_similarity("50%"), Some(30000));
        assert_eq!(parse_similarity("5"), Some(30000));
        assert_eq!(parse_similarity("100%"), Some(60000));
        assert_eq!(parse_similarity("x"), None);
        let a = spans(b"one\ntwo\nthree\nfour\n");
        let b = spans(b"one\ntwo\nthree\nfive\n");
        assert_eq!(similarity(&a, &a, 0), MAX_SCORE);
        assert_eq!(similarity(&a, &b, 0) * 100 / MAX_SCORE, 73);
    }
}
