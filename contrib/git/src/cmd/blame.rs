//! `blame` and `annotate`: which commit each line of a file comes from.
//!
//! Lines are passed from a commit to its parents as long as a parent has
//! them too. What no parent has stays with the commit. Work is kept as spans
//! of lines, so the cost follows the number of changes, not of lines.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use crate::args::{self, Parsed, Unknown};
use crate::date::{Format, Style, parse_loose};
use crate::diff::{
    Bytes, Change, Edit, LineAlgorithm, LineOptions, RenameOptions, Side, Source, Status,
    line_edits, list_tree, split_lines,
};
use crate::error::{GitError, Res, bail};
use crate::hash::{Oid, object_id};
use crate::index::{Entry, Index};
use crate::object::{Commit, Ident, MODE_GITLINK, MODE_TREE, zone_text};
use crate::pathspec::Pathspec;
use crate::pretty::{Mailmap, color_code, width};
use crate::repo::Repo;
use crate::revs::Walk;

use super::revargs::RevArgs;

const OPTIONS: &str = "incremental b root show-stats progress score-debug f|show-name \
    n|show-number p|porcelain line-porcelain c t l s e|show-email w diff-algorithm=! \
    ignore-rev= ignore-revs-file= color-lines color-by-age minimal! S= contents= C?! M?! L= \
    abbrev? reverse! date=! since=! after=! max-age=! first-parent! follow \
    find-copies-harder! indent-heuristic not! all! branches? tags? remotes? glob= exclude= \
    encoding=! children! no-mailmap!";

/// Some lines of the result, and where they are in the file of an origin.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    /// First line in the file that is blamed.
    at: usize,
    /// First line in the origin's file.
    from: usize,
    len: usize,
    /// Moved past an ignored commit by guess.
    ignored: bool,
    /// Added by an ignored commit.
    unblamable: bool,
}

impl Span {
    /// `len` lines of this one from its line `skip` on.
    fn part(&self, skip: usize, len: usize) -> Self {
        Self {
            at: self.at + skip,
            from: self.from + skip,
            len,
            ..*self
        }
    }
}

/// A file in a commit.
struct Origin {
    node: usize,
    path: String,
    oid: Oid,
    mode: u32,
    data: Option<Bytes>,
    prints: Option<Arc<Vec<Fingerprint>>>,
    spans: Vec<Span>,
    /// The same file one step earlier.
    previous: Option<usize>,
    guilty: bool,
}

struct Node {
    /// Zero for what is not committed yet.
    oid: Oid,
    commit: Commit,
    origins: Vec<usize>,
    boundary: bool,
    queued: bool,
}

/// A finished span with the file that it stays with.
type Blamed = (Span, usize);

struct Board<'a> {
    repo: &'a Repo,
    nodes: Vec<Node>,
    known: HashMap<Oid, usize>,
    origins: Vec<Origin>,
    queue: BinaryHeap<(i64, Reverse<usize>, usize)>,
    serial: usize,
    /// The index with the file as it is now, for what is not committed.
    index: Option<Index>,
    /// Commits inside the asked range, when there is one.
    inside: Option<HashSet<Oid>>,
    /// For `--reverse`: from a commit to those made on top of it.
    children: Option<HashMap<Oid, Vec<Oid>>>,
    grafts: HashMap<Oid, Vec<Oid>>,
    ignored: HashSet<Oid>,
    lines: LineOptions,
    first_parent: bool,
    follow: bool,
    show_root: bool,
    moves: Option<u64>,
    copies: Option<u64>,
    /// How many times `-C` was given.
    copy_level: usize,
    text: Bytes,
    /// Where each line of `text` starts, and its end.
    starts: Vec<usize>,
    done: Vec<Blamed>,
    read_blobs: usize,
    patches: usize,
    commits: usize,
}

fn starts_of(text: &[u8]) -> Vec<usize> {
    let mut out = vec![0];
    out.extend(split_lines(text).iter().scan(0, |at, l| {
        *at += l.len();
        Some(*at)
    }));
    out
}

