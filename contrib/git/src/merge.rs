//! Three-way merges: of texts, and of trees with renames.
//!
//! Important decision: a merge gives a tree object and a list of conflicts and
//! touches neither index nor working tree. The commands that need a merge
//! (`merge`, `rebase`, `cherry-pick`, `revert`, `stash`, `am -3`) then move to
//! that tree as a checkout does, so local work is protected in one place.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;

use crate::diff::{
    Change, LineAlgorithm, LineOptions, RenameOptions, Side, Status, is_binary, line_edits,
    split_lines,
};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::ignore::Attr;
use crate::object::{
    Commit, Ident, Kind, MODE_GITLINK, MODE_LINK, MODE_TREE, TreeEntry, encode_tree,
};
use crate::pathspec::Pathspec;
use crate::repo::Repo;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum ConflictStyle {
    #[default]
    Merge,
    Diff3,
    Zdiff3,
}

impl ConflictStyle {
    pub(crate) fn from_config(config: &crate::config::Config) -> Res<Self> {
        let key = "merge.conflictstyle";
        let Some(entry) = config.entries.iter().rev().find(|e| e.key == key) else {
            return Ok(Self::default());
        };
        Self::parse(entry.value.as_deref().unwrap_or("")).map_err(|_| {
            let shown = entry.value.as_deref().unwrap_or("");
            let place = crate::config::missing_value(key, &entry.from, entry.line).text();
            let place = place.lines().last().unwrap_or_default().to_string();
            GitError::Exit {
                code: 128,
                message: format!("error: unknown style '{shown}' given for '{key}'\n{place}\n"),
            }
        })
    }

