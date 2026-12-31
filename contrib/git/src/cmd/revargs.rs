//! Revisions and paths as `log`, `diff` and their kin take them.

use crate::args::Parsed;
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::ignore::wildmatch;
use crate::repo::Repo;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    Plain,
    /// `^a`, and the left side of `a..b`.
    Hidden,
    /// Sides of `a...b`.
    Left,
    Right,
    /// A merge base of `a...b`.
    Base,
}

#[derive(Clone, Debug)]
pub(crate) struct Rev {
    pub(crate) name: String,
    pub(crate) oid: Oid,
    pub(crate) role: Role,
    /// One end of a range that was written as one argument.
    pub(crate) range: bool,
}

impl Rev {
    pub(crate) fn is_hidden(&self) -> bool {
        matches!(self.role, Role::Hidden | Role::Base)
    }
}

#[derive(Debug, Default)]
pub(crate) struct RevArgs {
    pub(crate) revs: Vec<Rev>,
    pub(crate) paths: Vec<String>,
    /// References were asked for, even if there are none.
    pub(crate) all: bool,
    /// `--ignore-missing`
    lenient: bool,
}

/// Options that stand for references; `--not` turns what follows round.
pub(crate) const REV_OPTIONS: crate::args::Spec = "not! all! branches? tags? remotes? glob= exclude= reflog! stdin! ignore-missing! default= \
     indexed-objects! alternate-refs!";

pub(crate) fn unknown(name: &str) -> GitError {
    GitError::fatal(format!(
        "ambiguous argument '{name}': unknown revision or path not in the working tree.\n\
         Use '--' to separate paths from revisions, like this:\n\
         'git <command> [<revision>...] -- [<file>...]'"
    ))
}

impl RevArgs {
    /// Read one argument as revisions. `Ok(false)`: it is none.
    async fn add(&mut self, repo: &Repo, arg: &str, not: bool) -> Res<bool> {
        let flip = |role: Role| match (role, not) {
            (Role::Hidden, true) => Role::Plain,
            (Role::Plain | Role::Left | Role::Right, true) => Role::Hidden,
            (role, _) => role,
        };
        let or_head = |t: &str| {
            if t.is_empty() {
                "HEAD".to_string()
            } else {
                t.to_string()
            }
        };
        if let Some((a, b)) = arg.split_once("...") {
            let (a, b) = (or_head(a), or_head(b));
            let Some(x) = repo.try_rev(&a).await? else {
                return Ok(false);
            };
            let Some(y) = repo.try_rev(&b).await? else {
                return Ok(false);
            };
            let (cx, cy) = (repo.peel_commit(x).await?, repo.peel_commit(y).await?);
            for base in repo.merge_bases(cx, &[cy]).await? {
                self.revs.push(Rev {
                    name: base.hex(),
                    oid: base,
                    role: if not { Role::Plain } else { Role::Base },
                    range: true,
                });
            }
            self.revs.push(Rev {
                name: a,
                oid: x,
                role: flip(Role::Left),
                range: true,
            });
            self.revs.push(Rev {
                name: b,
                oid: y,
                role: flip(Role::Right),
                range: true,
            });
            return Ok(true);
        }
        if let Some((a, b)) = arg.split_once("..").filter(|_| arg != "..") {
            let (a, b) = (or_head(a), or_head(b));
            let Some(x) = repo.try_rev(&a).await? else {
                return Ok(false);
            };
            let Some(y) = repo.try_rev(&b).await? else {
                return Ok(false);
            };
            self.revs.push(Rev {
                name: a,
                oid: x,
                role: flip(Role::Hidden),
                range: true,
            });
            self.revs.push(Rev {
                name: b,
                oid: y,
                role: flip(Role::Plain),
                range: true,
            });
            return Ok(true);
        }
        let (spec, role) = match arg.strip_prefix('^') {
            Some(rest) => (rest, Role::Hidden),
            None => (arg, Role::Plain),
        };
        for (end, own, hide) in [("^@", false, false), ("^!", true, true)] {
            if let Some(base) = spec.strip_suffix(end) {
                let Some(oid) = repo.try_rev(base).await? else {
                    return Ok(false);
                };
                let oid = repo.peel_commit(oid).await?;
                for parent in repo.commit(&oid).await?.parents {
                    let role = if hide { Role::Hidden } else { role };
                    self.revs.push(Rev {
                        name: parent.hex(),
                        oid: parent,
                        role: flip(role),
                        range: true,
                    });
                }
                if own {
                    self.revs.push(Rev {
                        name: base.into(),
                        oid,
                        role: flip(role),
                        range: true,
                    });
                }
                return Ok(true);
            }
        }
        if let Some((base, n)) = spec.rsplit_once("^-")
            && let Ok(n) = if n.is_empty() {
                Ok(1)
            } else {
                n.parse::<usize>()
            }
            && let Some(oid) = repo.try_rev(base).await?
        {
            let oid = repo.peel_commit(oid).await?;
            let commit = repo.commit(&oid).await?;
            let Some(parent) = n.checked_sub(1).and_then(|n| commit.parents.get(n)) else {
                return Ok(false);
            };
            self.revs.push(Rev {
                name: parent.hex(),
                oid: *parent,
                role: flip(Role::Hidden),
                range: true,
            });
            self.revs.push(Rev {
                name: base.into(),
                oid,
                role: flip(role),
                range: true,
            });
            return Ok(true);
        }
        // `:/` alone is the top of the working tree.
        if spec == ":/" {
            return Ok(false);
        }
        let Some(oid) = repo.try_rev(spec).await? else {
            return Ok(false);
        };
        if !repo.odb.contains(&oid).await? {
            if self.lenient {
                self.all = true;
                return Ok(true);
            }
            bail!("bad object {spec}");
        }
        self.revs.push(Rev {
            name: spec.into(),
            oid,
            role: flip(role),
            range: false,
        });
        Ok(true)
    }

