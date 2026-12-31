//! `bisect`.
//!
//! The commit to test next is chosen as upstream does, down to the order in
//! which equally good ones are looked at, so that both take the same steps.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::pick::{drop_files, file, put_file};
use crate::args::usage;
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::object::Commit;
use crate::object::sq;
use crate::pathspec::Pathspec;
use crate::refs::Expect;
use crate::repo::Repo;
use crate::revs::Walk;

#[derive(Clone)]
struct Terms {
    bad: String,
    good: String,
}

/// How a step ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Go,
    Found,
    MergeBase,
    Failed,
    OnlySkipped,
    BadMergeBase,
    NothingToTest,
}

impl End {
    fn code(self) -> i32 {
        match self {
            Self::Go | Self::Found | Self::MergeBase => 0,
            Self::Failed => 1,
            Self::OnlySkipped => 2,
            Self::BadMergeBase => 3,
            Self::NothingToTest => 4,
        }
    }
}

fn unquote(text: &str) -> Vec<String> {
    super::split_words(text).unwrap_or_default()
}

async fn terms(repo: &Repo) -> Res<Option<Terms>> {
    Ok(file(repo, "BISECT_TERMS").await?.and_then(|text| {
        let mut lines = text.lines();
        Some(Terms {
            bad: lines.next()?.into(),
            good: lines.next()?.into(),
        })
    }))
}

async fn write_terms(repo: &Repo, terms: &Terms) -> Res<()> {
    if terms.bad == terms.good {
        return Err(GitError::error(1, "please use two different terms"));
    }
    for (term, other) in [(&terms.bad, ["good", "old"]), (&terms.good, ["bad", "new"])] {
        if !crate::refs::valid_name(&format!("refs/bisect/{term}")) {
            return Err(GitError::error(1, format!("'{term}' is not a valid term")));
        }
        if [
            "help",
            "start",
            "skip",
            "next",
            "reset",
            "visualize",
            "view",
            "replay",
            "log",
            "run",
            "terms",
        ]
        .contains(&term.as_str())
        {
            return Err(GitError::error(
                1,
                format!("can't use the builtin command '{term}' as a term"),
            ));
        }
        if other.contains(&term.as_str()) {
            return Err(GitError::error(
                1,
                format!("can't change the meaning of the term '{term}'"),
            ));
        }
    }
    put_file(
        repo,
        "BISECT_TERMS",
        &format!("{}\n{}\n", terms.bad, terms.good),
    )
    .await
}

/// `bad` and `good`, or `new` and `old`, by the first word that is used.
async fn terms_for(repo: &Repo, word: &str) -> Res<Terms> {
    let default = Terms {
        bad: "bad".into(),
        good: "good".into(),
    };
    if let Some(terms) = terms(repo).await? {
        if !["skip", "start", "terms"].contains(&word) && word != terms.bad && word != terms.good {
            return Err(GitError::error(
                1,
                format!(
                    "Invalid command: you're currently in a {}/{} bisect",
                    terms.bad, terms.good
                ),
            ));
        }
        return Ok(terms);
    }
    let terms = match word {
        "bad" | "good" => default,
        "new" | "old" => Terms {
            bad: "new".into(),
            good: "old".into(),
        },
        _ => return Ok(default),
    };
    write_terms(repo, &terms).await?;
    Ok(terms)
}

async fn append(repo: &Repo, text: &str) -> Res<()> {
    repo.host
        .append(
            &bashkit::vfs_join(&repo.git_dir, "BISECT_LOG"),
            text.as_bytes(),
        )
        .await
}

async fn clean_state(repo: &Repo) -> Res<()> {
    for (name, _) in repo.list_refs("refs/bisect/").await? {
        repo.delete_ref(&name, Expect::Anything).await?;
    }
    drop_files(
        repo,
        &[
            "BISECT_HEAD",
            "BISECT_EXPECTED_REV",
            "BISECT_ANCESTORS_OK",
            "BISECT_LOG",
            "BISECT_NAMES",
            "BISECT_RUN",
            "BISECT_TERMS",
            "BISECT_FIRST_PARENT",
            "BISECT_RESET_WHEN_FOUND",
            "BISECT_START",
        ],
    )
    .await
}

struct Marks {
    bad: Option<Oid>,
    good: Vec<Oid>,
    skip: Vec<Oid>,
}

async fn marks(repo: &Repo, terms: &Terms) -> Res<Marks> {
    let mut out = Marks {
        bad: None,
        good: Vec::new(),
        skip: Vec::new(),
    };
    for (name, oid) in repo.list_refs("refs/bisect/").await? {
        let name = &name["refs/bisect/".len()..];
        if name == terms.bad {
            out.bad = Some(oid);
        } else if name
            .strip_prefix(terms.good.as_str())
            .is_some_and(|r| r.starts_with('-'))
        {
            out.good.push(oid);
        } else if name.starts_with("skip-") {
            out.skip.push(oid);
        }
    }
    Ok(out)
}

