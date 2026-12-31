//! `notes`.

use std::collections::BTreeMap;

use bashkit::vfs_join;

use super::commit::{Cleanup, clean_message, comment_char};
use crate::args::{Parsed, Unknown, parse, usage};
use crate::diff::list_tree;
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::object::{Commit, Kind, MODE_FILE};
use crate::refs::Expect;
use crate::repo::Repo;

pub(crate) fn notes_ref(repo: &Repo, given: Option<&str>) -> String {
    let Some(name) = given else {
        // What the settings name is taken as it is.
        return repo
            .host
            .var_set("GIT_NOTES_REF")
            .or(repo.config.get("core.notesref"))
            .unwrap_or("refs/notes/commits")
            .to_string();
    };
    match name.starts_with("refs/notes/") {
        true => name.into(),
        false if name.starts_with("notes/") => format!("refs/{name}"),
        false => format!("refs/notes/{name}"),
    }
}

/// Existing references of notes that fit a name or pattern.
async fn matching(repo: &Repo, pattern: &str) -> Res<Vec<String>> {
    if !pattern.contains(['*', '?', '[']) {
        if repo.resolve_ref(pattern).await?.is_none() {
            repo.host
                .err(format!("warning: notes ref {pattern} is invalid\n"))
                .await?;
        }
        return Ok(vec![pattern.to_string()]);
    }
    Ok(repo
        .list_refs("refs/")
        .await?
        .into_iter()
        .map(|r| r.0)
        .filter(|n| crate::ignore::wildmatch(pattern, n, false, false))
        .collect())
}

/// References and trees of the notes to show with a commit. `named` are asked
/// for by name; `usual`: also those that are shown without a request.
pub(super) async fn to_show(repo: &Repo, named: &[String], usual: bool) -> Res<Vec<(String, Oid)>> {
    let mut patterns = Vec::new();
    let mut out: Vec<(String, Oid)> = Vec::new();
    if usual {
        let name = notes_ref(repo, None);
        if let Some(oid) = repo.resolve_ref(&name).await? {
            out.push((name, repo.tree_of(oid).await?));
        }
        match repo.host.var("GIT_NOTES_DISPLAY_REF") {
            Some(list) => patterns.extend(list.split(':').map(str::to_string)),
            None => patterns.extend(repo.config.all("notes.displayref").map(str::to_string)),
        }
    }
    patterns.extend(named.iter().map(|n| match n.starts_with("refs/") {
        true => n.clone(),
        false => format!("refs/notes/{}", n.trim_start_matches("notes/")),
    }));
    for pattern in patterns {
        for name in matching(repo, &pattern).await? {
            if !out.iter().any(|o| o.0 == name)
                && let Some(oid) = repo.resolve_ref(&name).await?
            {
                out.push((name, repo.tree_of(oid).await?));
            }
        }
    }
    Ok(out)
}

/// The lines of a note under its title.
pub(crate) fn indented(note: &str) -> String {
    let note = note.trim_end_matches('\n');
    if note.is_empty() {
        return String::new();
    }
    note.split('\n').map(|l| format!("    {l}\n")).collect()
}

/// Commits were made anew: their notes go along if the settings say so, and
/// the hook hears of it.
pub(super) async fn rewritten(repo: &Repo, by: &str, pairs: &[(Oid, Oid)]) -> Res<()> {
    let message = match by {
        "amend" => "Notes added by 'git commit --amend'",
        _ => "Notes added by 'git notes copy'",
    };
    copy_rewritten(repo, by, pairs, message).await?;
    let text: String = pairs.iter().map(|(a, b)| format!("{a} {b}\n")).collect();
    repo.host
        .hook_with(repo, "post-rewrite", &[by], Some(text), None)
        .await?;
    Ok(())
}

