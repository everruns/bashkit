//! References: loose files, `packed-refs`, symbolic references and reflogs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bashkit::vfs_join;

use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::lock;
use crate::object::Ident;
use crate::repo::Repo;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Direct(Oid),
    Symbolic(String),
}

/// `packed-refs`: the value, and the object under a tag when it is recorded.
pub(crate) type Packed = BTreeMap<String, (Oid, Option<Oid>)>;

/// Whether git allows this name.
///
/// THREAT[TM-GIT-020]: a name becomes a path below the repository, also when
/// it came from a remote, so nothing outside this set is ever joined.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "@"
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains(|c: char| c.is_ascii_control() || " ~^:?*[\\".contains(c))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

/// A name usable for a branch: valid, and not mistaken for an option.
pub(crate) fn valid_branch(name: &str) -> bool {
    !name.starts_with('-') && name != "HEAD" && valid_name(&format!("refs/heads/{name}"))
}

/// What may be written at all, even where a bad name is let through: below
/// `refs/` without a step up, or directly in the git directory.
fn is_safe(name: &str) -> bool {
    is_pseudo(name) || name.starts_with("refs/") && !leads_out(name)
}

fn leads_out(name: &str) -> bool {
    name.starts_with('/') || name.split('/').any(|part| part == "..")
}

/// The last guard for every path made of a name: one that leads out stands
/// for a file that is never there.
fn inside(name: &str) -> &str {
    if leads_out(name) {
        "refs/.invalid"
    } else {
        name
    }
}

/// What every working tree has for itself.
const OWN: [&str; 3] = ["refs/bisect", "refs/worktree", "refs/rewritten"];

pub(crate) fn is_own(name: &str) -> bool {
    OWN.iter().any(|dir| {
        name.strip_prefix(dir)
            .is_some_and(|r| r.is_empty() || r.starts_with('/'))
    })
}

/// Names directly in the git directory, such as `HEAD` and `ORIG_HEAD`.
fn is_pseudo(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b == b'_' || b == b'-')
}

pub(crate) fn short(name: &str) -> &str {
    ["refs/heads/", "refs/tags/", "refs/remotes/", "refs/"]
        .iter()
        .find_map(|p| name.strip_prefix(p))
        .unwrap_or(name)
}

/// As transfers show names: other references than these keep all of it.
pub(crate) fn pretty(name: &str) -> &str {
    ["refs/heads/", "refs/tags/", "refs/remotes/"]
        .iter()
        .find_map(|p| name.strip_prefix(p))
        .unwrap_or(name)
}

/// What a reference must hold for a change to go ahead.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Expect {
    Anything,
    Missing,
    Value(Oid),
}

pub(crate) struct LogEntry {
    pub(crate) old: Oid,
    pub(crate) new: Oid,
    pub(crate) who: Ident,
    pub(crate) message: String,
}

impl Repo {
    pub(crate) fn ref_path(&self, name: &str) -> PathBuf {
        // `main-worktree/HEAD` is the one of the first working tree.
        if let Some(rest) = name.strip_prefix("main-worktree/")
            && (is_pseudo(rest) || is_own(rest))
        {
            return vfs_join(&self.common_dir, inside(rest));
        }
        let own = is_pseudo(name) || is_own(name);
        vfs_join(
            if own { &self.git_dir } else { &self.common_dir },
            inside(name),
        )
    }

    pub(crate) async fn packed_refs(&self) -> Res<Arc<Packed>> {
        if let Some(packed) = &*lock(&self.packed) {
            return Ok(packed.clone());
        }
        let mut out = Packed::new();
        let path = vfs_join(&self.common_dir, "packed-refs");
        if let Some(text) = self.host.read_opt(&path).await? {
            let mut last: Option<String> = None;
            for line in text.split(|b| *b == b'\n') {
                self.host.tick(1).await?;
                if line.is_empty() || line[0] == b'#' {
                    continue;
                }
                if line[0] == b'^' {
                    if let (Some(name), Some(oid)) = (&last, Oid::parse_bytes(&line[1..]))
                        && let Some(entry) = out.get_mut(name)
                    {
                        entry.1 = Some(oid);
                    }
                    continue;
                }
                let bad = || {
                    GitError::fatal(format!(
                        "unexpected line in {}: {}",
                        path.display(),
                        String::from_utf8_lossy(line)
                    ))
                };
                if line.len() < 42 || line[40] != b' ' {
                    return Err(bad());
                }
                let oid = Oid::parse_bytes(&line[..40]).ok_or_else(bad)?;
                let name = String::from_utf8_lossy(&line[41..]).into_owned();
                if valid_name(&name) {
                    out.insert(name.clone(), (oid, None));
                    last = Some(name);
                }
            }
        }
        let out = Arc::new(out);
        *lock(&self.packed) = Some(out.clone());
        Ok(out)
    }

