//! `add`, `rm`, `mv`, `clean`, `ls-files` and `update-index`.

use std::collections::BTreeSet;

use super::hunks::{PatchMode, patch_mode};
use crate::args::{Parsed, Unknown, parse, usage};
use crate::diff::{Change, Status};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::ignore::Ignore;
use crate::index::{ASSUME_VALID, Entry, INTENT, Index, SKIP_WORKTREE};
use crate::object::{Kind, MODE_EXEC, MODE_FILE, MODE_GITLINK};
use crate::pathspec::Pathspec;
use crate::repo::Repo;
use crate::work::{Untracked, mode_of, stamp};

/// Paths from the arguments and from `--pathspec-from-file`.
pub(crate) async fn path_args(repo: &Repo, given: &Parsed) -> Res<Vec<String>> {
    let Some(file) = given.value("pathspec-from-file") else {
        return Ok(given.args.clone());
    };
    if !given.args.is_empty() {
        bail!("'--pathspec-from-file' and pathspec arguments cannot be used together");
    }
    let bytes = match file {
        "-" => repo.host.read_stdin().await?,
        path => match repo.host.read_opt(&repo.host.resolve(path)).await? {
            Some(bytes) => bytes,
            None => bail!("could not open '{path}' for reading: No such file or directory"),
        },
    };
    Ok(path_lines(&bytes, given.has("pathspec-file-nul")))
}

/// One path in each line, in quotes if need be, or apart by NUL.
pub(crate) fn path_lines(bytes: &[u8], nul: bool) -> Vec<String> {
    let end = if nul { 0 } else { b'\n' };
    bytes
        .split(|b| *b == end)
        .filter(|l| !l.is_empty())
        .map(|line| {
            let line = if nul {
                line
            } else {
                line.strip_suffix(b"\r").unwrap_or(line)
            };
            match crate::object::unquote(line).filter(|_| !nul) {
                Some((name, _)) => crate::object::name_from_bytes(&name),
                None => crate::object::name_from_bytes(line),
            }
        })
        .collect()
}

