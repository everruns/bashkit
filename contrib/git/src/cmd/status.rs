//! `status`, in its long, short and machine forms.

use std::collections::BTreeMap;

use crate::args::{Unknown, parse};
use crate::diff::{Change, Status};
use crate::error::{Res, bail};
use crate::hash::Oid;
use crate::ignore::Ignore;
use crate::index::Index;
use crate::object::MODE_GITLINK;
use crate::pathspec::Pathspec;
use crate::repo::Repo;
use crate::work::Untracked;

/// Everything that `status` knows.
pub(crate) struct State {
    pub(crate) staged: Vec<Change>,
    pub(crate) work: Vec<Change>,
    /// Two letters for each path with a conflict.
    pub(crate) conflicts: BTreeMap<String, &'static str>,
    pub(crate) untracked: Vec<String>,
    pub(crate) ignored: Vec<String>,
    pub(crate) head: Option<Oid>,
    pub(crate) shows_untracked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Files {
    No,
    Normal,
    All,
}

pub(crate) fn untracked_mode(repo: &Repo, given: Option<&str>) -> Res<Files> {
    let value = given.or(repo.config.get("status.showuntrackedfiles"));
    Ok(match value {
        None => Files::Normal,
        Some("no" | "false") => Files::No,
        Some("normal" | "true" | "") => Files::Normal,
        Some("all") => Files::All,
        Some(v) => bail!("Invalid untracked files mode '{v}'"),
    })
}

fn conflict_letters(stages: [bool; 3]) -> &'static str {
    match stages {
        [true, false, false] => "DD",
        [false, true, false] => "AU",
        [true, true, false] => "UD",
        [false, false, true] => "UA",
        [true, false, true] => "DU",
        [false, true, true] => "AA",
        _ => "UU",
    }
}

impl State {
    pub(crate) async fn load(
        repo: &Repo,
        index: &mut Index,
        base: Option<Oid>,
        spec: &Pathspec,
        files: Files,
        ignored: Option<bool>,
        renames: bool,
    ) -> Res<Self> {
        let tree = match base {
            Some(oid) => Some(repo.commit(&oid).await?.tree),
            None => None,
        };
        let conflicts: BTreeMap<String, &'static str> = index
            .conflicts()
            .into_iter()
            .filter(|(p, _)| spec.matches(p))
            .map(|(p, s)| {
                (
                    p,
                    conflict_letters([s[0].is_some(), s[1].is_some(), s[2].is_some()]),
                )
            })
            .collect();
        let mut staged = repo.diff_tree_index(tree, index, spec).await?;
        staged.retain(|c| c.status != Status::Unmerged);
        if renames {
            staged = repo.find_renames(staged, Default::default(), &[]).await?;
        }
        let mut work = repo.diff_index_work(index, spec).await?;
        work.retain(|c| c.status != Status::Unmerged);
        let (mut untracked, mut ignored_files) = (Vec::new(), Vec::new());
        if files != Files::No || ignored.is_some() {
            let rules = Ignore::load(repo, true, &[]).await?;
            let options = Untracked {
                all: files == Files::All,
                ignored: ignored.is_some(),
                all_ignored: files == Files::All && ignored == Some(true),
                empty_dirs: false,
            };
            (untracked, ignored_files) = repo.untracked(index, spec, &rules, options).await?;
            if files == Files::No {
                untracked.clear();
            }
        }
        Ok(Self {
            staged,
            work,
            conflicts,
            untracked,
            ignored: ignored_files,
            head: base,
            shows_untracked: files != Files::No,
        })
    }

    pub(crate) fn is_clean(&self) -> bool {
        self.staged.is_empty() && self.work.is_empty() && self.conflicts.is_empty()
    }
}