async fn write_state(repo: &Repo, state: &str, oid: Oid, terms: &Terms, quiet: bool) -> Res<()> {
    let name = if state == terms.bad {
        format!("refs/bisect/{state}")
    } else {
        format!("refs/bisect/{state}-{oid}")
    };
    repo.update_ref(&name, oid, Expect::Anything, "").await?;
    let subject = repo.commit(&oid).await?.subject();
    append(repo, &format!("# {state}: [{oid}] {subject}\n")).await?;
    if !quiet {
        append(repo, &format!("git bisect {state} {oid}\n")).await?;
    }
    Ok(())
}

pub(crate) async fn bisect(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let Some(word) = args.first() else {
        return Err(usage("bisect", "fatal: need a command\n\n"));
    };
    let rest = &args[1..];
    let end = match word.as_str() {
        "start" => start(repo, rest).await?,
        "reset" => {
            if rest.len() > 1 {
                return Err(GitError::error(
                    1,
                    "'git bisect reset' requires either no argument or a commit",
                ));
            }
            return reset(repo, rest.first().map(String::as_str), false).await;
        }
        "terms" => {
            if rest.len() > 1 {
                return Err(GitError::error(
                    1,
                    "'git bisect terms' requires 0 or 1 argument",
                ));
            }
            return show_terms(repo, rest.first().map(String::as_str)).await;
        }
        "log" => {
            let Some(text) = file(repo, "BISECT_LOG").await?.filter(|t| !t.is_empty()) else {
                return Err(GitError::error(1, "We are not bisecting."));
            };
            repo.host.out(text).await?;
            return Ok(0);
        }
        "next" => {
            if !rest.is_empty() {
                return Err(GitError::error(1, "'git bisect next' requires 0 arguments"));
            }
            let Some(terms) = terms(repo).await? else {
                return Err(GitError::error(1, "no terms defined"));
            };
            let m = marks(repo, &terms).await?;
            if m.bad.is_none() || m.good.is_empty() {
                let started = file(repo, "BISECT_START").await?.is_some();
                return Err(GitError::error(1, need(&terms, started)));
            }
            next(repo, &terms).await?
        }
        "replay" => {
            let Some(name) = rest.first() else {
                return Err(GitError::error(1, "no logfile given"));
            };
            replay(repo, name).await?
        }
        "skip" => {
            let mut words = vec!["skip".to_string()];
            for arg in rest {
                match arg.split_once("..") {
                    Some((from, to)) => {
                        let mut walk = Walk::new(repo);
                        walk.push(
                            repo.rev_commit(if to.is_empty() { "HEAD" } else { to })
                                .await?,
                            false,
                        )
                        .await?;
                        walk.push(
                            repo.rev_commit(if from.is_empty() { "HEAD" } else { from })
                                .await?,
                            true,
                        )
                        .await?;
                        while let Some(found) = walk.next().await? {
                            words.push(found.oid.hex());
                        }
                    }
                    None => words.push(arg.clone()),
                }
            }
            state(repo, &words).await?
        }
        "visualize" | "view" => {
            let Some(terms) = terms(repo).await? else {
                return Err(GitError::error(1, "no terms defined"));
            };
            let m = marks(repo, &terms).await?;
            let mut words: Vec<String> = rest.to_vec();
            if words.first().is_some_and(|w| w == "log") {
                words.remove(0);
            }
            words.extend(m.bad.iter().map(|b| b.hex()));
            words.extend(m.good.iter().map(|g| format!("^{g}")));
            words.push("--".into());
            words.extend(unquote(
                &file(repo, "BISECT_NAMES").await?.unwrap_or_default(),
            ));
            return super::log::log(repo, &words).await;
        }
        "run" => run(repo, rest).await?,
        "help" => return Err(usage("bisect", "")),
        _ => {
            let known = match terms_for(repo, word).await {
                Err(GitError::Exit { message, .. }) => {
                    let text = format!("{message}fatal: unknown command: '{word}'\n\n");
                    return Err(usage("bisect", &text));
                }
                other => other?,
            };
            if *word != known.good && *word != known.bad {
                return Err(usage(
                    "bisect",
                    &format!("fatal: unknown command: '{word}'\n\n"),
                ));
            }
            state(repo, args).await?
        }
    };
    if end == End::Found {
        when_found(repo).await?;
    }
    Ok(end.code())
}

async fn when_found(repo: &mut Repo) -> Res<()> {
    let Some(mode) = file(repo, "BISECT_RESET_WHEN_FOUND").await? else {
        return Ok(());
    };
    let found = match terms(repo).await? {
        Some(terms) => marks(repo, &terms).await?.bad,
        None => None,
    };
    let to = if mode.trim() == "found" {
        found.map(|o| o.hex())
    } else {
        None
    };
    reset(repo, to.as_deref(), true).await?;
    Ok(())
}

