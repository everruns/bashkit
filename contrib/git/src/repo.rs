//! Finding, opening and creating a repository.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU8;
use std::sync::{Arc, Mutex};

use bashkit::vfs_join;

use crate::config::{Config, Scope};
use crate::error::{GitError, Res, bail, fatal};
use crate::hash::Oid;
use crate::host::Host;
use crate::object::{Commit, Ident, Kind};
use crate::odb::Odb;
use crate::refs::Packed;

/// What `git` got before the name of the command.
#[derive(Clone, Debug, Default)]
pub(crate) struct Globals {
    pub(crate) git_dir: Option<String>,
    pub(crate) work_tree: Option<String>,
    pub(crate) config: Vec<(String, Option<String>)>,
    pub(crate) bare: bool,
    pub(crate) literal_pathspecs: bool,
    pub(crate) no_optional_locks: bool,
    /// Open a repository of an unknown format too, as `git config` does.
    pub(crate) any_format: bool,
}

/// What becomes of a symlink that the folder refuses. bashkit's `RealFs` does
/// so for those that lead upwards. Where git finds no symlinks at `init`, it
/// turns `core.symlinks` off, and they are files with the target as their
/// text. Here most links work, so a clone does that when the first one fails.
/// In a repository that exists it is an error: the setting would also change
/// what git on the host does there.
pub(crate) const LINKS_FAIL: u8 = 0;
pub(crate) const LINKS_MAY_BE_FILES: u8 = 1;
pub(crate) const LINKS_ARE_FILES: u8 = 2;

pub(crate) struct Repo {
    pub(crate) host: Arc<Host>,
    pub(crate) git_dir: PathBuf,
    /// Differs from `git_dir` in a linked working tree.
    pub(crate) common_dir: PathBuf,
    pub(crate) work_tree: Option<PathBuf>,
    /// Where the command runs in the working tree: "" or "a/b/".
    pub(crate) prefix: String,
    pub(crate) bare: bool,
    pub(crate) config: Config,
    pub(crate) odb: Odb,
    pub(crate) globals: Globals,
    /// Commits whose parents are not here.
    pub(crate) shallow: HashSet<Oid>,
    pub(crate) packed: Mutex<Option<Arc<Packed>>>,
    pub(crate) attrs: Mutex<Option<Arc<crate::ignore::Attributes>>>,
    /// Directories of the working tree known not to be symlinks.
    pub(crate) real_dirs: Mutex<HashSet<String>>,
    pub(crate) refused_links: AtomicU8,
    /// The `diff.renameLimit` that a diff would have needed.
    pub(crate) rename_limit: std::sync::atomic::AtomicUsize,
    /// What conditional includes ask about.
    pub(crate) place: crate::config::Place,
    /// As given with `--git-dir` or `GIT_DIR`.
    given_dir: Option<String>,
}

pub(crate) async fn is_git_dir(host: &Host, dir: &Path) -> Res<bool> {
    if !host.exists(&vfs_join(dir, "HEAD")).await? {
        return Ok(false);
    }
    let common = common_dir(host, dir).await?;
    Ok(host.is_dir(&vfs_join(&common, "objects")).await?
        && host.is_dir(&vfs_join(&common, "refs")).await?)
}

async fn common_dir(host: &Host, dir: &Path) -> Res<PathBuf> {
    Ok(match host.read_opt(&vfs_join(dir, "commondir")).await? {
        Some(text) => crate::host::resolve(dir, String::from_utf8_lossy(&text).trim()),
        None => dir.to_path_buf(),
    })
}

/// The directory that a `.git` stands for: itself, or where the file points.
async fn follow_git_file(host: &Host, path: &Path) -> Res<Option<PathBuf>> {
    if host.is_dir(path).await? {
        return Ok(is_git_dir(host, path).await?.then(|| path.to_path_buf()));
    }
    let Some(text) = host.read_opt(path).await? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&text);
    let Some(target) = text.strip_prefix("gitdir:") else {
        bail!("invalid gitfile format: {}", path.display());
    };
    let base = path.parent().unwrap_or(Path::new("/"));
    let target = crate::host::resolve(base, target.trim());
    if !is_git_dir(host, &target).await? {
        bail!(
            "gitfile does not point to a valid repository: {}",
            path.display()
        );
    }
    Ok(Some(target))
}