async fn copy_rewritten(repo: &Repo, by: &str, pairs: &[(Oid, Oid)], message: &str) -> Res<()> {
    if repo.config.bool(&format!("notes.rewrite.{by}")) == Some(false) {
        return Ok(());
    }
    let patterns: Vec<String> = match repo.host.var("GIT_NOTES_REWRITE_REF") {
        Some(list) => list.split(':').map(str::to_string).collect(),
        None => repo
            .config
            .all("notes.rewriteref")
            .map(str::to_string)
            .collect(),
    };
    let mode = repo
        .host
        .var("GIT_NOTES_REWRITE_MODE")
        .or(repo.config.get("notes.rewritemode"))
        .unwrap_or("concatenate")
        .to_ascii_lowercase();
    if !["concatenate", "overwrite", "ignore", "cat_sort_uniq"].contains(&mode.as_str()) {
        repo.host
            .err(format!("error: Bad notes.rewriteMode value: '{mode}'\n"))
            .await?;
        return Ok(());
    }
    for pattern in patterns {
        if !pattern.starts_with("refs/notes/") {
            repo.host
                .err(format!(
                    "warning: Refusing to rewrite notes in {pattern} (outside of refs/notes/)\n"
                ))
                .await?;
            continue;
        }
        for name in matching(repo, &pattern).await? {
            let head = repo.resolve_ref(&name).await?;
            let (mut all, others) = load(repo, head).await?;
            let mut changed = false;
            for (from, to) in pairs {
                let Some(note) = all.get(from).copied() else {
                    if mode == "overwrite" {
                        changed |= all.remove(to).is_some();
                    }
                    continue;
                };
                let new = match (all.get(to).copied(), mode.as_str()) {
                    (Some(_), "ignore") => continue,
                    (Some(old), "concatenate" | "cat_sort_uniq") if old != note => {
                        combined(repo, old, note, &mode).await?
                    }
                    _ => note,
                };
                changed |= all.insert(*to, new) != Some(new);
            }
            if changed {
                save(
                    repo,
                    &name,
                    &all,
                    &others,
                    head.into_iter().collect(),
                    message,
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// Two notes in one: a paragraph each, or the sorted lines of both.
async fn combined(repo: &Repo, old: Oid, new: Oid, how: &str) -> Res<Oid> {
    let old = crate::object::text(&repo.odb.blob(&old).await?.data);
    let new = crate::object::text(&repo.odb.blob(&new).await?.data);
    let text = if how == "cat_sort_uniq" {
        let mut lines: Vec<&str> = old.lines().chain(new.lines()).collect();
        lines.retain(|l| !l.is_empty());
        lines.sort_unstable();
        lines.dedup();
        lines.iter().map(|l| format!("{l}\n")).collect()
    } else {
        format!("{}\n\n{new}", old.strip_suffix('\n').unwrap_or(&old))
    };
    repo.odb
        .write(Kind::Blob, &crate::object::bytes(&text))
        .await
}

type Notes = BTreeMap<Oid, Oid>;

/// Notes by object. Other files of the tree come back too.
async fn load(repo: &Repo, commit: Option<Oid>) -> Res<(Notes, BTreeMap<String, (u32, Oid)>)> {
    let (mut notes, mut others) = (Notes::new(), BTreeMap::new());
    let Some(commit) = commit else {
        return Ok((notes, others));
    };
    for side in list_tree(repo, repo.commit(&commit).await?.tree, "").await? {
        match Oid::parse(&side.path.replace('/', "")) {
            Some(oid) => {
                notes.insert(oid, side.oid);
            }
            None => {
                others.insert(side.path.clone(), (side.mode, side.oid));
            }
        }
    }
    Ok((notes, others))
}

/// Directories appear once there are many notes.
async fn save(
    repo: &Repo,
    name: &str,
    notes: &Notes,
    others: &BTreeMap<String, (u32, Oid)>,
    parents: Vec<Oid>,
    message: &str,
) -> Res<Oid> {
    let oid = write(repo, notes, others, parents, message).await?;
    repo.update_ref(name, oid, Expect::Anything, &format!("notes: {message}"))
        .await?;
    Ok(oid)
}

/// The commit for them.
async fn write(
    repo: &Repo,
    notes: &Notes,
    others: &BTreeMap<String, (u32, Oid)>,
    parents: Vec<Oid>,
    message: &str,
) -> Res<Oid> {
    let deep = |prefix: &str| -> bool {
        // All 16 next digits are taken.
        let mut seen = 0u16;
        for oid in notes.keys() {
            let hex = oid.hex();
            if let Some(rest) = hex.strip_prefix(prefix) {
                seen |= 1
                    << rest.as_bytes()[0]
                        .checked_sub(b'a')
                        .map_or(rest.as_bytes()[0] & 15, |n| n + 10);
            }
        }
        seen == u16::MAX
    };
    let fan = notes.len() > 16 && deep("") && (0..16).all(|d| deep(&format!("{d:x}")));
    repo.host.tick(notes.len() as u64).await?;
    let mut files: BTreeMap<String, Option<(u32, Oid)>> =
        others.iter().map(|(k, v)| (k.clone(), Some(*v))).collect();
    for (oid, note) in notes {
        let hex = oid.hex();
        let path = if fan {
            format!("{}/{}", &hex[..2], &hex[2..])
        } else {
            hex
        };
        files.insert(path, Some((MODE_FILE, *note)));
    }
    let tree = repo
        .edit_tree(None, &files)
        .await?
        .unwrap_or(Oid::EMPTY_TREE);
    if tree == Oid::EMPTY_TREE {
        repo.odb.write(Kind::Tree, b"").await?;
    }
    let commit = Commit {
        tree,
        // Git ends the message of a merge without a line feed.
        message: match parents.len() {
            2 => message.to_string(),
            _ => format!("{message}\n"),
        },
        parents,
        author: repo.ident("author")?,
        committer: repo.ident("committer")?,
        extra: Vec::new(),
    };
    repo.write_commit(&commit).await
}

async fn object(repo: &Repo, name: &str) -> Res<Oid> {
    match repo.try_rev(name).await? {
        Some(oid) => Ok(oid),
        None => bail!("failed to resolve '{name}' as a valid ref."),
    }
}

/// The text given with `-m`, `-F`, `-C` and `-c`, in their order.
async fn given_text(repo: &Repo, given: &Parsed) -> Res<Option<String>> {
    let gap = match given.flag("separator") {
        Some(false) => String::new(),
        _ => match given.value("separator") {
            None => "\n".into(),
            Some(text) if text.ends_with('\n') => text.to_string(),
            Some(text) => format!("{text}\n"),
        },
    };
    let mut out: Option<String> = None;
    for (name, value) in &given.given {
        let value = value.as_deref().unwrap_or("");
        let (mut text, strip) = match name.as_str() {
            "message" => (value.to_string(), true),
            "file" if value == "-" => (crate::object::text(&repo.host.read_stdin().await?), true),
            "file" => match repo.host.read_opt(&repo.host.resolve(value)).await? {
                Some(data) => (crate::object::text(&data), true),
                None => bail!("could not open or read '{value}': No such file or directory"),
            },
            "reuse-message" | "reedit-message" => {
                let oid = object(repo, value).await?;
                let data = repo.odb.read(&oid).await?;
                if data.kind != Kind::Blob {
                    bail!("cannot read note data from non-blob object '{value}'.");
                }
                (crate::object::text(&data.data), false)
            }
            _ => continue,
        };
        if given.flag("stripspace").unwrap_or(strip) {
            text = clean_message(&text, Cleanup::Whitespace, "#");
        }
        match &mut out {
            None => out = Some(text),
            Some(all) => {
                if !all.is_empty() && !text.is_empty() {
                    if !all.ends_with('\n') {
                        all.push('\n');
                    }
                    all.push_str(&gap);
                }
                all.push_str(&text);
            }
        }
    }
    Ok(out)
}

/// Let the user write the note of an object.
async fn edited(repo: &mut Repo, oid: Oid, start: &str) -> Res<String> {
    let c = comment_char(repo);
    repo.host.capture();
    let args = ["--stat".to_string(), "--no-notes".into(), oid.hex()];
    let shown = crate::roomy::roomy(|| super::log::show(repo, &args)).await;
    let about = String::from_utf8_lossy(&repo.host.end_capture()).into_owned();
    shown?;
    let mut text = start.to_string();
    text.push_str(&format!(
        "\n{c}\n{c} Write/edit the notes for the following object:\n{c}\n"
    ));
    for line in about.lines() {
        text.push_str(&if line.is_empty() {
            format!("{c}\n")
        } else {
            format!("{c} {line}\n")
        });
    }
    let path = vfs_join(&repo.git_dir, "NOTES_EDITMSG");
    repo.host.write(&path, &crate::object::bytes(&text)).await?;
    if let Err(GitError::Exit { message, .. }) = repo.host.edit(repo, &path).await {
        repo.host.err(message).await?;
        bail!("please supply the note contents using either -m or -F option");
    }
    let text = crate::object::text(&repo.host.read(&path).await?);
    repo.host.remove(&path).await?;
    Ok(clean_message(&text, Cleanup::Strip, &c))
}

const ADD: &str = "m|message= F|file= c|reedit-message= C|reuse-message= e|edit allow-empty f|force separator? stripspace";

pub(crate) async fn notes(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let top = parse("notes", "ref=", args, Unknown::StopAtArg)?;
    let name = notes_ref(repo, top.value("ref"));
    let word = top.args.first().map_or("list", String::as_str).to_string();
    if ["add", "append", "edit", "copy", "remove", "prune"].contains(&word.as_str()) {
        writable(&name, &word)?;
    }
    let rest = top.args.get(1..).unwrap_or_default();
    if word == "get-ref" {
        if !rest.is_empty() {
            return Err(usage("notes get-ref", "error: too many arguments\n"));
        }
        repo.host.out(format!("{name}\n")).await?;
        return Ok(0);
    }
    let head = repo.resolve_ref(&name).await?;
    let (mut all, others) = load(repo, head).await?;
    let host = repo.host.clone();
    let parents: Vec<Oid> = head.into_iter().collect();
    let too_many = || usage(&format!("notes {word}"), "error: too many arguments\n");
    match word.as_str() {
        "list" => {
            let given = parse("notes list", "", rest, Unknown::Error)?;
            if given.args.len() > 1 {
                return Err(too_many());
            }
            if let Some(arg) = given.args.first() {
                let oid = object(repo, arg).await?;
                let Some(note) = all.get(&oid) else {
                    return Err(GitError::error(
                        1,
                        format!("no note found for object {oid}."),
                    ));
                };
                host.out(format!("{note}\n")).await?;
            } else {
                let text: String = all
                    .iter()
                    .map(|(oid, note)| format!("{note} {oid}\n"))
                    .collect();
                host.out(text).await?;
            }
        }
        "show" => {
            let given = parse("notes show", "", rest, Unknown::Error)?;
            if given.args.len() > 1 {
                return Err(too_many());
            }
            let oid = object(repo, given.args.first().map_or("HEAD", String::as_str)).await?;
            let Some(note) = all.get(&oid) else {
                return Err(GitError::error(
                    1,
                    format!("no note found for object {oid}."),
                ));
            };
            host.out(&repo.odb.blob(note).await?.data).await?;
        }
        "add" | "append" | "edit" => {
            let given = parse(&format!("notes {word}"), ADD, rest, Unknown::Error)?;
            if given.args.len() > 1 {
                return Err(too_many());
            }
            let oid = object(repo, given.args.first().map_or("HEAD", String::as_str)).await?;
            let old = all.get(&oid).copied();
            let old_text = match old {
                Some(note) => crate::object::text(&repo.odb.blob(&note).await?.data),
                None => String::new(),
            };
            let text = given_text(repo, &given).await?;
            let mut action = word.as_str();
            if word == "edit" && text.is_some() {
                host.err("The -m/-F/-c/-C options have been deprecated for the 'edit' subcommand.\nPlease use 'git notes add -f -m/-F/-c/-C' instead.\n").await?;
            }
            if word == "add" && old.is_some() {
                if !given.has("force") {
                    if text.is_some() {
                        return Err(GitError::error(
                            1,
                            format!(
                                "Cannot add notes. Found existing notes for object {oid}. Use '-f' to overwrite existing notes"
                            ),
                        ));
                    }
                    action = "edit";
                } else {
                    host.err(format!("Overwriting existing notes for object {oid}\n"))
                        .await?;
                }
            }
            let mut text = match text {
                Some(text) if given.has("edit") || given.has("reedit-message") => {
                    edited(repo, oid, &text).await?
                }
                Some(text) => text,
                None => {
                    let start = if action == "append" || word == "add" && given.has("force") {
                        ""
                    } else {
                        &old_text
                    };
                    edited(repo, oid, start).await?
                }
            };
            if action == "append" && !old_text.is_empty() {
                let gap = match (given.flag("separator"), given.value("separator")) {
                    (Some(false), _) => String::new(),
                    (_, None) => "\n".into(),
                    (_, Some(t)) if t.ends_with('\n') => t.to_string(),
                    (_, Some(t)) => format!("{t}\n"),
                };
                text = if text.is_empty() {
                    old_text
                } else {
                    format!(
                        "{}{}{gap}{text}",
                        old_text,
                        if old_text.ends_with('\n') { "" } else { "\n" }
                    )
                };
            }
            if text.is_empty() && !given.has("allow-empty") {
                host.err(format!("Removing note for object {oid}\n"))
                    .await?;
                if all.remove(&oid).is_some() {
                    save(
                        repo,
                        &name,
                        &all,
                        &others,
                        parents,
                        &format!("Notes removed by 'git notes {action}'"),
                    )
                    .await?;
                }
                return Ok(0);
            }
            let note = repo
                .odb
                .write(Kind::Blob, &crate::object::bytes(&text))
                .await?;
            all.insert(oid, note);
            save(
                repo,
                &name,
                &all,
                &others,
                parents,
                &format!("Notes added by 'git notes {action}'"),
            )
            .await?;
        }
        "copy" => {
            let given = parse(
                "notes copy",
                "f|force stdin for-rewrite=",
                rest,
                Unknown::Error,
            )?;
            let by = given.value("for-rewrite");
            if given.has("stdin") || by.is_some() {
                if !given.args.is_empty() {
                    return Err(too_many());
                }
                let text = crate::object::text(&host.read_stdin().await?);
                let mut pairs = Vec::new();
                for line in text.lines() {
                    let mut words = line.split_whitespace();
                    let (Some(from), Some(to)) = (words.next(), words.next()) else {
                        bail!("malformed input line: '{line}'.");
                    };
                    pairs.push((object(repo, from).await?, object(repo, to).await?));
                }
                if let Some(by) = by {
                    copy_rewritten(repo, by, &pairs, "Notes added by 'git notes copy'").await?;
                    return Ok(0);
                }
                let (mut code, mut changed) = (0, false);
                for (from, to) in pairs {
                    if all.contains_key(&to) && !given.has("force") {
                        host.err(format!(
                            "error: failed to copy notes from '{from}' to '{to}'\n"
                        ))
                        .await?;
                        code = 1;
                        continue;
                    }
                    changed |= match all.get(&from).copied() {
                        Some(note) => all.insert(to, note) != Some(note),
                        None => all.remove(&to).is_some(),
                    };
                }
                if changed {
                    let message = "Notes added by 'git notes copy'";
                    save(repo, &name, &all, &others, parents, message).await?;
                }
                return Ok(code);
            }
            let (from, to) = match &given.args[..] {
                [from] => (from.as_str(), "HEAD"),
                [from, to] => (from.as_str(), to.as_str()),
                [] => return Err(usage("notes copy", "error: too few arguments\n")),
                _ => return Err(too_many()),
            };
            let (from, to) = (object(repo, from).await?, object(repo, to).await?);
            if all.contains_key(&to) {
                if !given.has("force") {
                    return Err(GitError::error(
                        1,
                        format!(
                            "Cannot copy notes. Found existing notes for object {to}. Use '-f' to overwrite existing notes"
                        ),
                    ));
                }
                host.err(format!("Overwriting existing notes for object {to}\n"))
                    .await?;
            }
            let Some(note) = all.get(&from).copied() else {
                return Err(GitError::error(
                    1,
                    format!("missing notes on source object {from}. Cannot copy."),
                ));
            };
            all.insert(to, note);
            save(
                repo,
                &name,
                &all,
                &others,
                parents,
                "Notes added by 'git notes copy'",
            )
            .await?;
        }
        "remove" => {
            let given = parse("notes remove", "ignore-missing stdin", rest, Unknown::Error)?;
            let mut names = given.args.clone();
            if given.has("stdin") {
                names.extend(
                    String::from_utf8_lossy(&host.read_stdin().await?)
                        .lines()
                        .map(str::to_string),
                );
            } else if names.is_empty() {
                names.push("HEAD".into());
            }
            let mut code = 0;
            let mut changed = false;
            for name in names {
                let Some(oid) = repo.try_rev(&name).await? else {
                    return Err(GitError::error(
                        1,
                        format!("Failed to resolve '{name}' as a valid ref."),
                    ));
                };
                if all.remove(&oid).is_some() {
                    host.err(format!("Removing note for object {name}\n"))
                        .await?;
                    changed = true;
                } else {
                    host.err(format!("Object {name} has no note\n")).await?;
                    if !given.has("ignore-missing") {
                        code = 1;
                    }
                }
            }
            if code == 0 && changed {
                save(
                    repo,
                    &name,
                    &all,
                    &others,
                    parents,
                    "Notes removed by 'git notes remove'",
                )
                .await?;
            }
            return Ok(code);
        }
        "prune" => {
            let given = parse("notes prune", "n|dry-run v|verbose", rest, Unknown::Error)?;
            if !given.args.is_empty() {
                return Err(too_many());
            }
            let mut gone = Vec::new();
            for oid in all.keys() {
                if !repo.odb.contains(oid).await? {
                    gone.push(*oid);
                }
            }
            for oid in &gone {
                if given.has("dry-run") || given.has("verbose") {
                    host.out(format!("{oid}\n")).await?;
                }
                all.remove(oid);
            }
            if !gone.is_empty() && !given.has("dry-run") {
                save(
                    repo,
                    &name,
                    &all,
                    &others,
                    parents,
                    "Notes removed by 'git notes prune'",
                )
                .await?;
            }
        }
        "merge" => return merge(repo, &name, head, rest).await,
        other => {
            return Err(usage(
                "notes",
                &format!("error: unknown subcommand: `{other}'\n"),
            ));
        }
    }
    Ok(0)
}

async fn merge(repo: &mut Repo, name: &str, head: Option<Oid>, args: &[String]) -> Res<i32> {
    let given = parse(
        "notes merge",
        "v|verbose q|quiet s|strategy= commit abort",
        args,
        Unknown::Error,
    )?;
    let (commit, abort) = (given.has("commit"), given.has("abort"));
    let merging = given.has("strategy") || !commit && !abort;
    if [merging, commit, abort].iter().filter(|w| **w).count() != 1 {
        return Err(usage(
            "notes merge",
            "error: cannot mix --commit, --abort or -s/--strategy\n",
        ));
    }
    if !merging {
        if !given.args.is_empty() {
            return Err(usage("notes merge", "error: too many arguments\n"));
        }
        if commit {
            finish_merge(repo).await?;
        }
        return end_merge(repo).await;
    }
    let loud = 2 + given.count("verbose") as i32 - given.count("quiet") as i32;
    let [from] = &given.args[..] else {
        return Err(usage(
            "notes merge",
            "error: must specify a notes ref to merge\n",
        ));
    };
    writable(name, "merge")?;
    let key = format!(
        "notes.{}.mergestrategy",
        name.trim_start_matches("refs/notes/")
    );
    let strategy = given
        .value("strategy")
        .or(repo.config.get(&key))
        .or(repo.config.get("notes.mergestrategy"))
        .unwrap_or("manual")
        .to_string();
    if !["manual", "ours", "theirs", "union", "cat_sort_uniq"].contains(&strategy.as_str()) {
        return Err(usage(
            "notes merge",
            &format!("error: unknown -s/--strategy: {strategy}\n"),
        ));
    }
    let from_ref = match repo.full_ref(from).await? {
        Some(name) => name,
        None => notes_ref(repo, Some(from)),
    };
    let message = format!("Merged notes from {from_ref} into {name}");
    let theirs = match repo.resolve_ref(&from_ref).await? {
        Some(oid) => oid,
        None if !crate::refs::valid_name(&from_ref) => {
            bail!("Failed to resolve remote notes ref '{from_ref}'")
        }
        None if head.is_none() => {
            bail!("Cannot merge empty notes ref ({from_ref}) into empty notes ref ({name})")
        }
        None => return Ok(0),
    };
    let Some(ours) = head else {
        repo.update_ref(name, theirs, Expect::Anything, &format!("notes: {message}"))
            .await?;
        return Ok(0);
    };
    let bases = repo.merge_bases(ours, &[theirs]).await?;
    let base = bases.first().copied();
    let host = repo.host.clone();
    let short = |oid: Oid| oid.hex()[..7].to_string();
    let shown = short(base.unwrap_or(Oid::EMPTY_TREE));
    if loud >= 4 || loud == 3 && bases.len() > 1 {
        host.out(match bases.len() {
            0 => "No merge base found; doing history-less merge\n".to_string(),
            1 => format!("One merge base found ({shown})\n"),
            _ => format!("Multiple merge bases found. Using the first ({shown})\n"),
        })
        .await?;
    }
    if loud >= 4 {
        host.out(format!(
            "Merging remote commit {} into local commit {} with merge-base {shown}\n",
            short(theirs),
            short(ours)
        ))
        .await?;
    }
    if base == Some(theirs) {
        if loud >= 2 {
            host.out("Already up to date.\n").await?;
        }
        return Ok(0);
    }
    if base == Some(ours) {
        if loud >= 2 {
            host.out("Fast-forward\n").await?;
        }
        repo.update_ref(name, theirs, Expect::Anything, &format!("notes: {message}"))
            .await?;
        return Ok(0);
    }
    let (base, _) = load(repo, base).await?;
    let (mut mine, others) = load(repo, Some(ours)).await?;
    let before = mine.clone();
    let (other, _) = load(repo, Some(theirs)).await?;
    let keys: std::collections::BTreeSet<Oid> = base.keys().chain(other.keys()).copied().collect();
    let mut conflicts = Vec::new();
    let work = vfs_join(&repo.git_dir, WORK);
    for key in keys {
        host.tick(1).await?;
        let (b, o, t) = (
            base.get(&key).copied(),
            mine.get(&key).copied(),
            other.get(&key).copied(),
        );
        if t == b || o == t {
            continue;
        }
        let new = if o == b {
            t
        } else if strategy == "manual" {
            if loud >= 2 {
                host.out(format!("Auto-merging notes for {key}\n")).await?;
            }
            if conflicts.is_empty() {
                if !host.list(&work).await?.is_empty() {
                    bail!(
                        "You have not concluded your previous notes merge ({} exists).\nPlease, use 'git notes merge --commit' or 'git notes merge --abort' to commit/abort the previous merge before you start a new notes merge.",
                        repo.show_git_path("NOTES_MERGE_*")
                    );
                }
                host.mkdirs(&work).await?;
            }
            conflicts.push(key);
            let (text, why) = by_hand(repo, [b, o, t], [name, &from_ref]).await?;
            host.write(&vfs_join(&work, key.hex()), &text).await?;
            if loud >= 1 {
                host.out(match why {
                    Conflict::Text(kind) => format!(
                        "CONFLICT ({kind}): Merge conflict in notes for object {key}\n"
                    ),
                    Conflict::Deleted { gone, kept } => format!(
                        "CONFLICT (delete/modify): Notes for object {key} deleted in {gone} and modified in {kept}. Version from {kept} left in tree.\n"
                    ),
                })
                .await?;
            }
            None
        } else {
            if loud >= 2 {
                let how = match strategy.as_str() {
                    "ours" => "Using local",
                    "theirs" => "Using remote",
                    "union" => "Concatenating local and remote",
                    _ => "Concatenating unique lines in local and remote",
                };
                host.out(format!("{how} notes for {key}\n")).await?;
            }
            match (strategy.as_str(), o, t) {
                ("ours", ..) => o,
                ("theirs", ..) => t,
                (_, Some(o), Some(t)) => Some(combined(repo, o, t, &strategy).await?),
                (_, o, t) => o.or(t),
            }
        };
        match new {
            Some(note) => mine.insert(key, note),
            None => mine.remove(&key),
        };
    }
    if loud >= 4 {
        host.out(format!(
            "Merge result: {} unmerged notes and a {} notes tree\n",
            conflicts.len(),
            if mine == before { "clean" } else { "dirty" }
        ))
        .await?;
    }
    if conflicts.is_empty() {
        save(repo, name, &mine, &others, vec![ours, theirs], &message).await?;
        return Ok(0);
    }
    let mut text = format!("{message}\n\nConflicts:\n");
    for key in &conflicts {
        text.push_str(&format!("\t{key}\n"));
    }
    let oid = write(repo, &mine, &others, vec![ours, theirs], &text).await?;
    repo.update_ref(PARTIAL, oid, Expect::Anything, "").await?;
    repo.set_symbolic(TARGET, name, None).await?;
    host.err(format!(
        "Automatic notes merge failed. Fix conflicts in {} and commit the result with 'git notes merge --commit', or abort the merge with 'git notes merge --abort'.\n",
        repo.show_git_path(WORK)
    ))
    .await?;
    Ok(1)
}

/// Where a merge waits for the user: its result so far, the reference that it
/// is for, and the directory with a file for each note to settle.
const PARTIAL: &str = "NOTES_MERGE_PARTIAL";
const TARGET: &str = "NOTES_MERGE_REF";
const WORK: &str = "NOTES_MERGE_WORKTREE";

enum Conflict<'a> {
    Text(&'static str),
    Deleted { gone: &'a str, kept: &'a str },
}

/// What to settle by hand, and why. The notes: base, ours and theirs.
async fn by_hand<'a>(
    repo: &Repo,
    notes: [Option<Oid>; 3],
    names: [&'a str; 2],
) -> Res<(Vec<u8>, Conflict<'a>)> {
    let read = async |oid: Option<Oid>| -> Res<Vec<u8>> {
        Ok(match oid {
            Some(oid) => repo.odb.blob(&oid).await?.data.to_vec(),
            None => Vec::new(),
        })
    };
    let [base, ours, theirs] = notes;
    let (one, two) = (read(ours).await?, read(theirs).await?);
    Ok(match (ours, theirs) {
        (None, _) => (
            two,
            Conflict::Deleted {
                gone: names[0],
                kept: names[1],
            },
        ),
        (_, None) => (
            one,
            Conflict::Deleted {
                gone: names[1],
                kept: names[0],
            },
        ),
        _ => {
            let options = crate::merge::TextOptions {
                style: crate::merge::ConflictStyle::from_config(&repo.config)?,
                ..Default::default()
            };
            let start = read(base).await?;
            let labels = [&base.map_or(String::new(), |b| b.hex()), names[0], names[1]];
            let (text, _) = crate::merge::merge_text(&start, &one, &two, labels, &options);
            let kind = if base.is_some() { "content" } else { "add/add" };
            (text, Conflict::Text(kind))
        }
    })
}

/// `notes merge --commit`: the settled notes join the result.
async fn finish_merge(repo: &Repo) -> Res<()> {
    let Some(partial) = repo.resolve_ref(PARTIAL).await? else {
        bail!("failed to read ref {PARTIAL}");
    };
    let commit = repo.commit(&partial).await?;
    let Some(crate::refs::Target::Symbolic(name)) = repo.ref_target(TARGET).await? else {
        bail!("failed to resolve {TARGET}");
    };
    let (mut notes, others) = load(repo, Some(partial)).await?;
    let work = vfs_join(&repo.git_dir, WORK);
    for entry in repo.host.list(&work).await? {
        repo.host.tick(1).await?;
        if let Some(key) = Oid::parse(&entry.name) {
            let data = repo.host.read(&vfs_join(&work, &entry.name)).await?;
            notes.insert(key, repo.odb.write(Kind::Blob, &data).await?);
        }
    }
    let expect = commit
        .parents
        .first()
        .map_or(Expect::Anything, |p| Expect::Value(*p));
    let message = format!("notes: {}", commit.subject());
    let oid = write(
        repo,
        &notes,
        &others,
        commit.parents.clone(),
        &commit.message,
    )
    .await?;
    repo.update_ref(&name, oid, expect, &message).await
}

async fn end_merge(repo: &Repo) -> Res<i32> {
    for name in [PARTIAL, TARGET] {
        repo.host.remove(&vfs_join(&repo.git_dir, name)).await?;
    }
    let work = vfs_join(&repo.git_dir, WORK);
    for entry in repo.host.list(&work).await? {
        repo.host.remove_all(&vfs_join(&work, &entry.name)).await?;
    }
    Ok(0)
}

/// Notes are only changed below `refs/notes/`.
fn writable(name: &str, what: &str) -> Res<()> {
    if name.starts_with("refs/notes/") {
        return Ok(());
    }
    bail!("refusing to {what} notes in {name} (outside of refs/notes/)")
}