fn need(terms: &Terms, started: bool) -> String {
    let (b, g) = (&terms.bad, &terms.good);
    match started {
        true => format!(
            "You need to give me at least one {b} and {g} revision.\nYou can use \"git bisect {b}\" and \"git bisect {g}\" for that."
        ),
        false => format!(
            "You need to start by \"git bisect start\".\nYou then need to give me at least one {g} and {b} revision.\nYou can use \"git bisect {b}\" and \"git bisect {g}\" for that."
        ),
    }
}

async fn show_terms(repo: &Repo, option: Option<&str>) -> Res<i32> {
    let Some(terms) = terms(repo).await? else {
        return Err(GitError::error(1, "no terms defined"));
    };
    let text = match option {
        None => format!(
            "Your current terms are '{}' for the old state\nand '{}' for the new state.\n",
            terms.good, terms.bad
        ),
        Some("--term-good" | "--term-old") => format!("{}\n", terms.good),
        Some("--term-bad" | "--term-new") => format!("{}\n", terms.bad),
        Some(other) => {
            return Err(GitError::error(
                1,
                format!(
                    "invalid argument {other} for 'git bisect terms'.\nSupported options are: --term-good|--term-old and --term-bad|--term-new."
                ),
            ));
        }
    };
    repo.host.out(text).await?;
    Ok(0)
}

async fn go_to(repo: &mut Repo, name: &str, quiet: bool) -> Res<i32> {
    let mut args = vec!["--ignore-other-worktrees".to_string()];
    if quiet {
        args.push("-q".into());
    }
    args.extend([name.to_string(), "--".into()]);
    match crate::roomy::roomy(|| super::checkout::checkout(repo, &args)).await {
        Err(GitError::Exit { code, message }) => {
            repo.host.err(message).await?;
            Ok(code)
        }
        other => other,
    }
}

async fn reset(repo: &mut Repo, commit: Option<&str>, quiet: bool) -> Res<i32> {
    let target = match commit {
        Some(commit) => match repo.rev_commit(commit).await {
            Ok(_) => Some(commit.to_string()),
            Err(_) => {
                return Err(GitError::error(
                    1,
                    format!("'{commit}' is not a valid commit"),
                ));
            }
        },
        // Git says that there is none only when this file is there but empty.
        None => match file(repo, "BISECT_START").await? {
            Some(text) if text.is_empty() => {
                repo.host.out("We are not bisecting.\n").await?;
                None
            }
            text => text.map(|t| t.trim_end().to_string()),
        },
    };
    if let Some(target) = target
        && file(repo, "BISECT_HEAD").await?.is_none()
        && go_to(repo, &target, quiet).await? != 0
    {
        return Err(GitError::error(
            1,
            format!(
                "could not check out original HEAD '{target}'. Try 'git bisect reset <commit>'."
            ),
        ));
    }
    clean_state(repo).await?;
    Ok(0)
}

