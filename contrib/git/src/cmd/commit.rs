//! `commit`, messages, and choosing hunks (`-p`).

use bashkit::vfs_join;

use crate::args::{Parsed, Unknown, parse};
use crate::cmd::status::{Files, LongOptions, State, in_progress, long, untracked_mode};

use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::Host;
use crate::index::Index;
use crate::object::{Commit, Ident};
use crate::patch::{DiffOptions, stat_text};
use crate::pathspec::Pathspec;
use crate::refs::Expect;
use crate::repo::Repo;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cleanup {
    /// Remove comments and extra blank lines.
    Strip,
    Whitespace,
    Verbatim,
    Scissors,
}

pub(crate) const SCISSORS: &str = "------------------------ >8 ------------------------";

/// Drop the line with the scissors and what follows it.
fn cut(text: &mut String, comment: &str) {
    let mark = format!("{comment} {SCISSORS}\n");
    let at = if text.starts_with(&mark) {
        Some(0)
    } else {
        text.find(&format!("\n{mark}")).map(|n| n + 1)
    };
    if let Some(at) = at {
        text.truncate(at);
    }
}

/// Whether a message has nothing but `Signed-off-by` lines.
fn is_blank(text: &str) -> bool {
    text.lines()
        .all(|l| l.trim().is_empty() || l.starts_with("Signed-off-by: "))
}