pub(crate) async fn status(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "status",
        "v|verbose s|short b|branch show-stash ahead-behind porcelain? long z|null \
         u|untracked-files? ignored? ignore-submodules? column? M|find-renames? renames",
        args,
        Unknown::Error,
    )?;
    repo.top()?;
    let files = untracked_mode(
        repo,
        given
            .value("untracked-files")
            .or(given.has("untracked-files").then_some("all")),
    )?;
    let ignored = match given.value("ignored") {
        None => given.has("ignored").then_some(true),
        Some("traditional") => Some(true),
        Some("matching") => Some(false),
        Some("no") => None,
        Some(v) => bail!("Invalid ignored mode '{v}'"),
    };
    let spec = repo.pathspec(&given.args)?;
    let mut index = Index::load(repo).await?;
    let head = repo.head().await?;
    let renames = given.flag("renames").unwrap_or(
        repo.config
            .bool("status.renames")
            .or(repo.config.bool("diff.renames"))
            != Some(false),
    );
    let state = State::load(repo, &mut index, head, &spec, files, ignored, renames).await?;
    // Remember what was learned, unless something else holds the lock.
    if index.refreshed && !repo.globals.no_optional_locks {
        match index.save(repo).await {
            Err(e) if !e.is_recoverable() => return Err(e),
            _ => {}
        }
    }
    let nul = given.has("null");
    let format = match given.last_of(&["short", "porcelain", "long"]) {
        Some("short") => 1,
        Some("porcelain") => match given.value("porcelain") {
            None | Some("1" | "v1") => 3,
            Some("2" | "v2") => 2,
            Some(v) => bail!("unsupported porcelain version '{v}'"),
        },
        Some(_) => 0,
        None if nul => 3,
        None if repo.config.bool("status.short") == Some(true) => 1,
        None => 0,
    };
    let branch = given
        .flag("branch")
        .unwrap_or(format == 1 && repo.config.bool("status.branch") == Some(true));
    let stash = given.flag("show-stash").unwrap_or(shows_stash(repo));
    let compare = given.flag("ahead-behind").unwrap_or(true);
    match format {
        0 => {
            let text = long(
                repo,
                &state,
                &LongOptions {
                    commit: false,
                    stash,
                    amend: false,
                    compare,
                    by_commit: false,
                },
            )
            .await?;
            repo.host.out(text).await?;
            if given.has("verbose") {
                let mut options = crate::patch::DiffOptions::from_config(repo, false)?;
                options.formats.patch = true;
                options.name_sides("c/", "i/");
                repo.print_changes(&state.staged, &options, true).await?;
            }
        }
        2 => porcelain2(repo, &index, &state, branch, stash, nul).await?,
        f => short(repo, &state, branch, nul, f == 3, compare).await?,
    }
    Ok(0)
}

fn letter(change: &Change) -> char {
    change.status.letter()
}