async fn start(repo: &mut Repo, args: &[String]) -> Res<End> {
    let mut no_checkout = repo.bare;
    let mut first_parent = false;
    let mut when: Option<&str> = None;
    let mut terms = terms(repo).await?.unwrap_or(Terms {
        bad: "bad".into(),
        good: "good".into(),
    });
    let mut must_write = false;
    let mut revs = Vec::new();
    let mut paths = args.len();
    let dashes = args.iter().any(|a| a == "--");
    let mut at = 0;
    while at < args.len() {
        let arg = args[at].as_str();
        let term = |prefix: [&str; 2]| -> Option<Option<String>> {
            prefix.iter().find_map(|p| match arg.strip_prefix(p) {
                Some("") => Some(args.get(at + 1).cloned()),
                Some(rest) => rest.strip_prefix('=').map(|r| Some(r.to_string())),
                None => None,
            })
        };
        if arg == "--" {
            paths = at + 1;
            break;
        } else if arg == "--no-checkout" {
            no_checkout = true;
        } else if arg == "--first-parent" {
            first_parent = true;
        } else if arg == "--reset-when-found" || arg == "--reset-when-found=original" {
            when = Some("original");
        } else if arg == "--reset-when-found=found" {
            when = Some("found");
        } else if let Some(value) = term(["--term-good", "--term-old"]) {
            let Some(value) = value.filter(|v| !v.is_empty()) else {
                return Err(GitError::error(1, "'' is not a valid term"));
            };
            at += usize::from(!arg.contains('='));
            terms.good = value;
            must_write = true;
        } else if let Some(value) = term(["--term-bad", "--term-new"]) {
            let Some(value) = value.filter(|v| !v.is_empty()) else {
                return Err(GitError::error(1, "'' is not a valid term"));
            };
            at += usize::from(!arg.contains('='));
            terms.bad = value;
            must_write = true;
        } else if arg.starts_with("--") {
            return Err(GitError::error(1, format!("unrecognized option: '{arg}'")));
        } else {
            match repo.rev_commit(arg).await {
                Ok(oid) => revs.push(oid),
                Err(_) if dashes => bail!("'{arg}' does not appear to be a valid revision"),
                Err(_) => {
                    paths = at;
                    break;
                }
            }
        }
        at += 1;
    }
    if when.is_some() && no_checkout {
        return Err(GitError::error(
            1,
            "options '--reset-when-found' and '--no-checkout' cannot be used together",
        ));
    }
    if !revs.is_empty() {
        must_write = true;
    }
    let Some(head) = repo.head().await? else {
        return Err(GitError::error(1, "bad HEAD - I need a HEAD"));
    };
    let origin = match file(repo, "BISECT_START")
        .await?
        .filter(|t| !t.trim().is_empty())
    {
        Some(text) => {
            let name = text.trim().to_string();
            if !no_checkout && go_to(repo, &name, false).await? != 0 {
                return Err(GitError::error(
                    1,
                    format!("checking out '{name}' failed. Try 'git bisect start <valid-branch>'."),
                ));
            }
            name
        }
        None => repo.branch().await?.unwrap_or(head.hex()),
    };
    clean_state(repo).await?;
    put_file(repo, "BISECT_START", &format!("{origin}\n")).await?;
    if first_parent {
        put_file(repo, "BISECT_FIRST_PARENT", "\n\n").await?;
    }
    if let Some(when) = when {
        put_file(repo, "BISECT_RESET_WHEN_FOUND", &format!("{when}\n")).await?;
    }
    if no_checkout {
        put_file(
            repo,
            "BISECT_HEAD",
            &format!("{}\n", repo.rev_commit(&origin).await?),
        )
        .await?;
    }
    let names: String = args[paths..]
        .iter()
        .map(|a| format!(" {}", sq(a)))
        .collect();
    put_file(repo, "BISECT_NAMES", &format!("{names}\n")).await?;
    for (n, oid) in revs.iter().enumerate() {
        let state = if n == 0 {
            terms.bad.clone()
        } else {
            terms.good.clone()
        };
        write_state(repo, &state, *oid, &terms, true).await?;
    }
    if must_write {
        write_terms(repo, &terms).await?;
    }
    let words: String = args.iter().map(|a| format!(" {}", sq(a))).collect();
    append(repo, &format!("git bisect start{words}\n")).await?;
    let end = auto_next(repo, &terms).await?;
    if end.code() != 0 {
        clean_state(repo).await?;
    }
    Ok(end)
}

async fn auto_next(repo: &mut Repo, terms: &Terms) -> Res<End> {
    let m = marks(repo, terms).await?;
    let (g, b) = (&terms.good, &terms.bad);
    let text = match (m.good.len(), m.bad.is_some()) {
        (0, false) => format!("status: waiting for both '{g}' and '{b}' commits\n"),
        (0, true) => format!("status: waiting for '{g}' commit(s), '{b}' commit known\n"),
        (n, false) => format!(
            "status: waiting for '{b}' commit, {n} '{g}' commit{} known\n",
            if n == 1 { "" } else { "s" }
        ),
        _ => return next(repo, terms).await,
    };
    repo.host.out(&text).await?;
    append(repo, &format!("# {text}")).await?;
    Ok(End::Go)
}

async fn state(repo: &mut Repo, args: &[String]) -> Res<End> {
    if file(repo, "BISECT_START")
        .await?
        .is_none_or(|t| t.is_empty())
    {
        repo.host
            .err("You need to start by \"git bisect start\"\n\n")
            .await?;
        return Ok(End::Failed);
    }
    let state = args[0].clone();
    let terms = terms_for(repo, &state).await?;
    let revs = &args[1..];
    if revs.len() > 1 && state == terms.bad {
        return Err(GitError::error(
            1,
            format!("'git bisect {state}' can take only one argument."),
        ));
    }
    let mut oids = Vec::new();
    if revs.is_empty() {
        let name = if file(repo, "BISECT_HEAD").await?.is_some() {
            "BISECT_HEAD"
        } else {
            "HEAD"
        };
        oids.push(repo.rev_commit(name).await?);
    }
    for rev in revs {
        let Some(oid) = repo.try_rev(rev).await? else {
            return Err(GitError::error(1, format!("Bad rev input: {rev}")));
        };
        match repo.peel_commit(oid).await {
            Ok(oid) => oids.push(oid),
            Err(_) => bail!("Bad rev input (not a commit): {rev}"),
        }
    }
    let mut expected = file(repo, "BISECT_EXPECTED_REV")
        .await?
        .and_then(|t| Oid::parse(t.trim()));
    for oid in oids {
        write_state(repo, &state, oid, &terms, false).await?;
        if expected.is_some_and(|e| e != oid) {
            drop_files(repo, &["BISECT_ANCESTORS_OK", "BISECT_EXPECTED_REV"]).await?;
            expected = None;
        }
    }
    auto_next(repo, &terms).await
}

