//! The working tree: reading files as git stores them, writing files as the
//! user wants them, and finding out what changed.
//!
//! THREAT[TM-GIT-022]: every write goes through [`Repo::write_work_file`],
//! which checks the path and never passes through a symlink, so a tree cannot
//! place a file outside of the working tree.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use bashkit::{FileType, Metadata};

use crate::diff::{Change, Side, Source, Status, sort_changes};
use crate::error::{GitError, Res, bail};
use crate::hash::{Oid, object_id};
use crate::ignore::{Attr, Attributes, Ignore};
use crate::index::{ASSUME_VALID, Entry, INTENT, Index, SKIP_WORKTREE, safe_path};
use crate::object::{Kind, MODE_EXEC, MODE_FILE, MODE_GITLINK, MODE_LINK};
use crate::pathspec::Pathspec;
use crate::repo::{LINKS_ARE_FILES, LINKS_FAIL, Repo};

/// What git records of a file's metadata.
pub(crate) fn stamp(meta: &Metadata) -> ((u32, u32), u32) {
    let (secs, nanos) = crate::host::epoch(meta.modified);
    ((secs as u32, nanos), meta.size as u32)
}

/// What the file system can keep: `core.fileMode`, `core.symlinks`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Keeps {
    pub(crate) modes: bool,
    pub(crate) links: bool,
}

impl Keeps {
    pub(crate) const ALL: Self = Self {
        modes: true,
        links: true,
    };
}

pub(crate) fn mode_of(meta: &Metadata, keeps: Keeps, known: Option<u32>) -> u32 {
    match meta.file_type {
        FileType::Symlink => MODE_LINK,
        FileType::Directory => MODE_GITLINK,
        // The target of the link is the text of a file.
        _ if !keeps.links && known == Some(MODE_LINK) => MODE_LINK,
        _ if !keeps.modes => known.filter(|m| *m != MODE_LINK).unwrap_or(MODE_FILE),
        _ if meta.mode & 0o100 != 0 => MODE_EXEC,
        _ => MODE_FILE,
    }
}

/// Line ends of a path, from its attributes and the configuration.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct LineEnds {
    /// Turn CRLF into LF on the way in.
    clean: bool,
    /// Turn LF into CRLF on the way out.
    crlf_out: bool,
    /// Only for content that looks like text.
    auto: bool,
}

/// Questions to the file system that are open at the same time.
pub(crate) const AT_ONCE: usize = 16;

/// "a/b/" and "c" of "a/b/c".
fn split_dir(path: &str) -> (&str, &str) {
    path.split_at(path.rfind('/').map_or(0, |at| at + 1))
}

impl Repo {
    pub(crate) fn keeps(&self) -> Keeps {
        Keeps {
            modes: self.config.bool("core.filemode") != Some(false),
            links: self.config.bool("core.symlinks") != Some(false)
                && self.refused_links.load(Relaxed) != LINKS_ARE_FILES,
        }
    }

    async fn attributes(&self) -> Res<Arc<Attributes>> {
        if let Some(attrs) = &*crate::host::lock(&self.attrs) {
            return Ok(attrs.clone());
        }
        let attrs = Arc::new(Attributes::load(self, None).await?);
        *crate::host::lock(&self.attrs) = Some(attrs.clone());
        Ok(attrs)
    }

    pub(crate) async fn attrs_of(&self, path: &str) -> Res<HashMap<String, Attr>> {
        self.attributes().await?.of(path).await
    }

    async fn line_ends(&self, path: &str) -> Res<LineEnds> {
        let attrs = self.attrs_of(path).await?;
        if let Some(Attr::Value(name)) = attrs.get("filter") {
            // Programs of a repository never run here, and content that skips
            // a filter would be wrong.
            let filter = |what: &str| {
                self.config
                    .get(&format!("filter.{name}.{what}"))
                    .is_some_and(|v| !v.is_empty())
            };
            if filter("clean") || filter("smudge") || filter("process") {
                bail!("{path}: filter '{name}' is not supported");
            }
        }
        let autocrlf = self.config.get("core.autocrlf").unwrap_or("false");
        let native_crlf = self.config.get("core.eol") == Some("crlf");
        let crlf = |out: bool| LineEnds {
            clean: true,
            crlf_out: out,
            auto: false,
        };
        let out = match autocrlf {
            "input" => false,
            v if crate::config::parse_bool(v) == Some(true) => true,
            _ => native_crlf,
        };
        Ok(match (attrs.get("text"), attrs.get("eol")) {
            (Some(Attr::Unset), _) => LineEnds::default(),
            (text, Some(Attr::Value(eol))) if eol == "lf" || eol == "crlf" => LineEnds {
                auto: matches!(text, Some(Attr::Value(v)) if v == "auto"),
                ..crlf(eol == "crlf")
            },
            (Some(Attr::Set), _) => crlf(out),
            (Some(Attr::Value(v)), _) if v == "auto" => LineEnds {
                auto: true,
                ..crlf(out)
            },
            _ if autocrlf == "input" || crate::config::parse_bool(autocrlf) == Some(true) => {
                LineEnds {
                    auto: true,
                    ..crlf(out)
                }
            }
            _ => LineEnds::default(),
        })
    }