    /// What a reference holds, without following it.
    pub(crate) async fn ref_target(&self, name: &str) -> Res<Option<Target>> {
        let path = self.ref_path(name);
        let content = match self.host.is_dir(&path).await? {
            true => None,
            false => self.host.read_opt(&path).await?,
        };
        if let Some(content) = content {
            let text = String::from_utf8_lossy(&content);
            if let Some(target) = text.strip_prefix("ref:") {
                let target = target.trim();
                if !valid_name(target) {
                    bail!("bad symbolic reference in {name}");
                }
                return Ok(Some(Target::Symbolic(target.to_string())));
            }
            // FETCH_HEAD and MERGE_HEAD hold more than a name.
            let hex = text.split(['\n', ' ', '\t']).next().unwrap_or("");
            return match Oid::parse(hex) {
                Some(oid) => Ok(Some(Target::Direct(oid))),
                None => Err(GitError::fatal(format!("bad ref {name}"))),
            };
        }
        if is_pseudo(name) {
            return Ok(None);
        }
        Ok(self
            .packed_refs()
            .await?
            .get(name)
            .map(|(oid, _)| Target::Direct(*oid)))
    }

    /// Follow symbolic references: the last name and its value, if it has one.
    pub(crate) async fn follow_ref(&self, name: &str) -> Res<(String, Option<Oid>)> {
        let mut name = name.to_string();
        for _ in 0..6 {
            match self.ref_target(&name).await? {
                Some(Target::Symbolic(next)) => name = next,
                Some(Target::Direct(oid)) => return Ok((name, Some(oid))),
                None => return Ok((name, None)),
            }
        }
        bail!("symbolic reference {name} is nested too deeply")
    }

    pub(crate) async fn resolve_ref(&self, name: &str) -> Res<Option<Oid>> {
        Ok(self.follow_ref(name).await?.1)
    }

    pub(crate) async fn head(&self) -> Res<Option<Oid>> {
        self.resolve_ref("HEAD").await
    }

    /// The branch that is checked out, in full. `None` when detached.
    pub(crate) async fn head_ref(&self) -> Res<Option<String>> {
        Ok(match self.ref_target("HEAD").await? {
            Some(Target::Symbolic(name)) => Some(name),
            _ => None,
        })
    }

    /// The current branch by its short name.
    pub(crate) async fn branch(&self) -> Res<Option<String>> {
        Ok(self
            .head_ref()
            .await?
            .map(|r| r.strip_prefix("refs/heads/").unwrap_or(&r).to_string()))
    }

    /// References below `prefix` that have a value, sorted by name.
    pub(crate) async fn list_refs(&self, prefix: &str) -> Res<Vec<(String, Oid)>> {
        let mut all: BTreeMap<String, Oid> = self
            .packed_refs()
            .await?
            .range(prefix.to_string()..)
            .take_while(|(name, _)| name.starts_with(prefix))
            .map(|(name, (oid, _))| (name.clone(), *oid))
            .collect();
        let top = prefix.trim_end_matches('/');
        let mut dirs = vec![(top.to_string(), 0)];
        if top == "refs" && self.git_dir != self.common_dir {
            dirs.extend(OWN.map(|dir| (dir.to_string(), 1)));
        }
        while let Some((dir, depth)) = dirs.pop() {
            for entry in self.host.list(&self.ref_path(&dir)).await? {
                let name = format!("{dir}/{}", entry.name);
                if !valid_name(&name) {
                    continue;
                }
                if entry.metadata.file_type.is_dir() {
                    let twice = self.git_dir != self.common_dir && OWN.contains(&name.as_str());
                    if depth < 50 && !twice {
                        dirs.push((name, depth + 1));
                    }
                } else if let Some(oid) = self.resolve_ref(&name).await? {
                    all.insert(name, oid);
                }
            }
        }
        Ok(all.into_iter().collect())
    }

    /// Set a reference. A symbolic one is followed, so `HEAD` moves its branch
    /// and both get a line in their log.
    pub(crate) async fn update_ref(
        &self,
        name: &str,
        new: Oid,
        expect: Expect,
        reason: &str,
    ) -> Res<()> {
        let (real, old) = self.follow_ref(name).await?;
        self.write_ref(&real, new, old, expect).await?;
        let old = old.unwrap_or_default();
        // Only HEAD's log has a line for a branch that stays where it is.
        if old != new {
            self.log_ref(&real, old, new, reason, false).await?;
        }
        if real != "HEAD" {
            let head = if name == "HEAD" {
                true
            } else {
                self.head_ref().await?.as_deref() == Some(&real)
            };
            if head {
                self.log_ref("HEAD", old, new, reason, false).await?;
            }
        }
        Ok(())
    }