    pub(crate) fn parse(name: &str) -> Res<Self> {
        Ok(match name {
            "merge" => Self::Merge,
            "diff3" => Self::Diff3,
            "zdiff3" => Self::Zdiff3,
            _ => bail!("unknown conflict style '{name}'"),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Favor {
    #[default]
    None,
    Ours,
    Theirs,
    Union,
}

#[derive(Clone, Debug)]
pub(crate) struct TextOptions {
    pub(crate) style: ConflictStyle,
    pub(crate) favor: Favor,
    pub(crate) marker: usize,
    pub(crate) lines: LineOptions,
    /// Join conflicts that only lines without letters or digits set apart.
    pub(crate) simplify: bool,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            style: ConflictStyle::Merge,
            favor: Favor::None,
            marker: 7,
            lines: LineOptions {
                algorithm: LineAlgorithm::Histogram,
                indent_heuristic: false,
                ..Default::default()
            },
            simplify: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Take {
    Conflict,
    Ours,
    Theirs,
}

#[derive(Clone, Debug)]
struct Hunk {
    take: Take,
    base: Range<usize>,
    ours: Range<usize>,
    theirs: Range<usize>,
}

fn hull(a: &Range<usize>, b: &Range<usize>) -> Range<usize> {
    a.start.min(b.start)..a.end.max(b.end)
}

fn shift(at: usize, from: usize, to: usize) -> usize {
    (at + to).saturating_sub(from)
}

/// Where both texts differ from the base, in order.
fn hunks(base: &[&[u8]], ours: &[&[u8]], theirs: &[&[u8]], lines: LineOptions) -> Vec<Hunk> {
    let a = line_edits(base, ours, lines);
    let b = line_edits(base, theirs, lines);
    let (mut i, mut j) = (0, 0);
    // Ends of the last edit of each side, to map base lines to its lines.
    let (mut a_at, mut b_at) = ((0, 0), (0, 0));
    let mut out: Vec<Hunk> = Vec::new();
    let mut push = |new: Hunk| match out.last_mut() {
        Some(last) if new.ours.start <= last.ours.end || new.theirs.start <= last.theirs.end => {
            if last.take != new.take {
                last.take = Take::Conflict;
            }
            // The lines of a side that are only a guess at first, because
            // the next edit is not known yet, can reach too far.
            last.base.end = new.base.end;
            last.ours.end = new.ours.end;
            last.theirs.end = new.theirs.end;
        }
        _ => out.push(new),
    };
    loop {
        let (x, y) = (a.get(i), b.get(j));
        match (x, y) {
            (None, None) => break,
            (Some(x), y) if y.is_none_or(|y| x.old.end < y.old.start) => {
                push(Hunk {
                    take: Take::Ours,
                    base: x.old.clone(),
                    ours: x.new.clone(),
                    theirs: shift(x.old.start, b_at.0, b_at.1)..shift(x.old.end, b_at.0, b_at.1),
                });
                a_at = (x.old.end, x.new.end);
                i += 1;
            }
            (x, Some(y)) if x.is_none_or(|x| y.old.end < x.old.start) => {
                push(Hunk {
                    take: Take::Theirs,
                    base: y.old.clone(),
                    ours: shift(y.old.start, a_at.0, a_at.1)..shift(y.old.end, a_at.0, a_at.1),
                    theirs: y.new.clone(),
                });
                b_at = (y.old.end, y.new.end);
                j += 1;
            }
            (Some(x), Some(y)) => {
                if x.old != y.old || ours[x.new.clone()] != theirs[y.new.clone()] {
                    let start = x.old.start.min(y.old.start);
                    let end = x.old.end.max(y.old.end);
                    push(Hunk {
                        take: Take::Conflict,
                        base: start..end,
                        ours: x.new.start - (x.old.start - start)..x.new.end + (end - x.old.end),
                        theirs: y.new.start - (y.old.start - start)..y.new.end + (end - y.old.end),
                    });
                }
                if x.old.end >= y.old.end {
                    b_at = (y.old.end, y.new.end);
                    j += 1;
                }
                if y.old.end >= x.old.end {
                    a_at = (x.old.end, x.new.end);
                    i += 1;
                }
            }
            _ => break,
        }
    }
    out
}

/// Leave out of each conflict what both sides have in common.
fn refine(hunks: Vec<Hunk>, ours: &[&[u8]], theirs: &[&[u8]], options: &TextOptions) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = Vec::new();
    for hunk in hunks {
        if hunk.take != Take::Conflict || hunk.ours.is_empty() || hunk.theirs.is_empty() {
            out.push(hunk);
            continue;
        }
        match options.style {
            ConflictStyle::Diff3 => out.push(hunk),
            ConflictStyle::Zdiff3 => {
                let (a, b) = (&ours[hunk.ours.clone()], &theirs[hunk.theirs.clone()]);
                let head = a.iter().zip(b).take_while(|(a, b)| a == b).count();
                let most = a.len().min(b.len()) - head;
                let tail = a
                    .iter()
                    .rev()
                    .zip(b.iter().rev())
                    .take(most)
                    .take_while(|(a, b)| a == b)
                    .count();
                out.push(Hunk {
                    ours: hunk.ours.start + head..hunk.ours.end - tail,
                    theirs: hunk.theirs.start + head..hunk.theirs.end - tail,
                    ..hunk
                });
            }
            ConflictStyle::Merge => {
                let edits = line_edits(
                    &ours[hunk.ours.clone()],
                    &theirs[hunk.theirs.clone()],
                    options.lines,
                );
                for edit in edits {
                    out.push(Hunk {
                        take: Take::Conflict,
                        base: hunk.base.clone(),
                        ours: hunk.ours.start + edit.old.start..hunk.ours.start + edit.old.end,
                        theirs: hunk.theirs.start + edit.new.start
                            ..hunk.theirs.start + edit.new.end,
                    });
                }
            }
        }
    }
    if options.style != ConflictStyle::Merge {
        return out;
    }
    // Conflicts only a few lines apart read better as one.
    let mut joined: Vec<Hunk> = Vec::new();
    for hunk in out {
        if let Some(last) = joined.last_mut()
            && last.take == Take::Conflict
            && hunk.take == Take::Conflict
        {
            let gap = &ours[last.ours.end..hunk.ours.start];
            if gap.len() <= 3
                || (options.simplify
                    && !gap.iter().any(|l| l.iter().any(u8::is_ascii_alphanumeric)))
            {
                last.base = hull(&last.base, &hunk.base);
                last.ours = hull(&last.ours, &hunk.ours);
                last.theirs = hull(&last.theirs, &hunk.theirs);
                continue;
            }
        }
        joined.push(hunk);
    }
    joined
}

/// Merge two texts that come from `base`. `names`: of base, ours and theirs,
/// for the markers. Gives the text and the number of conflicts.
pub(crate) fn merge_text(
    base: &[u8],
    ours: &[u8],
    theirs: &[u8],
    names: [&str; 3],
    options: &TextOptions,
) -> (Vec<u8>, usize) {
    let (base, ours, theirs) = (split_lines(base), split_lines(ours), split_lines(theirs));
    let found = hunks(&base, &ours, &theirs, options.lines);
    // Where a side changed nothing that counts, the other one is taken as it is.
    for (side, idle, other) in [(&ours, Take::Ours, &theirs), (&theirs, Take::Theirs, &ours)] {
        if !found
            .iter()
            .any(|h| h.take == idle || h.take == Take::Conflict)
            && line_edits(&base, side, options.lines).is_empty()
        {
            return (other.concat(), 0);
        }
    }
    let hunks = refine(found, &ours, &theirs, options);
    let mut out = Vec::with_capacity(ours.iter().map(|l| l.len()).sum::<usize>() + 64);
    let mut conflicts = 0;
    let mut at = 0;
    for hunk in &hunks {
        for line in &ours[at..hunk.ours.start.max(at)] {
            out.extend_from_slice(line);
        }
        at = hunk.ours.end;
        let side = |out: &mut Vec<u8>, lines: &[&[u8]], end: Option<bool>| {
            for line in lines {
                out.extend_from_slice(line);
            }
            if let Some(cr) = end
                && lines.last().is_some_and(|l| !l.ends_with(b"\n"))
            {
                out.extend_from_slice(if cr { b"\r\n" } else { b"\n" });
            }
        };
        let (a, b) = (&ours[hunk.ours.clone()], &theirs[hunk.theirs.clone()]);
        match (hunk.take, options.favor) {
            (Take::Ours, _) | (Take::Conflict, Favor::Ours) => side(&mut out, a, None),
            (Take::Theirs, _) | (Take::Conflict, Favor::Theirs) => side(&mut out, b, None),
            (Take::Conflict, favor) => {
                let crlf = |lines: &[&[u8]], at: usize| {
                    let line = lines
                        .get(at.saturating_sub(1))
                        .filter(|l| l.ends_with(b"\n"));
                    line.is_none_or(|l| l.ends_with(b"\r\n"))
                };
                let any = !(ours.is_empty() && theirs.is_empty() && base.is_empty());
                let cr = any
                    && crlf(&ours, hunk.ours.start)
                    && crlf(&theirs, hunk.theirs.start)
                    && crlf(&base, hunk.base.start)
                    && [&ours, &theirs, &base]
                        .iter()
                        .any(|t| t.iter().any(|l| l.ends_with(b"\r\n")));
                if favor == Favor::Union {
                    side(&mut out, a, Some(cr));
                    side(&mut out, b, None);
                    continue;
                }
                conflicts += 1;
                let marker = |out: &mut Vec<u8>, c: u8, name: &str| {
                    out.extend(std::iter::repeat_n(c, options.marker));
                    if !name.is_empty() {
                        out.push(b' ');
                        out.extend_from_slice(name.as_bytes());
                    }
                    out.extend_from_slice(if cr { b"\r\n" } else { b"\n" });
                };
                marker(&mut out, b'<', names[1]);
                side(&mut out, a, Some(cr));
                if options.style != ConflictStyle::Merge {
                    marker(&mut out, b'|', names[0]);
                    side(&mut out, &base[hunk.base.clone()], Some(cr));
                }
                marker(&mut out, b'=', "");
                side(&mut out, b, Some(cr));
                marker(&mut out, b'>', names[2]);
            }
        }
    }
    for line in &ours[at.min(ours.len())..] {
        out.extend_from_slice(line);
    }
    (out, conflicts)
}

// ---- trees ----

/// A file of a tree: mode and object.
pub(crate) type File = (u32, Oid);

#[derive(Clone, Debug)]
pub(crate) struct MergeOptions {
    /// Names of the common ancestor and the two sides, for messages.
    pub(crate) names: [String; 3],
    pub(crate) text: TextOptions,
    pub(crate) renames: Option<RenameOptions>,
    /// `merge.directoryRenames`: `None` off, `Some(true)` apply without asking.
    pub(crate) dir_renames: Option<bool>,
}

impl Merged {
    /// What git adds when submodules differ.
    pub(crate) fn submodule_hint(&self, repo: &Repo) -> Option<String> {
        let names: Vec<&str> = self
            .conflicts
            .iter()
            .filter(|(_, s)| {
                s[1..]
                    .iter()
                    .all(|s| s.is_some_and(|s| kind(s.0) == MODE_GITLINK))
            })
            .map(|(p, _)| p.as_str())
            .collect();
        if names.is_empty() || repo.config.bool("advice.submodulemergeconflict") == Some(false) {
            return None;
        }
        let names = names.join(" ");
        Some(format!(
            "hint: Recursive merging with submodules currently only supports trivial cases.\n\
             hint: Please manually handle the merging of each conflicted submodule.\n\
             hint: This can be accomplished with the following steps:\n\
             hint:  - come back to superproject and run:\n\
             hint:\n\
             hint:       git add {names}\n\
             hint:\n\
             hint:    to record the above merge or update\n\
             hint:  - resolve any other conflicts in the superproject\n\
             hint:  - commit the resulting index in the superproject\n\
             hint:\n\
             hint: Disable this message with \"git config set --global advice.submoduleMergeConflict false\"\n"
        ))
    }
}

impl MergeOptions {
    pub(crate) fn from_config(repo: &Repo, names: [&str; 3]) -> Res<Self> {
        let config = &repo.config;
        let mut text = TextOptions {
            style: ConflictStyle::from_config(config)?,
            ..Default::default()
        };
        if let Some(name) = config.get("diff.algorithm") {
            text.lines.algorithm = crate::patch::algorithm(name)?;
        }
        let limit = config
            .int("merge.renamelimit")
            .or_else(|| config.int("diff.renamelimit"))
            .filter(|n| *n > 0)
            .map_or(7000, |n| n as usize);
        let on = match config
            .get("merge.renames")
            .or_else(|| config.get("diff.renames"))
        {
            Some(value) => crate::config::parse_bool(value) != Some(false),
            None => true,
        };
        Ok(Self {
            names: names.map(str::to_string),
            text,
            renames: on.then(|| RenameOptions {
                limit,
                ..Default::default()
            }),
            dir_renames: match config.get("merge.directoryrenames") {
                None | Some("conflict") => Some(false),
                Some(value) => crate::config::parse_bool(value).filter(|on| *on),
            },
        })
    }

    /// `-X <option>`
    pub(crate) fn strategy(&mut self, option: &str) -> Res<()> {
        let ws = &mut self.text.lines.whitespace;
        match option {
            "ours" => self.text.favor = Favor::Ours,
            "theirs" => self.text.favor = Favor::Theirs,
            "ignore-space-change" => ws.amount = true,
            "ignore-all-space" => ws.all = true,
            "ignore-space-at-eol" => ws.at_eol = true,
            "ignore-cr-at-eol" => ws.cr_at_eol = true,
            "patience" | "histogram" => self.text.lines.algorithm = LineAlgorithm::Histogram,
            // Has no effect: files are never converted before a merge.
            "no-renormalize" | "renormalize" => {}
            "no-renames" => self.renames = None,
            "find-renames" => self.renames = Some(self.renames.unwrap_or_default()),
            _ => {
                if let Some(name) = option.strip_prefix("diff-algorithm=") {
                    let Ok(algorithm) = crate::patch::algorithm(name) else {
                        bail!("unknown strategy option: -X{option}");
                    };
                    self.text.lines.algorithm = algorithm;
                } else if let Some(n) = option
                    .strip_prefix("find-renames=")
                    .or_else(|| option.strip_prefix("rename-threshold="))
                    && let Some(threshold) = crate::diff::parse_similarity(n)
                {
                    self.renames = Some(RenameOptions {
                        threshold,
                        ..self.renames.unwrap_or_default()
                    });
                } else {
                    bail!("unknown strategy option: -X{option}");
                }
            }
        }
        Ok(())
    }
}

pub(crate) struct Merged {
    pub(crate) tree: Oid,
    /// Versions of base, ours and theirs of each path in conflict.
    pub(crate) conflicts: BTreeMap<String, [Option<File>; 3]>,
    pub(crate) messages: Vec<String>,
    /// The path that each message is about.
    pub(crate) about: Vec<String>,
    /// What base, ours and theirs are called in the conflicts.
    pub(crate) names: [String; 3],
}

#[derive(Clone, Debug, Default)]
struct Slot {
    stages: [Option<File>; 3],
    /// Names of the versions where they differ from the path.
    names: [Option<String>; 3],
    conflict: bool,
}

struct Merger<'a> {
    repo: &'a Repo,
    options: &'a MergeOptions,
    /// How deep in merges of merge bases.
    depth: usize,
    slots: BTreeMap<String, Slot>,
    results: BTreeMap<String, Option<File>>,
    conflicts: BTreeMap<String, [Option<File>; 3]>,
    messages: BTreeMap<String, Vec<String>>,
}

fn file(side: &Option<Side>) -> Option<File> {
    side.as_ref().map(|s| (s.mode, s.oid))
}

fn kind(mode: u32) -> u32 {
    mode & 0o170000
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |p| p.0)
}

impl Merger<'_> {
    fn say(&mut self, path: &str, message: String) {
        self.messages
            .entry(path.to_string())
            .or_default()
            .push(message);
    }

    fn name(&self, side: usize) -> &str {
        &self.options.names[side]
    }

    /// Whether it matters where side `n` moved files to: the other side
    /// changed one of them, or put a file into a directory that is gone.
    fn wants_renames(&self, n: usize, changes: &[Change]) -> bool {
        let other = 1 - n;
        let mut fed: HashSet<&str> = HashSet::new();
        for (path, slot) in &self.slots {
            if slot.stages[0].is_none() && slot.stages[other + 1].is_some() {
                let mut dir = dir_of(path);
                while !dir.is_empty() && fed.insert(dir) {
                    dir = dir_of(dir);
                }
            }
        }
        changes
            .iter()
            .filter(|c| c.status == Status::Deleted)
            .any(|c| {
                let path = c.path();
                let slot = self.slots.get(path);
                if slot.is_some_and(|s| s.stages[other + 1] != s.stages[0]) {
                    return true;
                }
                let mut dir = dir_of(path);
                while !dir.is_empty() {
                    if fed.contains(dir) {
                        return true;
                    }
                    dir = dir_of(dir);
                }
                false
            })
    }

    /// Merge one file that both sides changed. `None`: the version is gone.
    async fn content(
        &mut self,
        path: &str,
        stages: &[Option<File>; 3],
        names: [&str; 3],
        extra: usize,
    ) -> Res<(File, bool)> {
        let [base, Some(a), Some(b)] = *stages else {
            bail!("merge of '{path}' without two sides");
        };
        let base_mode = base.map(|b| b.0);
        let mut clean = true;
        let mode = if a.0 == b.0 || Some(a.0) == base_mode {
            b.0
        } else {
            clean = Some(b.0) == base_mode;
            a.0
        };
        // A base of another type does not help.
        let base = base.filter(|o| kind(o.0) == kind(a.0));
        let base_oid = base.map(|o| o.1);
        if a.1 == b.1 || Some(a.1) == base_oid {
            return Ok(((mode, b.1), clean));
        }
        if Some(b.1) == base_oid {
            return Ok(((mode, a.1), clean));
        }
        let virtual_base = self.depth > 0;
        match kind(a.0) {
            MODE_GITLINK => {
                self.say(
                    path,
                    format!("Failed to merge submodule {path} (not checked out)"),
                );
                let oid = if virtual_base {
                    base_oid.unwrap_or(a.1)
                } else {
                    a.1
                };
                return Ok(((mode, oid), false));
            }
            MODE_LINK => {
                let (oid, ok) = match self.options.text.favor {
                    _ if virtual_base => (base_oid.unwrap_or(a.1), false),
                    Favor::Ours => (a.1, true),
                    Favor::Theirs => (b.1, true),
                    _ => (a.1, false),
                };
                return Ok(((mode, oid), clean && ok));
            }
            _ => {}
        }
        let odb = &self.repo.odb;
        let (one, two) = (odb.blob(&a.1).await?, odb.blob(&b.1).await?);
        let old = match base_oid {
            Some(oid) => Some(odb.blob(&oid).await?),
            None => None,
        };
        let old_data = old.as_ref().map_or(&[][..], |o| &o.data);
        let total = one.data.len() + two.data.len() + old_data.len();
        self.repo.host.tick(16 + total as u64 / 16).await?;
        let _lease = self.repo.host.lease(total)?;
        let mut text = self.options.text.clone();
        let attrs = self.repo.attrs_of(path).await?;
        if let Some(Attr::Value(size)) = attrs.get("conflict-marker-size")
            && let Some(size) = size.parse().ok().filter(|n| (1..=1000).contains(n))
        {
            text.marker = size;
        }
        text.marker += extra;
        if virtual_base {
            text.favor = Favor::None;
        }
        let mut binary = is_binary(&one.data) || is_binary(&two.data) || is_binary(old_data);
        match attrs.get("merge") {
            Some(Attr::Unset) => binary = true,
            Some(Attr::Value(v)) if v == "binary" => binary = true,
            Some(Attr::Value(v)) if v == "union" => text.favor = Favor::Union,
            Some(Attr::Value(v)) if v != "text" => {
                // Other programs do not run here. The one driver that needs
                // none keeps our version.
                let driver = self.repo.config.get(&format!("merge.{v}.driver"));
                if matches!(driver, Some("true" | ":")) {
                    return Ok(((mode, a.1), clean));
                }
                if driver.is_some() {
                    bail!("merge driver '{v}' of '{path}' is not supported: only 'true' is");
                }
            }
            _ => {}
        }
        if binary {
            let (oid, ok) = match text.favor {
                _ if virtual_base => (base_oid.unwrap_or(a.1), false),
                Favor::Ours => (a.1, true),
                Favor::Theirs => (b.1, true),
                _ => {
                    let text = format!(
                        "warning: Cannot merge binary files: {path} ({} vs. {})",
                        self.name(1),
                        self.name(2)
                    );
                    self.say(path, text);
                    (a.1, false)
                }
            };
            self.say(path, format!("Auto-merging {path}"));
            return Ok(((mode, oid), clean && ok));
        }
        let labels: Vec<String> = match names[0] == names[1] && names[1] == names[2] {
            true => self.options.names.to_vec(),
            false => (0..3)
                .map(|n| format!("{}:{}", self.name(n), names[n]))
                .collect(),
        };
        let (data, conflicts) = merge_text(
            old_data,
            &one.data,
            &two.data,
            [&labels[0], &labels[1], &labels[2]],
            &text,
        );
        let oid = odb.write(Kind::Blob, &data).await?;
        self.say(path, format!("Auto-merging {path}"));
        Ok(((mode, oid), clean && conflicts == 0))
    }

    /// A name for a file that cannot stay at `path`.
    fn unique(&self, path: &str, side: usize) -> String {
        let base = format!("{path}~{}", self.name(side).replace('/', "_"));
        let taken = |p: &str| self.slots.contains_key(p) || self.results.contains_key(p);
        if !taken(&base) {
            return base;
        }
        (0..)
            .map(|n| format!("{base}_{n}"))
            .find(|p| !taken(p))
            .unwrap_or(base)
    }

    /// Follow the renames of both sides: old name to (side, new name).
    async fn renames(&mut self, sides: [Vec<(String, String)>; 2]) -> Res<()> {
        let mut all: BTreeMap<String, [Option<String>; 2]> = BTreeMap::new();
        for (n, renames) in sides.into_iter().enumerate() {
            for (old, new) in renames {
                all.entry(old).or_default()[n] = Some(new);
            }
        }
        let extra = 1 + 2 * self.depth;
        for (old, targets) in all {
            let Some(source) = self.slots.get(&old).cloned() else {
                continue;
            };
            match targets {
                [Some(one), Some(two)] if one == two => {
                    if let Some(slot) = self.slots.get_mut(&one) {
                        slot.stages[0] = source.stages[0];
                    }
                    self.slots.insert(old, Slot::default());
                }
                [Some(one), Some(two)] => {
                    let a = self.slots.get(&one).and_then(|s| s.stages[1]);
                    let b = self.slots.get(&two).and_then(|s| s.stages[2]);
                    let stages = [source.stages[0], a, b];
                    let (merged, clean) = self
                        .content(&old, &stages, [&old, &one, &two], extra)
                        .await?;
                    // Of two binary files each name keeps its own.
                    let own = !clean && Some(merged) == a;
                    if let Some(slot) = self.slots.get_mut(&one) {
                        slot.stages[1] = Some(merged);
                        slot.conflict = true;
                    }
                    if let Some(slot) = self.slots.get_mut(&two) {
                        slot.stages[2] = if own { b } else { Some(merged) };
                        slot.conflict = true;
                    }
                    if let Some(slot) = self.slots.get_mut(&old) {
                        slot.conflict = true;
                    }
                    let text = format!(
                        "CONFLICT (rename/rename): {old} renamed to {one} in {} and to {two} in {}.",
                        self.name(1),
                        self.name(2)
                    );
                    self.say(&old, text);
                }
                [one, two] => {
                    let (side, new) = match (one, two) {
                        (Some(new), _) => (1, new),
                        (_, Some(new)) => (2, new),
                        _ => continue,
                    };
                    if new == old {
                        continue;
                    }
                    let other = 3 - side;
                    let theirs = source.stages[other];
                    let Some(target) = self.slots.get(&new).cloned() else {
                        continue;
                    };
                    let mut collision = target.stages[other].is_some();
                    let retyped = match (theirs, target.stages[side]) {
                        (Some(a), Some(b)) => (kind(a.0) == 0o100000) != (kind(b.0) == 0o100000),
                        _ => false,
                    };
                    collision &= !retyped;
                    let gone = format!(
                        "CONFLICT (rename/delete): {old} renamed to {new} in {}, but deleted in {}.",
                        self.name(side),
                        self.name(other)
                    );
                    let mut slot = target;
                    if collision && theirs.is_some() {
                        let mut stages = [source.stages[0], None, None];
                        stages[side] = slot.stages[side];
                        stages[other] = theirs;
                        let mut names = [old.as_str(); 3];
                        names[side] = &new;
                        let (merged, clean) = self.content(&old, &stages, names, extra).await?;
                        slot.stages[side] = Some(merged);
                        if !clean {
                            self.say(&new, format!("CONFLICT (rename involved in collision): rename of {old} -> {new} has content conflicts AND collides with another path; this may result in nested conflict markers."));
                        }
                    } else if collision {
                        slot.conflict = true;
                        self.say(&new, gone);
                    } else {
                        slot.stages[0] = source.stages[0];
                        slot.names[0] = Some(old.clone());
                        if retyped {
                            if let Some(source) = self.slots.get_mut(&old) {
                                source.stages[0] = None;
                            }
                        } else if theirs.is_none() {
                            slot.conflict = true;
                            self.say(&new, gone);
                        } else {
                            slot.stages[other] = theirs;
                            slot.names[other] = Some(old.clone());
                        }
                    }
                    self.slots.insert(new, slot);
                    if !retyped {
                        self.slots.insert(old, Slot::default());
                    }
                }
            }
        }
        Ok(())
    }

    /// Decide one path. Leaves the result and perhaps a conflict.
    async fn settle(&mut self, path: String, mut slot: Slot, dir_in_way: bool) -> Res<()> {
        let mut path = path;
        let mut from_side = 0;
        let [base, a, b] = slot.stages;
        if dir_in_way {
            if a.is_none() && b.is_none() {
                return Ok(());
            }
            // The side with the file, not the one with the directory.
            let side = match (a, b) {
                (Some(_), None) => 1,
                (None, Some(_)) => 2,
                (a, _) if a == base => 1,
                _ => 2,
            };
            let new = self.unique(&path, side);
            let text = format!(
                "CONFLICT (file/directory): directory in the way of {path} from {}; moving it to {new} instead.",
                self.name(side)
            );
            self.say(&new, text);
            path = new;
            from_side = side;
            slot.conflict = true;
        }
        let names: [String; 3] =
            std::array::from_fn(|n| slot.names[n].clone().unwrap_or_else(|| path.clone()));
        let (result, clean) = match (base, a, b) {
            _ if a == b => (a, true),
            _ if a == base => (b, true),
            _ if b == base => (a, true),
            (_, Some(x), Some(y)) if kind(x.0) != kind(y.0) => {
                if self.depth > 0 {
                    self.conflicts.insert(path.clone(), slot.stages);
                    self.results.insert(path, base);
                    return Ok(());
                }
                let (move_a, move_b) = match (kind(x.0) == 0o100000, kind(y.0) == 0o100000) {
                    (true, _) => (true, false),
                    (_, true) => (false, true),
                    _ => (true, true),
                };
                let a_path = if move_a {
                    self.unique(&path, 1)
                } else {
                    path.clone()
                };
                let b_path = if move_b {
                    self.unique(&path, 2)
                } else {
                    path.clone()
                };
                let how = if move_a && move_b { "both" } else { "one" };
                self.say(&path, format!("CONFLICT (distinct types): {path} had different types on each side; renamed {how} of them so each can be recorded somewhere."));
                let same = |o: Option<File>, s: File| o.filter(|o| kind(o.0) == kind(s.0));
                self.conflicts
                    .insert(b_path.clone(), [same(base, y), None, b]);
                self.conflicts
                    .insert(a_path.clone(), [same(base, x), a, None]);
                if move_a && move_b {
                    self.results.insert(path, None);
                }
                self.results.insert(b_path, b);
                self.results.insert(a_path, a);
                return Ok(());
            }
            (_, Some(_), Some(_)) => {
                let extra = 2 * self.depth;
                let (merged, clean) = self
                    .content(
                        &path,
                        &slot.stages,
                        [&names[0], &names[1], &names[2]],
                        extra,
                    )
                    .await?;
                if clean && dir_in_way {
                    slot.stages = [None; 3];
                    slot.stages[from_side] = Some(merged);
                }
                if !clean {
                    let reason = match (base, kind(merged.0)) {
                        (_, MODE_GITLINK) => "submodule",
                        (None, _) => "add/add",
                        _ => "content",
                    };
                    self.say(
                        &path,
                        format!("CONFLICT ({reason}): Merge conflict in {path}"),
                    );
                }
                (Some(merged), clean)
            }
            (Some(_), one, _) => {
                let side = if one.is_some() { 1 } else { 2 };
                let kept = slot.stages[side];
                let quiet = slot.conflict && !dir_in_way && kept.map(|k| k.1) == base.map(|b| b.1);
                if !quiet {
                    let (modified, deleted) =
                        (self.name(side).to_string(), self.name(3 - side).to_string());
                    self.say(&path, format!("CONFLICT (modify/delete): {path} deleted in {deleted} and modified in {modified}.  Version {modified} of {path} left in tree."));
                }
                (if self.depth > 0 { base } else { kept }, false)
            }
            (None, one, two) => (one.or(two), true),
        };
        // A conflict of names goes away with the file.
        let gone = result.is_none() && !(a.is_none() && b.is_none() && slot.conflict);
        if !clean || (slot.conflict && !gone) {
            self.conflicts.insert(path.clone(), slot.stages);
        }
        self.results.insert(path, result);
        Ok(())
    }
}

/// Directories that a side moved as a whole: old name to new name.
async fn moved_dirs(
    repo: &Repo,
    renames: &[(String, String)],
    tree: Option<Oid>,
) -> Res<(HashMap<String, String>, Vec<String>)> {
    let mut split = Vec::new();
    let mut counts: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for (old, new) in renames {
        let (mut from, mut to) = (dir_of(old), dir_of(new));
        // Each parent moved too, as long as the last parts agree.
        while from != to && !from.is_empty() {
            *counts
                .entry(from.into())
                .or_default()
                .entry(to.into())
                .or_default() += 1;
            let last = |d: &str| d.rsplit('/').next().unwrap_or("").to_string();
            if to.is_empty() || last(from) != last(to) {
                break;
            }
            (from, to) = (dir_of(from), dir_of(to));
        }
    }
    let mut out = HashMap::new();
    for (from, targets) in counts {
        repo.host.tick(4).await?;
        if let Some(tree) = tree
            && repo.lookup(tree, &from).await?.is_some()
        {
            continue;
        }
        let best = targets.values().copied().max().unwrap_or(0);
        let mut top = targets.into_iter().filter(|t| t.1 == best);
        if let (Some((to, _)), None) = (top.next(), top.next()) {
            out.insert(from, to);
        } else {
            split.push(from);
        }
    }
    Ok((out, split))
}

impl Repo {
    /// Merge the changes of two trees since `base`.
    pub(crate) async fn merge_trees(
        &self,
        base: Option<Oid>,
        ours: Oid,
        theirs: Oid,
        options: &MergeOptions,
    ) -> Res<Merged> {
        self.merge_trees_at(base, ours, theirs, options, 0).await
    }