async fn short(
    repo: &Repo,
    state: &State,
    branch: bool,
    nul: bool,
    porcelain: bool,
    compare: bool,
) -> Res<()> {
    let end = if nul { '\0' } else { '\n' };
    let color = !porcelain
        && matches!(
            repo.config
                .get("color.status")
                .or(repo.config.get("color.ui")),
            Some("always")
        );
    let paint = |code: &str, text: &str| {
        if color {
            format!("\x1b[{code}m{text}\x1b[m")
        } else {
            text.to_string()
        }
    };
    if branch {
        let mut line = String::from("## ");
        match repo.branch().await? {
            None => line.push_str(&paint("31", "HEAD (no branch)")),
            Some(name) => {
                if state.head.is_none() {
                    line.push_str("No commits yet on ");
                }
                line.push_str(&paint("32", &name));
                if let Some(track) = Tracking::of(repo, &name, compare).await? {
                    line.push_str(&format!("...{}", paint("31", &track.name)));
                    match track.counts {
                        None => line.push_str(" [gone]"),
                        Some((0, 0)) => {}
                        Some((a, 0)) => {
                            line.push_str(&format!(" [ahead {}]", paint("32", &a.to_string())))
                        }
                        Some((0, b)) => {
                            line.push_str(&format!(" [behind {}]", paint("31", &b.to_string())))
                        }
                        Some((a, b)) => line.push_str(&format!(
                            " [ahead {}, behind {}]",
                            paint("32", &a.to_string()),
                            paint("31", &b.to_string())
                        )),
                    }
                }
            }
        }
        line.push(end);
        repo.host.out(line).await?;
    }
    let relative = !porcelain && repo.config.bool("status.relativepaths") != Some(false);
    let show = |path: &str| {
        let path = if relative && !nul {
            repo.relative(path)
        } else {
            path.to_string()
        };
        if nul {
            return path;
        }
        let quoted = repo.quote(&path);
        if quoted == path && path.contains(' ') {
            format!("\"{path}\"")
        } else {
            quoted
        }
    };
    let mut lines: BTreeMap<&str, (char, char, Option<&Change>)> = BTreeMap::new();
    for change in &state.staged {
        let moved = matches!(change.status, Status::Renamed | Status::Copied).then_some(change);
        lines.insert(change.path(), (letter(change), ' ', moved));
    }
    for change in &state.work {
        let entry = lines.entry(change.path()).or_insert((' ', ' ', None));
        entry.1 = letter(change);
    }
    for (path, letters) in &state.conflicts {
        let mut c = letters.chars();
        lines.insert(
            path,
            (c.next().unwrap_or('U'), c.next().unwrap_or('U'), None),
        );
    }
    for (path, (x, y, moved)) in lines {
        let both = state.conflicts.contains_key(path);
        let mut line = format!(
            "{}{} ",
            if x == ' ' {
                " ".into()
            } else {
                paint(if both { "31" } else { "32" }, &x.to_string())
            },
            if y == ' ' {
                " ".into()
            } else {
                paint("31", &y.to_string())
            }
        );
        match moved {
            Some(change) if nul => {
                line.push_str(&format!("{}\0{}", show(path), show(change.old_path())))
            }
            Some(change) => {
                line.push_str(&format!("{} -> {}", show(change.old_path()), show(path)))
            }
            None => line.push_str(&show(path)),
        }
        line.push(end);
        repo.host.out(line).await?;
    }
    for (list, mark) in [(&state.untracked, "??"), (&state.ignored, "!!")] {
        for path in list {
            repo.host
                .out(format!("{} {}{end}", paint("31", mark), show(path)))
                .await?;
        }
    }
    Ok(())
}