pub(crate) async fn add(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "add",
        "A|all u|update n|dry-run v|verbose f|force N|intent-to-add p|patch i|interactive e|edit \
         refresh ignore-errors ignore-missing chmod= renormalize pathspec-from-file= \
         pathspec-file-nul sparse ignore-removal warn-embedded-repo U|unified= inter-hunk-context=",
        args,
        Unknown::Error,
    )?;
    repo.top()?;
    if given.has("all") && given.has("update") {
        bail!("options '-u/--update' and '-A/--all' cannot be used together");
    }
    if given.has("interactive") || given.has("edit") {
        bail!(
            "'git add --{}' is not supported",
            if given.has("edit") {
                "edit"
            } else {
                "interactive"
            }
        );
    }
    let paths = path_args(repo, &given).await?;
    let lines = super::hunks::context(&given, "--interactive/--patch")?;
    if given.has("patch") {
        return patch_mode(repo, PatchMode::Stage, None, &paths, lines).await;
    }
    if given.has("ignore-missing") && !given.has("dry-run") {
        bail!("the option '--ignore-missing' requires '--dry-run'");
    }
    let update = given.has("update");
    let all = given.has("all");
    let dry = given.has("dry-run");
    let verbose = given.has("verbose") || dry;
    if paths.is_empty() && !all && !update && !given.has("renormalize") {
        repo.host.err("Nothing specified, nothing added.\n").await?;
        super::pick::hint(
            repo,
            "addEmptyPathspec",
            "Maybe you wanted to say 'git add .'?",
        )
        .await?;
        return Ok(0);
    }
    let chmod = match given.value("chmod") {
        None => None,
        Some("+x") => Some(MODE_EXEC),
        Some("-x") => Some(MODE_FILE),
        Some(v) => bail!("--chmod param '{v}' must be either -x or +x"),
    };
    let spec = repo.pathspec(&paths)?;
    let mut index = Index::load(repo).await?;
    for (text, path) in spec.plain() {
        let link = path.match_indices('/').map(|(at, _)| &path[..at]);
        for sub in link {
            if index.get(sub).is_some_and(|e| e.mode == MODE_GITLINK) {
                bail!("Pathspec '{text}' is in submodule '{sub}'");
            }
        }
    }
    let ignore = Ignore::load(repo, true, &[]).await?;
    let changes = repo.diff_index_work(&mut index, &spec).await?;
    let mut code = 0;
    if update || given.has("refresh") {
        let missing = spec.unmatched(index.entries.iter().map(|e| &*e.path));
        if let Some(text) = missing.first() {
            bail!("pathspec '{text}' did not match any files");
        }
    }
    if given.has("refresh") {
        index.save(repo).await?;
        return Ok(0);
    }
    let mut new = Vec::new();
    if !update && !given.has("renormalize") {
        let options = Untracked {
            all: true,
            ignored: given.has("force"),
            all_ignored: true,
            empty_dirs: false,
        };
        let (untracked, ignored) = repo.untracked(&index, &spec, &ignore, options).await?;
        new = untracked;
        new.extend(ignored);
        new.sort();
        // Every argument has to stand for something.
        let mut skipped = Vec::new();
        for (text, path) in spec.plain() {
            let one = repo.pathspec(&[text.to_string()])?;
            let known = path.is_empty()
                || index.entries.iter().any(|e| one.matches(&e.path))
                || new.iter().any(|p| one.matches(p));
            if known {
                continue;
            }
            let meta = repo.work_stat(path).await?;
            match meta {
                Some(meta) => {
                    if ignore.is_ignored(path, meta.file_type.is_dir()).await? {
                        skipped.push(text.to_string());
                    }
                }
                None if given.has("ignore-missing") && dry => {
                    if ignore.is_ignored(path, false).await? {
                        skipped.push(text.to_string());
                    }
                }
                None => {
                    if repo.blocked_parent(path).await?.is_some() {
                        bail!("pathspec '{text}' is beyond a symbolic link");
                    }
                    bail!("pathspec '{text}' did not match any files");
                }
            }
        }
        // A directory that is ignored gets named, also where what is wanted
        // below it is tracked and does get added.
        if !given.has("force") {
            let mut found: Vec<String> = Vec::new();
            for path in spec.above() {
                if found.iter().any(|f| {
                    path.strip_prefix(f.as_str())
                        .is_some_and(|r| r.starts_with('/'))
                }) || index.get(&path).is_some()
                {
                    continue;
                }
                let Some(meta) = repo.work_stat(&path).await? else {
                    continue;
                };
                if ignore.is_ignored(&path, meta.file_type.is_dir()).await? {
                    found.push(path);
                }
            }
            skipped.retain(|s: &String| {
                !spec.plain().any(|(text, path)| {
                    text == s
                        && found.iter().any(|f| {
                            f == path
                                || path
                                    .strip_prefix(f.as_str())
                                    .is_some_and(|r| r.starts_with('/'))
                        })
                })
            });
            skipped.extend(found);
        }
        if !skipped.is_empty() {
            let mut text =
                String::from("The following paths are ignored by one of your .gitignore files:\n");
            for path in &skipped {
                text.push_str(path.trim_end_matches('/'));
                text.push('\n');
            }
            repo.host.err(text).await?;
            super::pick::hint(
                repo,
                "addIgnoredFile",
                "Use -f if you really want to add them.",
            )
            .await?;
            code = 1;
        }
    }
    if given.has("intent-to-add") {
        // Tracked files stay as they are, but one that is gone goes.
        for change in &changes {
            let path = change.path();
            if change.new.is_none() {
                index.remove(path);
            } else {
                repo.odb.write(Kind::Blob, b"").await?;
            }
            if verbose {
                repo.host
                    .out(format!(
                        "{} '{path}'\n",
                        if change.new.is_none() {
                            "remove"
                        } else {
                            "add"
                        }
                    ))
                    .await?;
            }
        }
        for path in new {
            if verbose {
                repo.host.out(format!("add '{path}'\n")).await?;
            }
            let Some(meta) = repo.work_stat(path.trim_end_matches('/')).await? else {
                continue;
            };
            let mode = mode_of(&meta, repo.keeps(), None);
            repo.odb.write(Kind::Blob, b"").await?;
            let mut entry = Entry::new(path.trim_end_matches('/'), mode, Oid::EMPTY_BLOB);
            entry.flags = INTENT;
            index.put(entry);
        }
        if !dry {
            index.save(repo).await?;
        }
        return Ok(code);
    }
    let mut touched: Vec<String> = changes.iter().map(|c| c.path().to_string()).collect();
    if given.has("renormalize") {
        touched = index
            .entries
            .iter()
            .filter(|e| spec.matches(&e.path))
            .map(|e| e.path.to_string())
            .collect();
    }
    let keep_removed =
        given.flag("ignore-removal") == Some(true) || given.flag("all") == Some(false);
    let warn = given.flag("warn-embedded-repo") != Some(false);
    let mut lines: Vec<(String, bool)> = Vec::new();
    for path in touched.into_iter().chain(new) {
        let name = path.trim_end_matches('/').to_string();
        let meta = repo.work_stat(&name).await?;
        if meta.is_none() && given.has("renormalize") {
            bail!("unable to stat '{name}': No such file or directory");
        }
        let known = index.get(&name).map(|e| e.mode);
        let is_repo = meta.as_ref().is_some_and(|m| m.file_type.is_dir());
        match meta {
            Some(meta) if !is_repo || path.ends_with('/') || known == Some(MODE_GITLINK) => {
                if dry {
                    lines.push((path, true));
                    continue;
                }
                let entry = if is_repo {
                    add_repository(repo, &name, known.is_none() && warn).await?
                } else {
                    match repo.add_file(&name, &meta, known).await {
                        Ok(entry) => entry,
                        Err(e) if given.has("ignore-errors") && e.is_recoverable() => {
                            repo.host.err(format!("error: {}\n", e.text())).await?;
                            code = 1;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                };
                index.put(entry);
                lines.push((path, true));
            }
            _ if known.is_some() || index.has_path(&name) => {
                if keep_removed {
                    continue;
                }
                index.remove(&name);
                lines.push((name, false));
            }
            _ => {}
        }
    }
    if let Some(mode) = chmod {
        for entry in &mut index.entries {
            if spec.matches(&entry.path) && entry.mode & 0o170000 == 0o100000 {
                entry.mode = mode;
            }
        }
        let entries = std::mem::take(&mut index.entries);
        index.set_all(entries);
    }
    if verbose {
        for (path, added) in &lines {
            let verb = if *added { "add" } else { "remove" };
            repo.host.out(format!("{verb} '{path}'\n")).await?;
        }
    }
    if !dry {
        index.save(repo).await?;
    }
    Ok(code)
}

/// A repository inside ours becomes a link to its commit.
async fn add_repository(repo: &Repo, name: &str, warn: bool) -> Res<Entry> {
    let full = repo.full(name);
    let head = match crate::repo::git_dir_at(&repo.host, &full).await? {
        Some(dir) => {
            let sub = Box::pin(Repo::open(
                &repo.host,
                dir,
                Some(full),
                None,
                &Default::default(),
            ))
            .await?;
            sub.head().await?
        }
        None => None,
    };
    let Some(head) = head else {
        return Err(GitError::Exit {
            code: 128,
            message: format!(
                "error: '{name}/' does not have a commit checked out\nerror: unable to index file '{name}/'\nfatal: adding files failed\n"
            ),
        });
    };
    if warn {
        repo.host
            .err(format!("warning: adding embedded git repository: {name}\n"))
            .await?;
        let text = format!(
            "You've added another git repository inside your current repository.\n\
             Clones of the outer repository will not contain the contents of\n\
             the embedded repository and will not know how to obtain it.\n\
             If you meant to add a submodule, use:\n\n\
             \tgit submodule add <url> {name}\n\n\
             If you added this path by mistake, you can remove it from the\n\
             index with:\n\n\
             \tgit rm --cached {name}\n\n\
             See \"git help submodule\" for more information."
        );
        super::pick::hint(repo, "addEmbeddedRepo", &text).await?;
    }
    Ok(Entry::new(name, MODE_GITLINK, head))
}

pub(crate) async fn rm(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "rm",
        "n|dry-run q|quiet cached f|force r ignore-unmatch pathspec-from-file= pathspec-file-nul sparse",
        args,
        Unknown::Error,
    )?;
    let paths = path_args(repo, &given).await?;
    if paths.is_empty() {
        bail!("No pathspec was given. Which files should I remove?");
    }
    let cached = given.has("cached");
    if !cached {
        repo.top()?;
    }
    let spec = repo.pathspec(&paths)?;
    let mut index = Index::load(repo).await?;
    let mut list: Vec<String> = Vec::new();
    for entry in &index.entries {
        if spec.matches(&entry.path) && list.last().map(String::as_str) != Some(&*entry.path) {
            list.push(entry.path.to_string());
        }
    }
    for (text, path) in spec.plain() {
        let one = repo.pathspec(&[text.to_string()])?;
        if !list.iter().any(|p| one.matches(p)) {
            if !given.has("ignore-unmatch") {
                bail!("pathspec '{text}' did not match any files");
            }
            continue;
        }
        let dir = path.is_empty() || (!index.has_path(path) && index.has_dir(path));
        if dir && !given.has("r") {
            bail!(
                "not removing '{}' recursively without -r",
                if path.is_empty() { "." } else { text }
            );
        }
    }
    if !given.has("force") {
        let head = repo.head_tree().await?;
        let (mut both, mut staged, mut local) = (Vec::new(), Vec::new(), Vec::new());
        for path in &list {
            let Some(entry) = index.get(path).cloned() else {
                continue;
            };
            let meta = repo.work_stat(path).await?;
            if meta.is_none() && !cached {
                continue;
            }
            // A repository that keeps its own `.git` would be lost.
            let changed = meta.is_some()
                && (repo.is_changed(&index, &entry).await?
                    || entry.mode == MODE_GITLINK
                        && repo.host.is_dir(&repo.full(path).join(".git")).await?);
            let same_as_head = match head {
                Some(tree) => repo
                    .lookup(tree, path)
                    .await?
                    .is_some_and(|(m, o)| m == entry.mode && o == entry.oid),
                None => false,
            };
            match (changed, same_as_head) {
                (true, false) if !(cached && entry.has(INTENT)) => both.push(path.clone()),
                (false, false) if !cached => staged.push(path.clone()),
                (true, true) if !cached => local.push(path.clone()),
                _ => {}
            }
        }
        let mut text = String::new();
        for (list, one, many, hint) in [
            (
                &both,
                "the following file has staged content different from both the\nfile and the HEAD:",
                "the following files have staged content different from both the\nfile and the HEAD:",
                "(use -f to force removal)",
            ),
            (
                &staged,
                "the following file has changes staged in the index:",
                "the following files have changes staged in the index:",
                "(use --cached to keep the file, or -f to force removal)",
            ),
            (
                &local,
                "the following file has local modifications:",
                "the following files have local modifications:",
                "(use --cached to keep the file, or -f to force removal)",
            ),
        ] {
            if list.is_empty() {
                continue;
            }
            text.push_str(&format!(
                "error: {}\n",
                if list.len() == 1 { one } else { many }
            ));
            for path in list {
                text.push_str(&format!("    {path}\n"));
            }
            text.push_str(hint);
            text.push('\n');
        }
        if !text.is_empty() {
            return Err(GitError::Exit {
                code: 1,
                message: text,
            });
        }
    }
    for path in &list {
        if !given.has("quiet") {
            repo.host.out(format!("rm '{path}'\n")).await?;
        }
    }
    if given.has("dry-run") {
        return Ok(0);
    }
    for path in &list {
        if !cached {
            repo.remove_work_file(path).await?;
        }
        index.remove(path);
    }
    index.save(repo).await?;
    Ok(0)
}