    /// Bytes of a file as they are stored in an object.
    pub(crate) async fn clean(&self, path: &str, data: Vec<u8>) -> Res<Vec<u8>> {
        let ends = self.line_ends(path).await?;
        if !ends.clean || !data.contains(&b'\r') {
            return Ok(data);
        }
        if ends.auto {
            if looks_binary(&data) {
                return Ok(data);
            }
            // Content that already has CRLF in the index stays as it is.
            if let Some(stored) = self.stored_blob(path).await?
                && stored.data.windows(2).any(|w| w == b"\r\n")
            {
                return Ok(data);
            }
        }
        let mut out = Vec::with_capacity(data.len());
        for (n, b) in data.iter().enumerate() {
            if *b != b'\r' || data.get(n + 1) != Some(&b'\n') {
                out.push(*b);
            }
        }
        Ok(out)
    }

    async fn stored_blob(&self, path: &str) -> Res<Option<Arc<crate::object::Object>>> {
        let index = Index::load(self).await?;
        match index.get(path) {
            Some(entry) if entry.mode != MODE_GITLINK => self.odb.read_opt(&entry.oid).await,
            _ => Ok(None),
        }
    }

    /// Stored bytes as they are written to a file.
    pub(crate) async fn smudge(&self, path: &str, data: &[u8]) -> Res<Option<Vec<u8>>> {
        let ends = self.line_ends(path).await?;
        if !ends.crlf_out || !data.contains(&b'\n') {
            return Ok(None);
        }
        if ends.auto && (looks_binary(data) || data.windows(2).any(|w| w == b"\r\n")) {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(data.len() + data.len() / 20);
        for (n, b) in data.iter().enumerate() {
            if *b == b'\n' && (n == 0 || data[n - 1] != b'\r') {
                out.push(b'\r');
            }
            out.push(*b);
        }
        Ok(Some(out))
    }

    /// Whether a directory above `path` is really a symlink or a file.
    pub(crate) async fn blocked_parent(&self, path: &str) -> Res<Option<String>> {
        for (at, _) in path.match_indices('/') {
            let parent = &path[..at];
            if crate::host::lock(&self.real_dirs).contains(parent) {
                continue;
            }
            match self.host.lstat(&self.full(parent)).await? {
                Some(meta) if meta.file_type.is_dir() => {
                    crate::host::lock(&self.real_dirs).insert(parent.to_string());
                }
                Some(_) => return Ok(Some(parent.to_string())),
                None => return Ok(None),
            }
        }
        Ok(None)
    }

    /// Metadata of a tracked path. Nothing when a parent is a symlink.
    pub(crate) async fn work_stat(&self, path: &str) -> Res<Option<Metadata>> {
        if self.blocked_parent(path).await?.is_some() {
            return Ok(None);
        }
        self.host.lstat(&self.full(path)).await
    }

    /// A file of the working tree as git stores it.
    pub(crate) async fn read_work_file(&self, path: &str, mode: u32) -> Res<Vec<u8>> {
        let full = self.full(path);
        if mode == MODE_LINK {
            if !self.keeps().links
                && self
                    .host
                    .lstat(&full)
                    .await?
                    .is_some_and(|m| m.file_type.is_file())
            {
                return self.host.read(&full).await;
            }
            let target = self.host.fs.read_link(&full).await?;
            return Ok(target.to_string_lossy().into_owned().into_bytes());
        }
        let Some(data) = self.host.read_opt(&full).await? else {
            bail!("could not open '{path}' for reading: No such file or directory");
        };
        let _lease = self.host.lease(data.len())?;
        self.clean(path, data).await
    }

    /// Several files at once, as they are on disk, in the order asked for.
    /// Nothing for what is no file. The file systems that matter here take a
    /// while to answer and answer many questions at a time.
    pub(crate) async fn read_work_files(&self, paths: &[&str]) -> Res<Vec<Option<Vec<u8>>>> {
        let one = async |path: &str| match self.work_stat(path).await? {
            Some(meta) if meta.file_type.is_file() => self.host.read_opt(&self.full(path)).await,
            _ => Ok(None),
        };
        let all = futures_util::future::join_all(paths.iter().map(|path| one(path))).await;
        all.into_iter().collect()
    }

    /// Write a file of a tree to the working tree and return its entry.
    pub(crate) async fn write_work_file(&self, path: &str, mode: u32, oid: Oid) -> Res<Entry> {
        if mode == MODE_GITLINK {
            return self.write_work_data(path, mode, oid, b"", false).await;
        }
        let blob = self.odb.blob(&oid).await?;
        self.write_work_data(path, mode, oid, &blob.data, false)
            .await
    }

    /// The same with content that is at hand.
    pub(crate) async fn write_work_data(
        &self,
        path: &str,
        mode: u32,
        oid: Oid,
        data: &[u8],
        anywhere: bool,
    ) -> Res<Entry> {
        let wrote = self.put_work_data(path, mode, oid, data, anywhere).await;
        wrote.map_err(|e| e.about("unable to create file", path))
    }

    async fn put_work_data(
        &self,
        path: &str,
        mode: u32,
        oid: Oid,
        data: &[u8],
        anywhere: bool,
    ) -> Res<Entry> {
        if !anywhere && !safe_path(path) {
            return Err(GitError::error(128, format!("invalid path '{path}'")));
        }
        if crate::object::name_to_bytes(path).len() != path.len() {
            bail!(
                "unable to create file {}: the name is not UTF-8",
                self.quote(path)
            );
        }
        let full = self.full(path);
        if let Some(parent) = self.blocked_parent(path).await? {
            // The caller has checked that nothing of value is there.
            self.host.remove(&self.full(&parent)).await?;
        }
        let mut entry = Entry::new(path, mode, oid);
        if entry.mode == MODE_GITLINK {
            self.host.mkdirs(&full).await?;
            return Ok(entry);
        }
        match self.host.lstat(&full).await? {
            Some(meta) if meta.file_type.is_dir() => {
                self.host.remove_all(&full).await?;
                self.forget_dirs();
            }
            // Never write through a link that is there.
            Some(meta) if meta.file_type.is_symlink() || entry.mode == MODE_LINK => {
                self.host.remove(&full).await?;
            }
            _ => {}
        }
        if entry.mode == MODE_LINK && self.config.bool("core.symlinks") == Some(false) {
            self.host.write(&full, data).await?;
        } else if entry.mode == MODE_LINK {
            let target = String::from_utf8_lossy(data).into_owned();
            if target.is_empty() || target.contains('\0') {
                bail!("unable to create symlink {path}: Invalid argument");
            }
            if let Some(parent) = full.parent() {
                self.host.mkdirs(parent).await?;
            }
            if let Err(e) = self
                .host
                .fs
                .symlink(std::path::Path::new(&target), &full)
                .await
            {
                let refused = matches!(&e, bashkit::Error::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied);
                if !refused || self.refused_links.load(Relaxed) == LINKS_FAIL {
                    return Err(match refused {
                        true => GitError::error(
                            1,
                            format!(
                                "unable to create symlink {path}: this folder does not allow a link to '{target}'\n\
                             hint: 'git config core.symlinks false' makes links plain files here"
                            ),
                        ),
                        false => e.into(),
                    });
                }
                self.refused_links.store(LINKS_ARE_FILES, Relaxed);
                self.host.write(&full, data).await?;
            }
        } else {
            match self.smudge(path, data).await? {
                Some(changed) => self.host.write(&full, &changed).await?,
                None => self.host.write(&full, data).await?,
            }
            let want = if entry.mode == MODE_EXEC {
                0o755
            } else {
                0o644
            };
            let _ = self.host.fs.chmod(&full, want).await;
        }
        if let Some(meta) = self.host.lstat(&full).await? {
            (entry.mtime, entry.size) = stamp(&meta);
        }
        Ok(entry)
    }

    pub(crate) fn forget_dirs(&self) {
        crate::host::lock(&self.real_dirs).clear();
    }

    /// Remove a file and the directories that become empty.
    pub(crate) async fn remove_work_file(&self, path: &str) -> Res<()> {
        if self.blocked_parent(path).await?.is_some() {
            return Ok(());
        }
        let full = self.full(path);
        match self.host.lstat(&full).await? {
            None => return Ok(()),
            Some(meta) if meta.file_type.is_dir() => {
                // A submodule: only when it is empty.
                let _ = self.host.fs.remove(&full, false).await;
            }
            Some(_) => {
                let gone = self.host.remove(&full).await;
                gone.map_err(|e| e.about("unable to unlink old", &format!("'{path}'")))?;
            }
        }
        self.forget_dirs();
        let top = self.top()?.to_path_buf();
        if let Some(parent) = full.parent() {
            self.prune_dirs(parent, &top).await?;
        }
        Ok(())
    }

    /// Remove empty directories upward, but keep the one the command is in.
    async fn prune_dirs(&self, dir: &std::path::Path, top: &std::path::Path) -> Res<()> {
        let mut dir = dir.to_path_buf();
        while dir != top && dir.starts_with(top) && !self.host.cwd.starts_with(&dir) {
            if !self.host.is_dir(&dir).await?
                || !self.host.list(&dir).await?.is_empty()
                || self.host.fs.remove(&dir, false).await.is_err()
                || !dir.pop()
            {
                break;
            }
        }
        Ok(())
    }

    /// Store a file of the working tree and return its entry.
    pub(crate) async fn add_file(
        &self,
        path: &str,
        meta: &Metadata,
        known: Option<u32>,
    ) -> Res<Entry> {
        if !safe_path(path) {
            return Err(GitError::error(128, format!("Invalid path '{path}'")));
        }
        let mode = mode_of(meta, self.keeps(), known);
        let data = self.read_work_file(path, mode).await?;
        let _lease = self.host.lease(data.len())?;
        let oid = self.odb.write(Kind::Blob, &data).await?;
        let mut entry = Entry::new(path, mode, oid);
        (entry.mtime, entry.size) = stamp(meta);
        Ok(entry)
    }

    /// Whether the file differs from its entry. `Ok(None)`: the same.
    async fn compare(
        &self,
        index: &Index,
        entry: &Entry,
        meta: Option<&Metadata>,
    ) -> Res<Option<Compared>> {
        let Some(meta) = meta else {
            return Ok(Some(Compared::Gone));
        };
        if entry.mode == MODE_GITLINK {
            if !meta.file_type.is_dir() {
                return Ok(Some(Compared::Changed(mode_of(meta, Keeps::ALL, None))));
            }
            // Compare with what is checked out in it, if anything is.
            let full = self.full(&entry.path);
            let Some(dir) = crate::repo::git_dir_at(&self.host, &full).await? else {
                return Ok(None);
            };
            let sub = Box::pin(Repo::open(
                &self.host,
                dir,
                Some(full),
                None,
                &Default::default(),
            ))
            .await?;
            return Ok(match sub.head().await? {
                Some(oid) if oid != entry.oid => Some(Compared::Submodule(oid)),
                _ => None,
            });
        }
        if meta.file_type.is_dir() {
            return Ok(Some(Compared::Gone));
        }
        let mode = mode_of(meta, self.keeps(), Some(entry.mode));
        if mode != entry.mode {
            return Ok(Some(Compared::Changed(mode)));
        }
        if entry.has(INTENT) {
            return Ok(Some(Compared::Changed(mode)));
        }
        let (mtime, size) = stamp(meta);
        // The same time and size as when it was read, and not written in the
        // same moment as the index: nothing changed.
        let known = entry.mtime != (0, 0) && entry.mtime == mtime && entry.size == size;
        if known && entry.mtime < index.stamp {
            return Ok(None);
        }
        if entry.size != 0 && entry.mtime != (0, 0) && entry.size != size && !self.converts() {
            return Ok(Some(Compared::Changed(mode)));
        }
        let data = self.read_work_file(&entry.path, mode).await?;
        self.host.tick(1 + data.len() as u64 / 512).await?;
        if object_id("blob", &data) == Some(entry.oid) {
            return Ok(if known {
                None
            } else {
                Some(Compared::Same(mtime, size))
            });
        }
        Ok(Some(Compared::Changed(mode)))
    }

    /// Whether files may differ in size from their objects.
    fn converts(&self) -> bool {
        self.config.get("core.autocrlf").is_some() || self.config.get("core.eol").is_some()
    }

    /// Changes from the index to the working tree. Updates what the index
    /// knows of unchanged files.
    pub(crate) async fn diff_index_work(
        &self,
        index: &mut Index,
        spec: &Pathspec,
    ) -> Res<Vec<Change>> {
        self.top()?;
        let mut out = Vec::new();
        let mut fresh = Vec::new();
        // One listing for each directory instead of one `lstat` for each file.
        let mut listings: HashMap<String, HashMap<String, Metadata>> = HashMap::new();
        let mut n = 0;
        while n < index.entries.len() {
            let entry = &index.entries[n];
            self.host.tick(1).await?;
            if !spec.matches(&entry.path) {
                n += 1;
                continue;
            }
            if entry.stage > 0 {
                let path = entry.path.to_string();
                let meta = self.work_stat(&path).await?;
                let ours = index.entries[n..]
                    .iter()
                    .take_while(|e| *e.path == *path)
                    .find(|e| e.stage == 2);
                let trust = self.keeps();
                out.push(Change {
                    status: Status::Unmerged,
                    // Without our side the first one there is gives the name.
                    old: ours
                        .or(meta.is_none().then_some(entry))
                        .map(crate::diff::entry_side),
                    new: meta.filter(|m| !m.file_type.is_dir()).map(|m| Side {
                        path: path.clone(),
                        mode: mode_of(&m, trust, None),
                        oid: Oid::ZERO,
                        source: Source::WorkFile,
                    }),
                    score: 0,
                });
                n += index.entries[n..]
                    .iter()
                    .take_while(|e| *e.path == *path)
                    .count();
                continue;
            }
            n += 1;
            if entry.has(ASSUME_VALID | SKIP_WORKTREE) {
                continue;
            }
            let (dir, name) = split_dir(&entry.path);
            if !listings.contains_key(dir) {
                // Files of a directory come before and after its subdirectories.
                listings.retain(|known, _| dir.starts_with(known.as_str()));
                let next = index.entries[n - 1..]
                    .iter()
                    .take(4096)
                    .filter(|e| spec.matches(&e.path));
                let mut dirs: Vec<&str> = Vec::new();
                for dir in next.map(|e| split_dir(&e.path).0) {
                    if dirs.len() < AT_ONCE
                        && dirs.last() != Some(&dir)
                        && !dirs.contains(&dir)
                        && !listings.contains_key(dir)
                    {
                        dirs.push(dir);
                    }
                }
                let list = async |dir: &str| -> Res<(String, HashMap<String, Metadata>)> {
                    let entries = match self.blocked_parent(dir).await? {
                        Some(_) => Vec::new(),
                        None => {
                            self.host
                                .list(&self.full(dir.trim_end_matches('/')))
                                .await?
                        }
                    };
                    Ok((
                        dir.to_string(),
                        entries.into_iter().map(|e| (e.name, e.metadata)).collect(),
                    ))
                };
                for found in futures_util::future::join_all(dirs.into_iter().map(list)).await {
                    let (dir, entries) = found?;
                    listings.insert(dir, entries);
                }
            }
            let meta = listings.get(dir).and_then(|l| l.get(name));
            let side = |mode, oid| Side {
                path: entry.path.to_string(),
                mode,
                oid,
                source: Source::WorkFile,
            };
            let old = || (!entry.has(INTENT)).then(|| crate::diff::entry_side(entry));
            match self.compare(index, entry, meta).await? {
                None => {}
                Some(Compared::Same(mtime, size)) => fresh.push((n - 1, mtime, size)),
                Some(Compared::Gone) => {
                    out.push(Change::new(Some(crate::diff::entry_side(entry)), None))
                }
                Some(Compared::Changed(mode)) => {
                    out.push(Change::new(old(), Some(side(mode, Oid::ZERO))));
                }
                Some(Compared::Submodule(oid)) => {
                    out.push(Change::new(old(), Some(side(MODE_GITLINK, oid))));
                }
            }
        }
        index.refreshed |= !fresh.is_empty();
        for (n, mtime, size) in fresh {
            index.entries[n].mtime = mtime;
            index.entries[n].size = size;
        }
        sort_changes(&mut out);
        Ok(out)
    }

    /// Whether one tracked file has local changes.
    pub(crate) async fn is_changed(&self, index: &Index, entry: &Entry) -> Res<bool> {
        if entry.has(SKIP_WORKTREE) {
            return Ok(false);
        }
        let meta = self.work_stat(&entry.path).await?;
        Ok(!matches!(
            self.compare(index, entry, meta.as_ref()).await?,
            None | Some(Compared::Same(..))
        ))
    }

    /// Files that are not tracked, and those that are ignored. Directories
    /// end in `/`.
    pub(crate) async fn untracked(
        &self,
        index: &Index,
        spec: &Pathspec,
        ignore: &Ignore,
        options: Untracked,
    ) -> Res<(Vec<String>, Vec<String>)> {
        self.top()?;
        let mut out = (Vec::new(), Vec::new());
        let mut stack = vec![(String::new(), false)];
        let list = async |(dir, in_ignored): (String, bool)| -> Res<_> {
            let entries = self
                .host
                .list(&self.full(dir.trim_end_matches('/')))
                .await?;
            Ok((dir, in_ignored, entries))
        };
        while !stack.is_empty() {
            let some = stack.split_off(stack.len().saturating_sub(AT_ONCE));
            let some = futures_util::future::join_all(some.into_iter().map(&list)).await;
            let some = some.into_iter().collect::<Res<Vec<_>>>()?;
            for (dir, in_ignored, entry) in some
                .into_iter()
                .flat_map(|(d, i, all)| all.into_iter().map(move |e| (d.clone(), i, e)))
            {
                if entry.name == ".git" {
                    continue;
                }
                let path = format!("{dir}{}", entry.name);
                let is_dir = entry.metadata.file_type.is_dir();
                if !is_dir {
                    if index.has_path(&path) || !spec.matches(&path) {
                        continue;
                    }
                    if in_ignored || ignore.is_ignored(&path, false).await? {
                        if options.ignored {
                            out.1.push(path);
                        }
                    } else {
                        out.0.push(path);
                    }
                    continue;
                }
                let below = format!("{path}/");
                if index.get(&path).is_some_and(|e| e.mode == MODE_GITLINK) {
                    continue;
                }
                if !spec.may_match_below(&below) {
                    continue;
                }
                let tracked = !index.below(&below).is_empty();
                let ignored = in_ignored || ignore.is_ignored(&path, true).await?;
                if ignored && !tracked {
                    if options.ignored {
                        if options.all_ignored {
                            stack.push((below, true));
                        } else if self.has_files(&path).await? {
                            out.1.push(below);
                        }
                    }
                    continue;
                }
                // A repository in ours is one thing, whatever is in it.
                if !tracked
                    && self
                        .host
                        .exists(&self.full(&format!("{path}/.git")))
                        .await?
                    && crate::repo::git_dir_at(&self.host, &self.full(&path))
                        .await?
                        .is_some()
                {
                    if spec.matches(&below) {
                        out.0.push(below);
                    }
                    continue;
                }
                if tracked || options.all || !spec.is_empty() && !spec.matches(&path) {
                    stack.push((below, ignored && !tracked));
                    continue;
                }
                match self.dir_state(&below, ignore).await? {
                    DirState::Empty => {
                        if options.empty_dirs {
                            out.0.push(below);
                        }
                    }
                    DirState::AllIgnored => {
                        if options.ignored {
                            if options.all_ignored {
                                stack.push((below, false));
                            } else {
                                out.1.push(below);
                            }
                        }
                    }
                    DirState::Untracked { some_ignored } => {
                        out.0.push(below.clone());
                        if options.ignored && some_ignored {
                            self.ignored_below(&below, ignore, &mut out.1).await?;
                        }
                    }
                }
            }
        }
        out.0.sort();
        out.1.sort();
        Ok(out)
    }

    async fn has_files(&self, dir: &str) -> Res<bool> {
        let mut stack = vec![dir.to_string()];
        while let Some(dir) = stack.pop() {
            for entry in self.host.list(&self.full(&dir)).await? {
                if !entry.metadata.file_type.is_dir() {
                    return Ok(true);
                }
                stack.push(format!("{dir}/{}", entry.name));
            }
        }
        Ok(false)
    }

    /// What a directory without tracked files holds.
    async fn dir_state(&self, dir: &str, ignore: &Ignore) -> Res<DirState> {
        let mut stack = vec![dir.to_string()];
        let (mut untracked, mut ignored) = (false, false);
        while let Some(dir) = stack.pop() {
            for entry in self
                .host
                .list(&self.full(dir.trim_end_matches('/')))
                .await?
            {
                if entry.name == ".git" {
                    continue;
                }
                let path = format!("{dir}{}", entry.name);
                let is_dir = entry.metadata.file_type.is_dir();
                if ignore.is_ignored(&path, is_dir).await? {
                    ignored |= !is_dir || self.has_files(&path).await?;
                } else if is_dir {
                    stack.push(format!("{path}/"));
                } else {
                    untracked = true;
                }
            }
        }
        Ok(match (untracked, ignored) {
            (true, some_ignored) => DirState::Untracked { some_ignored },
            (false, true) => DirState::AllIgnored,
            (false, false) => DirState::Empty,
        })
    }

    async fn ignored_below(&self, dir: &str, ignore: &Ignore, out: &mut Vec<String>) -> Res<()> {
        let mut stack = vec![dir.to_string()];
        while let Some(dir) = stack.pop() {
            for entry in self
                .host
                .list(&self.full(dir.trim_end_matches('/')))
                .await?
            {
                let path = format!("{dir}{}", entry.name);
                let is_dir = entry.metadata.file_type.is_dir();
                if ignore.is_ignored(&path, is_dir).await? {
                    out.push(if is_dir { format!("{path}/") } else { path });
                } else if is_dir {
                    stack.push(format!("{path}/"));
                }
            }
        }
        Ok(())
    }
}

enum Compared {
    /// Only the metadata is new.
    Same((u32, u32), u32),
    Gone,
    Changed(u32),
    Submodule(Oid),
}

enum DirState {
    Empty,
    AllIgnored,
    Untracked { some_ignored: bool },
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Untracked {
    /// List the files of a directory instead of its name.
    pub(crate) all: bool,
    pub(crate) ignored: bool,
    pub(crate) all_ignored: bool,
    pub(crate) empty_dirs: bool,
}

/// The stricter test that git uses for line ends.
fn looks_binary(data: &[u8]) -> bool {
    let mut odd = 0;
    for (n, b) in data.iter().enumerate() {
        match b {
            0 => return true,
            b'\r' if data.get(n + 1) != Some(&b'\n') => return true,
            7 | 8 | 9 | 10 | 12 | 13 | 27 => {}
            127 => odd += 1,
            b if *b < 32 => odd += 1,
            _ => {}
        }
    }
    odd > 0 && (data.len() - odd) >> 7 < odd
}

// ---- moving from one tree to another ----

/// What to do when the index or the working tree has local changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Local {
    /// Keep them where the trees agree, refuse where they do not.
    Keep,
    /// Overwrite them.
    Discard,
}

impl Repo {
    /// Change index and working tree from `old` to `new`, as `checkout` does.
    /// `what` completes the message about files in the way.
    pub(crate) async fn switch_tree(
        &self,
        index: &mut Index,
        old: Option<Oid>,
        new: Option<Oid>,
        local: Local,
        what: &str,
    ) -> Res<()> {
        let everything = Pathspec::default();
        if local == Local::Discard {
            return self.reset_tree(index, new).await;
        }
        if index.has_conflicts() {
            return Err(self.resolve_first(index));
        }
        let changes = self.diff_trees(old, new, &everything).await?;
        let mut write: Vec<Side> = Vec::new();
        let mut remove: Vec<String> = Vec::new();
        let mut dirty = Vec::new();
        let mut in_way = Vec::new();
        let mut in_way_remove = Vec::new();
        let ignore = Ignore::load(self, true, &[]).await?;
        for change in changes {
            let path = change.path().to_string();
            let entry = index.get(&path);
            let same = |side: &Option<Side>| match (side, entry) {
                (Some(side), Some(entry)) => side.oid == entry.oid && side.mode == entry.mode,
                (None, None) => true,
                _ => false,
            };
            if same(&change.new) && entry.is_some() {
                continue;
            }
            if !same(&change.old) {
                if change.new.is_none() && entry.is_none() {
                    continue;
                }
                dirty.push(path);
                continue;
            }
            match entry {
                Some(entry) => {
                    let meta = self.work_stat(&path).await?;
                    if meta.is_some()
                        && !matches!(
                            self.compare(index, entry, meta.as_ref()).await?,
                            None | Some(Compared::Same(..)) | Some(Compared::Submodule(_))
                        )
                    {
                        dirty.push(path);
                        continue;
                    }
                }
                None => {
                    if let Some(side) = &change.new
                        && let Some(other) = self.untracked_in_way(index, side, &ignore).await?
                    {
                        in_way.push(other);
                        continue;
                    }
                }
            }
            match change.new {
                Some(side) => write.push(side),
                None => remove.push(path),
            }
        }
        in_way_remove.sort();
        self.refuse(dirty, in_way, in_way_remove, what)?;
        self.apply_tree(index, remove, write).await?;
        if let Some(new) = new
            && index.known_tree("").is_none()
            && self
                .diff_tree_index(Some(new), index, &everything)
                .await?
                .is_empty()
        {
            index.know_tree("", new);
        }
        Ok(())
    }