    async fn write_ref(&self, real: &str, new: Oid, old: Option<Oid>, expect: Expect) -> Res<()> {
        let fail = |why: String| {
            GitError::fatal(format!(
                "update_ref failed for ref '{real}': cannot lock ref '{real}': {why}"
            ))
        };
        if real != "HEAD" && !is_pseudo(real) && !valid_name(real) {
            bail!(
                "update_ref failed for ref '{real}': refusing to update ref with bad name '{real}'"
            );
        }
        match (expect, old) {
            (Expect::Missing, Some(_)) => return Err(fail("reference already exists".into())),
            (Expect::Value(want), None) => {
                return Err(fail(format!(
                    "unable to resolve reference '{real}'; expected {want}"
                )));
            }
            (Expect::Value(want), Some(is)) if want != is => {
                return Err(fail(format!("is at {is} but expected {want}")));
            }
            _ => {}
        }
        if old.is_none() {
            self.check_conflict(real).await.map_err(|e| match e {
                GitError::Exit { .. } => fail(e.text()),
                e => e,
            })?;
        }
        let path = self.ref_path(real);
        if old.is_none() && self.host.is_dir(&path).await? {
            // Only empty directories are left here, see `check_conflict`.
            self.host.remove_all(&path).await?;
        }
        self.host
            .replace_locked(&path, format!("{new}\n").as_bytes())
            .await
    }

    /// `a` and `a/b` cannot both exist.
    async fn check_conflict(&self, name: &str) -> Res<()> {
        let below = self.list_refs(&format!("{name}/")).await?;
        if let Some((other, _)) = below.first() {
            bail!("'{other}' exists; cannot create '{name}'");
        }
        for (at, _) in name.match_indices('/') {
            let parent = &name[..at];
            if parent.starts_with("refs/") && self.ref_target(parent).await?.is_some() {
                bail!("'{parent}' exists; cannot create '{name}'");
            }
        }
        Ok(())
    }