    async fn merge_trees_at(
        &self,
        base: Option<Oid>,
        ours: Oid,
        theirs: Oid,
        options: &MergeOptions,
        depth: usize,
    ) -> Res<Merged> {
        let done = |tree| Merged {
            tree,
            conflicts: BTreeMap::new(),
            messages: Vec::new(),
            about: Vec::new(),
            names: options.names.clone(),
        };
        if ours == theirs || base == Some(theirs) {
            return Ok(done(ours));
        }
        if base == Some(ours) {
            return Ok(done(theirs));
        }
        let everything = Pathspec::default();
        let changes = [
            self.diff_trees(base, Some(ours), &everything).await?,
            self.diff_trees(base, Some(theirs), &everything).await?,
        ];
        let count = changes[0].len() + changes[1].len();
        let _lease = self.host.lease(count * 400)?;
        self.host.tick(count as u64).await?;
        let mut merger = Merger {
            repo: self,
            options,
            depth,
            slots: BTreeMap::new(),
            results: BTreeMap::new(),
            conflicts: BTreeMap::new(),
            messages: BTreeMap::new(),
        };
        for (n, side) in changes.iter().enumerate() {
            for change in side {
                let old = file(&change.old);
                let new = file(&change.new);
                let slot = merger
                    .slots
                    .entry(change.path().to_string())
                    .or_insert_with(|| Slot {
                        stages: [old; 3],
                        ..Default::default()
                    });
                slot.stages[n + 1] = new;
            }
        }
        if let Some(rename_options) = options.renames {
            let mut renames: [Vec<(String, String)>; 2] = Default::default();
            let [one, two] = changes;
            for (n, side) in [one, two].into_iter().enumerate() {
                if !merger.wants_renames(n, &side) {
                    continue;
                }
                for change in self.find_renames(side, rename_options, &[]).await? {
                    if change.status == Status::Renamed {
                        renames[n].push((change.old_path().to_string(), change.path().to_string()));
                    }
                }
            }
            if let Some(quiet) = options.dir_renames
                && depth == 0
            {
                self.follow_dirs(&mut merger, &mut renames, [ours, theirs], quiet)
                    .await?;
            }
            merger.renames(renames).await?;
        }
        // Files where the other side may have a directory wait until it is
        // known what is left of that directory.
        let slots = std::mem::take(&mut merger.slots);
        let mut parents: HashSet<&str> = HashSet::new();
        for (path, slot) in &slots {
            if slot.stages[1].is_some() || slot.stages[2].is_some() {
                let mut dir = dir_of(path);
                while !dir.is_empty() && parents.insert(dir) {
                    dir = dir_of(dir);
                }
            }
        }
        let late: Vec<String> = slots
            .keys()
            .filter(|p| parents.contains(p.as_str()))
            .cloned()
            .collect();
        merger.slots = slots.clone();
        let mut waiting = Vec::new();
        for (path, slot) in slots {
            self.host.tick(1).await?;
            match late.contains(&path) {
                true => waiting.push((path, slot)),
                false => merger.settle(path, slot, false).await?,
            }
        }
        for (path, slot) in waiting.into_iter().rev() {
            let below = format!("{path}/");
            let blocked = merger
                .results
                .range(below.clone()..)
                .take_while(|(p, _)| p.starts_with(&below))
                .any(|(_, r)| r.is_some());
            merger.settle(path, slot, blocked).await?;
        }
        let tree = self
            .edit_tree(Some(ours), &merger.results)
            .await?
            .unwrap_or(Oid::EMPTY_TREE);
        if tree == Oid::EMPTY_TREE {
            self.odb.write(Kind::Tree, &[]).await?;
        }
        let (about, messages) = merger
            .messages
            .into_iter()
            .flat_map(|(path, texts)| texts.into_iter().map(move |t| (path.clone(), t)))
            .unzip();
        Ok(Merged {
            tree,
            conflicts: merger.conflicts,
            messages,
            about,
            names: options.names.clone(),
        })
    }

