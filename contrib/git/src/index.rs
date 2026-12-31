//! The index file (`.git/index`), versions 2, 3 and 4.

use std::collections::{BTreeMap, HashMap};

use bashkit::vfs_join;

use crate::error::{Res, bail, fatal};
use crate::hash::Oid;
use crate::host::Lease;
use crate::object::{
    Kind, MODE_GITLINK, MODE_TREE, TreeEntry, canonical_mode, encode_tree, name_from_bytes,
    name_to_bytes,
};
use crate::odb::{Odb, be32, sha1};
use crate::repo::Repo;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct Entry {
    pub(crate) path: Box<str>,
    pub(crate) oid: Oid,
    pub(crate) mode: u32,
    pub(crate) stage: u8,
    /// Seconds and nanoseconds. Zero when nothing is known.
    pub(crate) mtime: (u32, u32),
    pub(crate) size: u32,
    pub(crate) flags: u8,
    /// ctime, dev, ino, uid, gid: kept for real git, never compared.
    pub(crate) other: [u32; 6],
}

pub(crate) const ASSUME_VALID: u8 = 1;
pub(crate) const INTENT: u8 = 2;
pub(crate) const SKIP_WORKTREE: u8 = 4;

impl Entry {
    pub(crate) fn new(path: &str, mode: u32, oid: Oid) -> Self {
        Self {
            path: path.into(),
            oid,
            mode: canonical_mode(mode),
            ..Self::default()
        }
    }

    pub(crate) fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    fn key(&self) -> (&[u8], u8) {
        (self.path.as_bytes(), self.stage)
    }
}

#[derive(Default)]
pub(crate) struct Index {
    /// Sorted by path, then stage.
    pub(crate) entries: Vec<Entry>,
    /// Tree of a directory ("" or "a/b/") whose entries did not change since,
    /// with their number.
    trees: HashMap<String, (usize, Oid)>,
    /// When the file was written: entries as new as that may have changed
    /// again without a sign.
    pub(crate) stamp: (u32, u32),
    /// Metadata of unchanged files was learned that is worth saving.
    pub(crate) refreshed: bool,
    /// The format of the file, 2 to 4. 0: as it needs to be.
    pub(crate) version: u32,
    #[allow(dead_code)]
    lease: Lease,
}