    /// Take apart the arguments of a command.
    pub(crate) async fn read(repo: &Repo, given: &Parsed) -> Res<Self> {
        let mut out = Self {
            lenient: given.has("ignore-missing"),
            ..Self::default()
        };
        let mut not = false;
        let mut exclude: Vec<String> = Vec::new();
        let end = given.dashdash.unwrap_or(given.args.len());
        let mut options = given.given.iter().zip(&given.before).peekable();
        let mut paths = false;
        for at in 0..=end {
            while let Some(((name, value), _)) =
                options.next_if(|(_, before)| **before <= at || at == end)
            {
                match name.as_str() {
                    "not" => not = !not,
                    "exclude" => exclude.extend(value.clone()),
                    "all" | "branches" | "tags" | "remotes" | "glob" => {
                        out.all = true;
                        let base = match name.as_str() {
                            "branches" => "refs/heads/",
                            "tags" => "refs/tags/",
                            "remotes" => "refs/remotes/",
                            _ => "refs/",
                        };
                        out.refs(
                            repo,
                            base,
                            value.as_deref(),
                            &std::mem::take(&mut exclude),
                            not,
                        )
                        .await?;
                        if name == "all"
                            && let Some(head) = repo.head().await?
                        {
                            out.revs.push(Rev {
                                name: "HEAD".into(),
                                oid: head,
                                role: if not { Role::Hidden } else { Role::Plain },
                                range: false,
                            });
                        }
                    }
                    "bisect" => {
                        out.all = true;
                        for (name, oid) in repo.list_refs("refs/bisect/").await? {
                            let hidden = match &name["refs/bisect/".len()..] {
                                rest if rest.starts_with("bad") => not,
                                rest if rest.starts_with("good") => !not,
                                _ => continue,
                            };
                            out.revs.push(Rev {
                                name,
                                oid,
                                role: if hidden { Role::Hidden } else { Role::Plain },
                                range: false,
                            });
                        }
                    }
                    "reflog" => {
                        out.all = true;
                        for (_, oid) in reflog_tips(repo).await? {
                            out.revs.push(Rev {
                                name: oid.hex(),
                                oid,
                                role: if not { Role::Hidden } else { Role::Plain },
                                range: false,
                            });
                        }
                    }
                    "stdin" => {
                        let text = repo.host.read_stdin().await?;
                        let mut in_paths = false;
                        for line in String::from_utf8_lossy(&text).lines() {
                            if in_paths {
                                out.paths.push(line.into());
                            } else if line == "--" {
                                in_paths = true;
                            } else if line == "--not" {
                                not = !not;
                            } else if line == "--all" {
                                out.refs(repo, "refs/", None, &[], not).await?;
                            } else if !line.is_empty() && !out.add(repo, line, not).await? {
                                bail!("bad revision '{line}'");
                            }
                        }
                    }
                    _ => {}
                }
            }
            if at == end {
                break;
            }
            let arg = &given.args[at];
            if paths {
                check_path(repo, arg).await?;
                out.paths.push(arg.clone());
                continue;
            }
            if out.add(repo, arg, not).await? {
                if given.dashdash.is_none() && !arg.contains("..") && is_file(repo, arg).await? {
                    return Err(GitError::fatal(format!(
                        "ambiguous argument '{arg}': both revision and filename\n\
                         Use '--' to separate paths from revisions, like this:\n\
                         'git <command> [<revision>...] -- [<file>...]'"
                    )));
                }
                continue;
            }
            if given.has("ignore-missing") && given.dashdash.is_some() {
                continue;
            }
            if given.dashdash.is_some() {
                bail!("bad revision '{arg}'");
            }
            check_path(repo, arg).await?;
            paths = true;
            out.paths.push(arg.clone());
        }
        out.paths.extend_from_slice(&given.args[end..]);
        if out.revs.is_empty()
            && !out.all
            && let Some(default) = given.value("default")
            && let Some(oid) = repo.try_rev(default).await?
        {
            out.revs.push(Rev {
                name: default.into(),
                oid,
                role: Role::Plain,
                range: false,
            });
        }
        Ok(out)
    }