impl Board<'_> {
    fn lines_of(&self, at: usize, len: usize) -> &[u8] {
        &self.text[self.starts[at]..self.starts[at + len]]
    }

    /// Moves and copies only count when enough letters moved.
    fn score(&self, span: &Span) -> u64 {
        1 + self
            .lines_of(span.at, span.len)
            .iter()
            .filter(|b| b.is_ascii_alphanumeric())
            .count() as u64
    }

    async fn node(&mut self, oid: Oid) -> Res<usize> {
        if let Some(n) = self.known.get(&oid) {
            return Ok(*n);
        }
        let mut commit = self.repo.commit(&oid).await?;
        if let Some(parents) = self.grafts.get(&oid) {
            commit.parents = parents.clone();
        }
        let n = self.nodes.len();
        self.nodes.push(Node {
            oid,
            commit,
            origins: Vec::new(),
            boundary: false,
            queued: false,
        });
        self.known.insert(oid, n);
        Ok(n)
    }

    fn origin(&mut self, node: usize, path: &str, oid: Oid, mode: u32) -> usize {
        let known = self.nodes[node]
            .origins
            .iter()
            .find(|o| self.origins[**o].path == path);
        if let Some(known) = known {
            return *known;
        }
        let n = self.origins.len();
        self.origins.push(Origin {
            node,
            path: path.into(),
            oid,
            mode,
            data: None,
            prints: None,
            spans: Vec::new(),
            previous: None,
            guilty: false,
        });
        self.nodes[node].origins.push(n);
        n
    }

    async fn data(&mut self, origin: usize) -> Res<Bytes> {
        if let Some(data) = &self.origins[origin].data {
            return Ok(data.clone());
        }
        let data = Arc::new(
            self.repo
                .odb
                .blob(&self.origins[origin].oid)
                .await?
                .data
                .clone(),
        );
        self.read_blobs += 1;
        self.origins[origin].data = Some(data.clone());
        Ok(data)
    }

    async fn prints(&mut self, origin: usize) -> Res<Arc<Vec<Fingerprint>>> {
        if let Some(prints) = &self.origins[origin].prints {
            return Ok(prints.clone());
        }
        let data = self.data(origin).await?;
        self.repo.host.tick(1 + data.len() as u64 / 16).await?;
        let prints = Arc::new(
            split_lines(&data)
                .into_iter()
                .map(Fingerprint::of)
                .collect::<Vec<_>>(),
        );
        self.origins[origin].prints = Some(prints.clone());
        Ok(prints)
    }

    fn enqueue(&mut self, node: usize) {
        if !self.nodes[node].queued {
            self.nodes[node].queued = true;
            let time = self.nodes[node].commit.committer.time;
            let key = if self.children.is_some() {
                time.saturating_neg()
            } else {
                time
            };
            self.queue.push((key, Reverse(self.serial), node));
            self.serial += 1;
        }
    }

    fn give(&mut self, origin: usize, spans: Vec<Span>) {
        if spans.is_empty() {
            return;
        }
        let own = &mut self.origins[origin].spans;
        own.extend(spans);
        own.sort_by_key(|s| s.from);
        self.enqueue(self.origins[origin].node);
    }

    /// The commits that lines of this one can come from.
    fn sources(&self, node: usize) -> Vec<Oid> {
        let node = &self.nodes[node];
        if let Some(children) = &self.children {
            return children.get(&node.oid).cloned().unwrap_or_default();
        }
        let count = if self.first_parent { 1 } else { usize::MAX };
        node.commit.parents.iter().take(count).copied().collect()
    }

    /// Changes from a commit to the one that has `origin`.
    async fn changes(&self, from: usize, origin: usize) -> Res<Vec<Change>> {
        let from = Some(self.nodes[from].commit.tree);
        let to = &self.nodes[self.origins[origin].node];
        let all = Pathspec::default();
        if !to.oid.is_zero() {
            return self.repo.diff_trees(from, Some(to.commit.tree), &all).await;
        }
        let Some(index) = &self.index else {
            return Ok(Vec::new());
        };
        let mut changes = self.repo.diff_tree_index(from, index, &all).await?;
        for side in changes.iter_mut().filter_map(|c| c.new.as_mut()) {
            if side.path == self.origins[origin].path
                && let Some(data) = &self.origins[origin].data
            {
                side.source = Source::Memory(data.clone());
            }
        }
        Ok(changes)
    }

    async fn same_path(&mut self, node: usize, origin: usize) -> Res<Option<usize>> {
        let (path, mode) = (self.origins[origin].path.clone(), self.origins[origin].mode);
        let tree = self.nodes[node].commit.tree;
        Ok(match self.repo.lookup(tree, &path).await? {
            // A file that became a link is not the same file.
            Some((was, oid)) if was & 0o170000 == mode & 0o170000 => {
                Some(self.origin(node, &path, oid, was))
            }
            _ => None,
        })
    }

    async fn renamed(&mut self, node: usize, origin: usize) -> Res<Option<usize>> {
        let path = self.origins[origin].path.clone();
        let mut changes = self.changes(node, origin).await?;
        changes.retain(|c| match c.status {
            Status::Added => c.path() == path,
            status => status == Status::Deleted,
        });
        if !changes.iter().any(|c| c.status == Status::Added) {
            return Ok(None);
        }
        let changes = self
            .repo
            .find_renames(changes, RenameOptions::default(), &[])
            .await?;
        let found = changes
            .into_iter()
            .find(|c| c.status == Status::Renamed && c.path() == path);
        Ok(found
            .and_then(|c| c.old)
            .map(|old| self.origin(node, &old.path, old.oid, old.mode)))
    }

    /// Give the parent all lines that it has too.
    async fn pass(&mut self, origin: usize, parent: usize, guess: bool) -> Res<()> {
        let (new, old) = (self.data(origin).await?, self.data(parent).await?);
        let (new_lines, old_lines) = (split_lines(&new), split_lines(&old));
        self.repo
            .host
            .tick(1 + (new_lines.len() + old_lines.len()) as u64 / 16)
            .await?;
        self.patches += 1;
        let edits = line_edits(&old_lines, &new_lines, self.lines);
        let mut guesses: HashMap<usize, Vec<Option<usize>>> = HashMap::new();
        let mut kept = Vec::new();
        let mut given = Vec::new();
        for span in std::mem::take(&mut self.origins[origin].spans) {
            let end = span.from + span.len;
            let mut at = span.from;
            let mut next = edits.partition_point(|e| e.new.end <= at);
            while at < end {
                let edit = edits.get(next);
                // Lines before the next edit are in both files.
                let same = edit.map_or(end, |e| e.new.start.clamp(at, end));
                if same > at {
                    let mut part = span.part(at - span.from, same - at);
                    part.from = match next.checked_sub(1).map(|n| &edits[n]) {
                        Some(e) => at - e.new.end + e.old.end,
                        None => at,
                    };
                    given.push(part);
                    at = same;
                }
                let Some(edit) = edit.filter(|_| at < end) else {
                    continue;
                };
                let stop = edit.new.end.min(end);
                if stop > at {
                    if guess {
                        if !guesses.contains_key(&next) {
                            guesses.insert(next, self.guess(origin, parent, edit).await?);
                        }
                        for n in at..stop {
                            let mut line = span.part(n - span.from, 1);
                            match guesses[&next][n - edit.new.start] {
                                Some(from) => {
                                    line.from = from;
                                    line.ignored = true;
                                    push_line(&mut given, line);
                                }
                                None => {
                                    line.unblamable = true;
                                    push_line(&mut kept, line);
                                }
                            }
                        }
                    } else {
                        kept.push(span.part(at - span.from, stop - at));
                    }
                    at = stop;
                }
                next += 1;
            }
        }
        self.origins[origin].spans = kept;
        self.give(parent, given);
        Ok(())
    }

    /// For the new lines of an edit in an ignored commit: the lines of the
    /// parent that they were most likely made from.
    async fn guess(
        &mut self,
        origin: usize,
        parent: usize,
        edit: &Edit,
    ) -> Res<Vec<Option<usize>>> {
        let (old, new) = (self.prints(parent).await?, self.prints(origin).await?);
        self.repo.host.tick(1 + 21 * edit.new.len() as u64).await?;
        let mut out = match_lines(&old[edit.old.clone()], &new[edit.new.clone()]);
        for (n, found) in out.iter_mut().enumerate() {
            if let Some(line) = found {
                *line += edit.old.start;
                continue;
            }
            // Then any line of the file, the nearest of the most similar.
            self.repo.host.tick(1 + old.len() as u64 / 8).await?;
            let own = edit.new.start + n;
            let mut best = 10;
            for (m, print) in old.iter().enumerate() {
                let score = new[own].similarity(print);
                let nearer = found.is_none_or(|f| f.abs_diff(own) >= m.abs_diff(own));
                if score > best || (score == best && nearer) {
                    best = score;
                    *found = Some(m);
                }
            }
        }
        Ok(out)
    }

    /// The best run of lines of a span that `origin` has too: the parts
    /// before, in it, and after.
    async fn find_run(&mut self, span: &Span, origin: usize) -> Res<Option<Run>> {
        let data = self.data(origin).await?;
        let old = split_lines(&data);
        let new = split_lines(self.lines_of(span.at, span.len));
        self.repo
            .host
            .tick(1 + (old.len() + new.len()) as u64 / 16)
            .await?;
        let mut best: Option<Run> = None;
        let mut from = (0, 0);
        let edits = line_edits(&old, &new, self.lines);
        let ends = edits.iter().map(|e| (e.new.start, e.old.end, e.new.end));
        for (stop, old_end, new_end) in ends.chain([(span.len, 0, 0)]) {
            if from.1 < stop {
                let mut part = span.part(from.1, stop - from.1);
                part.from = from.0;
                let score = self.score(&part);
                if best.as_ref().is_none_or(|b| score >= b.score) {
                    best = Some(Run {
                        origin,
                        lines: from.1..stop,
                        part,
                        score,
                    });
                }
            }
            from = (old_end, new_end);
        }
        Ok(best)
    }

    fn small(&self, spans: &mut Vec<Span>, small: &mut Vec<Span>, least: u64) {
        let (few, enough) = spans.iter().partition(|s| self.score(s) <= least);
        *spans = enough;
        small.extend::<Vec<Span>>(few);
    }

    /// Give away the runs found in other places. What stays before and after
    /// a run is looked at again.
    async fn search(
        &mut self,
        origin: usize,
        places: &[usize],
        least: u64,
        small: &mut Vec<Span>,
        given: &mut Vec<Blamed>,
    ) -> Res<()> {
        let mut todo = std::mem::take(&mut self.origins[origin].spans);
        let mut left = Vec::new();
        while !todo.is_empty() {
            let mut best: Vec<Option<Run>> = todo.iter().map(|_| None).collect();
            for place in places {
                for (span, best) in todo.iter().zip(&mut best) {
                    if let Some(run) = self.find_run(span, *place).await?
                        && best.as_ref().is_none_or(|b| run.score >= b.score)
                    {
                        *best = Some(run);
                    }
                }
                if places.len() > 1 {
                    self.origins[*place].data = None;
                }
            }
            let mut again = Vec::new();
            for (span, run) in todo.iter().zip(best) {
                let Some(run) = run.filter(|r| r.score > least) else {
                    left.push(*span);
                    continue;
                };
                given.push((run.part, run.origin));
                for rest in [0..run.lines.start, run.lines.end..span.len] {
                    if !rest.is_empty() {
                        again.push(span.part(rest.start, rest.len()));
                    }
                }
            }
            self.small(&mut again, small, least);
            todo = again;
        }
        left.sort_by_key(|s| s.from);
        self.origins[origin].spans = left;
        Ok(())
    }

    /// Pass the lines of a file on to the commits before.
    async fn dig(&mut self, origin: usize) -> Res<()> {
        let node = self.origins[origin].node;
        let mut parents = Vec::new();
        for oid in self.sources(node) {
            // Objects that are not here end the search.
            if self.repo.odb.contains(&oid).await? {
                parents.push(self.node(oid).await?);
            }
        }
        if parents.is_empty() {
            return Ok(());
        }
        let mut found: Vec<Option<usize>> = vec![None; parents.len()];
        for by_name in [true, false] {
            if !by_name && !self.follow {
                break;
            }
            for (n, parent) in parents.iter().enumerate() {
                if found[n].is_some() {
                    continue;
                }
                let at = match by_name {
                    true => self.same_path(*parent, origin).await?,
                    false => self.renamed(*parent, origin).await?,
                };
                let Some(at) = at else {
                    continue;
                };
                let oid = self.origins[at].oid;
                if oid == self.origins[origin].oid {
                    // Nothing changed: all of it.
                    let spans = std::mem::take(&mut self.origins[origin].spans);
                    if self.origins[at].data.is_none() {
                        self.origins[at].data = self.origins[origin].data.take();
                    }
                    self.give(at, spans);
                    return Ok(());
                }
                if !found[..n]
                    .iter()
                    .flatten()
                    .any(|o| self.origins[*o].oid == oid)
                {
                    found[n] = Some(at);
                }
            }
        }
        self.commits += 1;
        let known: Vec<usize> = found.iter().flatten().copied().collect();
        if self.origins[origin].previous.is_none() {
            self.origins[origin].previous = known.first().copied();
        }
        let ignored = self.ignored.contains(&self.nodes[node].oid);
        for guess in [false, true] {
            if guess && !ignored {
                break;
            }
            for at in &known {
                if self.origins[origin].spans.is_empty() {
                    return Ok(());
                }
                self.pass(origin, *at, guess).await?;
            }
        }
        if self.origins[origin].spans.is_empty() {
            return Ok(());
        }
        let mut small = Vec::new();
        let mut given = Vec::new();
        if let Some(least) = self.moves {
            let mut spans = std::mem::take(&mut self.origins[origin].spans);
            self.small(&mut spans, &mut small, least);
            self.origins[origin].spans = spans;
            for at in &known {
                self.search(origin, &[*at], least, &mut small, &mut given)
                    .await?;
            }
        }
        if let Some(least) = self.copies {
            let mut spans = std::mem::take(&mut self.origins[origin].spans);
            if self.moves.is_some_and(|m| m > least) {
                spans.append(&mut small);
                spans.sort_by_key(|s| s.from);
            }
            self.small(&mut spans, &mut small, least);
            self.origins[origin].spans = spans;
            for (parent, at) in parents.iter().zip(&found) {
                if self.origins[origin].spans.is_empty() {
                    break;
                }
                let places = self.places(origin, *parent, *at).await?;
                self.search(origin, &places, least, &mut small, &mut given)
                    .await?;
            }
        }
        for (span, to) in given {
            self.give(to, vec![span]);
        }
        small.append(&mut self.origins[origin].spans);
        self.origins[origin].spans = small;
        Ok(())
    }

    /// Other files of a parent that lines may be copied from.
    async fn places(
        &mut self,
        origin: usize,
        parent: usize,
        same: Option<usize>,
    ) -> Res<Vec<usize>> {
        let skip = same.map(|o| self.origins[o].path.clone());
        let new_file = skip.as_ref() != Some(&self.origins[origin].path);
        let files: Vec<Side> = if self.copy_level > 2 || (self.copy_level > 1 && new_file) {
            let mut files = list_tree(self.repo, self.nodes[parent].commit.tree, "").await?;
            files.sort_by(|a, b| a.path.cmp(&b.path));
            files
        } else {
            self.changes(parent, origin)
                .await?
                .into_iter()
                .filter_map(|c| c.old)
                .collect()
        };
        Ok(files
            .into_iter()
            .filter(|f| {
                f.mode != MODE_GITLINK && f.mode != MODE_TREE && Some(&f.path) != skip.as_ref()
            })
            .map(|f| self.origin(parent, &f.path, f.oid, f.mode))
            .collect())
    }

    async fn run(&mut self, mut report: Option<&mut Report<'_>>) -> Res<()> {
        while let Some((_, _, node)) = self.queue.pop() {
            let mut at = 0;
            while let Some(origin) = self.nodes[node].origins.get(at).copied() {
                if self.origins[origin].spans.is_empty() {
                    at += 1;
                    continue;
                }
                self.repo.host.tick(1).await?;
                let oid = self.nodes[node].oid;
                let inside = oid.is_zero() || self.inside.as_ref().is_none_or(|i| i.contains(&oid));
                if inside || self.children.is_some() {
                    self.dig(origin).await?;
                }
                let root = self.nodes[node].commit.parents.is_empty() && !self.show_root;
                self.nodes[node].boundary |= !inside || root;
                let own = &mut self.origins[origin];
                own.data = None;
                own.prints = None;
                let spans = std::mem::take(&mut own.spans);
                own.guilty |= !spans.is_empty();
                if let Some(report) = &mut report {
                    for span in &spans {
                        report.incremental(self, span, origin).await?;
                    }
                }
                self.done.extend(spans.into_iter().map(|s| (s, origin)));
                at = 0;
            }
            self.nodes[node].queued = false;
        }
        Ok(())
    }

    /// The result in the order of the file, runs joined.
    fn finish(&mut self) {
        self.done.sort_by_key(|(s, _)| s.at);
        let mut out: Vec<Blamed> = Vec::with_capacity(self.done.len());
        for (span, origin) in self.done.drain(..) {
            if let Some((last, from)) = out.last_mut()
                && *from == origin
                && last.part(last.len, span.len) == span
            {
                last.len += span.len;
                continue;
            }
            out.push((span, origin));
        }
        self.done = out;
    }
}