async fn visit(repo: &mut Repo, oid: Oid) -> Res<End> {
    put_file(repo, "BISECT_EXPECTED_REV", &format!("{oid}\n")).await?;
    if file(repo, "BISECT_HEAD").await?.is_some() {
        put_file(repo, "BISECT_HEAD", &format!("{oid}\n")).await?;
    } else if go_to(repo, &oid.hex(), true).await? != 0 {
        return Ok(End::Failed);
    }
    let subject = repo.commit(&oid).await?.subject();
    repo.host.out(format!("[{oid}] {subject}\n")).await?;
    Ok(End::Go)
}

/// A commit that may be the first bad one.
struct Candidate {
    oid: Oid,
    parents: Vec<usize>,
    /// Does not touch the paths.
    same: bool,
    /// Commits that it reaches, itself included.
    weight: i64,
}

/// The commits between good and bad, oldest first.
async fn candidates(
    repo: &Repo,
    bad: &[Oid],
    good: &[Oid],
    paths: &Pathspec,
    first_parent: bool,
) -> Res<Vec<Candidate>> {
    let mut walk = Walk::new(repo);
    walk.first_parent = first_parent;
    for oid in bad {
        walk.push(*oid, false).await?;
    }
    for oid in good {
        walk.push(*oid, true).await?;
    }
    let mut list: Vec<(Oid, Arc<Commit>)> = Vec::new();
    while let Some(found) = walk.next().await? {
        list.push((found.oid, found.commit));
    }
    list.reverse();
    let _lease = repo.host.lease(list.len() * 64)?;
    let at: HashMap<Oid, usize> = list.iter().enumerate().map(|(n, c)| (c.0, n)).collect();
    let mut out = Vec::with_capacity(list.len());
    for (oid, commit) in list {
        repo.host.tick(1).await?;
        let mut same = false;
        if !paths.is_empty() {
            let parent = match commit.parents.first() {
                Some(p) => Some(repo.commit(p).await?.tree),
                None => None,
            };
            same = repo.same_at(parent, commit.tree, paths).await?;
        }
        let take = if first_parent { 1 } else { usize::MAX };
        let parents = commit
            .parents
            .iter()
            .take(take)
            .filter_map(|p| at.get(p).copied())
            .collect();
        out.push(Candidate {
            oid,
            parents,
            same,
            weight: -1,
        });
    }
    Ok(out)
}

fn near_half(c: &Candidate, all: i64) -> bool {
    let off = (2 * c.weight - all).abs();
    !c.same && (off <= 1 || off < all / 1024)
}

/// Fill in the weights; stop at a commit in the middle unless `every`.
async fn weigh(repo: &Repo, list: &mut [Candidate], all: i64, every: bool) -> Res<Option<usize>> {
    for c in list.iter_mut().filter(|c| c.parents.is_empty()) {
        c.weight = i64::from(!c.same);
    }
    for n in 0..list.len() {
        if list[n].parents.len() < 2 {
            continue;
        }
        let mut seen = HashSet::from([n]);
        let mut stack = vec![n];
        let mut count = 0;
        while let Some(at) = stack.pop() {
            repo.host.tick(1).await?;
            count += i64::from(!list[at].same);
            stack.extend(list[at].parents.iter().copied().filter(|p| seen.insert(*p)));
        }
        list[n].weight = count;
        if !every && near_half(&list[n], all) {
            return Ok(Some(n));
        }
    }
    // Oldest first: a parent has its weight before its child asks.
    let mut open = true;
    while open {
        open = false;
        for n in 0..list.len() {
            repo.host.tick(1).await?;
            if list[n].weight >= 0 {
                continue;
            }
            match list[n]
                .parents
                .iter()
                .map(|p| list[*p].weight)
                .find(|w| *w >= 0)
            {
                Some(weight) => {
                    list[n].weight = weight + i64::from(!list[n].same);
                    if !every && near_half(&list[n], all) {
                        return Ok(Some(n));
                    }
                }
                None => open = true,
            }
        }
    }
    Ok(None)
}