pub(crate) async fn mv(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "mv",
        "v|verbose n|dry-run f|force k sparse",
        args,
        Unknown::Error,
    )?;
    let Some((target, sources)) = given.args.split_last().filter(|(_, s)| !s.is_empty()) else {
        return Err(usage("mv", ""));
    };
    repo.top()?;
    let mut index = Index::load(repo).await?;
    let to = repo.repo_path(target)?;
    let to_dir = repo.host.is_dir(&repo.full(&to)).await?;
    if !to_dir
        && (sources.len() > 1
            || target.ends_with('/') && !index.has_dir(&repo.repo_path(&sources[0])?))
    {
        bail!("destination '{target}' is not a directory");
    }
    let mut moves: Vec<(String, String)> = Vec::new();
    let dry = given.has("dry-run");
    for source in sources {
        let from = repo.repo_path(source)?;
        let name = from.rsplit('/').next().unwrap_or(&from).to_string();
        let dest = if to_dir {
            crate::index::join(&to, &name)
        } else {
            to.clone()
        };
        if dry {
            repo.host
                .out(format!("Checking rename of '{from}' to '{dest}'\n"))
                .await?;
        }
        let meta = repo.work_stat(&from).await?;
        let is_dir = meta.as_ref().is_some_and(|m| m.file_type.is_dir())
            && index.get(&from).is_none_or(|e| e.mode != MODE_GITLINK);
        let entry = index.has_path(&from);
        let problem = if meta.is_none() {
            Some("bad source".to_string())
        } else if dest == from || dest.starts_with(&format!("{from}/")) {
            Some("can not move directory into itself".into())
        } else if is_dir && !index.has_dir(&from) {
            Some("source directory is empty".into())
        } else if !is_dir && !entry {
            Some("not under version control".into())
        } else if index.stage(&from, 0).is_none() && !is_dir {
            Some("conflicted".into())
        } else if repo.work_stat(&dest).await?.is_some() {
            if given.has("force") && !is_dir {
                if given.has("verbose") {
                    repo.host
                        .err(format!("warning: overwriting '{dest}'\n"))
                        .await?;
                }
                None
            } else {
                Some(
                    if is_dir {
                        "destination already exists"
                    } else {
                        "destination exists"
                    }
                    .into(),
                )
            }
        } else if let Some(parent) = dest.rfind('/').map(|n| &dest[..n])
            && !repo.host.is_dir(&repo.full(parent)).await?
        {
            Some("destination directory does not exist".into())
        } else {
            None
        };
        if let Some(problem) = problem {
            if given.has("k") {
                continue;
            }
            bail!("{problem}, source={from}, destination={dest}");
        }
        moves.push((from, dest));
    }
    for (from, dest) in &moves {
        if given.has("verbose") || given.has("dry-run") {
            repo.host
                .out(format!("Renaming {from} to {dest}\n"))
                .await?;
        }
    }
    if given.has("dry-run") {
        return Ok(0);
    }
    for (from, dest) in &moves {
        if repo.host.exists(&repo.full(dest)).await? {
            repo.host.remove(&repo.full(dest)).await?;
        }
        if let Err(e) = repo.host.rename(&repo.full(from), &repo.full(dest)).await {
            bail!("renaming '{from}' failed: {}", e.text());
        }
        let below = format!("{from}/");
        let mut moved: Vec<Entry> = index.below(&below).to_vec();
        moved.extend(index.get(from).cloned());
        index.remove(from);
        index.remove_dir(from);
        for mut entry in moved {
            entry.path = format!("{dest}{}", &entry.path[from.len()..]).into();
            index.put(entry);
        }
    }
    index.save(repo).await?;
    Ok(0)
}