fn push_line(spans: &mut Vec<Span>, line: Span) {
    match spans.last_mut() {
        Some(last) if last.part(last.len, 1) == line => last.len += 1,
        _ => spans.push(line),
    }
}

/// Lines of a span found in another place.
struct Run {
    origin: usize,
    /// Which lines of the span.
    lines: Range<usize>,
    part: Span,
    score: u64,
}

// ---- which line became which ----

/// How often each pair of neighbouring characters is in a line. Case and the
/// kind of white space do not count.
#[derive(Clone, Debug)]
struct Fingerprint(Vec<(u16, u32)>);

impl Fingerprint {
    fn of(line: &[u8]) -> Self {
        let plain = |b: &u8| {
            if b.is_ascii_whitespace() || *b == 0x0b {
                0
            } else {
                b.to_ascii_lowercase()
            }
        };
        let mut last = 0;
        let mut pairs: Vec<u16> = Vec::with_capacity(line.len() + 1);
        for b in line.iter().map(plain).chain([0]) {
            let pair = u16::from_be_bytes([last, b]);
            last = b;
            if pair != 0 {
                pairs.push(pair);
            }
        }
        pairs.sort_unstable();
        Self(
            pairs
                .chunk_by(|a, b| a == b)
                .map(|c| (c[0], c.len() as u32))
                .collect(),
        )
    }

    /// How many pairs both have.
    fn similarity(&self, other: &Self) -> u64 {
        let mut total = 0;
        let mut rest = &other.0[..];
        for (pair, count) in &self.0 {
            let skip = rest.partition_point(|(p, _)| p < pair);
            rest = &rest[skip..];
            if let Some((p, n)) = rest.first()
                && p == pair
            {
                total += u64::from(*n.min(count));
            }
        }
        total
    }

    fn take_away(&mut self, other: &Self) {
        for (pair, count) in &mut self.0 {
            if let Ok(n) = other.0.binary_search_by_key(pair, |(p, _)| *p) {
                *count = count.saturating_sub(other.0[n].1);
            }
        }
        self.0.retain(|(_, n)| *n > 0);
    }
}

/// How far from its place, scaled to the size of the edit, a line can move.
const REACH: usize = 10;