    /// An untracked file that `side` would overwrite.
    pub(crate) async fn untracked_in_way(
        &self,
        index: &Index,
        side: &Side,
        ignore: &Ignore,
    ) -> Res<Option<String>> {
        if let Some(parent) = self.blocked_parent(&side.path).await? {
            let tracked = index.has_path(&parent);
            return Ok((!tracked && !ignore.is_ignored(&parent, false).await?).then_some(parent));
        }
        let full = self.full(&side.path);
        let Some(meta) = self.host.lstat(&full).await? else {
            return Ok(None);
        };
        if meta.file_type.is_dir() {
            if side.mode == MODE_GITLINK {
                return Ok(None);
            }
            // Tracked files in it are removed by the same step.
            let (files, _) = self
                .untracked(
                    index,
                    &Pathspec::exact(&side.path),
                    ignore,
                    Untracked {
                        all: true,
                        ..Default::default()
                    },
                )
                .await?;
            return Ok(files.into_iter().next());
        }
        if ignore.is_ignored(&side.path, false).await? {
            return Ok(None);
        }
        let mode = mode_of(&meta, self.keeps(), Some(side.mode));
        if mode == side.mode {
            let data = self.read_work_file(&side.path, mode).await?;
            if object_id("blob", &data) == Some(side.oid) {
                return Ok(None);
            }
        }
        Ok(Some(side.path.clone()))
    }