pub(crate) async fn clean(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "clean",
        "q|quiet n|dry-run f|force i|interactive d e|exclude= x X",
        args,
        Unknown::Error,
    )?;
    if given.has("interactive") {
        bail!("'git clean --interactive' is not supported");
    }
    let dry = given.has("dry-run");
    let force = given.count("force");
    if !dry && force == 0 && repo.config.bool("clean.requireforce") != Some(false) {
        bail!("clean.requireForce is true and -f not given: refusing to clean");
    }
    if given.has("x") && given.has("X") {
        bail!("options '-x' and '-X' cannot be used together");
    }
    let args = match given.args.is_empty() && !repo.prefix.is_empty() {
        true => &[".".to_string()][..],
        false => &given.args,
    };
    let spec = repo.pathspec(args)?;
    let index = Index::load(repo).await?;
    // The patterns count also with -x.
    let ignore = Ignore::load(repo, !given.has("x"), &given.values("exclude")).await?;
    let options = Untracked {
        ignored: given.has("X"),
        empty_dirs: true,
        ..Default::default()
    };
    let (untracked, ignored) = repo.untracked(&index, &spec, &ignore, options).await?;
    let list = if given.has("X") { ignored } else { untracked };
    let dirs = given.has("d") || !given.args.is_empty();
    let mut remove = Vec::new();
    for path in list {
        let Some(name) = path.strip_suffix('/') else {
            remove.push(path);
            continue;
        };
        if !dirs {
            continue;
        }
        let nested = crate::repo::git_dir_at(&repo.host, &repo.full(name))
            .await?
            .is_some();
        if nested && force < 2 {
            continue;
        }
        // Ignored files keep their directory.
        let (_, kept) = repo
            .untracked(
                &index,
                &Pathspec::exact(name),
                &ignore,
                Untracked {
                    ignored: true,
                    all: true,
                    all_ignored: true,
                    empty_dirs: false,
                },
            )
            .await?;
        if kept.is_empty() || given.has("X") {
            remove.push(path);
        } else {
            let (files, _) = repo
                .untracked(
                    &index,
                    &Pathspec::exact(name),
                    &ignore,
                    Untracked {
                        all: true,
                        ..Default::default()
                    },
                )
                .await?;
            // Of the directories below, those with nothing to keep go whole.
            for file in files {
                let whole = file
                    .match_indices('/')
                    .map(|(at, _)| &file[..=at])
                    .find(|dir| dir.len() > path.len() && !kept.iter().any(|k| k.starts_with(dir)));
                let one = whole.unwrap_or(&file).to_string();
                if remove.last() != Some(&one) {
                    remove.push(one);
                }
            }
        }
    }
    for path in remove {
        if dry {
            repo.host
                .out(format!("Would remove {}\n", repo.show(&path)))
                .await?;
            continue;
        }
        if !given.has("quiet") {
            repo.host
                .out(format!("Removing {}\n", repo.show(&path)))
                .await?;
        }
        let full = repo.full(path.trim_end_matches('/'));
        if path.ends_with('/') {
            if repo.host.cwd.starts_with(&full) {
                repo.host
                    .err("Refusing to remove current working directory\n")
                    .await?;
                continue;
            }
            repo.host.remove_all(&full).await?;
        } else {
            repo.host.remove(&full).await?;
        }
    }
    Ok(0)
}