/// The git directory of a repository at `path`, bare or not.
pub(crate) async fn git_dir_at(host: &Host, path: &Path) -> Res<Option<PathBuf>> {
    if let Some(dir) = follow_git_file(host, &vfs_join(path, ".git")).await? {
        return Ok(Some(dir));
    }
    Ok(is_git_dir(host, path).await?.then(|| path.to_path_buf()))
}

impl Repo {
    /// Find the repository of the current directory. `None`: there is none.
    pub(crate) async fn discover(host: &Arc<Host>, globals: &Globals) -> Res<Option<Self>> {
        let given = globals
            .git_dir
            .clone()
            .or_else(|| host.var_set("GIT_DIR").map(str::to_string));
        if let Some(given) = given {
            let path = host.resolve(&given);
            let dir = match host.is_dir(&path).await? {
                true => is_git_dir(host, &path).await?.then_some(path),
                false => follow_git_file(host, &path).await?,
            };
            let Some(dir) = dir else {
                bail!("not a git repository: '{given}'");
            };
            return Ok(Some(
                Self::open(host, dir, None, Some(given), globals).await?,
            ));
        }
        let ceilings: Vec<PathBuf> = host
            .var_set("GIT_CEILING_DIRECTORIES")
            .map(|v| v.split(':').map(PathBuf::from).collect())
            .unwrap_or_default();
        let mut dir = host.cwd.clone();
        loop {
            if let Some(git_dir) = follow_git_file(host, &vfs_join(&dir, ".git")).await? {
                return Ok(Some(
                    Self::open(host, git_dir, Some(dir), None, globals).await?,
                ));
            }
            if is_git_dir(host, &dir).await? {
                return Ok(Some(Self::open(host, dir, None, None, globals).await?));
            }
            if !dir.pop() || ceilings.contains(&dir) {
                return Ok(None);
            }
        }
    }

    /// `top`: the directory that `.git` was found in.
    pub(crate) async fn open(
        host: &Arc<Host>,
        git_dir: PathBuf,
        top: Option<PathBuf>,
        given_dir: Option<String>,
        globals: &Globals,
    ) -> Res<Self> {
        let common_dir = common_dir(host, &git_dir).await?;
        let shown = match (&given_dir, &top) {
            (Some(given), _) => format!("{given}/config"),
            (None, Some(top)) if *top == host.cwd && common_dir == vfs_join(top, ".git") => {
                ".git/config".into()
            }
            (None, None) if common_dir == host.cwd => "config".into(),
            _ => vfs_join(&common_dir, "config").display().to_string(),
        };
        let work_tree = globals
            .work_tree
            .as_deref()
            .or(host.var_set("GIT_WORK_TREE"))
            .map(|p| host.resolve(p));
        let place = crate::config::Place {
            git_dir: git_dir.clone(),
            common_dir: common_dir.clone(),
            shown,
            work_tree: work_tree.or(top.clone()),
        };
        let config = Config::everything(host, Some(&place), &globals.config).await?;
        if let Some(value) = config
            .get("core.bare")
            .filter(|v| crate::config::parse_bool(v).is_none())
        {
            bail!("bad boolean config value '{value}' for 'core.bare'");
        }
        if !globals.any_format {
            check_format(&config)?;
        }
        // As upstream, only what the repository itself says counts here.
        let own = |key: &str| {
            let mut all = config.entries.iter().rev();
            all.find(|e| e.key == key && matches!(e.scope, Scope::Local | Scope::Worktree))
                .map(|e| e.value.as_deref().unwrap_or("true"))
        };
        let says_bare = own("core.bare").and_then(crate::config::parse_bool);

        // The setting is about the main working tree when all share one file.
        let linked =
            git_dir != common_dir && config.bool("extensions.worktreeconfig") != Some(true);
        let mut bare = says_bare == Some(true) && !linked || globals.bare;
        let work_tree = match globals
            .work_tree
            .as_deref()
            .or(host.var_set("GIT_WORK_TREE"))
        {
            Some(path) => {
                bare = false;
                Some(host.resolve(path))
            }
            None => match own("core.worktree") {
                Some(path) if !globals.bare => {
                    bare = false;
                    Some(crate::host::resolve(&git_dir, path))
                }
                _ if bare => None,
                _ => match (&given_dir, top) {
                    (Some(_), _) => Some(host.cwd.clone()),
                    (None, Some(top)) => Some(top),
                    // Inside `.git`, or a bare repository that does not say so.
                    (None, None) => None,
                },
            },
        };
        let prefix = match &work_tree {
            Some(top) => match host.cwd.strip_prefix(top) {
                Ok(rest) if rest.as_os_str().is_empty() => String::new(),
                Ok(rest) => format!("{}/", rest.to_string_lossy()),
                Err(_) => String::new(),
            },
            None => String::new(),
        };
        let objects = match host.var_set("GIT_OBJECT_DIRECTORY") {
            Some(path) => host.resolve(path),
            None => vfs_join(&common_dir, "objects"),
        };
        let mut shallow = HashSet::new();
        if let Some(text) = host.read_opt(&vfs_join(&common_dir, "shallow")).await? {
            shallow = String::from_utf8_lossy(&text)
                .lines()
                .filter_map(Oid::parse)
                .collect();
        }
        Ok(Self {
            rename_limit: Default::default(),
            odb: Odb::open(host, objects).await?,
            host: host.clone(),
            git_dir,
            common_dir,
            work_tree,
            prefix,
            bare,
            config,
            globals: globals.clone(),
            shallow,
            packed: Mutex::default(),
            attrs: Mutex::default(),
            real_dirs: Mutex::default(),
            refused_links: AtomicU8::new(LINKS_FAIL),
            given_dir,
            place,
        })
    }