/// `rev-list --bisect`, `--bisect-vars` and `--bisect-all`.
pub(super) async fn list(
    repo: &Repo,
    given: &crate::args::Parsed,
    mut tips: Vec<Oid>,
    mut good: Vec<Oid>,
    paths: &Pathspec,
) -> Res<i32> {
    if given.has("bisect")
        && let Some(terms) = terms(repo).await?
    {
        let m = marks(repo, &terms).await?;
        tips.extend(m.bad);
        good.extend(m.good);
    }
    let mut list = candidates(repo, &tips, &good, paths, given.has("first-parent")).await?;
    let all = list.iter().filter(|c| !c.same).count();
    let every = given.has("bisect-all");
    let middle = weigh(repo, &mut list, all as i64, every).await?;
    let far = |c: &Candidate| c.weight.min(all as i64 - c.weight);
    let mut order: Vec<usize> = (0..list.len()).filter(|n| !list[*n].same).collect();
    if every {
        order.sort_by_key(|n| (-far(&list[*n]), list[*n].oid));
    } else {
        // The first of the best ones.
        order.sort_by_key(|n| -far(&list[*n]));
        if let Some(n) = middle {
            order = vec![n];
        }
    }
    let Some(&best) = order.first() else {
        return Ok(i32::from(given.has("bisect-vars")));
    };
    let host = &repo.host;
    if every {
        let names = crate::pretty::Decorations::load(repo, false, &Default::default()).await?;
        for n in &order {
            let oid = list[*n].oid;
            let shown = names.plain(&oid);
            let gap = if shown.is_empty() { "" } else { ", " };
            host.out(format!("{oid} ({shown}{gap}dist={})\n", far(&list[*n])))
                .await?;
        }
        if !given.has("bisect-vars") {
            return Ok(0);
        }
        host.out("------\n").await?;
    }
    if !given.has("bisect-vars") {
        host.out(format!("{}\n", list[best].oid)).await?;
        return Ok(0);
    }
    let bad = list[best].weight;
    let left = all as i64 - bad;
    host.out(format!(
        "bisect_rev='{}'\nbisect_nr={}\nbisect_good={}\nbisect_bad={}\nbisect_all={all}\nbisect_steps={}\n",
        list[best].oid,
        left.max(bad) - 1,
        left - 1,
        bad - 1,
        steps(all)
    ))
    .await?;
    Ok(0)
}

/// Which one to take when the best ones cannot be tested.
fn away(count: usize) -> usize {
    let root = |n: u64| (n as f64).sqrt() as u64;
    let seed = (count as u32)
        .wrapping_mul(1_103_515_245)
        .wrapping_add(12345);
    let random = u64::from(seed / 65536 % 32768);
    (count as u64 * random / 32768 * root(random) / root(32768)) as usize
}

fn steps(all: usize) -> u32 {
    if all < 3 {
        return 0;
    }
    let n = all.ilog2();
    let e = 1usize << n;
    if e < 3 * (all - e) { n } else { n - 1 }
}