/// Remove what a message should not hold.
pub(crate) fn clean_message(text: &str, mode: Cleanup, comment: &str) -> String {
    if mode == Cleanup::Verbatim {
        return text.to_string();
    }
    let mut text = text.to_string();
    if mode == Cleanup::Scissors {
        cut(&mut text, comment);
    }
    let mut out = String::new();
    let mut blank = false;
    for line in text.split('\n') {
        if mode == Cleanup::Strip && line.starts_with(comment) {
            continue;
        }
        let line = line.trim_end();
        if line.is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if blank {
            out.push('\n');
            blank = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub(crate) fn cleanup_mode(repo: &Repo, given: Option<&str>, edited: bool) -> Res<Cleanup> {
    Ok(match given.or(repo.config.get("commit.cleanup")) {
        None | Some("default") if edited => Cleanup::Strip,
        None | Some("default") | Some("whitespace") => Cleanup::Whitespace,
        Some("strip") => Cleanup::Strip,
        Some("verbatim") => Cleanup::Verbatim,
        Some("scissors") if edited => Cleanup::Scissors,
        Some("scissors") => Cleanup::Whitespace,
        Some(v) => bail!("Invalid cleanup mode {v}"),
    })
}

pub(crate) fn comment_char(repo: &Repo) -> String {
    repo.config
        .get("core.commentstring")
        .or(repo.config.get("core.commentchar"))
        .filter(|c| *c != "auto" && !c.is_empty())
        .unwrap_or("#")
        .to_string()
}

const OPTIONS: crate::args::Spec = "a|all p|patch interactive i|include o|only m|message= F|file= \
    C|reuse-message= c|reedit-message= fixup= squash= reset-author author= date= t|template= \
    e|edit s|signoff amend no-post-rewrite! n|no-verify! verify allow-empty! allow-empty-message! \
    cleanup= status q|quiet v|verbose dry-run short branch porcelain long z|null trailer= \
    u|untracked-files? S|gpg-sign? pathspec-from-file= pathspec-file-nul ahead-behind U|unified= inter-hunk-context=";

pub(crate) async fn commit(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("commit", OPTIONS, args, Unknown::Error)?;
    repo.top()?;
    if given.has("interactive") {
        bail!("'git commit --interactive' is not supported");
    }
    if given.has("gpg-sign")
        || (repo.config.bool("commit.gpgsign") == Some(true)
            && given.flag("gpg-sign") != Some(false))
    {
        return Err(GitError::Exit {
            code: 128,
            message: "error: cannot run gpg: No such file or directory\nerror: gpg failed to sign the data:\n(no gpg output)\nfatal: failed to write commit object\n".into(),
        });
    }
    let sources: Vec<&str> = ["file", "reuse-message", "reedit-message", "fixup"]
        .into_iter()
        .filter(|n| given.value(n).is_some())
        .collect();
    if sources.len() > 1 {
        bail!("options '-C', '-c', '-F', and '--fixup' cannot be used together");
    }
    let has_message = given.value("message").is_some();
    if has_message
        && (given.value("file").is_some()
            || given.value("reuse-message").is_some()
            || given.value("reedit-message").is_some())
    {
        bail!(
            "options '-m' and '{}' cannot be used together",
            match sources[0] {
                "file" => "-F",
                "reuse-message" => "-C",
                _ => "-c",
            }
        );
    }
    let verbose = given
        .flag("verbose")
        .or(repo.config.bool("commit.verbose"))
        .or(repo.config.int("commit.verbose").map(|n| n > 0))
        .unwrap_or(false);
    let paths = crate::cmd::files::path_args(repo, &given).await?;
    let all = given.has("all");
    // `--fixup=amend:x` and `--fixup=reword:x`
    let fixed = given
        .value("fixup")
        .and_then(|f| f.split_once(':'))
        .map(|f| f.0)
        .filter(|w| matches!(*w, "amend" | "reword"));
    if let Some((word, _)) = given.value("fixup").and_then(|f| f.split_once(':'))
        && fixed.is_none()
        && !word.is_empty()
        && word.bytes().all(|b| b.is_ascii_alphabetic())
    {
        bail!(
            "unknown option: --fixup={}",
            given.value("fixup").unwrap_or("")
        );
    }
    let reword = fixed == Some("reword");
    if has_message && let Some(word) = fixed {
        bail!("options '-m' and '--fixup:{word}' cannot be used together");
    }
    if reword {
        if let Some(path) = paths.first() {
            bail!("reword option of '--fixup' and path '{path}' cannot be used together");
        }
        if given.has("patch") || all || given.has("include") || given.has("only") {
            bail!(
                "reword option of '--fixup' and '--patch/--interactive/--all/--include/--only' cannot be used together"
            );
        }
    }
    let ways = [
        ("include", "-i/--include"),
        ("only", "-o/--only"),
        ("all", "-a/--all"),
        ("patch", "--interactive/-p/--patch"),
    ];
    let ways: Vec<String> = ways
        .iter()
        .filter(|w| given.has(w.0))
        .map(|w| format!("'{}'", w.1))
        .collect();
    match &ways[..] {
        [] | [_] => {}
        [a, b] => bail!("options {a} and {b} cannot be used together"),
        [a, b, c] => bail!("options {a}, {b}, and {c} cannot be used together"),
        all => bail!(
            "options {}, and {} cannot be used together",
            all[..all.len() - 1].join(", "),
            all[all.len() - 1]
        ),
    }
    let bare = reword || (given.has("only") && paths.is_empty());
    if paths.is_empty()
        && (given.has("include")
            || bare
                && !reword
                && !given.has("amend")
                && !given.has("allow-empty")
                && fixed.is_none())
    {
        bail!("No paths with --include/--only does not make sense.");
    }
    if given.has("reset-author") {
        if !given.has("amend")
            && given.value("reuse-message").is_none()
            && given.value("reedit-message").is_none()
        {
            bail!("--reset-author can be used only with -C, -c or --amend.");
        }
        if given.value("author").is_some() {
            bail!("options '--reset-author' and '--author' cannot be used together");
        }
    }
    if all && !paths.is_empty() {
        bail!("paths '{} ...' with -a does not make sense", paths[0]);
    }
    let progress = in_progress(repo).await?;
    let merging = progress.contains(&"merge");
    let pick = repo.resolve_ref("CHERRY_PICK_HEAD").await?.is_some();
    let picking = pick || repo.resolve_ref("REVERT_HEAD").await?.is_some();
    let amend = given.has("amend");
    let head = repo.head().await?;
    if amend {
        if head.is_none() {
            bail!("You have nothing to amend.");
        }
        if merging {
            bail!("You are in the middle of a merge -- cannot amend.");
        }
        if pick {
            let what = if in_rebase(repo).await? {
                "rebase"
            } else {
                "cherry-pick"
            };
            bail!("You are in the middle of a {what} -- cannot amend.");
        }
    }
    let no_verify =
        given.has("no-verify") && given.last_of(&["no-verify", "verify"]) == Some("no-verify");
    let dry =
        given.has("dry-run") || given.has("short") || given.has("porcelain") || given.has("long");

    // What to commit.
    let lines = super::hunks::context(&given, "--interactive/--patch")?;
    let mut index = Index::load(repo).await?;
    if given.has("patch") {
        super::hunks::patch_mode(repo, super::hunks::PatchMode::Stage, None, &paths, lines).await?;
        index = Index::load(repo).await?;
    } else if all {
        let changes = repo
            .diff_index_work(&mut index, &Pathspec::default())
            .await?;
        crate::cmd::files::stage_changes(repo, &mut index, &changes).await?;
        if !dry {
            index.save(repo).await?;
        }
    }
    let mut after = None;
    if !paths.is_empty() && !given.has("patch") {
        let spec = repo.pathspec(&paths)?;
        let known = index
            .entries
            .iter()
            .map(|e| e.path.to_string())
            .collect::<Vec<_>>();
        if let Some(first) = spec.unmatched(known.iter().map(String::as_str)).first() {
            // It may be only in HEAD.
            let in_head = match repo.head_tree().await? {
                Some(tree) => crate::diff::list_tree(repo, tree, "")
                    .await?
                    .iter()
                    .any(|s| spec.matches(&s.path)),
                None => false,
            };
            if !in_head {
                return Err(GitError::error(
                    1,
                    format!("pathspec '{first}' did not match any file(s) known to git"),
                ));
            }
        }
        if merging && !given.has("include") {
            bail!("cannot do a partial commit during a merge.");
        }
        if picking && !given.has("include") {
            bail!("cannot do a partial commit during a cherry-pick.");
        }
        if !given.has("include")
            && let Some(tree) = repo.head_tree().await?
        {
            // A file that is only taken out of the index is still there.
            for side in crate::diff::list_tree(repo, tree, "").await? {
                if spec.matches(&side.path) && index.get(&side.path).is_none() {
                    index.put(crate::index::Entry::new(&side.path, side.mode, side.oid));
                }
            }
        }
        let changes = repo.diff_index_work(&mut index, &spec).await?;
        crate::cmd::files::stage_changes(repo, &mut index, &changes).await?;
        if given.has("include") {
            if !dry {
                index.save(repo).await?;
            }
        } else {
            // Only these paths on top of HEAD; everything staged stays staged.
            let mut only = Index::default();
            if let Some(tree) = repo.head_tree().await? {
                crate::cmd::objects::fill_index(repo, &mut only, tree, "").await?;
            }
            let mine: Vec<crate::index::Entry> = index
                .entries
                .iter()
                .filter(|e| spec.matches(&e.path))
                .cloned()
                .collect();
            let mut entries: Vec<_> = std::mem::take(&mut only.entries)
                .into_iter()
                .filter(|e| !spec.matches(&e.path))
                .collect();
            entries.extend(mine);
            only.set_all(entries);
            after = Some(std::mem::replace(&mut index, only));
        }
    }
    if bare {
        // What is staged stays out of this commit.
        let mut only = Index::default();
        if let Some(tree) = repo.head_tree().await? {
            crate::cmd::objects::fill_index(repo, &mut only, tree, "").await?;
        }
        after = Some(std::mem::replace(&mut index, only));
    }
    let base = if amend {
        match head {
            Some(head) => repo.commit(&head).await?.parents.first().copied(),
            None => None,
        }
    } else {
        head
    };
    if index.has_conflicts() && !dry {
        let mut text = String::new();
        for path in index.conflicts().keys() {
            text.push_str(&format!("U\t{path}\n"));
        }
        repo.host.out(text).await?;
        return Err(GitError::Exit {
            code: 128,
            message: "error: Committing is not possible because you have unmerged files.\n\
                      hint: Fix them up in the work tree, and then use 'git add/rm <file>'\n\
                      hint: as appropriate to mark resolution and make a commit.\n\
                      fatal: Exiting because of an unresolved conflict.\n"
                .into(),
        });
    }
    if !no_verify && !dry {
        let code = repo.host.hook(repo, "pre-commit", &[]).await?;
        if code != 0 {
            return Err(GitError::silent(1));
        }
        // A hook may have added files.
        if after.is_none()
            && repo
                .host
                .exists(&vfs_join(&repo.common_dir, "hooks/pre-commit"))
                .await?
        {
            index = Index::load(repo).await?;
        }
    }

    // Whether there is anything to do.
    let files = untracked_mode(repo, given.value("untracked-files"))?;
    if dry {
        let mut shown: Vec<String> = Vec::new();
        for (name, _) in &given.given {
            if matches!(name.as_str(), "short" | "porcelain" | "branch" | "long") {
                shown.push(format!("--{name}"));
            }
        }
        let state = State::load(
            repo,
            &mut index,
            base,
            &Pathspec::default(),
            files,
            None,
            true,
        )
        .await?;
        let clean = state.staged.is_empty();
        if shown.iter().any(|s| s == "--short" || s == "--porcelain") {
            // `status` reads the index, which may be another one here.
            let scratch = repo.host.temp_beside(&repo.index_path());
            let name = scratch.display().to_string();
            let done = super::pick::in_env(repo, &[("GIT_INDEX_FILE", &name)], async |repo| {
                index.save(repo).await?;
                crate::roomy::roomy(|| crate::cmd::status::status(repo, &shown)).await
            })
            .await;
            repo.host.remove(&scratch).await?;
            done?;
        } else {
            let options = LongOptions {
                commit: false,
                stash: super::status::shows_stash(repo),
                amend,
                compare: true,
                by_commit: true,
            };
            repo.host.out(long(repo, &state, &options).await?).await?;
        }
        return Ok(i32::from(clean));
    }
    let tree = index.write_tree(&repo.odb).await?;
    let base_tree = match base {
        Some(base) => repo.commit(&base).await?.tree,
        None => Oid::EMPTY_TREE,
    };
    let planned = index.entries.iter().any(|e| e.has(crate::index::INTENT));
    let nothing = tree == base_tree && !merging;
    if nothing && !given.has("allow-empty") && !amend && !reword && !(base.is_none() && planned) {
        let mut index = after.unwrap_or(index);
        let state = State::load(
            repo,
            &mut index,
            base,
            &Pathspec::default(),
            files,
            None,
            true,
        )
        .await?;
        let options = LongOptions {
            commit: false,
            stash: super::status::shows_stash(repo),
            amend: false,
            compare: true,
            by_commit: true,
        };
        let text = long(repo, &state, &options).await?;
        // Upstream writes its output last when a rebase runs it.
        let first = pick && in_rebase(repo).await?;
        if first {
            repo.host.err(empty_pick(repo).await?).await?;
        }
        repo.host.out(text).await?;
        if pick && !first {
            repo.host.err(empty_pick(repo).await?).await?;
        }
        return Ok(1);
    }
    if nothing && amend && !given.has("allow-empty") {
        let old = match head {
            Some(head) => repo.commit(&head).await?,
            None => bail!("You have nothing to amend."),
        };
        if old.parents.len() < 2 {
            let state = State::load(
                repo,
                &mut index,
                base,
                &Pathspec::default(),
                files,
                None,
                true,
            )
            .await?;
            let options = LongOptions {
                commit: false,
                stash: super::status::shows_stash(repo),
                amend: true,
                compare: true,
                by_commit: true,
            };
            repo.host.out(long(repo, &state, &options).await?).await?;
            repo.host
                .err(
                    "You asked to amend the most recent commit, but doing so would make\n\
                 it empty. You can repeat your command with --allow-empty, or you can\n\
                 remove the commit entirely with \"git reset HEAD^\".\n",
                )
                .await?;
            return Ok(1);
        }
    }

    // The message and who wrote it.
    let old = match (amend, head) {
        (true, Some(head)) => Some(repo.commit(&head).await?),
        _ => None,
    };
    let reused = match given
        .value("reuse-message")
        .or(given.value("reedit-message"))
    {
        Some(rev) => {
            let Some(oid) = repo.try_rev(rev).await? else {
                bail!("could not lookup commit '{rev}'");
            };
            Some(repo.commit(&repo.peel_commit(oid).await?).await?)
        }
        None => None,
    };
    let mut message = String::new();
    // The template, and whether the text goes to the editor as it is.
    let mut form = None;
    let mut as_is = false;
    // What the hook is told about where the text is from.
    let mut origin: Vec<String> = Vec::new();
    let mut from_file = false;
    if let Some(target) = given.value("squash").or(given.value("fixup")) {
        let (word, rev) = match (given.value("squash"), target.split_once(':')) {
            (Some(_), _) => ("squash", target),
            (None, Some(("amend", rev))) => ("amend", rev),
            (None, Some(("reword", rev))) => ("amend", rev),
            _ => ("fixup", target),
        };
        let Some(oid) = repo.try_rev(rev).await? else {
            bail!("could not lookup commit '{rev}'");
        };
        let target = repo.commit(&repo.peel_commit(oid).await?).await?;
        message = format!("{word}! {}\n", target.subject());
        if word == "amend" {
            let again = target.subject().starts_with("amend! ");
            message.push_str(&format!(
                "\n{}",
                if again {
                    target.body()
                } else {
                    &target.message
                }
            ));
        }
        if has_message || given.value("squash").is_some() && reused.is_some() {
            message.push('\n');
        }
    }
    if has_message {
        message.push_str(&given.values("message").join("\n\n"));
    } else if let Some(file) = given.value("file") {
        let bytes = match file {
            "-" => repo.host.read_stdin().await?,
            path => match repo.host.read_opt(&repo.host.resolve(path)).await? {
                Some(bytes) => bytes,
                None => bail!("could not read log file '{file}': No such file or directory"),
            },
        };
        message.push_str(&crate::object::text(&bytes));
        from_file = true;
    } else if let Some(reused) = &reused {
        message.push_str(&reused.message);
    } else if given.value("fixup").is_some() {
    } else if let Some(old) = &old {
        message.push_str(&old.message);
    } else {
        for (name, what) in [("MERGE_MSG", "merge"), ("SQUASH_MSG", "squash")] {
            if let Some(bytes) = repo.host.read_opt(&vfs_join(&repo.git_dir, name)).await? {
                message.push_str(&crate::object::text(&bytes));
                as_is = true;
                origin = vec![what.into()];
                break;
            }
        }
        if message.is_empty() && origin.is_empty() {
            if merging {
                origin = vec!["merge".into()];
            } else if picking {
                origin = vec!["commit".into(), "CHERRY_PICK_HEAD".into()];
            }
        }
        if message.is_empty()
            && let Some(path) = given
                .value("template")
                .or(repo.config.get("commit.template"))
        {
            let (path, optional) = match path.strip_prefix(":(optional)") {
                Some(path) => (path, true),
                None => (path, false),
            };
            let path = crate::config::expand_home(&repo.host, path);
            match repo.host.read_opt(&repo.host.resolve(&path)).await? {
                Some(bytes) => {
                    message.push_str(&crate::object::text(&bytes));
                    form = Some(message.clone());
                    as_is = true;
                    origin = vec!["template".into()];
                }
                None if optional => {}
                None => bail!("could not read '{path}': No such file or directory"),
            }
        }
    }
    if has_message || from_file || given.value("fixup").or(given.value("squash")).is_some() {
        origin = vec!["message".into()];
        if given.value("squash").is_some() {
            origin.push(String::new());
        }
    } else if let Some(rev) = given
        .value("reuse-message")
        .or(given.value("reedit-message"))
        .or(amend.then_some("HEAD"))
    {
        origin = vec!["commit".into(), rev.into()];
    }
    let edit = given.flag("edit").unwrap_or(
        !(has_message
            || from_file
            || given.value("reuse-message").is_some()
            || (given.value("fixup").is_some() && fixed.is_none())),
    );
    if !amend && reused.is_none() && !picking {
        // The author is the first to be asked for.
        repo.ident("author")?;
    }
    let committer = repo.ident("committer")?;
    if given.has("signoff") {
        let line = format!("Signed-off-by: {}", committer.person());
        message = crate::trailer::sign(repo, &message, &line, true)?;
    }
    let trailers = given.values("trailer");
    if !trailers.is_empty() {
        message = crate::trailer::add(repo, &message, &trailers).await?;
    }
    let kept = reused
        .as_ref()
        .or(old.as_ref().filter(|_| given.value("fixup").is_none()))
        .filter(|_| !given.has("reset-author"));
    let mut author = match kept {
        Some(from) => from.author.clone(),
        None => match (picking, repo.resolve_ref("CHERRY_PICK_HEAD").await?) {
            (true, Some(oid)) if !given.has("reset-author") => repo.commit(&oid).await?.author,
            _ => repo.ident("author")?,
        },
    };
    if let Some(who) = given.value("author") {
        let person = match who.contains('<') {
            true => Ident::parse(who),
            false => find_author(repo, who).await?,
        };
        author.name = person.name;
        author.email = person.email;
    }
    if let Some(date) = given.value("date") {
        (author.time, author.zone) = match crate::date::parse_exact(repo, date) {
            Some(exact) => exact,
            None => match crate::date::parse_careful(&repo.host, date) {
                Some(_) => crate::date::parse_loose(repo, date),
                None => bail!("invalid date format: {date}"),
            },
        };
    }
    if author.name.is_empty() {
        bail!("empty ident name (for <{}>) not allowed", author.email);
    }
    let mode = cleanup_mode(repo, given.value("cleanup"), edit)?;
    let comment = comment_char(repo);
    let path = vfs_join(&repo.git_dir, "COMMIT_EDITMSG");
    let mut text = match mode {
        Cleanup::Verbatim => message.clone(),
        _ if edit && as_is => message.clone(),
        _ if edit => clean_message(&message, Cleanup::Whitespace, &comment),
        mode => clean_message(&message, mode, &comment),
    };
    if edit {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(
            &template(
                repo,
                &mut index,
                base,
                &comment,
                mode,
                files,
                amend,
                &given,
                verbose,
                &author,
                &committer,
                kept.is_some(),
            )
            .await?,
        );
        repo.host.write(&path, &crate::object::bytes(&text)).await?;
        if prepare(repo, &path, &origin).await? != 0 {
            return Ok(1);
        }
        let edited = repo.host.edit(repo, &path).await;
        if let Err(GitError::Exit { code, message }) = edited {
            return Err(GitError::Exit {
                code,
                message: format!(
                    "{message}Please supply the message using either -m or -F option.\n"
                ),
            });
        }
        edited?;
        text = crate::object::text(&repo.host.read(&path).await?);
        if verbose {
            cut(&mut text, &comment);
        }
        text = clean_message(&text, mode, &comment);
        // A template that nobody filled in.
        if let Some(form) = &form
            && !(mode == Cleanup::Verbatim && !text.is_empty())
        {
            let form = clean_message(
                form,
                if mode == Cleanup::Strip {
                    mode
                } else {
                    Cleanup::Whitespace
                },
                &comment,
            );
            if is_blank(text.strip_prefix(&form).unwrap_or(&text)) {
                repo.host
                    .err("Aborting commit; you did not edit the message.\n")
                    .await?;
                return Ok(1);
            }
        }
    } else {
        repo.host.write(&path, &crate::object::bytes(&text)).await?;
        if prepare(repo, &path, &origin).await? != 0 {
            return Ok(1);
        }
        text = again(repo, &path, mode, &comment).await?;
    }
    if !no_verify {
        if repo
            .host
            .hook(repo, "commit-msg", &[&path.display().to_string()])
            .await?
            != 0
        {
            return Err(GitError::silent(1));
        }
        if !edit {
            text = again(repo, &path, mode, &comment).await?;
        }
    }
    let blank = if mode == Cleanup::Verbatim {
        text.is_empty()
    } else {
        is_blank(&text)
    };
    if blank && !given.has("allow-empty-message") {
        repo.host
            .err("Aborting commit due to empty commit message.\n")
            .await?;
        return Ok(1);
    }
    if text.starts_with("amend! ") && fixed.is_some() && !given.has("allow-empty-message") {
        let body = text.split_once('\n').map_or("", |t| t.1);
        if is_blank(body) {
            repo.host
                .err("Aborting commit due to empty commit message body.\n")
                .await?;
            return Ok(1);
        }
    }

    // Write it.
    let mut parents: Vec<Oid> = match (&old, head) {
        (Some(old), _) => old.parents.clone(),
        (None, head) => head.into_iter().collect(),
    };
    if merging {
        let heads = repo
            .host
            .read(&vfs_join(&repo.git_dir, "MERGE_HEAD"))
            .await?;
        parents.extend(
            String::from_utf8_lossy(&heads)
                .lines()
                .filter_map(Oid::parse),
        );
    }
    let commit = Commit {
        tree,
        parents,
        author: author.clone(),
        committer: committer.clone(),
        extra: Vec::new(),
        message: text,
    };
    let oid = repo.write_commit(&commit).await?;
    let action = match repo.host.var_set("GIT_REFLOG_ACTION") {
        Some(action) => action,
        None if amend => "commit (amend)",
        None if head.is_none() => "commit (initial)",
        None if merging => "commit (merge)",
        None if pick && in_rebase(repo).await? => "commit (rebase)",
        None if pick => "commit (cherry-pick)",
        None => "commit",
    };
    let expect = head.map_or(Expect::Missing, Expect::Value);
    repo.update_ref(
        "HEAD",
        oid,
        expect,
        &format!("{action}: {}", commit.message.lines().next().unwrap_or("")),
    )
    .await?;
    after.unwrap_or(index).save(repo).await?;
    end_operation(repo).await?;
    repo.host.hook(repo, "post-commit", &[]).await?;
    if let Some(head) = head.filter(|_| amend)
        && !given.has("no-post-rewrite")
    {
        // As upstream, which has the author in its environment by now.
        let date = format!("@{} {}", author.time, crate::object::zone_text(author.zone));
        let env = [
            ("GIT_AUTHOR_NAME", author.name.as_str()),
            ("GIT_AUTHOR_EMAIL", &author.email),
            ("GIT_AUTHOR_DATE", &date),
        ];
        super::pick::in_env(repo, &env, async |repo| {
            super::notes::rewritten(repo, "amend", &[(head, oid)]).await
        })
        .await?;
    }
    if !given.has("quiet") {
        let text = summary(
            repo,
            oid,
            &commit,
            base,
            SummaryOptions {
                root: commit.parents.is_empty() && !amend,
                show_date: given.value("date").is_some() || kept.is_some() || pick,
            },
        )
        .await?;
        repo.host.out(text).await?;
    }
    Ok(0)
}

/// What to do about a picked commit that changes nothing. Upstream has another
/// text for one of many, but never comes to it.
pub(crate) async fn empty_pick(repo: &Repo) -> Res<String> {
    let what = if in_rebase(repo).await? {
        "rebase"
    } else {
        "cherry-pick"
    };
    Ok(format!(
        "The previous cherry-pick is now empty, possibly due to conflict resolution.\n\
         If you wish to commit it anyway, use:\n\n    git commit --allow-empty\n\n\
         Otherwise, please use 'git {what} --skip'\n"
    ))
}

/// Whether a commit is being picked by a rebase.
async fn in_rebase(repo: &Repo) -> Res<bool> {
    let pick = repo.resolve_ref("CHERRY_PICK_HEAD").await?;
    Ok(pick.is_some()
        && pick == repo.resolve_ref("REBASE_HEAD").await?
        && repo
            .host
            .exists(&vfs_join(&repo.git_dir, "rebase-merge"))
            .await?)
}

/// Run the hook that may change a message before anyone sees it.
pub(crate) async fn prepare(repo: &Repo, path: &std::path::Path, origin: &[String]) -> Res<i32> {
    let shown = path.display().to_string();
    let mut args = vec![shown.as_str()];
    args.extend(origin.iter().map(String::as_str));
    repo.host.hook(repo, "prepare-commit-msg", &args).await
}

/// The text of a message after a hook.
async fn again(repo: &Repo, path: &std::path::Path, mode: Cleanup, comment: &str) -> Res<String> {
    let text = repo.host.read_opt(path).await?.unwrap_or_default();
    Ok(clean_message(&crate::object::text(&text), mode, comment))
}

/// Remove the files that tell of a merge, cherry-pick or revert.
pub(crate) async fn end_operation(repo: &Repo) -> Res<()> {
    // With the last of several picks done the list goes too.
    let todo = vfs_join(&repo.git_dir, "sequencer/todo");
    if let Some(text) = repo.host.read_opt(&todo).await?
        && String::from_utf8_lossy(&text).lines().count() <= 1
        && (repo.resolve_ref("CHERRY_PICK_HEAD").await?.is_some()
            || repo.resolve_ref("REVERT_HEAD").await?.is_some())
    {
        repo.host
            .remove_all(&vfs_join(&repo.git_dir, "sequencer"))
            .await?;
    }
    for name in [
        "MERGE_HEAD",
        "MERGE_MSG",
        "MERGE_MODE",
        "MERGE_LABELS",
        "SQUASH_MSG",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "AUTO_MERGE",
    ] {
        repo.host.remove(&vfs_join(&repo.git_dir, name)).await?;
    }
    Ok(())
}

async fn find_author(repo: &Repo, pattern: &str) -> Res<Ident> {
    let mut walk = crate::revs::Walk::new(repo);
    let mailmap = crate::pretty::Mailmap::load(repo).await?;
    if let Some(head) = repo.head().await? {
        walk.push(head, false).await?;
    }
    let regex = regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .ok();
    while let Some(found) = walk.next().await? {
        let who = mailmap.map(&found.commit.author);
        if regex.as_ref().is_some_and(|r| r.is_match(&who.person())) {
            return Ok(who);
        }
    }
    bail!("--author '{pattern}' is not 'Name <email>' and matches no existing author")
}

#[allow(clippy::too_many_arguments)]
async fn template(
    repo: &Repo,
    index: &mut Index,
    base: Option<Oid>,
    comment: &str,
    mode: Cleanup,
    files: Files,
    amend: bool,
    given: &Parsed,
    verbose: bool,
    author: &Ident,
    committer: &Ident,
    reused: bool,
) -> Res<String> {
    let state = State::load(repo, index, base, &Pathspec::default(), files, None, true).await?;
    let mut text = String::new();
    if given.flag("status").or(repo.config.bool("commit.status")) != Some(false) {
        match mode {
            Cleanup::Strip => text.push_str(&format!(
                "Please enter the commit message for your changes. Lines starting\n\
                 with '{comment}' will be ignored, and an empty message aborts the commit.\n"
            )),
            Cleanup::Scissors => {}
            _ => text.push_str(&format!(
                "Please enter the commit message for your changes. Lines starting\n\
                 with '{comment}' will be kept; you may remove them yourself if you want to.\n\
                 An empty message aborts the commit.\n"
            )),
        }
        text.push('\n');
        let options = LongOptions {
            commit: true,
            stash: false,
            amend,
            compare: true,
            by_commit: true,
        };
        let status = long(repo, &state, &options).await?;
        let other = author.person() != committer.person();
        let dated = reused || given.value("date").is_some();
        if other {
            text.push_str(&format!("Author:    {}\n", author.person()));
        }
        if dated {
            text.push_str(&format!(
                "Date:      {}\n",
                crate::date::Format::DEFAULT.show(repo, author.time, author.zone)
            ));
        }
        if other || dated {
            text.push('\n');
        }
        text.push_str(&status);
    }
    let mut out = String::from("\n");
    for line in text.lines() {
        out.push_str(comment);
        if !line.is_empty() && !line.starts_with('\t') {
            out.push(' ');
        }
        out.push_str(line);
        out.push('\n');
    }
    if text.is_empty() {
        out.clear();
    }
    if verbose || mode == Cleanup::Scissors {
        out.push_str(&format!(
            "{comment} {SCISSORS}\n{comment} Do not modify or remove the line above.\n{comment} Everything below it will be ignored.\n"
        ));
    }
    if verbose {
        let mut options = DiffOptions::from_config(repo, false)?;
        options.color = false;
        options.name_sides("c/", "i/");
        for change in repo.refine(state.staged, &options, &[]).await? {
            out.push_str(&String::from_utf8_lossy(
                &repo.patch(&change, &options).await?,
            ));
        }
    }
    Ok(out)
}

pub(crate) struct SummaryOptions {
    pub(crate) root: bool,
    pub(crate) show_date: bool,
}

/// `[main abc1234] subject` and the statistics.
pub(crate) async fn summary(
    repo: &Repo,
    oid: Oid,
    commit: &Commit,
    base: Option<Oid>,
    options: SummaryOptions,
) -> Res<String> {
    let place = match repo.branch().await? {
        Some(name) => name,
        None => "detached HEAD".into(),
    };
    let mut out = format!(
        "[{place}{} {}] {}\n",
        if options.root { " (root-commit)" } else { "" },
        repo.short(&oid).await?,
        commit.subject()
    );
    if commit.author.person() != commit.committer.person() {
        out.push_str(&format!(" Author: {}\n", commit.author.person()));
    }
    if options.show_date {
        out.push_str(&format!(
            " Date: {}\n",
            crate::date::Format::DEFAULT.show(repo, commit.author.time, commit.author.zone)
        ));
    }
    if commit.parents.len() > 1 {
        return Ok(out);
    }
    let old = match base.or(commit.parents.first().copied()) {
        Some(base) => Some(repo.commit(&base).await?.tree),
        None => None,
    };
    let changes = repo
        .diff_trees(old, Some(commit.tree), &Pathspec::default())
        .await?;
    let mut diff = DiffOptions::from_config(repo, false)?;
    diff.renames = Some(crate::diff::RenameOptions::default());
    let changes = repo.refine(changes, &diff, &[]).await?;
    if !changes.is_empty() {
        out.push_str(&stat_text(repo, &changes, &diff, false).await?);
    }
    Ok(out)
}

// ---- stripspace ----

pub(crate) async fn stripspace(host: &Host, args: &[String]) -> Res<i32> {
    let given = parse(
        "stripspace",
        "s|strip-comments c|comment-lines",
        args,
        Unknown::Error,
    )?;
    let text = crate::object::text(&host.read_stdin().await?);
    if given.has("comment-lines") {
        for line in text.lines() {
            host.out(if line.is_empty() {
                "#\n".into()
            } else if line.starts_with('\t') {
                format!("#{line}\n")
            } else {
                format!("# {line}\n")
            })
            .await?;
        }
        return Ok(0);
    }
    let mode = if given.has("strip-comments") {
        Cleanup::Strip
    } else {
        Cleanup::Whitespace
    };
    host.out(clean_message(&text, mode, "#")).await?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        let text = "\n\n# c\na  \n\n\n\nb\n# d\n\n";
        assert_eq!(clean_message(text, Cleanup::Strip, "#"), "a\n\nb\n");
        assert_eq!(
            clean_message(text, Cleanup::Whitespace, "#"),
            "# c\na\n\nb\n# d\n"
        );
        assert_eq!(clean_message(text, Cleanup::Verbatim, "#"), text);
        let cut = format!("a\n# {SCISSORS}\nb\n");
        assert_eq!(clean_message(&cut, Cleanup::Scissors, "#"), "a\n");
    }
}