    /// The top of the working tree, or git's error when there is none.
    pub(crate) fn top(&self) -> Res<&Path> {
        self.work_tree
            .as_deref()
            .ok_or_else(|| fatal!("this operation must be run in a work tree"))
    }

    pub(crate) fn full(&self, path: &str) -> PathBuf {
        let top = self.work_tree.as_deref().unwrap_or(Path::new("/"));
        if path.is_empty() {
            top.to_path_buf()
        } else {
            vfs_join(top, path)
        }
    }

    /// The path of a file in the git directory as git shows it.
    pub(crate) fn show_git_path(&self, rest: &str) -> String {
        let dir = self.show_git_dir();
        if rest.is_empty() {
            dir
        } else {
            format!("{dir}/{rest}")
        }
    }

    pub(crate) fn show_git_dir(&self) -> String {
        if let Some(given) = &self.given_dir {
            return given.clone();
        }
        if self.git_dir == self.host.cwd {
            return ".".into();
        }
        if self.git_dir == vfs_join(&self.host.cwd, ".git") {
            return ".git".into();
        }
        self.git_dir.display().to_string()
    }

    /// A repository path as the user sees it from the current directory.
    pub(crate) fn relative(&self, path: &str) -> String {
        relative(&self.prefix, path)
    }

    pub(crate) fn quote(&self, path: &str) -> String {
        crate::object::quote(path, self.config.bool("core.quotepath") != Some(false))
    }

    /// Relative and quoted.
    pub(crate) fn show(&self, path: &str) -> String {
        self.quote(&self.relative(path))
    }

    // ---- objects ----

    /// A commit, without the parents that a shallow clone cut off.
    pub(crate) async fn commit(&self, oid: &Oid) -> Res<Commit> {
        let mut commit = self.odb.commit(oid).await?;
        if self.shallow.contains(oid) {
            commit.parents.clear();
        }
        Ok(commit)
    }