    /// Move what one side added to a directory that the other side renamed.
    async fn follow_dirs(
        &self,
        merger: &mut Merger<'_>,
        renames: &mut [Vec<(String, String)>; 2],
        trees: [Oid; 2],
        quiet: bool,
    ) -> Res<()> {
        let one = moved_dirs(self, &renames[0], Some(trees[0])).await?;
        let two = moved_dirs(self, &renames[1], Some(trees[1])).await?;
        for (n, split) in [&one.1, &two.1].into_iter().enumerate() {
            for dir in split {
                let fed = merger.slots.iter().any(|(path, s)| {
                    s.stages[0].is_none() && s.stages[2 - n].is_some() && dir_of(path) == dir
                });
                if fed {
                    merger.say(dir, format!("CONFLICT (directory rename split): Unclear where to rename {dir} to; it was renamed to multiple other directories, with no destination getting a majority of the files."));
                }
            }
        }
        let dirs = [one.0, two.0];
        for n in 0..2 {
            // `n` moved directories, `other` put files there.
            let other = 1 - n;
            if dirs[n].is_empty() {
                continue;
            }
            let added: Vec<String> = merger
                .slots
                .iter()
                .filter(|(_, s)| {
                    s.stages[0].is_none()
                        && s.stages[n + 1].is_none()
                        && s.stages[other + 1].is_some()
                })
                .map(|(p, _)| p.clone())
                .collect();
            for path in added {
                self.host.tick(2).await?;
                let mut dir = dir_of(&path);
                let to = loop {
                    if dir.is_empty() {
                        break None;
                    }
                    if dirs[other].contains_key(dir) {
                        break None;
                    }
                    if let Some(to) = dirs[n].get(dir) {
                        break Some(to);
                    }
                    dir = dir_of(dir);
                };
                let Some(to) = to else {
                    continue;
                };
                let rest = &path[dir.len() + 1..];
                let new = crate::index::join(to, rest);
                let taken = merger
                    .slots
                    .get(&new)
                    .is_some_and(|s| s.stages[1].is_some() || s.stages[2].is_some())
                    || self.lookup(trees[n], &new).await?.is_some();
                if taken {
                    merger.say(&new, format!("CONFLICT (implicit dir rename): Existing file/dir at {new} in the way of implicit directory rename(s) putting the following path(s) there: {path}."));
                    continue;
                }
                let Some(slot) = merger.slots.get_mut(&path) else {
                    continue;
                };
                let version = slot.stages[other + 1].take();
                let mut moved = Slot::default();
                moved.stages[other + 1] = version;
                moved.conflict = !quiet;
                merger.slots.insert(new.clone(), moved);
                let (adder, mover) = (
                    merger.name(other + 1).to_string(),
                    merger.name(n + 1).to_string(),
                );
                let source = renames[other].iter_mut().find(|r| r.1 == path);
                let text = match (&source, quiet) {
                    (None, true) => format!(
                        "Path updated: {path} added in {adder} inside a directory that was renamed in {mover}; moving it to {new}."
                    ),
                    (None, false) => format!(
                        "CONFLICT (file location): {path} added in {adder} inside a directory that was renamed in {mover}, suggesting it should perhaps be moved to {new}."
                    ),
                    (Some(r), true) => format!(
                        "Path updated: {} renamed to {path} in {adder}, inside a directory that was renamed in {mover}; moving it to {new}.",
                        r.0
                    ),
                    (Some(r), false) => format!(
                        "CONFLICT (file location): {} renamed to {path} in {adder}, inside a directory that was renamed in {mover}, suggesting it should perhaps be moved to {new}.",
                        r.0
                    ),
                };
                if let Some(source) = source {
                    source.1 = new.clone();
                }
                merger.say(&new, text);
            }
        }
        Ok(())
    }