pub(crate) async fn ls_files(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "ls-files",
        "z t v f c|cached d|deleted m|modified o|others i|ignored s|stage k|killed directory eol \
         no-empty-directory! u|unmerged x|exclude= X|exclude-from= exclude-per-directory= \
         exclude-standard! full-name! error-unmatch! with-tree= abbrev? debug deduplicate format= \
         recurse-submodules sparse resolve-undo",
        args,
        Unknown::Error,
    )?;
    let kinds = [
        "stage",
        "others",
        "killed",
        "resolve-undo",
        "deduplicate",
        "eol",
    ];
    if given.has("format") && (given.has("t") || kinds.iter().any(|k| given.has(k))) {
        return Err(usage(
            "ls-files",
            "fatal: --format cannot be used with -s, -o, -k, -t, --resolve-undo, --deduplicate, --eol\n\n",
        ));
    }
    let spec_args = if given.args.is_empty() && !repo.prefix.is_empty() {
        vec![".".to_string()]
    } else {
        given.args.clone()
    };
    let spec = repo.pathspec(&spec_args)?;
    let mut index = Index::load(repo).await?;
    let nul = given.has("z");
    let end = if nul { '\0' } else { '\n' };
    let stage = given.has("stage") || given.has("unmerged");
    let others = given.has("others");
    let (deleted, modified) = (given.has("deleted"), given.has("modified"));
    let cached = given.has("cached")
        || !(others || deleted || modified || given.has("killed") || given.has("resolve-undo"));
    let show = |path: &str| {
        let path = if given.has("full-name") {
            path.to_string()
        } else {
            repo.relative(path)
        };
        if nul { path } else { repo.quote(&path) }
    };
    let mut patterns = given.values("exclude");
    for file in given.values("exclude-from") {
        let text = repo.host.read(&repo.host.resolve(&file)).await?;
        patterns.extend(String::from_utf8_lossy(&text).lines().map(str::to_string));
    }
    let mut ignore = Ignore::load(repo, given.has("exclude-standard"), &patterns).await?;
    if let Some(name) = given.value("exclude-per-directory") {
        ignore.file = Some(name.to_string());
    }
    if given.has("ignored") && !others && !given.has("cached") {
        bail!("ls-files -i must be used with either -o or -c");
    }
    let tag = |c: char| {
        if given.has("t") || given.has("v") || given.has("f") {
            format!("{c} ")
        } else {
            String::new()
        }
    };
    let mut seen: Vec<String> = Vec::new();
    if others {
        let options = Untracked {
            all: !given.has("directory"),
            ignored: given.has("ignored"),
            all_ignored: !given.has("directory"),
            empty_dirs: given.has("directory") && !given.has("no-empty-directory"),
        };
        let (untracked, ignored) = repo.untracked(&index, &spec, &ignore, options).await?;
        for path in if given.has("ignored") {
            ignored
        } else {
            untracked
        } {
            repo.host
                .out(format!("{}{}{end}", tag('?'), show(&path)))
                .await?;
            seen.push(path);
        }
    }
    if given.has("killed") {
        // Files where the index has a directory, or the other way around.
        let options = Untracked {
            all: true,
            ignored: true,
            all_ignored: true,
            empty_dirs: false,
        };
        let (mut found, ignored) = repo.untracked(&index, &spec, &ignore, options).await?;
        found.extend(ignored);
        found.sort();
        for path in found {
            let in_way = |at: usize| index.stage(&path[..at], 0).is_some();
            if index.has_dir(&path) || path.match_indices('/').any(|(at, _)| in_way(at)) {
                repo.host
                    .out(format!("{}{}{end}", tag('K'), show(&path)))
                    .await?;
            }
        }
    }
    if let Some(name) = given.value("with-tree") {
        if stage {
            bail!("options 'ls-files --with-tree' and '-s/-u' cannot be used together");
        }
        let tree = match repo.try_rev(name).await? {
            Some(oid) => repo.tree_of(oid).await.ok(),
            None => None,
        };
        let Some(tree) = tree else {
            bail!("tree-ish {name} not found.");
        };
        for side in crate::diff::list_tree(repo, tree, "").await? {
            if !index.has_path(&side.path) {
                let mut entry = Entry::new(&side.path, side.mode, side.oid);
                entry.stage = 1;
                index.put(entry);
            }
        }
    }
    // What of the index the working tree does not have, or has changed.
    let mut work: std::collections::HashMap<String, bool> = Default::default();
    if deleted || modified {
        for change in repo.diff_index_work(&mut index, &spec).await? {
            let path = change.path();
            let gone = change.new.is_none() && repo.work_stat(path).await?.is_none();
            work.insert(path.to_string(), gone);
        }
    }
    let print = async |letter: char, entry: &Entry| -> Res<()> {
        if let Some(format) = given.value("format") {
            let text = expand_entry(repo, entry, format, show(&entry.path)).await?;
            return repo.host.out(format!("{text}{end}")).await;
        }
        let mut line = tag(letter);
        if stage {
            let oid = match given.value("abbrev") {
                Some(n) => repo.odb.abbrev(&entry.oid, n.parse().unwrap_or(7)).await?,
                None if given.has("abbrev") => repo.short(&entry.oid).await?,
                None => entry.oid.hex(),
            };
            line.push_str(&format!("{:06o} {oid} {}\t", entry.mode, entry.stage));
        }
        if given.has("eol") {
            let [stored, now, attr] = eol_info(repo, entry).await?;
            line.push_str(&format!("i/{stored:<5} w/{now:<5} attr/{attr:<17}\t"));
        }
        line.push_str(&show(&entry.path));
        line.push(end);
        repo.host.out(line).await
    };
    let mut done: Option<&str> = None;
    for entry in &index.entries {
        if !(cached || stage || deleted || modified) {
            break;
        }
        repo.host.tick(1).await?;
        if done == Some(&*entry.path)
            || !spec.matches(&entry.path)
            || (given.has("unmerged") && entry.stage == 0)
            || given.has("ignored") && !ignore.is_ignored(&entry.path, false).await?
        {
            continue;
        }
        let gone = work.get(&*entry.path);
        let letters = [
            (cached || stage).then_some(match entry {
                e if e.stage > 0 => 'M',
                e if e.has(SKIP_WORKTREE) => 'S',
                e if e.has(ASSUME_VALID) && given.has("v") => 'h',
                _ => 'H',
            }),
            (deleted && gone == Some(&true)).then_some('R'),
            (modified && gone.is_some()).then_some('C'),
        ];
        for letter in letters.into_iter().flatten() {
            seen.push(entry.path.to_string());
            print(letter, entry).await?;
            if given.has("deduplicate") {
                done = Some(&entry.path);
                break;
            }
        }
    }
    if given.has("error-unmatch") {
        let missing = spec.unmatched(seen.iter().map(String::as_str));
        if let Some(first) = missing.first() {
            repo.host
                .err(format!(
                    "error: pathspec '{first}' did not match any file(s) known to git\nDid you forget to 'git add'?\n"
                ))
                .await?;
            return Ok(1);
        }
    }
    Ok(0)
}