#[derive(Clone, Copy)]
struct Match {
    best: usize,
    second: usize,
    /// Higher when no other line is nearly as good.
    certainty: i64,
}

/// Pair new lines with old ones, in order, the surest pairs first. Each pair
/// splits the rest in two halves that cannot cross it.
fn match_lines(old: &[Fingerprint], new: &[Fingerprint]) -> Vec<Option<usize>> {
    let mut out = vec![None; new.len()];
    if old.is_empty() {
        return out;
    }
    let mut old = old.to_vec();
    let reach = REACH.min(old.len() - 1);
    let place = |n: usize| (2 * n + 1) * old.len() / (2 * new.len());
    let places: Vec<usize> = (0..new.len()).map(place).collect();
    // `None`: to be computed. A line with no match at all stays so.
    let mut known: Vec<Option<Option<Match>>> = vec![None; new.len()];
    let mut todo = vec![(0..old.len(), 0..new.len())];
    while let Some((from, lines)) = todo.pop() {
        let mut surest: Option<(i64, usize)> = None;
        for n in lines.clone() {
            let found = *known[n].get_or_insert_with(|| {
                let window = places[n].saturating_sub(reach).max(from.start)
                    ..(places[n] + reach + 1).min(from.end);
                let (mut best, mut second) = ((0, from.start), (0, from.start));
                for m in window {
                    // Of equally similar lines the nearest.
                    let score =
                        new[n].similarity(&old[m]) as i64 * (1000 - places[n].abs_diff(m) as i64);
                    if score > best.0 {
                        second = best;
                        best = (score, m);
                    } else if score > second.0 {
                        second = (score, m);
                    }
                }
                (best.0 > 0).then_some(Match {
                    best: best.1,
                    second: second.1,
                    certainty: 2 * best.0 - second.0,
                })
            });
            if let Some(found) = found
                && surest.is_none_or(|(c, _)| found.certainty > c)
            {
                surest = Some((found.certainty, n));
            }
        }
        let Some((_, line)) = surest else {
            continue;
        };
        let Some(Some(found)) = known[line] else {
            continue;
        };
        let to = found.best;
        out[line] = Some(to);
        // What this line used can't be matched again.
        old[to].take_away(&new[line]);
        for n in lines.clone() {
            let Some(Some(other)) = known[n] else {
                continue;
            };
            let crosses = match n < line {
                true => other.best >= to || other.second >= to,
                false => other.best <= to || other.second <= to,
            };
            if n != line && crosses {
                known[n] = None;
            }
        }
        if line + 1 < lines.end {
            todo.push((to..from.end, line + 1..lines.end));
        }
        if lines.start < line {
            todo.push((from.start..to + 1, lines.start..line));
        }
    }
    out
}

// ---- output ----

struct Report<'a> {
    mailmap: Mailmap,
    /// Commits whose details were printed.
    shown: HashSet<usize>,
    date: Format,
    blank_boundary: bool,
    mark_ignored: bool,
    mark_unblamable: bool,
    annotate: bool,
    given: &'a Parsed,
}

impl Report<'_> {
    fn person(&self, who: &Ident, email: bool) -> String {
        let who = self.mailmap.map(who);
        if email {
            format!("<{}>", who.email)
        } else {
            who.name
        }
    }

    fn details(&self, board: &Board<'_>, node: usize) -> String {
        let node = &board.nodes[node];
        let mut out = String::new();
        for (role, who) in [
            ("author", &node.commit.author),
            ("committer", &node.commit.committer),
        ] {
            let mapped = self.mailmap.map(who);
            out.push_str(&format!(
                "{role} {}\n{role}-mail <{}>\n{role}-time {}\n{role}-tz {}\n",
                mapped.name,
                mapped.email,
                who.time,
                zone_text(who.zone)
            ));
        }
        let summary = node
            .commit
            .message
            .trim_start_matches('\n')
            .lines()
            .next()
            .unwrap_or("");
        match summary {
            "" => out.push_str(&format!("summary ({})\n", node.oid)),
            text => out.push_str(&format!("summary {text}\n")),
        }
        if node.boundary {
            out.push_str("boundary\n");
        }
        out
    }

    fn file_name(&self, board: &Board<'_>, origin: usize) -> String {
        let origin = &board.origins[origin];
        let mut out = String::new();
        if let Some(previous) = origin.previous {
            let previous = &board.origins[previous];
            let oid = board.nodes[previous.node].oid;
            out.push_str(&format!(
                "previous {oid} {}\n",
                board.repo.quote(&previous.path)
            ));
        }
        out.push_str(&format!("filename {}\n", board.repo.quote(&origin.path)));
        out
    }

    async fn incremental(&mut self, board: &Board<'_>, span: &Span, origin: usize) -> Res<()> {
        let node = board.origins[origin].node;
        let oid = board.nodes[node].oid;
        let mut out = format!("{oid} {} {} {}\n", span.from + 1, span.at + 1, span.len);
        if self.shown.insert(node) {
            out.push_str(&self.details(board, node));
        }
        out.push_str(&self.file_name(board, origin));
        board.repo.host.out(out).await
    }

    async fn porcelain(&mut self, board: &Board<'_>, every_line: bool) -> Res<()> {
        for (span, origin) in &board.done {
            let node = board.origins[*origin].node;
            let oid = board.nodes[node].oid;
            let guilty = board.nodes[node]
                .origins
                .iter()
                .filter(|o| board.origins[**o].guilty)
                .count();
            for n in 0..span.len {
                let mut out = format!("{oid} {} {}", span.from + n + 1, span.at + n + 1);
                if n == 0 {
                    out.push_str(&format!(" {}", span.len));
                }
                out.push('\n');
                if n == 0 || every_line {
                    let first = self.shown.insert(node) || every_line;
                    if first {
                        out.push_str(&self.details(board, node));
                    }
                    if first || guilty > 1 {
                        out.push_str(&self.file_name(board, *origin));
                    }
                }
                if self.mark_unblamable && span.unblamable {
                    out.push_str("unblamable\n");
                }
                if self.mark_ignored && span.ignored {
                    out.push_str("ignored\n");
                }
                let mut out = out.into_bytes();
                out.push(b'\t');
                push_text(&mut out, board.lines_of(span.at + n, 1));
                board.repo.host.out(out).await?;
            }
        }
        Ok(())
    }

    fn marks(&self, board: &Board<'_>, span: &Span, origin: usize) -> String {
        let mut out = String::new();
        if board.nodes[board.origins[origin].node].boundary
            && !self.blank_boundary
            && !self.annotate
        {
            out.push('^');
        }
        if self.mark_unblamable && span.unblamable {
            out.push('*');
        }
        if self.mark_ignored && span.ignored {
            out.push('?');
        }
        out
    }

    fn time(&self, board: &Board<'_>, who: &Ident, wide: usize) -> String {
        if self.given.has("t") {
            return format!("{} {}", who.time, zone_text(who.zone));
        }
        let text = self.date.show(board.repo, who.time, who.zone);
        let pad = wide.saturating_sub(width(&text));
        text + &" ".repeat(pad)
    }

    async fn table(&self, board: &Board<'_>, colors: Colors) -> Res<()> {
        let repo = board.repo;
        let given = self.given;
        let email = given
            .flag("show-email")
            .unwrap_or(repo.config.bool("blame.showemail") == Some(true));
        let node_of = |origin: usize| &board.nodes[board.origins[origin].node];
        let auto = given.flag("abbrev") != Some(false) && given.value("abbrev").is_none();
        let mut digits = match given.value("abbrev") {
            Some(text) => match text.parse::<usize>() {
                Ok(0) => 40,
                Ok(n) => n.clamp(4, 40),
                Err(_) => {
                    return Err(GitError::error(
                        129,
                        "option `abbrev' expects a numerical value",
                    ));
                }
            },
            None if !auto => 40,
            None => 0,
        };
        let mut marks = 0;
        let mut files = given.has("show-name");
        let mut seen = HashSet::new();
        let (mut wide_name, mut wide_file) = (0, 0);
        let (mut last_from, mut last_at, mut top_score) = (0, 0, 0);
        for (span, origin) in &board.done {
            let node = node_of(*origin);
            marks = marks.max(self.marks(board, span, *origin).len());
            if seen.insert(board.origins[*origin].node) {
                if auto {
                    digits = digits.max(repo.short(&node.oid).await?.len());
                }
                wide_name = wide_name.max(width(&self.person(&node.commit.author, email)));
            }
            files |= board.origins[*origin].path != board.origins[0].path;
            wide_file = wide_file.max(board.origins[*origin].path.len());
            last_from = last_from.max(span.from + span.len);
            last_at = last_at.max(span.at + span.len);
            if given.has("score-debug") {
                top_score = top_score.max(board.score(span));
            }
        }
        if digits < 40 {
            digits = (digits + marks).min(40);
        }
        let wide_date = date_width(repo, &self.date);
        let count = |n: usize| n.to_string().len();
        let (wide_from, wide_at, wide_score) = (
            count(last_from),
            count(last_at),
            top_score.to_string().len(),
        );
        let long = given.has("l");
        let mut before = None;
        for (span, origin) in &board.done {
            let node = node_of(*origin);
            let who = &node.commit.author;
            let name = self.person(who, email);
            let time = self.time(board, who, wide_date);
            let marks = self.marks(board, span, *origin);
            let blank = node.boundary && self.blank_boundary;
            let hex = if blank {
                " ".repeat(40)
            } else {
                node.oid.hex()
            };
            let len = if long { 40 } else { digits };
            let age = colors.by_age.as_ref().and_then(|steps| {
                steps
                    .iter()
                    .find(|(_, until)| who.time <= *until)
                    .map(|(c, _)| c.as_str())
            });
            for n in 0..span.len {
                let mut color = age;
                if let Some(repeated) = &colors.repeated
                    && (n > 0 || before == Some(node.oid))
                {
                    color = Some(repeated);
                }
                let mut out = String::from(color.unwrap_or(""));
                out.push_str(&marks);
                out.push_str(&hex[..len - marks.len()]);
                let line = span.at + n + 1;
                if self.annotate {
                    out.push_str(&format!("\t({name:>10}\t{time:>10}\t{line})"));
                } else {
                    if given.has("score-debug") {
                        let uses = board.done.iter().filter(|(_, o)| o == origin).count();
                        out.push_str(&format!(" {:>wide_score$} {uses:02}", board.score(span)));
                    }
                    if files {
                        out.push_str(&format!(" {:<wide_file$}", board.origins[*origin].path));
                    }
                    if given.has("show-number") {
                        out.push_str(&format!(" {:>wide_from$}", span.from + n + 1));
                    }
                    if !given.has("s") {
                        let pad = " ".repeat(wide_name - width(&name));
                        out.push_str(&format!(" ({name}{pad} {time:>10}"));
                    }
                    out.push_str(&format!(" {line:>wide_at$}) "));
                }
                if color.is_some() {
                    out.push_str("\x1b[m");
                }
                let mut out = out.into_bytes();
                push_text(&mut out, board.lines_of(span.at + n, 1));
                repo.host.out(out).await?;
            }
            before = Some(node.oid);
        }
        Ok(())
    }
}