    /// Store a commit with the encoding header that the configuration asks for.
    pub(crate) async fn write_commit(&self, commit: &Commit) -> Res<Oid> {
        let encoding = self
            .config
            .get("i18n.commitencoding")
            .filter(|e| !e.eq_ignore_ascii_case("utf-8") && !e.eq_ignore_ascii_case("utf8"));
        let Some(encoding) = encoding else {
            let mut data = commit.encode();
            if std::str::from_utf8(&data).is_err() {
                // As real git: take the odd bytes for Latin-1.
                let fixed: String = data
                    .utf8_chunks()
                    .flat_map(|c| {
                        c.valid()
                            .chars()
                            .chain(c.invalid().iter().map(|b| *b as char))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                data = fixed.into_bytes();
                let warning = "Warning: commit message did not conform to UTF-8.\n\
                    You may want to amend it after fixing the message, or set the config\n\
                    variable i18n.commitEncoding to the encoding your project uses.\n";
                self.host.err(warning).await?;
            }
            return self.odb.write(Kind::Commit, &data).await;
        };
        let mut commit = commit.clone();
        commit.extra.retain(|e| e.0 != "encoding");
        commit.extra.insert(0, ("encoding".into(), encoding.into()));
        self.odb.write(Kind::Commit, &commit.encode()).await
    }

    /// Follow tags to what they name.
    pub(crate) async fn peel(&self, oid: Oid) -> Res<Oid> {
        let mut oid = oid;
        for _ in 0..100 {
            match self.odb.header(&oid).await? {
                Some((Kind::Tag, _)) => oid = self.odb.tag(&oid).await?.target,
                Some(_) => return Ok(oid),
                None => bail!("bad object {oid}"),
            }
        }
        bail!("tag {oid} is nested too deeply")
    }

    /// The commit that a commit or tag names.
    pub(crate) async fn peel_commit(&self, oid: Oid) -> Res<Oid> {
        let peeled = self.peel(oid).await?;
        match self.odb.header(&peeled).await? {
            Some((Kind::Commit, _)) => Ok(peeled),
            Some((kind, _)) => Err(GitError::error(
                128,
                format!("object {oid} is a {kind}, not a commit"),
            )),
            None => bail!("bad object {oid}"),
        }
    }

    /// The tree of a commit, tag or tree.
    pub(crate) async fn tree_of(&self, oid: Oid) -> Res<Oid> {
        let peeled = self.peel(oid).await?;
        match self.odb.header(&peeled).await? {
            Some((Kind::Commit, _)) => Ok(self.odb.commit(&peeled).await?.tree),
            Some((Kind::Tree, _)) => Ok(peeled),
            _ => bail!("not a tree object: {oid}"),
        }
    }

    pub(crate) async fn head_tree(&self) -> Res<Option<Oid>> {
        match self.head().await? {
            Some(head) => Ok(Some(self.commit(&head).await?.tree)),
            None => Ok(None),
        }
    }

    /// How many digits short names have here.
    pub(crate) async fn abbrev_len(&self) -> Res<usize> {
        match self.config.get("core.abbrev") {
            Some("auto") | None => self.odb.auto_abbrev().await,
            Some(value) => match crate::config::parse_bool(value) {
                Some(false) if value.parse::<i64>().is_err() => Ok(40),
                _ => Ok(value.parse().unwrap_or(7).clamp(4, 40)),
            },
        }
    }

    pub(crate) async fn short(&self, oid: &Oid) -> Res<String> {
        let len = self.abbrev_len().await?;
        self.odb.abbrev(oid, len).await
    }

    // ---- identity ----

    fn identity(&self, role: &str) -> Option<(String, String)> {
        let host = &self.host;
        let var = |what: &str| host.var(&format!("GIT_{}_{what}", role.to_uppercase()));
        let conf = |what: &str| {
            self.config
                .get(&format!("{role}.{what}"))
                .or_else(|| self.config.get(&format!("user.{what}")))
        };
        let given = &host.settings.author;
        let name = var("NAME")
            .or_else(|| conf("name"))
            .or(given.as_ref().map(|a| a.0.as_str()))?;
        let email = var("EMAIL")
            .or_else(|| conf("email"))
            .or_else(|| host.var_set("EMAIL"))
            .or(given.as_ref().map(|a| a.1.as_str()))?;
        // These would break the line apart.
        let clean = |s: &str| -> String {
            s.chars()
                .filter(|c| !matches!(c, '<' | '>' | '\n'))
                .collect::<String>()
                .trim_matches(|c: char| c <= ' ' || ".,:;\"\\'".contains(c))
                .to_string()
        };
        Some((clean(name), clean(email)))
    }

    /// Who writes a commit now. `role`: author or committer.
    pub(crate) fn ident(&self, role: &str) -> Res<Ident> {
        let Some((name, email)) = self.identity(role) else {
            let why = if self.config.bool("user.useconfigonly") == Some(true) {
                "no email was given and auto-detection is disabled"
            } else {
                "unable to auto-detect email address (got 'user@bashkit.(none)')"
            };
            return Err(GitError::Exit {
                code: 128,
                message: format!(
                    "{} identity unknown\n\n*** Please tell me who you are.\n\nRun\n\n\
                     \x20 git config --global user.email \"you@example.com\"\n\
                     \x20 git config --global user.name \"Your Name\"\n\n\
                     to set your account's default identity.\n\
                     Omit --global to set the identity only in this repository.\n\n\
                     fatal: {why}\n",
                    if role == "author" {
                        "Author"
                    } else {
                        "Committer"
                    }
                ),
            });
        };
        if name.is_empty() {
            bail!("empty ident name (for <{email}>) not allowed");
        }
        let (time, zone) = match self
            .host
            .var_set(&format!("GIT_{}_DATE", role.to_uppercase()))
        {
            Some(date) => crate::date::parse_exact(self, date)
                .ok_or_else(|| fatal!("invalid date format: {date}"))?,
            None => (
                self.host.now(),
                crate::date::local_zone(self, self.host.now()),
            ),
        };
        Ok(Ident {
            name,
            email,
            time,
            zone,
        })
    }

    /// For reflogs, which are written also without a configured identity.
    pub(crate) fn log_identity(&self) -> Ident {
        self.ident("committer").unwrap_or_else(|_| Ident {
            name: "user".into(),
            email: "user@bashkit".into(),
            time: self.host.now(),
            zone: 0,
        })
    }
}

fn check_format(config: &Config) -> Res<()> {
    let version = config.int("core.repositoryformatversion").unwrap_or(0);
    if version > 1 {
        bail!("Expected git repo version <= 1, found {version}");
    }
    if version == 0 {
        return Ok(());
    }
    let mut unknown = Vec::new();
    for entry in config.entries.iter().filter(|e| e.scope == Scope::Local) {
        let Some(name) = entry.key.strip_prefix("extensions.") else {
            continue;
        };
        let value = entry.value.as_deref().unwrap_or("true");
        match name {
            "noop" | "noop-v1" | "partialclone" | "worktreeconfig" | "preciousobjects"
            | "relativeworktrees" => {}
            "objectformat" if value == "sha1" => {}
            "objectformat" => bail!("object format '{value}' is not supported"),
            "refstorage" if value == "files" => {}
            "refstorage" => bail!("ref storage format '{value}' is not supported"),
            other => unknown.push(format!("\t{other}")),
        }
    }
    if !unknown.is_empty() {
        let what = if unknown.len() == 1 {
            "extension"
        } else {
            "extensions"
        };
        bail!("unknown repository {what} found:\n{}", unknown.join("\n"));
    }
    Ok(())
}

/// A path as seen from the directory `prefix` ("" or "a/b/").
pub(crate) fn relative(prefix: &str, path: &str) -> String {
    let mut common = 0;
    for (at, _) in prefix.match_indices('/') {
        if path.len() > at && path[..=at] == prefix[..=at] {
            common = at + 1;
        } else {
            break;
        }
    }
    let up = prefix[common..].matches('/').count();
    let mut out = "../".repeat(up);
    // The directory itself, or one above.
    let same = path.trim_end_matches('/') == prefix.trim_end_matches('/') && !prefix.is_empty();
    if same && path.len() < prefix.len() {
        return "./".into();
    }
    out.push_str(&path[common.min(path.len())..]);
    if out.is_empty() {
        out.push_str("./");
    }
    out
}

/// Create the files of an empty repository.
///
/// `plain`: without the files that a template brings.
pub(crate) async fn create(
    host: &Host,
    git_dir: &Path,
    bare: bool,
    branch: &str,
    plain: bool,
) -> Res<bool> {
    let again = is_git_dir(host, git_dir).await?;
    for dir in ["objects/info", "objects/pack", "refs/heads", "refs/tags"] {
        host.mkdirs(&vfs_join(git_dir, dir)).await?;
    }
    if again {
        return Ok(true);
    }
    let head = format!("ref: refs/heads/{branch}\n");
    host.write(&vfs_join(git_dir, "HEAD"), head.as_bytes())
        .await?;
    let mut config =
        format!("[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = {bare}\n");
    if !bare {
        config.push_str("\tlogallrefupdates = true\n");
    }
    let path = vfs_join(git_dir, "config");
    if !host.exists(&path).await? {
        host.write(&path, config.as_bytes()).await?;
    }
    if plain {
        return Ok(false);
    }
    // Git's template has examples in it; scripts write their own there.
    host.mkdirs(&vfs_join(git_dir, "hooks")).await?;
    host.write(
        &vfs_join(git_dir, "description"),
        b"Unnamed repository; edit this file 'description' to name the repository.\n",
    )
    .await?;
    host.write(
        &vfs_join(git_dir, "info/exclude"),
        b"# git ls-files --others --exclude-from=.git/info/exclude\n\
          # Lines that start with '#' are comments.\n",
    )
    .await?;
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::relative;

    #[test]
    fn relative_paths() {
        assert_eq!(relative("", "a/b"), "a/b");
        assert_eq!(relative("a/", "a/b"), "b");
        assert_eq!(relative("a/", "c"), "../c");
        assert_eq!(relative("a/b/", "a/c"), "../c");
        assert_eq!(relative("a/", "ab/c"), "../ab/c");
        assert_eq!(relative("a/", "a/"), "./");
        assert_eq!(relative("a/b/", "a/"), "../");
    }
}