impl Index {
    pub(crate) async fn load(repo: &Repo) -> Res<Self> {
        let host = &repo.host;
        let path = repo.index_path();
        let meta = match host.fs.stat(&path).await {
            Ok(meta) => meta,
            Err(bashkit::Error::Io(e)) if crate::host::is_missing(&e) => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let Some(bytes) = host.read_opt(&path).await? else {
            return Ok(Self::default());
        };
        let _raw = host.lease(bytes.len())?;
        host.tick(bytes.len() as u64 / 512).await?;
        let mut index = Self::parse(&bytes)?;
        let held: usize = index.entries.iter().map(|e| e.path.len() + 88).sum();
        index.lease = host.lease(held)?;
        let (secs, nanos) = crate::host::epoch(meta.modified);
        index.stamp = (secs as u32, nanos);
        Ok(index)
    }

    /// THREAT[TM-GIT-022]: an index may come from anywhere. Lengths are checked
    /// before use, and paths that could leave the working tree are refused.
    pub(crate) fn parse(bytes: &[u8]) -> Res<Self> {
        let bad = || fatal!("index file corrupt");
        if bytes.len() < 32 || &bytes[..4] != b"DIRC" {
            bail!("index file smaller than expected or with a bad signature");
        }
        let version = be32(&bytes[4..8]);
        if !(2..=4).contains(&version) {
            bail!("bad index version {version}");
        }
        let count = be32(&bytes[8..12]) as usize;
        let end = bytes.len() - 20;
        if bytes[end..] != [0; 20] && sha1(&[&bytes[..end]])?.0 != bytes[end..] {
            return Err(bad());
        }
        if count > end / 40 {
            return Err(bad());
        }
        let mut entries: Vec<Entry> = Vec::with_capacity(count);
        let mut at = 12;
        let mut last: Vec<u8> = Vec::new();
        for _ in 0..count {
            let head = bytes.get(at..at + 62).ok_or_else(bad)?;
            let word = |n: usize| be32(&head[n * 4..]);
            let flags = u16::from_be_bytes([head[60], head[61]]);
            let mut entry_flags = 0;
            if flags & 0x8000 != 0 {
                entry_flags |= ASSUME_VALID;
            }
            let mut len = 62;
            if flags & 0x4000 != 0 {
                let more = bytes.get(at + 62..at + 64).ok_or_else(bad)?;
                if more[0] & 0x40 != 0 {
                    entry_flags |= SKIP_WORKTREE;
                }
                if more[0] & 0x20 != 0 {
                    entry_flags |= INTENT;
                }
                len = 64;
            }
            let name_at = at + len;
            let rest = bytes.get(name_at..end).ok_or_else(bad)?;
            let name: Vec<u8>;
            if version == 4 {
                let mut used = 0;
                let mut strip = 0usize;
                loop {
                    let b = *rest.get(used).ok_or_else(bad)?;
                    used += 1;
                    strip = strip.checked_mul(128).ok_or_else(bad)? | (b & 0x7f) as usize;
                    if b & 0x80 == 0 {
                        break;
                    }
                    strip = strip.checked_add(1).ok_or_else(bad)?;
                }
                let tail = &rest[used..];
                let nul = tail.iter().position(|b| *b == 0).ok_or_else(bad)?;
                let keep = last.len().checked_sub(strip).ok_or_else(bad)?;
                last.truncate(keep);
                last.extend_from_slice(&tail[..nul]);
                name = last.clone();
                at = name_at + used + nul + 1;
            } else {
                let nul = rest.iter().position(|b| *b == 0).ok_or_else(bad)?;
                name = rest[..nul].to_vec();
                at += (len + nul + 8) & !7;
            }
            let mode = word(6);
            if mode & 0o170000 == MODE_TREE {
                bail!("the sparse index format is not supported");
            }
            let path = name_from_bytes(&name);
            if !safe_path(&path) {
                bail!("invalid path '{path}' in index");
            }
            entries.push(Entry {
                path: path.into(),
                oid: Oid::from_bytes(&head[40..]).ok_or_else(bad)?,
                mode: canonical_mode(mode),
                stage: (flags >> 12 & 3) as u8,
                mtime: (word(2), word(3)),
                size: word(9),
                flags: entry_flags,
                other: [word(0), word(1), word(4), word(5), word(7), word(8)],
            });
        }
        let mut trees = HashMap::new();
        while at + 8 <= end {
            let name = &bytes[at..at + 4];
            let size = be32(&bytes[at + 4..]) as usize;
            let data = bytes
                .get(at + 8..(at + 8).checked_add(size).ok_or_else(bad)?)
                .filter(|_| at + 8 + size <= end)
                .ok_or_else(bad)?;
            match name {
                b"TREE" => trees = parse_trees(data).unwrap_or_default(),
                // Lower case: the file cannot be understood without it.
                n if n[0].is_ascii_lowercase() => bail!(
                    "index uses {} extension, which we do not understand",
                    String::from_utf8_lossy(name)
                ),
                _ => {}
            }
            at += 8 + size;
        }
        // Names of other encodings can sort differently as text.
        if !entries.is_sorted_by(|a, b| a.key() < b.key()) {
            entries.sort_by(|a, b| a.key().cmp(&b.key()));
            if entries.windows(2).any(|w| w[0].key() == w[1].key()) {
                bail!(
                    "multiple stage entries for merged file '{}'",
                    entries[0].path
                );
            }
        }
        Ok(Self {
            entries,
            trees,
            stamp: (0, 0),
            refreshed: false,
            version,
            lease: Lease::default(),
        })
    }

    pub(crate) fn encode(&self) -> Res<Vec<u8>> {
        let mut order: Vec<&Entry> = self.entries.iter().collect();
        if order.iter().any(|e| !e.path.is_ascii()) {
            order.sort_by_cached_key(|e| (name_to_bytes(&e.path).into_owned(), e.stage));
        }
        let extended = order.iter().any(|e| e.has(INTENT | SKIP_WORKTREE));
        let mut out = Vec::with_capacity(self.entries.len() * 100 + 100);
        out.extend(b"DIRC");
        let version = match (self.version, extended) {
            (4, _) => 4u32,
            (_, true) => 3,
            _ => 2,
        };
        out.extend(version.to_be_bytes());
        let mut last: Vec<u8> = Vec::new();
        out.extend((order.len() as u32).to_be_bytes());
        for e in order {
            let start = out.len();
            let o = &e.other;
            for word in [
                o[0], o[1], e.mtime.0, e.mtime.1, o[2], o[3], e.mode, o[4], o[5], e.size,
            ] {
                out.extend(word.to_be_bytes());
            }
            out.extend(e.oid.0);
            let name = name_to_bytes(&e.path);
            let mut flags = name.len().min(0xfff) as u16 | (e.stage as u16) << 12;
            if e.has(ASSUME_VALID) {
                flags |= 0x8000;
            }
            let more = e.has(INTENT | SKIP_WORKTREE);
            if more {
                flags |= 0x4000;
            }
            out.extend(flags.to_be_bytes());
            if more {
                let mut bits = 0u16;
                if e.has(SKIP_WORKTREE) {
                    bits |= 0x4000;
                }
                if e.has(INTENT) {
                    bits |= 0x2000;
                }
                out.extend(bits.to_be_bytes());
            }
            if version == 4 {
                // How much of the last name goes, and what comes.
                let same = last.iter().zip(name.iter()).take_while(|p| p.0 == p.1);
                let same = same.count();
                let mut strip = last.len() - same;
                let mut bytes = vec![(strip & 0x7f) as u8];
                strip >>= 7;
                while strip > 0 {
                    strip -= 1;
                    bytes.push(0x80 | (strip & 0x7f) as u8);
                    strip >>= 7;
                }
                out.extend(bytes.iter().rev());
                out.extend_from_slice(&name[same..]);
                out.push(0);
                last = name.into_owned();
                continue;
            }
            out.extend_from_slice(&name);
            let len = out.len() - start;
            out.resize(start + ((len + 8) & !7), 0);
        }
        if let Some(trees) = self.encode_trees() {
            out.extend(b"TREE");
            out.extend((trees.len() as u32).to_be_bytes());
            out.extend(trees);
        }
        let sum = sha1(&[&out])?;
        out.extend(sum.0);
        Ok(out)
    }

    pub(crate) async fn save(&self, repo: &Repo) -> Res<()> {
        repo.host.tick(self.entries.len() as u64 / 4).await?;
        let bytes = self.encode()?;
        let _lease = repo.host.lease(bytes.len())?;
        repo.host.replace_locked(&repo.index_path(), &bytes).await
    }

    /// A second index in memory.
    pub(crate) fn copy(&self, host: &crate::host::Host) -> Res<Self> {
        Ok(Self {
            entries: self.entries.clone(),
            trees: self.trees.clone(),
            stamp: self.stamp,
            refreshed: self.refreshed,
            version: self.version,
            lease: host.lease(self.entries.iter().map(|e| e.path.len() + 88).sum())?,
        })
    }

    // ---- entries ----

    fn position(&self, path: &str, stage: u8) -> Result<usize, usize> {
        self.entries
            .binary_search_by(|e| e.key().cmp(&(path.as_bytes(), stage)))
    }

    /// The merged entry of a path.
    pub(crate) fn get(&self, path: &str) -> Option<&Entry> {
        self.stage(path, 0)
    }

    pub(crate) fn stage(&self, path: &str, stage: u8) -> Option<&Entry> {
        self.position(path, stage).ok().map(|n| &self.entries[n])
    }

    pub(crate) fn get_mut(&mut self, path: &str) -> Option<&mut Entry> {
        self.position(path, 0).ok().map(|n| &mut self.entries[n])
    }

    /// Whether the path is there in any stage.
    pub(crate) fn has_path(&self, path: &str) -> bool {
        let at = self.position(path, 0).unwrap_or_else(|n| n);
        self.entries.get(at).is_some_and(|e| &*e.path == path)
    }

    /// Entries below a directory "a/b/".
    pub(crate) fn below(&self, dir: &str) -> &[Entry] {
        let start = self.entries.partition_point(|e| &*e.path < dir);
        let len = self.entries[start..].partition_point(|e| e.path.starts_with(dir));
        &self.entries[start..start + len]
    }

    pub(crate) fn has_dir(&self, dir: &str) -> bool {
        !self
            .below(&format!("{}/", dir.trim_end_matches('/')))
            .is_empty()
    }

    fn touch(&mut self, path: &str) {
        if self.trees.is_empty() {
            return;
        }
        self.trees.remove("");
        for (at, _) in path.match_indices('/') {
            self.trees.remove(&path[..=at]);
        }
    }

    /// Put an entry in place of all others of its path, of files below it, and
    /// of a file where one of its directories is.
    pub(crate) fn put(&mut self, entry: Entry) {
        let path = entry.path.to_string();
        if let Ok(n) = self.position(&path, entry.stage) {
            if self.entries[n].oid != entry.oid
                || self.entries[n].mode != entry.mode
                || self.entries[n].flags != entry.flags
            {
                self.touch(&path);
            }
            self.entries[n] = entry;
        } else {
            self.touch(&path);
            if entry.stage == 0 {
                self.remove(&path);
                self.remove_dir(&path);
                for (at, _) in path.match_indices('/') {
                    self.remove(&path[..at]);
                }
            } else if let Ok(n) = self.position(&path, 0) {
                self.entries.remove(n);
            }
            let n = self.position(&path, entry.stage).unwrap_or_else(|n| n);
            self.entries.insert(n, entry);
        }
    }

    /// Remove a path in all stages.
    pub(crate) fn remove(&mut self, path: &str) -> bool {
        let start = self.position(path, 0).unwrap_or_else(|n| n);
        let len = self.entries[start..]
            .iter()
            .take_while(|e| &*e.path == path)
            .count();
        if len > 0 {
            self.touch(path);
            self.entries.drain(start..start + len);
        }
        len > 0
    }

    pub(crate) fn remove_dir(&mut self, dir: &str) {
        let dir = format!("{dir}/");
        let len = self.below(&dir).len();
        if len > 0 {
            let start = self.entries.partition_point(|e| *e.path < *dir);
            self.touch(&dir);
            self.trees.retain(|d, _| !d.starts_with(&dir));
            self.entries.drain(start..start + len);
        }
    }

    /// Replace everything. For a large tree this is much less work than one
    /// `put` per entry.
    pub(crate) fn set_all(&mut self, mut entries: Vec<Entry>) {
        entries.sort_by(|a, b| a.key().cmp(&b.key()));
        self.entries = entries;
        self.trees.clear();
    }

    pub(crate) fn has_conflicts(&self) -> bool {
        self.entries.iter().any(|e| e.stage > 0)
    }

    /// Paths with conflicts and which stages they have.
    pub(crate) fn conflicts(&self) -> BTreeMap<String, [Option<&Entry>; 3]> {
        let mut out: BTreeMap<String, [Option<&Entry>; 3]> = BTreeMap::new();
        for e in &self.entries {
            if e.stage > 0 {
                out.entry(e.path.to_string()).or_default()[e.stage as usize - 1] = Some(e);
            }
        }
        out
    }

    // ---- trees ----

    /// The tree of a directory, when nothing below it changed since it was
    /// written.
    pub(crate) fn known_tree(&self, dir: &str) -> Option<Oid> {
        self.trees.get(dir).map(|t| t.1)
    }

    pub(crate) fn know_tree(&mut self, dir: &str, oid: Oid) {
        let count = self.below(dir).len();
        self.trees.insert(dir.to_string(), (count, oid));
    }

    /// Write the trees that are not known yet and return the top one.
    pub(crate) async fn write_tree(&mut self, odb: &Odb) -> Res<Oid> {
        if let Some(entry) = self.entries.iter().find(|e| e.stage > 0) {
            return Err(crate::error::GitError::Exit {
                code: 128,
                message: format!(
                    "{}: unmerged ({})\nfatal: git-write-tree: error building trees\n",
                    entry.path, entry.oid
                ),
            });
        }
        if let Some(oid) = self.known_tree("") {
            return Ok(oid);
        }
        struct Open {
            dir: String,
            start: usize,
            entries: Vec<TreeEntry>,
        }
        let mut found: Vec<(String, usize, Oid)> = Vec::new();
        let mut stack = vec![Open {
            dir: String::new(),
            start: 0,
            entries: Vec::new(),
        }];
        let mut n = 0;
        loop {
            odb.host.tick(1).await?;
            let path: &str = self.entries.get(n).map_or("", |e| &e.path);
            // Close the directories that this path is not in.
            while let Some(top) = stack.last()
                && (n >= self.entries.len() || !path.starts_with(&top.dir))
            {
                let Some(mut done) = stack.pop() else { break };
                let data = encode_tree(&mut done.entries);
                let oid = odb.write(Kind::Tree, &data).await?;
                // A path that is only planned makes the tree differ from the
                // index, so do not remember it.
                if !self.entries[done.start..n].iter().any(|e| e.has(INTENT)) {
                    found.push((done.dir.clone(), n - done.start, oid));
                }
                let Some(parent) = stack.last_mut() else {
                    for (dir, count, oid) in found {
                        self.trees.insert(dir, (count, oid));
                    }
                    return Ok(oid);
                };
                if !done.entries.is_empty() {
                    parent.entries.push(TreeEntry {
                        mode: MODE_TREE,
                        name: done.dir[parent.dir.len()..done.dir.len() - 1].to_string(),
                        oid,
                    });
                }
            }
            let Some(top) = stack.last_mut() else {
                bail!("cannot build trees");
            };
            let rest = &path[top.dir.len()..];
            if let Some(slash) = rest.find('/') {
                let dir = path[..top.dir.len() + slash + 1].to_string();
                if let Some((count, oid)) = self.trees.get(&dir)
                    && *count > 0
                {
                    top.entries.push(TreeEntry {
                        mode: MODE_TREE,
                        name: rest[..slash].to_string(),
                        oid: *oid,
                    });
                    n += count;
                    continue;
                }
                stack.push(Open {
                    dir,
                    start: n,
                    entries: Vec::new(),
                });
                continue;
            }
            let entry = &self.entries[n];
            if !entry.has(INTENT) {
                if entry.mode != MODE_GITLINK && !odb.contains(&entry.oid).await? {
                    bail!(
                        "invalid object {:o} {} for '{}'\nerror: Error building trees",
                        entry.mode,
                        entry.oid,
                        entry.path
                    );
                }
                top.entries.push(TreeEntry {
                    mode: entry.mode,
                    name: rest.to_string(),
                    oid: entry.oid,
                });
            }
            n += 1;
        }
    }

    /// The `TREE` extension.
    fn encode_trees(&self) -> Option<Vec<u8>> {
        self.trees.get("")?;
        // Every directory, with how many are directly in it.
        let mut children: BTreeMap<&str, usize> = BTreeMap::from([("", 0)]);
        for entry in &self.entries {
            let mut parent = "";
            for (at, _) in entry.path.match_indices('/') {
                let dir = &entry.path[..=at];
                if !children.contains_key(dir) {
                    children.insert(dir, 0);
                    *children.entry(parent).or_default() += 1;
                }
                parent = dir;
            }
        }
        let mut out = Vec::new();
        // Git wants the order of a walk where names sort by length first.
        fn put(
            dir: &str,
            index: &Index,
            children: &BTreeMap<&str, usize>,
            out: &mut Vec<u8>,
            depth: usize,
        ) -> Option<()> {
            if depth > 200 {
                return None;
            }
            let name = dir.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            out.extend_from_slice(&name_to_bytes(name));
            out.push(0);
            let count = *children.get(dir)?;
            match index.trees.get(dir) {
                Some((entries, oid)) => {
                    out.extend(format!("{entries} {count}\n").bytes());
                    out.extend(oid.0);
                }
                None => out.extend(format!("-1 {count}\n").bytes()),
            }
            let mut below: Vec<&str> = children
                .range::<str, _>((std::ops::Bound::Excluded(dir), std::ops::Bound::Unbounded))
                .map(|(d, _)| *d)
                .take_while(|d| d.starts_with(dir))
                .filter(|d| !d[dir.len()..d.len() - 1].contains('/'))
                .collect();
            below.sort_by_key(|d| (d.len(), *d));
            for child in below {
                put(child, index, children, out, depth + 1)?;
            }
            Some(())
        }
        put("", self, &children, &mut out, 0)?;
        Some(out)
    }
}

fn parse_trees(data: &[u8]) -> Option<HashMap<String, (usize, Oid)>> {
    let mut out = HashMap::new();
    let mut at = 0;
    // Directory and how many of its subdirectories are still to come.
    let mut stack: Vec<(String, usize)> = Vec::new();
    while at < data.len() {
        let nul = at + data[at..].iter().position(|b| *b == 0)?;
        let name = name_from_bytes(&data[at..nul]);
        let end = nul + data[nul..].iter().position(|b| *b == b'\n')?;
        let text = std::str::from_utf8(&data[nul + 1..end]).ok()?;
        let (count, subtrees) = text.split_once(' ')?;
        let count: i64 = count.parse().ok()?;
        let subtrees: usize = subtrees.parse().ok()?;
        at = end + 1;
        while stack.last().is_some_and(|s| s.1 == 0) {
            stack.pop();
        }
        let dir = match stack.last_mut() {
            Some(parent) => {
                parent.1 -= 1;
                format!("{}{name}/", parent.0)
            }
            None => String::new(),
        };
        if count >= 0 {
            out.insert(dir.clone(), (count as usize, Oid::from_bytes(&data[at..])?));
            at += 20;
        }
        stack.push((dir, subtrees));
    }
    Some(out)
}

/// Whether a path from a repository may be used in the working tree.
///
/// THREAT[TM-GIT-022]: no way out of the tree, none into `.git`, also not by
/// the spellings that some host filesystems take for `.git`.
pub(crate) fn safe_path(path: &str) -> bool {
    !path.is_empty() && path.split('/').all(safe_name) && !path.contains('\0')
}

fn safe_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return false;
    }
    // HFS+ ignores these characters.
    let plain: String = name
        .chars()
        .filter(
            |c| !matches!(*c as u32, 0x200c..=0x200f | 0x202a..=0x202e | 0x206a..=0x206f | 0xfeff),
        )
        .collect::<String>()
        .to_ascii_lowercase();
    if plain == ".git" {
        return false;
    }
    // NTFS: a backslash separates, `git~1` is the short name of `.git`, and
    // dots, spaces and streams at the end are dropped.
    for part in plain.split('\\') {
        let base = part.split(':').next().unwrap_or("");
        let base = base.trim_end_matches(['.', ' ']);
        if base == ".git" || base == "git~1" {
            return false;
        }
    }
    true
}