/// Line ends in the index, in the working tree, and as the attributes say.
async fn eol_info(repo: &Repo, entry: &Entry) -> Res<[String; 3]> {
    fn kind(data: &[u8]) -> &'static str {
        if crate::diff::is_binary(data) {
            return "-text";
        }
        let crlf = data.windows(2).filter(|w| w == b"\r\n").count();
        let lf = data.iter().filter(|b| **b == b'\n').count() - crlf;
        match (crlf, lf) {
            (0, 0) => "none",
            (0, _) => "lf",
            (_, 0) => "crlf",
            _ => "mixed",
        }
    }
    let (mut stored, mut work) = (String::new(), String::new());
    if entry.mode != crate::object::MODE_LINK && entry.mode != MODE_GITLINK {
        stored = kind(&repo.odb.blob(&entry.oid).await?.data).into();
        if let Some(data) = repo.host.read_opt(&repo.full(&entry.path)).await? {
            work = kind(&data).into();
        }
    }
    let attrs = repo.attrs_of(&entry.path).await?;
    let eol = match attrs.get("eol") {
        Some(crate::ignore::Attr::Value(v)) if v == "lf" || v == "crlf" => Some(v.as_str()),
        _ => None,
    };
    let text = match attrs.get("text") {
        Some(crate::ignore::Attr::Set) => "text",
        Some(crate::ignore::Attr::Unset) => "-text",
        Some(crate::ignore::Attr::Value(v)) if v == "auto" => "text=auto",
        Some(crate::ignore::Attr::Value(v)) if v == "input" => "text eol=lf",
        // Where it says how lines end, it is text.
        _ if eol.is_some() => "text",
        _ => "",
    };
    let attr = match eol {
        Some(eol) if text != "-text" => {
            format!("{} eol={eol}", text.trim_end_matches(" eol=lf"))
        }
        _ => text.to_string(),
    };
    Ok([stored, work, attr])
}

async fn expand_entry(repo: &Repo, entry: &Entry, format: &str, path: String) -> Res<String> {
    let mut out = String::new();
    let mut rest = format;
    while let Some(name) = super::objects::next_atom("ls-files", &mut rest, &mut out)? {
        out.push_str(&match name {
            "objectmode" => format!("{:06o}", entry.mode),
            "objectname" => entry.oid.hex(),
            "objecttype" => crate::object::mode_kind(entry.mode).to_string(),
            "objectsize" => match entry.mode {
                MODE_GITLINK => "-".into(),
                _ => repo
                    .odb
                    .header(&entry.oid)
                    .await?
                    .map_or(0, |h| h.1)
                    .to_string(),
            },
            "objectsize:padded" => match entry.mode {
                MODE_GITLINK => format!("{:>7}", "-"),
                _ => {
                    let size = repo.odb.header(&entry.oid).await?.map_or(0, |h| h.1);
                    format!("{size:>7}")
                }
            },
            "stage" => entry.stage.to_string(),
            "path" => path.clone(),
            "eolinfo:index" => eol_info(repo, entry).await?[0].clone(),
            "eolinfo:worktree" => eol_info(repo, entry).await?[1].clone(),
            "eolattr" => eol_info(repo, entry).await?[2].clone(),
            _ => bail!("bad ls-files format: %({name})"),
        });
    }
    Ok(out)
}

/// What `update-index` has been told so far. Options and paths take effect in
/// order.
#[derive(Default)]
struct Updates {
    add: bool,
    remove: bool,
    replace: bool,
    force_remove: bool,
    verbose: bool,
    quiet: bool,
    unmerged: bool,
    ignore_missing: bool,
    nul: bool,
    flag: Option<(u8, bool)>,
    chmod: Option<u32>,
}

impl Updates {
    async fn say(&self, repo: &Repo, text: String) -> Res<()> {
        if self.verbose {
            repo.host.out(text).await?;
        }
        Ok(())
    }

    async fn path(&self, repo: &Repo, index: &mut Index, arg: &str) -> Res<()> {
        let path = repo.repo_path(arg)?;
        if let Some((bit, on)) = self.flag {
            let Some(entry) = index.get_mut(&path) else {
                bail!("Unable to mark file {path}");
            };
            entry.flags = if on {
                entry.flags | bit
            } else {
                entry.flags & !bit
            };
        } else if self.force_remove {
            index.remove(&path);
            self.say(repo, format!("remove '{path}'\n")).await?;
        } else {
            if let Err(why) = self.take(repo, index, &path).await? {
                return Err(GitError::Exit {
                    code: 128,
                    message: format!("error: {why}\nfatal: Unable to process path {path}\n"),
                });
            }
            self.say(repo, format!("add '{path}'\n")).await?;
        }
        let Some(mode) = self.chmod else {
            return Ok(());
        };
        let sign = if mode == MODE_EXEC { '+' } else { '-' };
        match index.get_mut(&path) {
            Some(entry) if entry.mode & 0o170000 == 0o100000 => entry.mode = mode,
            _ => bail!("git update-index: cannot chmod {sign}x '{path}'"),
        }
        self.say(repo, format!("chmod {sign}x '{path}'\n")).await
    }

    /// Put what the working tree has at `path` into the index, or say what is
    /// in the way.
    async fn take(&self, repo: &Repo, index: &mut Index, path: &str) -> Res<Result<(), String>> {
        if repo.blocked_parent(path).await?.is_some() {
            return Ok(Err(format!("'{path}' is beyond a symbolic link")));
        }
        let known = index.get(path).cloned();
        if known.as_ref().is_some_and(|e| e.has(SKIP_WORKTREE)) {
            if self.remove {
                index.remove(path);
            }
            return Ok(Ok(()));
        }
        let Some(meta) = repo.work_stat(path).await? else {
            if !self.remove {
                return Ok(Err(format!(
                    "{path}: does not exist and --remove not passed"
                )));
            }
            index.remove(path);
            return Ok(Ok(()));
        };
        let mode = known.map(|e| e.mode);
        let entry = if meta.file_type.is_dir() {
            let nested = crate::repo::git_dir_at(&repo.host, &repo.full(path))
                .await?
                .is_some();
            match add_repository(repo, path, false).await {
                Ok(entry) if nested => entry,
                _ if mode == Some(MODE_GITLINK) => return Ok(Ok(())),
                _ if index.has_dir(path) => {
                    return Ok(Err(format!(
                        "{path}: is a directory - add individual files instead"
                    )));
                }
                _ => {
                    return Ok(Err(format!(
                        "{path}: is a directory - add files inside instead"
                    )));
                }
            }
        } else {
            repo.add_file(path, &meta, mode).await?
        };
        if let Err(why) = self.room_for(index, path, 0) {
            return Ok(Err(why));
        }
        if index.get(path).is_none() {
            index.remove(path);
        }
        index.put(entry);
        Ok(Ok(()))
    }