    /// The error of a step that would lose local work.
    pub(crate) fn refuse(
        &self,
        mut dirty: Vec<String>,
        mut untracked: Vec<String>,
        removed: Vec<String>,
        what: &str,
    ) -> Res<()> {
        if dirty.is_empty() && untracked.is_empty() && removed.is_empty() {
            return Ok(());
        }
        dirty.sort();
        dirty.dedup();
        untracked.sort();
        untracked.dedup();
        let (verb, advice) = match what {
            "checkout" => ("checkout", "switch branches"),
            "merge" => ("merge", "merge"),
            other => (other, other),
        };
        let list = |paths: &[String]| paths.iter().map(|p| format!("\t{p}\n")).collect::<String>();
        let mut text = String::new();
        if !dirty.is_empty() {
            text.push_str(&format!(
                "error: Your local changes to the following files would be overwritten by {verb}:\n{}\
                 Please commit your changes or stash them before you {advice}.\n",
                list(&dirty)
            ));
        }
        if !untracked.is_empty() {
            text.push_str(&format!(
                "error: The following untracked working tree files would be overwritten by {verb}:\n{}\
                 Please move or remove them before you {advice}.\n",
                list(&untracked)
            ));
        }
        text.push_str("Aborting\n");
        Err(GitError::Exit {
            code: 1,
            message: text,
        })
    }