/// `dir/name` for a repository path.
pub(crate) fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{}/{name}", dir.trim_end_matches('/'))
    }
}

impl Repo {
    pub(crate) fn index_path(&self) -> std::path::PathBuf {
        match self.host.var_set("GIT_INDEX_FILE") {
            Some(path) => self.host.resolve(path),
            None => vfs_join(&self.git_dir, "index"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(paths: &[&str]) -> Index {
        let mut index = Index::default();
        for path in paths {
            index.put(Entry::new(path, 0o100644, Oid::EMPTY_BLOB));
        }
        index
    }

    #[test]
    fn round_trip() {
        let mut index = index(&["b", "a/x", "a.c", "a/y/z", "\u{e9}"]);
        index.entries[0].flags = SKIP_WORKTREE;
        index.trees.insert("".into(), (5, Oid::EMPTY_TREE));
        index.trees.insert("a/y/".into(), (1, Oid::EMPTY_TREE));
        let bytes = index.encode().unwrap();
        let back = Index::parse(&bytes).unwrap();
        assert_eq!(back.entries, index.entries);
        assert_eq!(back.trees, index.trees);
        for cut in 0..bytes.len() {
            assert!(Index::parse(&bytes[..cut]).is_err());
        }
    }

    #[test]
    fn a_file_replaces_a_directory_and_back() {
        let mut index = index(&["a/x", "a/y", "ab"]);
        index.put(Entry::new("a", 0o100644, Oid::EMPTY_BLOB));
        assert_eq!(index.entries.len(), 2);
        index.put(Entry::new("a/b/c", 0o100644, Oid::EMPTY_BLOB));
        assert!(index.get("a").is_none());
        assert!(index.has_dir("a/b"));
        assert!(!index.has_dir("x"));
    }

    #[test]
    fn unsafe_paths() {
        for bad in [
            "",
            "/a",
            "a/",
            "a//b",
            "../a",
            "a/../b",
            ".git/config",
            "a/.GIT/x",
            ".git",
            "./a",
            ".g\u{200c}it/x",
            "git~1/x",
            ".git./x",
            ".git \\x",
            ".git::$INDEX_ALLOCATION/x",
            "a\\.git\\x",
        ] {
            assert!(!safe_path(bad), "{bad}");
        }
        for good in [
            ".gitignore",
            "a/.github/x",
            "git",
            "a b",
            "..a",
            "a..",
            "x.git",
        ] {
            assert!(safe_path(good), "{good}");
        }
    }
}