fn push_text(out: &mut Vec<u8>, line: &[u8]) {
    out.extend_from_slice(line);
    if !line.ends_with(b"\n") {
        out.push(b'\n');
    }
}

/// The room that dates in this format take.
fn date_width(repo: &Repo, date: &Format) -> usize {
    match &date.style {
        Style::Rfc => "Thu, 19 Oct 2006 16:00:04 -0700".len(),
        Style::IsoStrict => "2006-10-19T16:00:04-07:00".len(),
        Style::Iso => "2006-10-19 16:00:04 -0700".len(),
        Style::Raw => "1161298804 -0700".len(),
        Style::Unix => "1161298804".len(),
        Style::Short => "2006-10-19".len(),
        Style::Relative => "4 years, 11 months ago".len(),
        Style::Human => "Thu Oct 19 16:00".len(),
        Style::Default => "Thu Oct 19 16:00:04 2006 -0700".len(),
        Style::Format(_) => date.show(repo, 0, 0).len(),
    }
}

#[derive(Default)]
struct Colors {
    repeated: Option<String>,
    /// Colors up to a time, oldest first.
    by_age: Option<Vec<(String, i64)>>,
}

impl Colors {
    async fn read(repo: &Repo, given: &Parsed) -> Res<Self> {
        let conf = |key: &str| repo.config.get(key);
        let (mut lines, mut age) = (given.has("color-lines"), given.has("color-by-age"));
        if !lines && !age {
            for mode in repo.config.all("blame.coloring") {
                match mode {
                    "repeatedLines" => lines = true,
                    "highlightRecent" => age = true,
                    "none" => (lines, age) = (false, false),
                    _ => {
                        repo.host
                            .err(format!(
                                "warning: invalid value for 'blame.coloring': '{mode}'\n"
                            ))
                            .await?
                    }
                }
            }
        }
        let mut out = Self::default();
        if lines {
            let own = match conf("color.blame.repeatedlines") {
                Some(text) if color_code(text).is_none() => {
                    repo.host
                        .err(format!(
                            "warning: invalid value for 'color.blame.repeatedLines': '{text}'\n"
                        ))
                        .await?;
                    None
                }
                text => text.and_then(color_code),
            };
            out.repeated = Some(own.unwrap_or_else(|| "\x1b[36m".into()));
        }
        if age {
            let text = conf("color.blame.highlightrecent")
                .unwrap_or("blue,12 month ago,white,1 month ago,red");
            let parts: Vec<&str> = text.split(',').collect();
            if parts.len().is_multiple_of(2) {
                bail!("must end with a color");
            }
            let mut steps = Vec::new();
            for pair in parts.chunks(2) {
                let Some(color) = color_code(pair[0]) else {
                    bail!("expecting a color: {}", pair[0]);
                };
                steps.push((
                    color,
                    pair.get(1).map_or(i64::MAX, |t| parse_loose(repo, t).0),
                ));
            }
            out.by_age = Some(steps);
        }
        Ok(out)
    }
}

// ---- -L ----

/// The number at the start, as `strtol` reads it.
fn leading_number(text: &str) -> Option<(i64, &str)> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let len = text.len() - digits.len() + end;
    Some((text[..len].parse().unwrap_or(i64::MAX), &text[len..]))
}

/// The end of a pattern: the first `stop` with no `\` before it.
fn pattern_end(text: &str, stop: char) -> Option<usize> {
    let mut escaped = false;
    for (n, c) in text.char_indices() {
        if c == stop && !escaped {
            return Some(n);
        }
        escaped = c == '\\' && !escaped;
    }
    None
}

struct Ranges<'a> {
    lines: Vec<&'a [u8]>,
    finder: crate::patch::Finder,
}