    /// Whether the index may get an entry of this name.
    fn room_for(&self, index: &Index, path: &str, stage: u8) -> Result<(), String> {
        let missing = format!("{path}: cannot add to the index - missing --add option?");
        if !self.add && !index.has_path(path) {
            return Err(missing);
        }
        let in_way = path.match_indices('/').any(|(at, _)| {
            index
                .stage(&path[..at], stage)
                .is_some_and(|e| e.stage == stage)
        });
        if !self.replace && in_way {
            return Err(format!(
                "'{path}' appears as both a file and as a directory\nerror: {missing}"
            ));
        }
        Ok(())
    }

    fn entry(&self, index: &mut Index, mode: u32, oid: Oid, path: &str, stage: u8) -> Res<()> {
        let wrong = |why: String| GitError::Exit {
            code: 128,
            message: format!(
                "error: {why}\nfatal: git update-index: --cacheinfo cannot add {path}\n"
            ),
        };
        if !crate::index::safe_path(path) {
            return Err(wrong(format!("Invalid path '{path}'")));
        }
        self.room_for(index, path, stage).map_err(wrong)?;
        let mode = match mode & 0o170000 {
            0o120000 => crate::object::MODE_LINK,
            0o160000 | 0o040000 => MODE_GITLINK,
            _ if mode & 0o100 != 0 => MODE_EXEC,
            _ => MODE_FILE,
        };
        let mut entry = Entry::new(path, mode, oid);
        entry.stage = stage;
        index.put(entry);
        Ok(())
    }

    /// Lines as `ls-files -s`, `ls-tree` and `diff-index` write them.
    fn info(&self, index: &mut Index, line: &str) -> Res<Option<String>> {
        let bad = || crate::error::fatal!("malformed index info {line}");
        let (head, path) = line.split_once('\t').ok_or_else(bad)?;
        let (mode, rest) = head.split_once(' ').ok_or_else(bad)?;
        let mode = u32::from_str_radix(mode, 8).map_err(|_| bad())?;
        let (oid, stage) = match rest.rsplit_once(' ') {
            Some((oid, stage @ ("0" | "1" | "2" | "3"))) => (oid, stage.as_bytes()[0] - b'0'),
            _ => (rest, 0),
        };
        let oid = oid
            .rsplit(' ')
            .next()
            .and_then(Oid::parse)
            .ok_or_else(bad)?;
        let path = match path.starts_with('"') && !self.nul {
            true => match crate::object::unquote(path.as_bytes()) {
                Some((name, _)) => crate::object::name_from_bytes(&name),
                None => bail!("git update-index: bad quoting of path name"),
            },
            false => path.to_string(),
        };
        if !crate::index::safe_path(&path) {
            return Ok(Some(format!("Ignoring path {path}\n")));
        }
        if mode == 0 {
            index.remove(&path);
        } else {
            self.entry(index, mode, oid, &path, stage)?;
        }
        Ok(None)
    }

    async fn refresh(&self, repo: &Repo, index: &mut Index, really: bool) -> Res<bool> {
        let mut assumed = Vec::new();
        if really {
            for entry in index.entries.iter_mut().filter(|e| e.has(ASSUME_VALID)) {
                entry.flags &= !ASSUME_VALID;
                assumed.push(entry.path.to_string());
            }
        }
        let changes = repo.diff_index_work(index, &Pathspec::default()).await?;
        let mut clean = true;
        for change in &changes {
            let text = if change.status == Status::Unmerged {
                if self.unmerged {
                    continue;
                }
                "needs merge"
            } else {
                if self.quiet || self.ignore_missing && change.new.is_none() {
                    continue;
                }
                "needs update"
            };
            clean = false;
            repo.host
                .out(format!("{}: {text}\n", change.path()))
                .await?;
        }
        // Those that did change stay without the mark.
        for path in assumed {
            if !changes.iter().any(|c| c.path() == path)
                && let Some(entry) = index.get_mut(&path)
            {
                entry.flags |= ASSUME_VALID;
            }
        }
        Ok(clean)
    }
}