    pub(crate) async fn delete_ref(&self, name: &str, expect: Expect) -> Res<()> {
        let old = self.ref_target(name).await?;
        if let (Expect::Value(want), Some(Target::Direct(is))) = (expect, &old)
            && want != *is
        {
            return Err(GitError::error(
                1,
                format!("cannot lock ref '{name}': is at {is} but expected {want}"),
            ));
        }
        self.host.remove(&self.ref_path(name)).await?;
        let packed = self.packed_refs().await?;
        if packed.contains_key(name) {
            let mut packed = (*packed).clone();
            packed.remove(name);
            self.write_packed(packed).await?;
        }
        self.host.remove(&self.log_path(name)).await?;
        for (path, top) in [
            (self.ref_path(name), self.common_dir.clone()),
            (self.log_path(name), vfs_join(&self.common_dir, "logs")),
        ] {
            // Keep refs/heads and its siblings.
            let depth = name.split('/').count();
            let mut dir = path;
            for _ in 0..depth.saturating_sub(3) {
                dir.pop();
                self.host.prune_empty(&dir, &top).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn write_packed(&self, packed: Packed) -> Res<()> {
        let mut out = String::from("# pack-refs with: peeled fully-peeled sorted \n");
        for (name, (oid, peeled)) in &packed {
            out.push_str(&format!("{oid} {name}\n"));
            if let Some(peeled) = peeled {
                out.push_str(&format!("^{peeled}\n"));
            }
        }
        self.host
            .replace_locked(&vfs_join(&self.common_dir, "packed-refs"), out.as_bytes())
            .await?;
        *lock(&self.packed) = Some(Arc::new(packed));
        Ok(())
    }

    /// Point a name at another name.
    pub(crate) async fn set_symbolic(
        &self,
        name: &str,
        target: &str,
        reason: Option<&str>,
    ) -> Res<()> {
        if !is_safe(name) {
            return Err(GitError::error(
                1,
                format!("refusing to update ref with bad name '{name}'"),
            ));
        }
        let old = self.resolve_ref(name).await?.unwrap_or_default();
        let content = format!("ref: {target}\n");
        self.host
            .replace_locked(&self.ref_path(name), content.as_bytes())
            .await?;
        if let Some(reason) = reason
            && let Some(new) = self.resolve_ref(target).await?
        {
            self.log_ref(name, old, new, reason, false).await?;
        }
        Ok(())
    }

    /// Make a symbolic reference hold an object itself.
    pub(crate) async fn set_direct(&self, name: &str, new: Oid, reason: &str) -> Res<()> {
        let old = self.resolve_ref(name).await?.unwrap_or_default();
        self.host
            .replace_locked(&self.ref_path(name), format!("{new}\n").as_bytes())
            .await?;
        self.log_ref(name, old, new, reason, false).await
    }

    /// Make `HEAD` hold a commit instead of a branch.
    pub(crate) async fn detach_head(&self, new: Oid, reason: &str) -> Res<()> {
        let old = self.head().await?.unwrap_or_default();
        if self.head_ref().await?.is_none() && old == new {
            return Ok(());
        }
        self.set_direct("HEAD", new, reason).await
    }

    // ---- logs ----

    pub(crate) fn log_path(&self, name: &str) -> PathBuf {
        // `worktrees/ID/HEAD`: the log of another working tree.
        if let Some((id, rest)) = name
            .strip_prefix("worktrees/")
            .and_then(|n| n.split_once('/'))
            && valid_name(name)
        {
            return vfs_join(&self.common_dir, format!("worktrees/{id}/logs/{rest}"));
        }
        if let Some(rest) = name.strip_prefix("main-worktree/") {
            return vfs_join(&self.common_dir, format!("logs/{}", inside(rest)));
        }
        let base = if is_pseudo(name) || is_own(name) {
            &self.git_dir
        } else {
            &self.common_dir
        };
        vfs_join(base, format!("logs/{}", inside(name)))
    }

    pub(crate) async fn log_ref(
        &self,
        name: &str,
        old: Oid,
        new: Oid,
        reason: &str,
        force: bool,
    ) -> Res<()> {
        let path = self.log_path(name);
        let kept = name == "HEAD"
            || ["refs/heads/", "refs/remotes/", "refs/notes/"]
                .iter()
                .any(|p| name.starts_with(p));
        let on = match self.config.get("core.logallrefupdates") {
            Some("always") => true,
            Some(value) => crate::config::parse_bool(value) == Some(true) && kept,
            None => kept && !self.bare,
        };
        if !force && !on && !self.host.exists(&path).await? {
            return Ok(());
        }
        self.append_log(&path, old, new, reason).await
    }

    /// Add a line to a log that is wanted.
    pub(crate) async fn append_log(
        &self,
        path: &Path,
        old: Oid,
        new: Oid,
        reason: &str,
    ) -> Res<()> {
        let who = self.log_identity();
        let mut line = format!("{old} {new} {who}");
        // One line, whatever the reason holds.
        let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        if !reason.is_empty() {
            line.push('\t');
            line.push_str(&reason);
        }
        line.push('\n');
        self.host.append(path, line.as_bytes()).await
    }

    /// Oldest first.
    pub(crate) async fn read_log(&self, name: &str) -> Res<Option<Vec<LogEntry>>> {
        let path = self.log_path(name);
        if self.host.is_dir(&path).await? {
            return Ok(None);
        }
        let Some(text) = self.host.read_opt(&path).await? else {
            return Ok(None);
        };
        let mut out = Vec::new();
        for line in String::from_utf8_lossy(&text).lines() {
            self.host.tick(1).await?;
            let (Some(old), Some(new)) = (
                line.get(..40).and_then(Oid::parse),
                line.get(41..81).and_then(Oid::parse),
            ) else {
                continue;
            };
            let rest = line.get(82..).unwrap_or("");
            let (who, message) = rest.split_once('\t').unwrap_or((rest, ""));
            out.push(LogEntry {
                old,
                new,
                who: Ident::parse(who),
                message: message.to_string(),
            });
        }
        Ok(Some(out))
    }

    pub(crate) async fn write_log(&self, name: &str, entries: &[LogEntry]) -> Res<()> {
        let mut out = String::new();
        for e in entries {
            out.push_str(&format!("{} {} {}\t{}\n", e.old, e.new, e.who, e.message));
        }
        self.host
            .replace(&self.log_path(name), out.as_bytes())
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for good in [
            "refs/heads/main",
            "refs/heads/a/b.c",
            "HEAD",
            "refs/heads/@x",
        ] {
            assert!(valid_name(good), "{good}");
        }
        for bad in [
            "", "@", "a..b", "a/", "/a", "a//b", ".a", "a/.b", "a.lock", "a.lock/b", "a b", "a~",
            "a^", "a:", "a?", "a*", "a[", "a\\", "a@{b", "a.", "a\nb", "../x",
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(!valid_branch("-x"));
        assert!(!valid_branch("HEAD"));
        assert_eq!(short("refs/remotes/o/m"), "o/m");
    }
}