impl Ranges<'_> {
    fn regex(text: &str) -> Res<regex::bytes::Regex> {
        let pattern = super::grep::translate(text, "basic-regexp");
        regex::bytes::RegexBuilder::new(&pattern)
            .size_limit(2 << 20)
            .build()
            .map_err(|e| GitError::fatal(format!("-L parameter '{text}': {e}")))
    }

    /// One end of a range. `begin` is where the other one ended, or for the
    /// first end minus the line to search from.
    fn place<'t>(&self, spec: &'t str, begin: i64) -> Res<(i64, &'t str)> {
        let relative = spec.starts_with(['+', '-']);
        if let Some((n, rest)) = leading_number(spec) {
            if begin >= 1 && relative {
                return match n {
                    0 => Err(GitError::fatal("-L invalid empty range")),
                    1.. => Ok((begin.saturating_add(n) - 2, rest)),
                    _ => Ok((begin.saturating_add(n).max(1), rest)),
                };
            }
            if n <= 0 {
                bail!("-L invalid line number: {n}");
            }
            return Ok((n, rest));
        }
        let (mut spec, mut from) = (spec, begin.abs());
        if begin < 0
            && let Some(rest) = spec.strip_prefix('^')
        {
            (spec, from) = (rest, 1);
        }
        let Some(text) = spec.strip_prefix('/') else {
            return Ok((0, spec));
        };
        let Some(end) = pattern_end(text, '/') else {
            return Ok((0, spec));
        };
        let text_only = &text[..end];
        let regex = Self::regex(text_only)?;
        let first = usize::try_from(from - 1).unwrap_or(0).min(self.lines.len());
        match (first..self.lines.len()).find(|n| regex.is_match(chomp(self.lines[*n]))) {
            Some(n) => Ok((n as i64 + 1, &text[end + 1..])),
            None => bail!("-L parameter '{text_only}' starting at line {from}: No match"),
        }
    }

    /// `None`: not a range at all.
    fn read(&self, spec: &str, anchor: usize) -> Res<Option<(usize, usize)>> {
        let total = self.lines.len();
        let mut anchor = anchor.clamp(1, total + 1);
        let function = spec
            .strip_prefix("^:")
            .inspect(|_| anchor = 1)
            .or_else(|| spec.strip_prefix(':'));
        if let Some(name) = function {
            if name.is_empty() || pattern_end(name, ':').is_some() {
                return Ok(None);
            }
            let regex = Self::regex(name)?;
            let heads = |n: &usize| self.finder.find(self.lines[*n]).is_some();
            let start = (anchor - 1..total)
                .filter(|n| regex.is_match(chomp(self.lines[*n])))
                .find(heads);
            let Some(start) = start else {
                bail!("-L parameter '{name}' starting at line {anchor}: no match");
            };
            let end = (start + 1..total).find(heads).unwrap_or(total);
            return Ok(Some((start + 1, end)));
        }
        let (mut begin, mut rest) = self.place(spec, -(anchor as i64))?;
        let mut end = 0;
        if let Some(second) = rest.strip_prefix(',') {
            (end, rest) = self.place(second, begin + 1)?;
        }
        if !rest.is_empty() {
            return Ok(None);
        }
        if begin > 0 && end > 0 && end < begin {
            (begin, end) = (end, begin);
        }
        let plain = |n: i64| usize::try_from(n).unwrap_or(0);
        Ok(Some((plain(begin), plain(end))))
    }
}

fn chomp(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\n").unwrap_or(line)
}

// ---- the command ----

/// Commits from a file with one name on each line, comments after `#`.
async fn add_ignored(repo: &Repo, text: &[u8], out: &mut HashSet<Oid>) -> Res<()> {
    for line in String::from_utf8_lossy(text).split('\n') {
        let line = line.trim_end_matches('\r');
        let name = line.split('#').next().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let Some(oid) = Oid::parse(name) else {
            bail!("invalid object name: {line}");
        };
        if let Ok(commit) = repo.peel_commit(oid).await {
            out.insert(commit);
        }
    }
    Ok(())
}

async fn ignored(repo: &Repo, given: &Parsed) -> Res<HashSet<Oid>> {
    const DEFAULT: &str = ".git-blame-ignore-revs";
    let expand = |f: &str| crate::config::expand_home(&repo.host, f);
    let mut files: Vec<(bool, String)> = vec![(true, DEFAULT.into())];
    files.extend(
        repo.config
            .all("blame.ignorerevsfile")
            .map(|f| (false, expand(f))),
    );
    if given.flag("ignore-revs-file") == Some(false) {
        files.clear();
    }
    files.extend(
        given
            .values("ignore-revs-file")
            .into_iter()
            .map(|f| (false, f)),
    );
    if let Some(at) = files.iter().rposition(|f| f.1.is_empty()) {
        files.drain(..=at);
    }
    let mut out = HashSet::new();
    for (default, name) in files {
        let text = if default {
            match repo.work_tree {
                Some(_) => match repo.work_stat(&name).await? {
                    Some(meta) if meta.file_type.is_file() => {
                        Some(repo.host.read(&repo.full(&name)).await?)
                    }
                    _ => None,
                },
                None => match repo.head_tree().await? {
                    Some(tree) => match repo.lookup(tree, &name).await? {
                        Some((mode, oid)) if mode & 0o170000 == 0o100000 => {
                            Some(repo.odb.blob(&oid).await?.data.clone())
                        }
                        _ => None,
                    },
                    None => None,
                },
            }
        } else {
            let path = from_top(repo, &name);
            match repo.host.read_opt(&path).await? {
                Some(text) => Some(text),
                None => bail!("could not open object name list: {name}"),
            }
        };
        if let Some(text) = text {
            add_ignored(repo, &text, &mut out).await?;
        }
    }
    for name in given.values("ignore-rev") {
        match repo.rev_commit(&name).await {
            Ok(oid) => out.insert(oid),
            Err(e) if e.is_recoverable() => bail!("cannot find revision {name} to ignore"),
            Err(e) => return Err(e),
        };
    }
    Ok(out)
}

/// Git reads the files named here after it went to the top.
fn from_top(repo: &Repo, name: &str) -> std::path::PathBuf {
    match &repo.work_tree {
        Some(top) => crate::host::resolve(top, name),
        None => repo.host.resolve(name),
    }
}

async fn grafts(repo: &Repo, name: &str) -> Res<HashMap<Oid, Vec<Oid>>> {
    let Some(text) = repo.host.read_opt(&from_top(repo, name)).await? else {
        bail!("reading graft file '{name}' failed: No such file or directory");
    };
    let mut out = HashMap::new();
    for line in String::from_utf8_lossy(&text)
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let ids: Option<Vec<Oid>> = line.split_whitespace().map(Oid::parse).collect();
        match ids.as_deref() {
            Some([commit, parents @ ..]) => {
                out.insert(*commit, parents.to_vec());
            }
            Some([]) => {}
            None => {
                repo.host
                    .err(format!("error: bad graft data: {line}\n"))
                    .await?
            }
        }
    }
    Ok(out)
}

fn usage(name: &str) -> GitError {
    GitError::Exit {
        code: 129,
        message: format!("usage: git {name} [<options>] [<rev-opts>] [<rev>] [--] <file>\n"),
    }
}

/// The path, and what is left as revisions.
async fn path_and_revs(repo: &Repo, name: &str, given: &Parsed) -> Res<(String, Vec<String>)> {
    let args = &given.args;
    if let Some(at) = given.dashdash {
        return match &args[at..] {
            [path] => Ok((path.clone(), args[..at].to_vec())),
            [path, rev] if at == 0 => Ok((path.clone(), vec![rev.clone()])),
            _ => Err(usage(name)),
        };
    }
    let is_rev =
        async |text: &str| -> Res<bool> { Ok(repo.try_rev(text).await.is_ok_and(|r| r.is_some())) };
    match &args[..] {
        [] => Err(usage(name)),
        [path, rev] if is_rev(rev).await? => Ok((path.clone(), vec![rev.clone()])),
        [one] if repo.work_tree.is_none() && is_rev(one).await? => bail!("missing <path> to blame"),
        [revs @ .., path] => Ok((path.clone(), revs.to_vec())),
    }
}

/// The commit where the search starts, by the name that was given for it.
async fn single(repo: &Repo, revs: &RevArgs, hidden: bool) -> Res<Option<(Oid, String)>> {
    let mut found: Option<(Oid, String)> = None;
    for rev in revs.revs.iter().filter(|r| r.is_hidden() == hidden) {
        let oid = match repo.peel_commit(rev.oid).await {
            Ok(oid) => oid,
            Err(e) if e.is_recoverable() => bail!("Non commit {}?", rev.name),
            Err(e) => return Err(e),
        };
        if let Some((_, first)) = &found {
            match hidden {
                true => bail!(
                    "More than one commit to dig up from, {} and {first}?",
                    rev.name
                ),
                false => bail!("More than one commit to dig from {} and {first}?", rev.name),
            }
        }
        found = Some((oid, rev.name.clone()));
    }
    Ok(found)
}