    pub(crate) fn resolve_first(&self, index: &Index) -> GitError {
        let mut text = String::new();
        for path in index.conflicts().keys() {
            text.push_str(&format!("{path}: needs merge\n"));
        }
        text.push_str("error: you need to resolve your current index first\n");
        GitError::Exit {
            code: 1,
            message: text,
        }
    }

    /// Remove and write files, and record them in the index.
    pub(crate) async fn apply_tree(
        &self,
        index: &mut Index,
        remove: Vec<String>,
        write: Vec<Side>,
    ) -> Res<()> {
        for path in &remove {
            self.remove_work_file(path).await?;
        }
        self.forget_dirs();
        let mut entries = Vec::with_capacity(write.len());
        for side in &write {
            entries.push(
                self.write_work_file(&side.path, side.mode, side.oid)
                    .await?,
            );
        }
        if entries.len() + remove.len() > 200 {
            // One pass instead of an insertion for each.
            let mut gone: HashSet<&str> = remove.iter().map(String::as_str).collect();
            gone.extend(write.iter().map(|s| s.path.as_str()));
            let mut all: Vec<Entry> = std::mem::take(&mut index.entries);
            all.retain(|e| !gone.contains(&*e.path));
            all.extend(entries);
            index.set_all(all);
        } else {
            for path in &remove {
                index.remove(path);
            }
            for entry in entries {
                index.put(entry);
            }
        }
        Ok(())
    }