async fn porcelain2(
    repo: &Repo,
    index: &Index,
    state: &State,
    branch: bool,
    stash: bool,
    nul: bool,
) -> Res<()> {
    let end = if nul { '\0' } else { '\n' };
    if branch {
        let name = repo.branch().await?;
        let mut text = format!(
            "# branch.oid {}{end}# branch.head {}{end}",
            state.head.map_or("(initial)".into(), |h| h.hex()),
            name.as_deref().unwrap_or("(detached)")
        );
        if let Some(name) = &name
            && let Some(track) = Tracking::of(repo, name, true).await?
        {
            text.push_str(&format!("# branch.upstream {}{end}", track.name));
            if let Some((a, b)) = track.counts.filter(|_| state.head.is_some()) {
                text.push_str(&format!("# branch.ab +{a} -{b}{end}"));
            }
        }
        repo.host.out(text).await?;
    }
    if stash {
        let n = repo.read_log("refs/stash").await?.map_or(0, |l| l.len());
        if n > 0 {
            repo.host.out(format!("# stash {n}{end}")).await?;
        }
    }
    let quote = |p: &str| if nul { p.to_string() } else { repo.quote(p) };
    let mut lines: BTreeMap<&str, (Option<&Change>, Option<&Change>)> = BTreeMap::new();
    for change in &state.staged {
        lines.entry(change.path()).or_default().0 = Some(change);
    }
    for change in &state.work {
        lines.entry(change.path()).or_default().1 = Some(change);
    }
    for (path, (staged, work)) in lines {
        let entry = index.get(path);
        let in_index = entry
            .filter(|e| !e.has(crate::index::INTENT))
            .map_or((0, Oid::ZERO), |e| (e.mode, e.oid));
        let in_head = match staged {
            Some(change) => change
                .old
                .as_ref()
                .map_or((0, Oid::ZERO), |s| (s.mode, s.oid)),
            None => in_index,
        };
        let work_mode = match work {
            Some(change) => change.new.as_ref().map_or(0, |s| s.mode),
            None => in_index.0,
        };
        let sub = if in_index.0 == MODE_GITLINK {
            if work.is_some() { "SC.." } else { "S..." }
        } else {
            "N..."
        };
        let letters = format!("{}{}", staged.map_or('.', letter), work.map_or('.', letter));
        let base = format!(
            "{letters} {sub} {:06o} {:06o} {work_mode:06o} {} {}",
            in_head.0, in_index.0, in_head.1, in_index.1
        );
        let line = match staged.filter(|c| matches!(c.status, Status::Renamed | Status::Copied)) {
            Some(change) => format!(
                "2 {base} {}{} {}{}{}{end}",
                letter(change),
                change.score,
                quote(path),
                if nul { '\0' } else { '\t' },
                quote(change.old_path())
            ),
            None => format!("1 {base} {}{end}", quote(path)),
        };
        repo.host.out(line).await?;
    }
    let all = index.conflicts();
    for (path, letters) in &state.conflicts {
        let stages = all[path];
        let mode = |n: usize| stages[n].map_or(0, |e| e.mode);
        let oid = |n: usize| stages[n].map_or(Oid::ZERO, |e| e.oid);
        let work = repo
            .work_stat(path)
            .await?
            .map_or(0, |m| crate::work::mode_of(&m, repo.keeps(), None));
        repo.host
            .out(format!(
                "u {letters} N... {:06o} {:06o} {:06o} {work:06o} {} {} {} {}{end}",
                mode(0),
                mode(1),
                mode(2),
                oid(0),
                oid(1),
                oid(2),
                quote(path)
            ))
            .await?;
    }
    for (list, mark) in [(&state.untracked, '?'), (&state.ignored, '!')] {
        for path in list {
            repo.host
                .out(format!("{mark} {}{end}", quote(path)))
                .await?;
        }
    }
    Ok(())
}

/// How a branch stands to the one it follows.
pub(crate) struct Tracking {
    /// Short name of the other one.
    pub(crate) name: String,
    /// Commits only here and only there. `None`: the other is gone.
    pub(crate) counts: Option<(usize, usize)>,
}

impl Tracking {
    pub(crate) async fn of(repo: &Repo, branch: &str, compare: bool) -> Res<Option<Self>> {
        let Ok(Some(full)) = repo.upstream_of(branch).await else {
            return Ok(None);
        };
        let name = crate::refs::short(&full).to_string();
        let ours = repo.resolve_ref(&format!("refs/heads/{branch}")).await?;
        let theirs = repo.resolve_ref(&full).await?;
        let counts = match (ours, theirs) {
            (_, None) => None,
            (None, _) => Some((0, 0)),
            (Some(a), Some(b)) if compare => Some(repo.ahead_behind(a, b).await?),
            (Some(a), Some(b)) => Some(if a == b {
                (0, 0)
            } else {
                (usize::MAX, usize::MAX)
            }),
        };
        Ok(Some(Self { name, counts }))
    }

    /// The sentences of `status` and `checkout`.
    pub(crate) fn text(&self, hints: bool) -> String {
        let name = &self.name;
        let s = |n: usize| if n == 1 { "" } else { "s" };
        let hint = |t: &str| {
            if hints {
                format!("  ({t})\n")
            } else {
                String::new()
            }
        };
        match self.counts {
            None => format!(
                "Your branch is based on '{name}', but the upstream is gone.\n{}",
                hint("use \"git branch --unset-upstream\" to fixup")
            ),
            Some((0, 0)) => format!("Your branch is up to date with '{name}'.\n"),
            Some((usize::MAX, _)) => format!(
                "Your branch and '{name}' refer to different commits.\n{}",
                hint("use \"git status --ahead-behind\" for details")
            ),
            Some((a, 0)) => format!(
                "Your branch is ahead of '{name}' by {a} commit{}.\n{}",
                s(a),
                hint("use \"git push\" to publish your local commits")
            ),
            Some((0, b)) => format!(
                "Your branch is behind '{name}' by {b} commit{}, and can be fast-forwarded.\n{}",
                s(b),
                hint("use \"git pull\" to update your local branch")
            ),
            Some((a, b)) => format!(
                "Your branch and '{name}' have diverged,\nand have {a} and {b} different commits each, respectively.\n{}",
                hint("use \"git pull\" if you want to integrate the remote branch with yours")
            ),
        }
    }
}