    /// Merge two commits with the bases that git would use: several are
    /// merged into one first.
    pub(crate) async fn merge_commits(
        &self,
        ours: Oid,
        theirs: Oid,
        options: &MergeOptions,
    ) -> Res<Merged> {
        let bases = self.merge_bases(ours, &[theirs]).await?;
        let mut options = options.clone();
        let base = match &bases[..] {
            [] => {
                options.names[0] = "empty tree".into();
                None
            }
            [one] => {
                options.names[0] = self.short(one).await?;
                Some(self.tree_of(*one).await?)
            }
            many => {
                options.names[0] = "merged common ancestors".into();
                Some(self.virtual_base(many, &options, 1).await?)
            }
        };
        self.merge_trees(
            base,
            self.tree_of(ours).await?,
            self.tree_of(theirs).await?,
            &options,
        )
        .await
    }

    fn virtual_base<'a>(
        &'a self,
        bases: &'a [Oid],
        options: &'a MergeOptions,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Res<Oid>> + Send + 'a>> {
        Box::pin(async move {
            if depth > 20 {
                bail!("too many levels of merge bases");
            }
            // Oldest first.
            let mut bases = bases.to_vec();
            bases.reverse();
            let mut options = options.clone();
            options.names[1] = "Temporary merge branch 1".into();
            options.names[2] = "Temporary merge branch 2".into();
            let mut at = bases[0];
            let mut tree = self.tree_of(at).await?;
            for next in &bases[1..] {
                let below = self.merge_bases(at, &[*next]).await?;
                options.names[0] = match &below[..] {
                    [] => "empty tree".into(),
                    [one] => self.short(one).await?,
                    _ => "merged common ancestors".into(),
                };
                let base = match &below[..] {
                    [] => None,
                    [one] => Some(self.tree_of(*one).await?),
                    many => Some(self.virtual_base(many, &options, depth + 1).await?),
                };
                tree = self
                    .merge_trees_at(base, tree, self.tree_of(*next).await?, &options, depth)
                    .await?
                    .tree;
                // A commit that stands for both, to find further bases.
                let commit = Commit {
                    tree,
                    parents: vec![at, *next],
                    author: Ident::default(),
                    committer: Ident::default(),
                    extra: Vec::new(),
                    message: "merged tree".into(),
                };
                at = self.write_commit(&commit).await?;
            }
            Ok(tree)
        })
    }