async fn next(repo: &mut Repo, terms: &Terms) -> Res<End> {
    let m = marks(repo, terms).await?;
    let Some(bad) = m.bad else {
        return Err(GitError::error(
            1,
            format!("a '{}' revision is needed", terms.bad),
        ));
    };
    let end = check_ancestors(repo, terms, &m, bad).await?;
    if end != End::Go {
        return Ok(end);
    }
    let names = unquote(&file(repo, "BISECT_NAMES").await?.unwrap_or_default());
    let paths = repo.pathspec(&names)?;
    let first_parent = file(repo, "BISECT_FIRST_PARENT").await?.is_some();
    let mut list = candidates(repo, &[bad], &m.good, &paths, first_parent).await?;
    let all = list.iter().filter(|c| !c.same).count();
    let every = !m.skip.is_empty();
    let middle = weigh(repo, &mut list, all as i64, every).await?;
    let far = |c: &Candidate| c.weight.min(all as i64 - c.weight);
    let mut tried = Vec::new();
    let best = if every {
        let mut order: Vec<usize> = (0..list.len()).filter(|n| !list[*n].same).collect();
        order.sort_by_key(|n| (-far(&list[*n]), list[*n].oid));
        let skipped = |n: &usize| m.skip.contains(&list[*n].oid);
        match order.first() {
            Some(n) if !skipped(n) => Some(*n),
            _ => {
                let (no, yes): (Vec<usize>, Vec<usize>) = order.iter().partition(|n| skipped(n));
                tried = no.iter().map(|n| list[*n].oid).collect();
                let at = if yes.is_empty() { 0 } else { away(yes.len()) };
                match yes.get(at) {
                    Some(n) if list[*n].oid != bad => Some(*n),
                    Some(n) if at == 0 => Some(*n),
                    Some(_) => Some(yes[at - 1]),
                    None => yes.first().copied(),
                }
            }
        }
    } else {
        match middle {
            Some(n) => Some(n),
            None => {
                let mut best: Option<usize> = None;
                for n in 0..list.len() {
                    if !list[n].same && best.is_none_or(|b| far(&list[n]) > far(&list[b])) {
                        best = Some(n);
                    }
                }
                best
            }
        }
    };
    let only_skipped = async |repo: &Repo, with_bad: bool| -> Res<()> {
        let mut text = format!(
            "There are only 'skip'ped commits left to test.\nThe first '{}' commit could be any of:\n",
            terms.bad
        );
        for oid in &tried {
            text.push_str(&format!("{oid}\n"));
        }
        if with_bad {
            text.push_str(&format!("{bad}\n"));
        }
        repo.host
            .out(format!("{text}We cannot bisect more!\n"))
            .await?;
        append(repo, "# only skipped commits left to test\n").await?;
        let mut walk = Walk::new(repo);
        walk.push(bad, false).await?;
        for oid in &m.good {
            walk.push(*oid, true).await?;
        }
        while let Some(found) = walk.next().await? {
            append(
                repo,
                &format!(
                    "# possible first '{}' commit: [{}] {}\n",
                    terms.bad,
                    found.oid,
                    found.commit.subject()
                ),
            )
            .await?;
        }
        Ok(())
    };
    let Some(best) = best else {
        if !tried.is_empty() {
            only_skipped(repo, false).await?;
            return Ok(End::OnlySkipped);
        }
        if all == 0 && !list.is_empty() {
            repo.host
                .err("No testable commit found.\nMaybe you started with bad path arguments?\n")
                .await?;
            return Ok(End::NothingToTest);
        }
        repo.host
            .out(format!(
                "{bad} was both '{}' and '{}'\n",
                terms.good, terms.bad
            ))
            .await?;
        return Ok(End::Failed);
    };
    let oid = list[best].oid;
    if oid == bad {
        if !tried.is_empty() {
            only_skipped(repo, true).await?;
            return Ok(End::OnlySkipped);
        }
        repo.host
            .out(format!("{oid} is the first '{}' commit\n", terms.bad))
            .await?;
        let args = [
            "--stat",
            "--summary",
            "--no-abbrev-commit",
            "--diff-merges=first-parent",
        ];
        let mut args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        args.push(oid.hex());
        crate::roomy::roomy(|| super::log::show(repo, &args)).await?;
        let subject = repo.commit(&oid).await?.subject();
        append(
            repo,
            &format!("# first '{}' commit: [{oid}] {subject}\n", terms.bad),
        )
        .await?;
        return Ok(End::Found);
    }
    // Skipping goes on to another commit but still counts for the first.
    let near = if every {
        let sorted = (0..list.len()).filter(|n| !list[*n].same);
        sorted
            .min_by_key(|n| (-far(&list[*n]), list[*n].oid))
            .unwrap_or(best)
    } else {
        best
    };
    let left = all as i64 - list[near].weight - 1;
    let n = steps(all);
    repo.host
        .out(format!(
            "Bisecting: {left} revision{} left to test after this (roughly {n} step{})\n",
            if left == 1 { "" } else { "s" },
            if n == 1 { "" } else { "s" }
        ))
        .await?;
    visit(repo, oid).await
}

async fn check_ancestors(repo: &mut Repo, terms: &Terms, m: &Marks, bad: Oid) -> Res<End> {
    if file(repo, "BISECT_ANCESTORS_OK").await?.is_some() {
        return Ok(End::Go);
    }
    let mut fine = true;
    for good in &m.good {
        fine &= repo.is_ancestor(*good, bad).await?;
    }
    if !fine {
        let goods = m.good.iter().map(|g| g.hex()).collect::<Vec<_>>().join(" ");
        let mut bases: Vec<Oid> = Vec::new();
        for base in repo.merge_bases(bad, &m.good).await? {
            if !bases.contains(&base) {
                bases.push(base);
            }
        }
        for base in bases {
            if base == bad {
                let expected = file(repo, "BISECT_EXPECTED_REV")
                    .await?
                    .and_then(|t| Oid::parse(t.trim()));
                let (g, b) = (&terms.good, &terms.bad);
                if expected != Some(bad) {
                    repo.host
                        .err(format!("Some '{g}' revs are not ancestors of the '{b}' rev.\ngit bisect cannot work properly in this case.\nMaybe you mistook '{g}' and '{b}' revs?\n"))
                        .await?;
                    return Ok(End::Failed);
                }
                repo.host
                    .err(match (b.as_str(), g.as_str()) {
                        ("bad", "good") => format!("The merge base {bad} is bad.\nThis means the bug has been fixed between {bad} and [{goods}].\n"),
                        ("new", "old") => format!("The merge base {bad} is new.\nThe property has changed between {bad} and [{goods}].\n"),
                        _ => format!("The merge base {bad} is '{b}'.\nThis means the first '{g}' commit is between {bad} and [{goods}].\n"),
                    })
                    .await?;
                return Ok(End::BadMergeBase);
            }
            if m.good.contains(&base) {
                continue;
            }
            if m.skip.contains(&base) {
                repo.host
                    .err(format!(
                        "warning: the merge base between {bad} and [{goods}] must be skipped.\nSo we cannot be sure the first '{}' commit is between {base} and {bad}.\nWe continue anyway.\n",
                        terms.bad
                    ))
                    .await?;
                continue;
            }
            repo.host
                .out("Bisecting: a merge base must be tested\n")
                .await?;
            return Ok(match visit(repo, base).await? {
                End::Go => End::MergeBase,
                other => other,
            });
        }
    }
    put_file(repo, "BISECT_ANCESTORS_OK", "").await?;
    Ok(End::Go)
}