    /// Make index and working tree equal to a tree, whatever they hold.
    async fn reset_tree(&self, index: &mut Index, new: Option<Oid>) -> Res<()> {
        let everything = Pathspec::default();
        let staged = self.diff_tree_index(new, index, &everything).await?;
        let mut write: Vec<Side> = Vec::new();
        let mut remove = Vec::new();
        let mut handled = HashSet::new();
        for change in staged {
            let path = change.path().to_string();
            match change.old {
                Some(side) => write.push(side),
                None => remove.push(path.clone()),
            }
            handled.insert(path);
        }
        // Files that `add -N` promised are in no diff, and go as well.
        for entry in index
            .entries
            .iter()
            .filter(|e| e.has(INTENT) && e.stage == 0)
        {
            if handled.insert(entry.path.to_string()) {
                let there = match new {
                    Some(tree) => self.lookup(tree, &entry.path).await?,
                    None => None,
                };
                match there {
                    Some((mode, oid)) => write.push(Side::object(&entry.path, mode, oid)),
                    None => remove.push(entry.path.to_string()),
                }
            }
        }
        for change in self.diff_index_work(index, &everything).await? {
            let path = change.path();
            if handled.contains(path) {
                continue;
            }
            if let Some(entry) = index.get(path)
                && entry.mode != MODE_GITLINK
            {
                write.push(crate::diff::entry_side(entry));
            }
        }
        for path in &remove {
            index.remove(path);
        }
        self.apply_tree(index, remove, write).await?;
        if let Some(new) = new
            && index.known_tree("").is_none()
        {
            index.know_tree("", new);
        }
        Ok(())
    }
}