/// What `git commit` prints when there is nothing to do. It knows nothing of
/// `status.short`, and other commands show it too, since git runs `commit`.
pub(crate) async fn nothing(repo: &Repo, index: &mut Index) -> Res<()> {
    let files = untracked_mode(repo, None)?;
    let state = State::load(
        repo,
        index,
        repo.head().await?,
        &Pathspec::default(),
        files,
        None,
        true,
    )
    .await?;
    let options = LongOptions {
        commit: false,
        stash: shows_stash(repo),
        amend: false,
        compare: true,
        by_commit: true,
    };
    repo.host.out(long(repo, &state, &options).await?).await
}

pub(crate) fn shows_stash(repo: &Repo) -> bool {
    repo.config.bool("status.showstash") == Some(true)
}

pub(crate) struct LongOptions {
    /// For the message of a commit: what will be committed.
    pub(crate) commit: bool,
    pub(crate) stash: bool,
    pub(crate) amend: bool,
    pub(crate) compare: bool,
    /// Shown by `git commit`, which words one line differently.
    pub(crate) by_commit: bool,
}

/// What is under way: a merge, a rebase and so on.
pub(crate) async fn in_progress(repo: &Repo) -> Res<Vec<&'static str>> {
    let mut out = Vec::new();
    for (file, name) in [
        ("MERGE_HEAD", "merge"),
        ("rebase-merge", "rebase"),
        ("rebase-apply", "am"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        ("BISECT_LOG", "bisect"),
    ] {
        if repo
            .host
            .exists(&bashkit::vfs_join(&repo.git_dir, file))
            .await?
        {
            out.push(name);
        }
    }
    // Between two commits only the list of what is left tells.
    if let Some(todo) = repo
        .host
        .read_opt(&bashkit::vfs_join(&repo.git_dir, "sequencer/todo"))
        .await?
    {
        for (word, name) in [("pick", "cherry-pick"), ("revert", "revert")] {
            if String::from_utf8_lossy(&todo).split_whitespace().next() == Some(word)
                && !out.contains(&name)
            {
                out.push(name);
            }
        }
    }
    Ok(out)
}