pub(crate) async fn update_index(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let mut index = Index::load(repo).await?;
    let mut now = Updates::default();
    let mut code = 0;
    let mut at = 0;
    let mut only_paths = false;
    let mut stdin_paths = false;
    let mistake = |text: String| GitError::error(129, text);
    let last = |at: usize, name: &str| match at + 1 == args.len() {
        true => Ok(()),
        false => Err(mistake(format!(
            "option '{name}' must be the last argument"
        ))),
    };
    while at < args.len() {
        let arg = args[at].as_str();
        at += 1;
        if only_paths || !arg.starts_with('-') || arg == "-" {
            now.path(repo, &mut index, arg).await?;
            continue;
        }
        let (name, value) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg, None),
        };
        // `Some`: that is the value; else the next argument.
        let next = |at: &mut usize| -> Res<&str> {
            if let Some(value) = value {
                return Ok(value);
            }
            *at += 1;
            args.get(*at - 1).map(String::as_str).ok_or_else(|| {
                mistake(format!(
                    "option `{}' requires a value",
                    name.trim_start_matches('-')
                ))
            })
        };
        let (word, on) = match name.strip_prefix("--no-") {
            Some(rest) => (format!("--{rest}"), false),
            None => (name.to_string(), true),
        };
        match (word.as_str(), on) {
            ("--", _) => only_paths = true,
            ("--add", on) => now.add = on,
            ("--remove", on) => now.remove = on,
            ("--replace", on) => now.replace = on,
            ("--force-remove", on) => now.force_remove = on,
            ("--verbose", on) => now.verbose = on,
            ("--unmerged", _) => now.unmerged = true,
            ("--ignore-missing", _) => now.ignore_missing = true,
            ("-q", _) => now.quiet = true,
            ("-z", _) => now.nul = true,
            ("--refresh", true) => {
                code |= i32::from(!now.refresh(repo, &mut index, false).await?);
            }
            ("--really-refresh", true) => {
                code |= i32::from(!now.refresh(repo, &mut index, true).await?);
            }
            ("--chmod", true) => {
                now.chmod = Some(match next(&mut at)? {
                    "+x" => MODE_EXEC,
                    "-x" => MODE_FILE,
                    _ => {
                        return Err(mistake("option 'chmod' expects \"+x\" or \"-x\"".into()));
                    }
                });
            }
            ("--assume-unchanged", on) => now.flag = Some((ASSUME_VALID, on)),
            ("--skip-worktree", on) => now.flag = Some((SKIP_WORKTREE, on)),
            ("--stdin", true) => {
                last(at - 1, "stdin")?;
                stdin_paths = true;
            }
            ("--index-info", true) => {
                last(at - 1, "index-info")?;
                (now.add, now.replace, now.remove) = (true, true, true);
                let bytes = repo.host.read_stdin().await?;
                let end = if now.nul { 0 } else { b'\n' };
                for line in bytes.split(|b| *b == end).filter(|l| !l.is_empty()) {
                    repo.host.tick(1).await?;
                    let line = crate::object::name_from_bytes(line);
                    if let Some(text) = now.info(&mut index, &line)? {
                        repo.host.err(text).await?;
                    }
                }
            }
            ("--cacheinfo", true) => {
                let first = next(&mut at)?;
                let parts: Vec<&str> = first.splitn(3, ',').collect();
                let known = match parts[..] {
                    [m, o, p] => u32::from_str_radix(m, 8)
                        .ok()
                        .zip(Oid::parse(o))
                        .zip(Some(p)),
                    _ => None,
                };
                let ((mode, oid), path) = match known {
                    Some(known) => known,
                    None if args.len() < at + 2 => {
                        return Err(mistake(
                            "option 'cacheinfo' expects <mode>,<sha1>,<path>".into(),
                        ));
                    }
                    None => {
                        let path = args[at + 1].as_str();
                        let mode = u32::from_str_radix(first, 8).ok();
                        at += 2;
                        match mode.zip(Oid::parse(&args[at - 2])) {
                            Some(known) => (known, path),
                            None => bail!("git update-index: --cacheinfo cannot add {path}"),
                        }
                    }
                };
                now.entry(&mut index, mode, oid, path, 0)?;
            }
            ("--again" | "-g", true) => {
                let head = match repo.head().await? {
                    Some(head) => Some(repo.tree_of(head).await?),
                    None => None,
                };
                let spec = repo.pathspec(&args[at..])?;
                for change in repo.diff_tree_index(head, &index, &spec).await? {
                    if change.new.is_some() {
                        let path = repo.relative(change.path());
                        now.path(repo, &mut index, &path).await?;
                    }
                }
                break;
            }
            ("--show-index-version", true) => {
                let shown = index.version.max(2);
                repo.host.out(format!("{shown}\n")).await?;
            }
            ("--index-version", true) => {
                let n = crate::config::parse_int(next(&mut at)?).ok_or_else(|| {
                    mistake(
                        "option `index-version' expects an integer value with an optional k/m/g suffix"
                            .into(),
                    )
                })?;
                match u32::try_from(n) {
                    Ok(n @ 2..=4) => index.version = n,
                    _ => bail!("index-version {n} not in range: 2..4"),
                }
            }
            ("--unresolve", true) => bail!("option '--unresolve' is not supported"),
            ("--info-only" | "--ignore-submodules" | "--force-write-index", _)
            | ("--ignore-skip-worktree-entries", _)
            | ("--split-index" | "--untracked-cache" | "--test-untracked-cache", _)
            | ("--force-untracked-cache", _)
            | ("--fsmonitor", false) => {}
            ("--fsmonitor", true) => {
                repo.host
                    .err(
                        "warning: core.fsmonitor is unset; set it if you really want to enable fsmonitor\n",
                    )
                    .await?;
            }
            _ => {
                return Err(usage(
                    "update-index",
                    &format!("error: unknown option '{}'\n", arg.trim_start_matches('-')),
                ));
            }
        }
    }
    if stdin_paths {
        for path in path_lines(&repo.host.read_stdin().await?, now.nul) {
            now.path(repo, &mut index, &path).await?;
        }
    }
    index.save(repo).await?;
    Ok(code)
}

/// Put what the working tree has of these changes into the index.
pub(crate) async fn stage_changes(repo: &Repo, index: &mut Index, changes: &[Change]) -> Res<()> {
    let paths: BTreeSet<&str> = changes.iter().map(Change::path).collect();
    for path in paths {
        let known = index.get(path).map(|e| e.mode);
        match repo.work_stat(path).await? {
            Some(meta) if meta.file_type.is_dir() => {
                if known == Some(MODE_GITLINK) {
                    let entry = add_repository(repo, path, false).await?;
                    index.put(entry);
                } else {
                    index.remove(path);
                }
            }
            Some(meta) => {
                let entry = repo.add_file(path, &meta, known).await?;
                index.remove(path);
                index.put(entry);
            }
            None => {
                index.remove(path);
            }
        }
    }
    Ok(())
}

/// Update what the index knows of a file's metadata.
pub(crate) async fn refresh_entry(repo: &Repo, entry: &mut Entry) -> Res<()> {
    if let Some(meta) = repo.work_stat(&entry.path).await? {
        (entry.mtime, entry.size) = stamp(&meta);
    }
    Ok(())
}