    async fn refs(
        &mut self,
        repo: &Repo,
        base: &str,
        pattern: Option<&str>,
        exclude: &[String],
        not: bool,
    ) -> Res<()> {
        let pattern = pattern.map(|p| {
            let full = if p.starts_with("refs/") {
                p.to_string()
            } else {
                format!("{base}{p}")
            };
            if crate::ignore::has_glob(&full) {
                full
            } else {
                format!("{}/*", full.trim_end_matches('/'))
            }
        });
        for (name, oid) in repo.list_refs(base).await? {
            let hit = |p: &str| wildmatch(p, &name, false, false);
            if pattern.as_ref().is_some_and(|p| !hit(p)) {
                continue;
            }
            let short = name.strip_prefix(base).unwrap_or(&name);
            if exclude
                .iter()
                .any(|p| hit(p) || wildmatch(p, short, false, false))
            {
                continue;
            }
            self.revs.push(Rev {
                name,
                oid,
                role: if not { Role::Hidden } else { Role::Plain },
                range: false,
            });
        }
        Ok(())
    }
}

/// Every commit that a log names.
pub(crate) async fn reflog_tips(repo: &Repo) -> Res<Vec<(String, Oid)>> {
    let mut names = vec!["HEAD".to_string()];
    names.extend(repo.list_refs("refs/").await?.into_iter().map(|r| r.0));
    let mut out = Vec::new();
    for name in names {
        for entry in repo.read_log(&name).await?.unwrap_or_default() {
            for oid in [entry.old, entry.new] {
                if !oid.is_zero() && repo.odb.contains(&oid).await? {
                    out.push((name.clone(), oid));
                }
            }
        }
    }
    out.sort_by_key(|a| a.1);
    out.dedup_by(|a, b| a.1 == b.1);
    Ok(out)
}

/// Whether the argument names something in the working tree. `:/` and `:^`
/// at the start are understood, other magic is not.
async fn is_file(repo: &Repo, arg: &str) -> Res<bool> {
    let Some(top) = &repo.work_tree else {
        return Ok(false);
    };
    let path = if let Some(rest) = arg.strip_prefix(":/") {
        if rest.is_empty() {
            return Ok(true);
        }
        bashkit::vfs_join(top, rest)
    } else {
        let rest = arg.strip_prefix(":!").or_else(|| arg.strip_prefix(":^"));
        if rest == Some("") {
            return Ok(true);
        }
        repo.host.resolve(rest.unwrap_or(arg))
    };
    Ok(repo.host.lstat(&path).await?.is_some())
}

/// The same, for an argument that is no revision.
async fn is_path(repo: &Repo, arg: &str) -> Res<bool> {
    Ok(
        repo.work_tree.is_some() && (arg.starts_with(":(") || crate::ignore::has_glob(arg))
            || is_file(repo, arg).await?,
    )
}

async fn check_path(repo: &Repo, arg: &str) -> Res<()> {
    if arg.starts_with('-') {
        bail!("option '{arg}' must come before non-option arguments");
    }
    match is_path(repo, arg).await? {
        true => Ok(()),
        false => Err(explain(repo, arg).await),
    }
}

/// Why an argument is no revision: which half of `REV:PATH` is wrong, or that
/// `@{u}` is not set.
pub(super) async fn explain(repo: &Repo, arg: &str) -> GitError {
    let half = arg.contains(':') && !arg.starts_with(":(") && !arg.starts_with(":/");
    if half || arg.contains("@{") {
        match repo.rev(arg).await {
            Err(e)
                if [
                    "path '",
                    "invalid object name",
                    "no upstream",
                    "push destination",
                ]
                .iter()
                .any(|t| e.text().contains(t)) =>
            {
                return e;
            }
            _ => {}
        }
    }
    unknown(arg)
}