pub(crate) async fn long(repo: &Repo, state: &State, options: &LongOptions) -> Res<String> {
    let hints = repo.config.bool("advice.statushints") != Some(false);
    let color = !options.commit
        && matches!(
            repo.config
                .get("color.status")
                .or(repo.config.get("color.ui")),
            Some("always")
        );
    let green = |t: String| {
        if color {
            format!("\x1b[32m{t}\x1b[m")
        } else {
            t
        }
    };
    let red = |t: String| {
        if color {
            format!("\x1b[31m{t}\x1b[m")
        } else {
            t
        }
    };
    let mut out = String::new();
    let progress = in_progress(repo).await?;
    let rebasing = progress.contains(&"rebase");
    let branch = repo.branch().await?;
    match &branch {
        Some(name) => out.push_str(&format!("On branch {name}\n")),
        None if rebasing => {
            let read = async |name: &str| -> Res<String> {
                let path = bashkit::vfs_join(&repo.git_dir, format!("rebase-merge/{name}"));
                Ok(
                    String::from_utf8_lossy(&repo.host.read_opt(&path).await?.unwrap_or_default())
                        .trim()
                        .to_string(),
                )
            };
            let onto = read("onto").await?;
            let short = match Oid::parse(&onto) {
                Some(oid) => repo.short(&oid).await?,
                None => onto,
            };
            let interactive = if read("interactive").await?.is_empty()
                && !repo
                    .host
                    .exists(&bashkit::vfs_join(
                        &repo.git_dir,
                        "rebase-merge/interactive",
                    ))
                    .await?
            {
                ""
            } else {
                "interactive "
            };
            out.push_str(&red(format!("{interactive}rebase in progress; onto ")));
            out.push_str(&format!("{short}\n"));
        }
        None => match detached_at(repo).await? {
            Some((name, true)) => {
                out.push_str(&format!("{}{name}\n", red("HEAD detached at ".into())))
            }
            Some((name, false)) => {
                out.push_str(&format!("{}{name}\n", red("HEAD detached from ".into())))
            }
            None => out.push_str("Not currently on any branch.\n"),
        },
    }
    if let Some(name) = &branch
        && let Some(track) = Tracking::of(repo, name, options.compare).await?
        && state.head.is_some()
    {
        out.push_str(&track.text(hints));
        out.push('\n');
    }
    let hint = |t: &str| {
        if hints {
            format!("  ({t})\n")
        } else {
            String::new()
        }
    };
    let conflicts = !state.conflicts.is_empty();
    // One of them is told, with the merge that a rebase may be in.
    let order = ["rebase", "merge", "am", "cherry-pick", "revert"];
    let mut tell: Vec<&str> = order.into_iter().filter(|w| progress.contains(w)).collect();
    tell.truncate(if tell.starts_with(&["rebase", "merge"]) {
        2
    } else {
        1
    });
    tell.extend(progress.contains(&"bisect").then_some("bisect"));
    for what in &tell {
        match *what {
            "merge" => {
                if conflicts {
                    out.push_str("You have unmerged paths.\n");
                    out.push_str(&hint("fix conflicts and run \"git merge --continue\""));
                    out.push_str(&hint("use \"git merge --abort\" to abort the merge"));
                } else {
                    out.push_str("All conflicts fixed but you are still merging.\n");
                    out.push_str(&hint("use \"git merge --continue\" to conclude the merge"));
                }
                out.push('\n');
            }
            "am" => {
                out.push_str("You are in the middle of an am session.\n");
                let patch = bashkit::vfs_join(&repo.git_dir, "rebase-apply/patch");
                let empty = repo
                    .host
                    .read_opt(&patch)
                    .await?
                    .is_some_and(|p| p.is_empty());
                if empty {
                    out.push_str("The current patch is empty.\n");
                } else {
                    out.push_str(&hint("fix conflicts and then run \"git am --continue\""));
                }
                out.push_str(&hint("use \"git am --skip\" to skip this patch"));
                if empty {
                    out.push_str(&hint(
                        "use \"git am --allow-empty\" to record this patch as an empty commit",
                    ));
                }
                out.push_str(&hint(
                    "use \"git am --abort\" to restore the original branch",
                ));
                out.push('\n');
            }
            "rebase" => out.push_str(
                &crate::cmd::rebase::rebase_state(
                    repo,
                    conflicts,
                    state.is_clean(),
                    hints && !options.commit,
                )
                .await?,
            ),
            "cherry-pick" | "revert" => {
                let (head, doing) = match *what {
                    "revert" => ("REVERT_HEAD", "reverting"),
                    _ => ("CHERRY_PICK_HEAD", "cherry-picking"),
                };
                let oid = repo.resolve_ref(head).await?;
                match &oid {
                    Some(oid) => out.push_str(&format!(
                        "You are currently {doing} commit {}.\n",
                        repo.short(oid).await?
                    )),
                    None => out.push_str(if *what == "revert" {
                        "Revert currently in progress.\n"
                    } else {
                        "Cherry-pick currently in progress.\n"
                    }),
                }
                out.push_str(&hint(&match (conflicts, oid) {
                    (true, _) => format!("fix conflicts and run \"git {what} --continue\""),
                    (_, None) => format!("run \"git {what} --continue\" to continue"),
                    _ => format!("all conflicts fixed: run \"git {what} --continue\""),
                }));
                out.push_str(&hint(&format!(
                    "use \"git {what} --skip\" to skip this patch"
                )));
                out.push_str(&hint(&format!(
                    "use \"git {what} --abort\" to cancel the {what} operation"
                )));
                out.push('\n');
            }
            "bisect" => {
                let path = bashkit::vfs_join(&repo.git_dir, "BISECT_START");
                let start = repo.host.read_opt(&path).await?.unwrap_or_default();
                out.push_str(&format!(
                    "You are currently bisecting, started from branch '{}'.\n",
                    String::from_utf8_lossy(&start).trim()
                ));
                out.push_str(&hint(
                    "use \"git bisect reset\" to get back to the original branch",
                ));
                out.push('\n');
            }
            _ => {}
        }
    }
    if state.head.is_none() {
        out.push_str(if options.by_commit {
            "\nInitial commit\n\n"
        } else {
            "\nNo commits yet\n\n"
        });
    }
    let label = |c: &Change| match c.status {
        Status::Added => "new file:",
        Status::Deleted => "deleted:",
        Status::Modified => "modified:",
        Status::TypeChanged => "typechange:",
        Status::Renamed => "renamed:",
        Status::Copied => "copied:",
        Status::Unmerged => "unmerged:",
    };
    let name = |c: &Change| match c.status {
        Status::Renamed | Status::Copied => {
            format!("{} -> {}", repo.show(c.old_path()), repo.show(c.path()))
        }
        _ => repo.show(c.path()),
    };
    let unstage = if state.head.is_none() {
        "use \"git rm --cached <file>...\" to unstage"
    } else {
        "use \"git restore --staged <file>...\" to unstage"
    };
    // While something is taken up from elsewhere, git gives no advice on this.
    let whence =
        progress.contains(&"merge") || repo.resolve_ref("CHERRY_PICK_HEAD").await?.is_some();
    if !state.staged.is_empty() {
        out.push_str("Changes to be committed:\n");
        if !options.commit || hints {
            let text = if whence {
                ""
            } else if options.amend {
                "use \"git restore --source=HEAD^1 --staged <file>...\" to unstage"
            } else {
                unstage
            };
            if !options.commit && !text.is_empty() {
                out.push_str(&hint(text));
            }
        }
        for change in &state.staged {
            out.push_str(&format!(
                "\t{}\n",
                green(format!("{:<12}{}", label(change), name(change)))
            ));
        }
        out.push('\n');
    }
    if conflicts {
        out.push_str("Unmerged paths:\n");
        let deleted = state.conflicts.values().any(|l| l.contains('D'));
        let merging = whence;
        if hints {
            if !merging {
                out.push_str(&hint(unstage));
            }
            let all_deleted = state.conflicts.values().all(|l| *l == "DD");
            out.push_str(&hint(match (deleted, all_deleted) {
                (_, true) => "use \"git rm <file>...\" to mark resolution",
                (true, _) => "use \"git add/rm <file>...\" as appropriate to mark resolution",
                _ => "use \"git add <file>...\" to mark resolution",
            }));
        }
        for (path, letters) in &state.conflicts {
            let what = match *letters {
                "DD" => "both deleted:",
                "AU" => "added by us:",
                "UD" => "deleted by them:",
                "UA" => "added by them:",
                "DU" => "deleted by us:",
                "AA" => "both added:",
                _ => "both modified:",
            };
            out.push_str(&format!(
                "\t{}\n",
                red(format!("{what:<17}{}", repo.show(path)))
            ));
        }
        out.push('\n');
    }
    if !state.work.is_empty() {
        out.push_str("Changes not staged for commit:\n");
        let gone = state.work.iter().any(|c| c.status == Status::Deleted);
        if !options.commit || hints {
            out.push_str(&hint(if gone {
                "use \"git add/rm <file>...\" to update what will be committed"
            } else {
                "use \"git add <file>...\" to update what will be committed"
            }));
            out.push_str(&hint(
                "use \"git restore <file>...\" to discard changes in working directory",
            ));
        }
        for change in &state.work {
            let mut text = format!("{:<12}{}", label(change), name(change));
            if change.new.as_ref().is_some_and(|s| s.mode == MODE_GITLINK) {
                text = format!("{text}\x1b[m (new commits)")
                    .replace("\x1b[m", if color { "\x1b[m" } else { "" });
            }
            out.push_str(&format!("\t{}\n", red(text)));
        }
        out.push('\n');
    }
    if !state.untracked.is_empty() {
        out.push_str("Untracked files:\n");
        out.push_str(&hint(
            "use \"git add <file>...\" to include in what will be committed",
        ));
        for path in &state.untracked {
            out.push_str(&format!("\t{}\n", red(repo.show(path))));
        }
        out.push('\n');
    }
    if !state.ignored.is_empty() {
        out.push_str("Ignored files:\n");
        out.push_str(&hint(
            "use \"git add -f <file>...\" to include in what will be committed",
        ));
        for path in &state.ignored {
            out.push_str(&format!("\t{}\n", red(repo.show(path))));
        }
        out.push('\n');
    }
    if !state.shows_untracked && !state.staged.is_empty() && !options.commit {
        out.push_str("Untracked files not listed");
        out.push_str(if hints {
            " (use -u option to show untracked files)\n"
        } else {
            "\n"
        });
    }
    if state.staged.is_empty() && !options.commit {
        let dirty = !state.work.is_empty() || conflicts;
        if options.amend {
            out.push_str("No changes\n");
        } else if dirty {
            out.push_str(if hints {
                "no changes added to commit (use \"git add\" and/or \"git commit -a\")\n"
            } else {
                "no changes added to commit\n"
            });
        } else if !state.untracked.is_empty() {
            out.push_str(if hints {
                "nothing added to commit but untracked files present (use \"git add\" to track)\n"
            } else {
                "nothing added to commit but untracked files present\n"
            });
        } else if state.head.is_none() {
            out.push_str(if hints {
                "nothing to commit (create/copy files and use \"git add\" to track)\n"
            } else {
                "nothing to commit\n"
            });
        } else if !state.shows_untracked {
            out.push_str(if hints {
                "nothing to commit (use -u to show untracked files)\n"
            } else {
                "nothing to commit\n"
            });
        } else {
            out.push_str("nothing to commit, working tree clean\n");
        }
    }
    if options.stash {
        let n = repo.read_log("refs/stash").await?.map_or(0, |l| l.len());
        if n > 0 {
            out.push_str(&format!(
                "Your stash currently has {n} entr{}\n",
                if n == 1 { "y" } else { "ies" }
            ));
        }
    }
    Ok(out)
}

/// Where a detached `HEAD` came from, and whether it is still there.
pub(crate) async fn detached_at(repo: &Repo) -> Res<Option<(String, bool)>> {
    let log = repo.read_log("HEAD").await?.unwrap_or_default();
    let head = repo.head().await?;
    for entry in log.iter().rev() {
        let Some(rest) = entry.message.strip_prefix("checkout: moving from ") else {
            continue;
        };
        let Some((_, to)) = rest.split_once(" to ") else {
            continue;
        };
        let name = match repo.full_ref(to).await?.filter(|_| to != "HEAD") {
            Some(full)
                if repo
                    .peel(repo.resolve_ref(&full).await?.unwrap_or_default())
                    .await
                    .ok()
                    == Some(entry.new) =>
            {
                // Upstream shortens tags and remotes only.
                ["refs/tags/", "refs/remotes/"]
                    .iter()
                    .find_map(|p| full.strip_prefix(p))
                    .unwrap_or(&full)
                    .to_string()
            }
            _ => repo.short(&entry.new).await?,
        };
        return Ok(Some((name, head == Some(entry.new))));
    }
    Ok(None)
}