pub(crate) async fn blame(repo: &mut Repo, args: &[String]) -> Res<i32> {
    run(repo, args, "blame").await
}

pub(crate) async fn annotate(repo: &mut Repo, args: &[String]) -> Res<i32> {
    run(repo, args, "annotate").await
}

async fn run(repo: &Repo, args: &[String], command: &str) -> Res<i32> {
    let given = args::parse(command, OPTIONS, args, Unknown::Error)?;
    let porcelain = given.has("porcelain") || given.has("line-porcelain");
    let incremental = given.has("incremental");
    if given.has("progress") && (incremental || porcelain) {
        bail!("--progress can't be used with --incremental or porcelain formats");
    }
    let conf = |key: &str| repo.config.bool(key) == Some(true);
    let date = match given
        .value("date")
        .or_else(|| repo.config.get("blame.date"))
    {
        _ if command == "annotate" => Format::parse("iso")?,
        Some(text) => Format::parse(text)?,
        None => Format::parse("iso")?,
    };
    let (path, revs) = path_and_revs(repo, command, &given).await?;
    let path = repo.repo_path(&path)?;
    let mut asked = given.clone();
    asked.dashdash = Some(revs.len());
    for before in &mut asked.before {
        *before = (*before).min(revs.len());
    }
    asked.args = revs;
    let mut revs = RevArgs::read(repo, &asked).await?;
    if revs.revs.is_empty() && repo.work_tree.is_none() {
        super::log::default_head(repo, &mut revs).await?;
    }

    let grafts = match given.value("S") {
        Some(name) => grafts(repo, name).await?,
        None => HashMap::new(),
    };
    let ignored = ignored(repo, &given).await?;
    let reverse = given.has("reverse");
    let contents = given.value("contents");
    if reverse && contents.is_some() {
        bail!("--contents and --reverse do not blend well.");
    }
    let mut lines = LineOptions {
        indent_heuristic: given
            .flag("indent-heuristic")
            .or(repo.config.bool("diff.indentheuristic"))
            .unwrap_or(true),
        ..Default::default()
    };
    if let Some(name) = repo.config.get("diff.algorithm") {
        lines.algorithm = crate::patch::algorithm(name)?;
    }
    match given.last_of(&["minimal", "diff-algorithm"]) {
        Some("minimal") => lines.algorithm = LineAlgorithm::Minimal,
        Some(name) => lines.algorithm = crate::patch::algorithm(given.value(name).unwrap_or(""))?,
        None => {}
    }
    lines.whitespace.all = given.has("w");

    let harder = given.has("find-copies-harder");
    let copies = given.count("C") + if harder { 2 } else { 0 };
    let score = |name: &str, default: u64| {
        let own = given
            .given
            .iter()
            .rev()
            .filter(|(n, _)| n == name)
            .find_map(|(_, v)| v.as_deref());
        own.and_then(|v| v.parse::<u32>().ok())
            .filter(|n| *n > 0)
            .map_or(default, u64::from)
    };
    let mut board = Board {
        repo,
        nodes: Vec::new(),
        known: HashMap::new(),
        origins: Vec::new(),
        queue: BinaryHeap::new(),
        serial: 0,
        index: None,
        inside: None,
        children: None,
        grafts,
        ignored,
        lines,
        first_parent: given.has("first-parent"),
        follow: given.flag("follow") != Some(false),
        show_root: given.flag("root").unwrap_or(conf("blame.showroot")),
        moves: (copies > 0 || given.has("M")).then(|| score("M", 20)),
        copies: (copies > 0).then(|| score("C", 40)),
        copy_level: copies,
        text: Bytes::default(),
        starts: vec![0],
        done: Vec::new(),
        read_blobs: 1,
        patches: 0,
        commits: 0,
    };

    // The file to look at.
    let first = if reverse {
        let start = match single(repo, &revs, true).await? {
            Some(start) => start,
            // `ONE` means `ONE..HEAD`.
            None => match (&revs.revs[..], repo.head().await?) {
                ([one], Some(head)) => {
                    let start = (repo.peel_commit(one.oid).await?, one.name.clone());
                    let mut hidden = one.clone();
                    hidden.role = super::revargs::Role::Hidden;
                    let role = super::revargs::Role::Plain;
                    let head = super::revargs::Rev {
                        name: "HEAD".into(),
                        oid: head,
                        role,
                        range: false,
                    };
                    revs.revs = vec![hidden, head];
                    start
                }
                _ => bail!("No commit to dig up from?"),
            },
        };
        board.start_at(start, &path).await?
    } else {
        match (single(repo, &revs, false).await?, contents) {
            (Some(start), None) => board.start_at(start, &path).await?,
            (start, contents) => {
                board
                    .start_with_work(start.map(|s| s.0), &path, contents)
                    .await?
            }
        }
    };
    board.limit(&revs, &given, first).await?;

    // The lines to look at.
    let total = board.starts.len() - 1;
    let ranges = Ranges {
        lines: split_lines(&board.text),
        finder: repo.function_finder(&path).await?,
    };
    let mut wanted = Vec::new();
    let mut anchor = 1;
    let mut specs = given.values("L");
    if specs.is_empty() && total > 0 {
        specs.push("1".into());
    }
    for spec in &specs {
        let Some((bottom, top)) = ranges.read(spec, anchor)? else {
            return Err(usage(command));
        };
        if (total == 0 && (top > 0 || bottom > 0)) || total < bottom {
            bail!(
                "file {path} has only {total} line{}",
                if total == 1 { "" } else { "s" }
            );
        }
        let top = if top < 1 || total < top { total } else { top };
        wanted.push(bottom.max(1) - 1..top);
        anchor = top + 1;
    }
    drop(ranges);
    wanted.sort_by_key(|r| r.start);
    let mut spans: Vec<Span> = Vec::new();
    for range in wanted.into_iter().filter(|r| !r.is_empty()) {
        match spans.last_mut() {
            Some(last) if last.at + last.len >= range.start => {
                last.len = last.len.max(range.end - last.at)
            }
            _ => spans.push(Span {
                at: range.start,
                from: range.start,
                len: range.len(),
                ignored: false,
                unblamable: false,
            }),
        }
    }
    board.give(first, spans);

    let mut report = Report {
        mailmap: Mailmap::load(repo).await?,
        shown: HashSet::new(),
        date,
        blank_boundary: given.flag("b").unwrap_or(conf("blame.blankboundary")),
        mark_ignored: conf("blame.markignoredlines"),
        mark_unblamable: conf("blame.markunblamablelines"),
        annotate: command == "annotate" || given.has("c"),
        given: &given,
    };
    if incremental {
        board.run(Some(&mut report)).await?;
        return Ok(0);
    }
    board.run(None).await?;
    board.finish();
    if porcelain {
        report
            .porcelain(&board, given.has("line-porcelain"))
            .await?;
    } else {
        let colors = match report.annotate {
            true => Colors::default(),
            false => Colors::read(repo, &given).await?,
        };
        report.table(&board, colors).await?;
    }
    if given.has("show-stats") {
        let text = format!(
            "num read blob: {}\nnum get patch: {}\nnum commits: {}\n",
            board.read_blobs, board.patches, board.commits
        );
        repo.host.out(text).await?;
    }
    Ok(0)
}