async fn replay(repo: &mut Repo, name: &str) -> Res<End> {
    let text = repo
        .host
        .read_opt(&repo.host.resolve(name))
        .await?
        .unwrap_or_default();
    if text.is_empty() {
        return Err(GitError::error(
            1,
            format!("cannot read file '{name}' for replaying"),
        ));
    }
    clean_state(repo).await?;
    for line in String::from_utf8_lossy(&text).lines() {
        let line = line.trim_start();
        let Some(rest) = line
            .strip_prefix("git bisect ")
            .or(line.strip_prefix("git-bisect "))
        else {
            continue;
        };
        let rest = rest.trim_start();
        let (word, tail) = rest.split_once([' ', '\t']).unwrap_or((rest, ""));
        let known = terms_for(repo, word).await?;
        if word == "start" {
            start(repo, &unquote(tail)).await?;
        } else if word == "skip" || word == known.good || word == known.bad {
            let oid = repo.rev_commit(tail.trim()).await?;
            write_state(repo, word, oid, &known, false).await?;
        } else if word != "terms" {
            return Err(GitError::error(
                1,
                format!("'{word}'?? what are you talking about?"),
            ));
        }
    }
    let Some(terms) = terms(repo).await? else {
        return Err(GitError::error(1, "no terms defined"));
    };
    auto_next(repo, &terms).await
}

async fn run(repo: &mut Repo, args: &[String]) -> Res<End> {
    if args.is_empty() {
        return Err(GitError::error(
            1,
            "'git bisect run' failed: no command provided.",
        ));
    }
    let Some(mut known) = terms(repo).await? else {
        return Err(GitError::error(1, "no terms defined"));
    };
    let m = marks(repo, &known).await?;
    if m.bad.is_none() || m.good.is_empty() {
        let started = file(repo, "BISECT_START").await?.is_some();
        return Err(GitError::error(1, need(&known, started)));
    }
    let mut args = args;
    if let Some(when) = args
        .first()
        .and_then(|a| a.strip_prefix("--reset-when-found"))
    {
        put_file(
            repo,
            "BISECT_RESET_WHEN_FOUND",
            if when == "=found" {
                "found\n"
            } else {
                "original\n"
            },
        )
        .await?;
        args = &args[1..];
    }
    if args.is_empty() {
        return Err(GitError::error(
            1,
            "bisect run failed: no command provided.",
        ));
    }
    let command = args.iter().map(|a| sq(a)).collect::<Vec<_>>().join(" ");
    let top = repo.work_tree.clone().unwrap_or(repo.git_dir.clone());
    let once = async |repo: &Repo| -> Res<i32> {
        repo.host.out(format!("running {command}\n")).await?;
        match repo
            .host
            .shell(
                "sh",
                vec!["-c".into(), command.clone()],
                Vec::new(),
                &top,
                false,
            )
            .await?
        {
            Some(result) => Ok(result.exit_code),
            None => bail!("commands cannot run here"),
        }
    };
    let mut first = true;
    loop {
        let code = once(repo).await?;
        if first && (code == 126 || code == 127) {
            // Is the command itself broken? Then it fails on a good one too.
            let here = repo
                .rev_commit(if file(repo, "BISECT_HEAD").await?.is_some() {
                    "BISECT_HEAD"
                } else {
                    "HEAD"
                })
                .await?;
            visit(repo, m.good[0]).await?;
            let there = once(repo).await?;
            visit(repo, here).await?;
            if there == code {
                return Err(GitError::error(
                    1,
                    format!("bogus exit code {code} for '{}' revision", known.good),
                ));
            }
        }
        first = false;
        if !(0..128).contains(&code) {
            return Err(GitError::error(
                -code & 255,
                format!("bisect run failed: exit code {code} from {command} is < 0 or >= 128"),
            ));
        }
        let word = match code {
            125 => "skip".to_string(),
            0 => known.good.clone(),
            _ => known.bad.clone(),
        };
        let end = state(repo, std::slice::from_ref(&word)).await?;
        known = terms(repo).await?.unwrap_or(known);
        match end {
            End::Go => continue,
            End::OnlySkipped => {
                repo.host
                    .err("error: bisect run cannot continue any more\n")
                    .await?
            }
            End::MergeBase => {
                repo.host.out("bisect run success\n").await?;
                return Ok(End::Go);
            }
            End::Found => {
                repo.host
                    .out(format!("bisect found first '{}' commit\n", known.bad))
                    .await?
            }
            other => repo
                .host
                .err(format!(
                    "error: bisect run failed: 'git bisect {word}' exited with error code -{}\n",
                    other.code()
                ))
                .await?,
        }
        return Ok(end);
    }
}