    /// A tree with some paths set or taken out. `None` when nothing is left.
    pub(crate) fn edit_tree<'a>(
        &'a self,
        tree: Option<Oid>,
        edits: &'a BTreeMap<String, Option<File>>,
    ) -> Pin<Box<dyn Future<Output = Res<Option<Oid>>> + Send + 'a>> {
        Box::pin(async move {
            if edits.is_empty() {
                return Ok(tree);
            }
            let mut entries: BTreeMap<String, TreeEntry> = match tree {
                Some(tree) => self
                    .odb
                    .tree(&tree)
                    .await?
                    .into_iter()
                    .map(|e| (e.name.clone(), e))
                    .collect(),
                None => BTreeMap::new(),
            };
            let mut dirs: BTreeMap<&str, BTreeMap<String, Option<File>>> = BTreeMap::new();
            for (path, value) in edits {
                self.host.tick(1).await?;
                if let Some((dir, rest)) = path.split_once('/') {
                    dirs.entry(dir)
                        .or_default()
                        .insert(rest.to_string(), *value);
                } else if let Some((mode, oid)) = value {
                    entries.insert(
                        path.clone(),
                        TreeEntry {
                            mode: *mode,
                            name: path.clone(),
                            oid: *oid,
                        },
                    );
                } else if entries.get(path).is_some_and(|e| !e.is_tree()) {
                    entries.remove(path);
                }
            }
            for (dir, below) in dirs {
                let old = entries.get(dir).filter(|e| e.is_tree()).map(|e| e.oid);
                match self.edit_tree(old, &below).await? {
                    Some(oid) => {
                        entries.insert(
                            dir.into(),
                            TreeEntry {
                                mode: MODE_TREE,
                                name: dir.into(),
                                oid,
                            },
                        );
                    }
                    None if old.is_some() => {
                        entries.remove(dir);
                    }
                    None => {}
                }
            }
            if entries.is_empty() {
                return Ok(None);
            }
            let mut list: Vec<TreeEntry> = entries.into_values().collect();
            Ok(Some(
                self.odb.write(Kind::Tree, &encode_tree(&mut list)).await?,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merge(base: &str, ours: &str, theirs: &str, style: ConflictStyle) -> (String, usize) {
        let options = TextOptions {
            style,
            ..Default::default()
        };
        let (out, n) = merge_text(
            base.as_bytes(),
            ours.as_bytes(),
            theirs.as_bytes(),
            ["b", "o", "t"],
            &options,
        );
        (String::from_utf8(out).unwrap(), n)
    }

    #[test]
    fn both_sides() {
        let got = merge(
            "1\n2\n3\n4\n5\n",
            "one\n2\n3\n4\n5\n",
            "1\n2\n3\n4\nfive\n",
            ConflictStyle::Merge,
        );
        assert_eq!(got, ("one\n2\n3\n4\nfive\n".into(), 0));
        // The same change on both sides is no conflict.
        let got = merge("1\n2\n", "1\nx\n", "1\nx\n", ConflictStyle::Merge);
        assert_eq!(got, ("1\nx\n".into(), 0));
        let got = merge("1\n2\n3\n", "1\na\n3\n", "1\nb\n3\n", ConflictStyle::Merge);
        assert_eq!(
            got,
            ("1\n<<<<<<< o\na\n=======\nb\n>>>>>>> t\n3\n".into(), 1)
        );
        // Neighbours conflict.
        assert_eq!(
            merge("1\n2\n", "a\n2\n", "1\nb\n", ConflictStyle::Merge).1,
            1
        );
    }

    #[test]
    fn styles() {
        let (base, ours, theirs) = ("1\n2\n3\n", "1\ns\na\n3\n", "1\ns\nb\n3\n");
        assert_eq!(
            merge(base, ours, theirs, ConflictStyle::Merge).0,
            "1\ns\n<<<<<<< o\na\n=======\nb\n>>>>>>> t\n3\n"
        );
        assert_eq!(
            merge(base, ours, theirs, ConflictStyle::Diff3).0,
            "1\n<<<<<<< o\ns\na\n||||||| b\n2\n=======\ns\nb\n>>>>>>> t\n3\n"
        );
        assert_eq!(
            merge(base, ours, theirs, ConflictStyle::Zdiff3).0,
            "1\ns\n<<<<<<< o\na\n||||||| b\n2\n=======\nb\n>>>>>>> t\n3\n"
        );
    }

    #[test]
    fn line_ends() {
        // A side without a line end gets one before the marker.
        assert_eq!(
            merge("1", "2", "3", ConflictStyle::Merge).0,
            "<<<<<<< o\n2\n=======\n3\n>>>>>>> t\n"
        );
        assert_eq!(
            merge(
                "a\r\n1\r\n",
                "a\r\n2\r\n",
                "a\r\n3\r\n",
                ConflictStyle::Merge
            )
            .0,
            "a\r\n<<<<<<< o\r\n2\r\n=======\r\n3\r\n>>>>>>> t\r\n"
        );
        assert_eq!(
            merge("", "a\n", "b\n", ConflictStyle::Merge).0,
            "<<<<<<< o\na\n=======\nb\n>>>>>>> t\n"
        );
    }
}