impl Board<'_> {
    fn set_text(&mut self, origin: usize, text: Bytes) {
        self.starts = starts_of(&text);
        self.origins[origin].data = Some(text.clone());
        self.text = text;
    }

    async fn start_at(&mut self, (oid, name): (Oid, String), path: &str) -> Res<usize> {
        let node = self.node(oid).await?;
        let tree = self.nodes[node].commit.tree;
        let Some((mode, blob)) = self
            .repo
            .lookup(tree, path)
            .await?
            .filter(|f| f.0 != MODE_TREE && f.0 != MODE_GITLINK)
        else {
            bail!("no such path {path} in {name}");
        };
        let origin = self.origin(node, path, blob, mode);
        let text = self.data(origin).await?;
        self.set_text(origin, text);
        Ok(origin)
    }

    /// Start with a file that is in no commit: that of the working tree, or
    /// the one given with `--contents`.
    async fn start_with_work(
        &mut self,
        on: Option<Oid>,
        path: &str,
        contents: Option<&str>,
    ) -> Res<usize> {
        let repo = self.repo;
        let mut parents = vec![match on {
            Some(oid) => oid,
            None => match repo.head().await? {
                Some(oid) => oid,
                None => bail!("no such ref: HEAD"),
            },
        }];
        if contents.is_none() {
            repo.top()?;
        }
        if let Some(text) = repo.host.read_opt(&repo.git_dir.join("MERGE_HEAD")).await? {
            for line in String::from_utf8_lossy(&text).lines() {
                match Oid::parse(line.trim()) {
                    Some(oid) => parents.push(oid),
                    None => bail!("unknown line in 'MERGE_HEAD': {line}"),
                }
            }
        }
        let mut index = Index::load(repo).await?;
        let mut known = index.has_path(path);
        for parent in &parents {
            let tree = repo.commit(parent).await?.tree;
            known |= matches!(repo.lookup(tree, path).await?, Some((mode, _)) if mode != MODE_TREE && mode != MODE_GITLINK);
        }
        if !known {
            bail!("no such path '{path}' in HEAD");
        }
        let stored = index.get(path).map_or(0o100644, |e| e.mode);
        let (data, mode, from) = match contents {
            Some("-") => (repo.host.read_stdin().await?, stored, "standard input"),
            Some(name) => match repo.host.read_opt(&from_top(repo, name)).await? {
                Some(data) => (data, stored, name),
                None => bail!("Cannot stat '{name}': No such file or directory"),
            },
            None => {
                let Some(meta) = repo.work_stat(path).await? else {
                    bail!("Cannot lstat '{path}': No such file or directory");
                };
                if meta.file_type.is_dir() {
                    bail!("unsupported file type {path}");
                }
                let mode = crate::work::mode_of(&meta, repo.keeps(), Some(stored));
                (repo.read_work_file(path, mode).await?, mode, path)
            }
        };
        let data = repo.clean(path, data).await?;
        let Some(oid) = object_id("blob", &data) else {
            bail!("SHA-1 appears to be part of a collision attack: {path}");
        };
        index.remove(path);
        index.put(Entry::new(path, mode, oid));
        self.index = Some(index);
        let who = match contents {
            Some(_) => ("External file (--contents)", "external.file"),
            None => ("Not Committed Yet", "not.committed.yet"),
        };
        let time = repo.host.now();
        let who = Ident {
            name: who.0.into(),
            email: who.1.into(),
            time,
            zone: crate::date::local_zone(repo, time),
        };
        let commit = Commit {
            tree: Oid::ZERO,
            parents,
            author: who.clone(),
            committer: who,
            extra: Vec::new(),
            message: format!("Version of {path} from {from}\n"),
        };
        self.nodes.push(Node {
            oid: Oid::ZERO,
            commit,
            origins: Vec::new(),
            boundary: false,
            queued: false,
        });
        let origin = self.origin(0, path, oid, mode);
        self.set_text(origin, Arc::new(data));
        Ok(origin)
    }

    /// Find out which commits are in the range that was asked for.
    async fn limit(&mut self, revs: &RevArgs, given: &Parsed, first: usize) -> Res<()> {
        let since = match given.last_of(&["since", "after", "max-age"]) {
            Some("max-age") => given.value("max-age").and_then(|v| v.parse().ok()),
            Some(name) => given.value(name).map(|v| parse_loose(self.repo, v).0),
            None => None,
        };
        let reverse = given.has("reverse");
        if !reverse && since.is_none() && !revs.revs.iter().any(|r| r.is_hidden()) {
            return Ok(());
        }
        let mut walk = Walk::new(self.repo);
        walk.since = since;
        walk.first_parent = self.first_parent;
        for rev in &revs.revs {
            walk.push(self.repo.peel_commit(rev.oid).await?, rev.is_hidden())
                .await?;
        }
        let start = &self.nodes[self.origins[first].node];
        if start.oid.is_zero() {
            for parent in &start.commit.parents {
                walk.push(*parent, false).await?;
            }
        }
        let mut inside = HashSet::new();
        let mut children: HashMap<Oid, Vec<Oid>> = HashMap::new();
        while let Some(found) = walk.next().await? {
            self.repo.host.tick(1).await?;
            if since.is_some_and(|s| found.commit.committer.time < s) {
                continue;
            }
            inside.insert(found.oid);
            if reverse {
                let count = if self.first_parent { 1 } else { usize::MAX };
                for parent in self
                    .repo
                    .commit(&found.oid)
                    .await?
                    .parents
                    .into_iter()
                    .take(count)
                {
                    children.entry(parent).or_default().insert(0, found.oid);
                }
            }
        }
        if reverse {
            if self.first_parent {
                let mut at = match single(self.repo, revs, false).await? {
                    Some((oid, _)) => oid,
                    None => bail!(
                        "--reverse and --first-parent together require specified latest commit"
                    ),
                };
                let mut chain = HashMap::new();
                while at != start.oid {
                    self.repo.host.tick(1).await?;
                    let Some(parent) = self.repo.commit(&at).await?.parents.first().copied() else {
                        bail!(
                            "--reverse --first-parent together require range along first-parent chain"
                        );
                    };
                    chain.insert(parent, vec![at]);
                    at = parent;
                }
                children = chain;
            }
            self.children = Some(children);
        }
        self.inside = Some(inside);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prints(text: &[&str]) -> Vec<Fingerprint> {
        text.iter().map(|l| Fingerprint::of(l.as_bytes())).collect()
    }

    #[test]
    fn similar_lines() {
        let [a, b, c, d] = &prints(&["cat mat", "father rather", "tim", "mit"])[..] else {
            panic!()
        };
        // "at" is twice in both, and both have " " before or after a letter.
        assert_eq!(a.similarity(b), 2);
        assert_eq!(c.similarity(d), 0);
        assert_eq!(
            Fingerprint::of(b"A  b\n").similarity(&Fingerprint::of(b"a\tB")),
            4
        );
    }

    #[test]
    fn matches_keep_the_order() {
        let old = prints(&["let first = one();", "let second = two();", "return first;"]);
        let new = prints(&[
            "let first = one ( ) ;",
            "let second = two ( ) ;",
            "",
            "return first ;",
        ]);
        assert_eq!(match_lines(&old, &new), [Some(0), Some(1), None, Some(2)]);
        assert_eq!(match_lines(&[], &new), [None; 4]);
    }

    #[test]
    fn line_ranges() {
        let text = b"int one(void)\n{\n}\nint two(void)\n{\n\treturn 2;\n}\n";
        let ranges = Ranges {
            lines: split_lines(text),
            finder: Default::default(),
        };
        let read = |spec: &str, anchor| ranges.read(spec, anchor).ok().flatten();
        assert_eq!(read("2,3", 1), Some((2, 3)));
        assert_eq!(read("3,2", 1), Some((2, 3)));
        assert_eq!(read(",3", 1), Some((0, 3)));
        assert_eq!(read("2,+3", 1), Some((2, 4)));
        assert_eq!(read("5,-3", 1), Some((3, 5)));
        assert_eq!(read("/two/,/}/", 1), Some((4, 7)));
        assert_eq!(read("/one/", 2), None);
        assert_eq!(read("^/one/,1", 2), Some((1, 1)));
        assert_eq!(read(":two", 1), Some((4, 7)));
        assert_eq!(read(":one", 1), Some((1, 3)));
        for bad in ["0", "2,+0", "x", "1,2,3", ":", "/no/"] {
            assert_eq!(read(bad, 1), None, "{bad}");
        }
    }
}
