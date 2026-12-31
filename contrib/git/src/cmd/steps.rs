//! The list of steps of a rebase, and doing them.
//!
//! The list is kept as text, the way it was written, since git shows a line
//! again as the user typed it. Its files in `.git/rebase-merge` are those of
//! git, so that either one can go on with what the other has begun.

use std::collections::BTreeMap;

use bashkit::vfs_join;

use super::commit::{Cleanup, clean_message, comment_char, end_operation};
use super::pick::{
    apply_by, apply_change, conflict_note, drop_files, file, hint, hint_text, in_env, parent_of,
    put_file, record_hooked,
};
use super::stash::unstash;
use crate::error::{GitError, Res};
use crate::hash::Oid;
use crate::index::Index;
use crate::merge::MergeOptions;
use crate::object::{Commit, Ident, Kind, sq};
use crate::pathspec::Pathspec;
use crate::refs::Expect;
use crate::repo::Repo;
use crate::work::Local;

pub(super) const DIR: &str = "rebase-merge";

const ADVICE: &str = "You can fix this with 'git rebase --edit-todo' and then run 'git rebase --continue'.\n\
                      Or you can abort the rebase with 'git rebase --abort'.\n";
const FIX: &str = "error: please fix this using 'git rebase --edit-todo'.\n";
const LABELS: &str = "refs/rewritten/";

pub(super) fn at(name: &str) -> String {
    format!("{DIR}/{name}")
}

pub(super) async fn read(repo: &Repo, name: &str) -> Res<Option<String>> {
    Ok(file(repo, &at(name))
        .await?
        .map(|t| t.trim_end_matches('\n').to_string()))
}

pub(super) async fn read_oid(repo: &Repo, name: &str) -> Res<Option<Oid>> {
    Ok(read(repo, name).await?.and_then(|o| Oid::parse(&o)))
}

pub(super) async fn put(repo: &Repo, name: &str, text: &str) -> Res<()> {
    put_file(repo, &at(name), text).await
}

/// An error that says all there is to say.
pub(super) fn stop(message: impl Into<String>) -> GitError {
    GitError::Exit {
        code: 1,
        message: message.into(),
    }
}

// ---- The list ----

const COMMANDS: [(&str, &str); 13] = [
    ("p", "pick"),
    ("e", "edit"),
    ("r", "reword"),
    ("f", "fixup"),
    ("s", "squash"),
    ("x", "exec"),
    ("b", "break"),
    ("l", "label"),
    ("t", "reset"),
    ("m", "merge"),
    ("u", "update-ref"),
    ("d", "drop"),
    ("", "noop"),
];

/// A line that is no command, and one that cannot be read.
const COMMENT: &str = "#";
const BAD: &str = "?";

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub(super) command: &'static str,
    /// `-C` or `-c` of fixup and merge.
    pub(super) flag: char,
    pub(super) oid: Option<Oid>,
    /// What comes after the commit, as written.
    pub(super) arg: String,
    /// The whole line.
    pub(super) line: String,
}

impl Item {
    pub(super) fn new(command: &'static str, oid: Option<Oid>, arg: &str) -> Self {
        Self {
            command,
            flag: ' ',
            oid,
            arg: arg.into(),
            line: String::new(),
        }
    }

    fn melds(&self) -> bool {
        matches!(self.command, "squash" | "fixup")
    }

    /// Whether it does nothing.
    fn idle(&self) -> bool {
        matches!(self.command, "noop" | "drop" | COMMENT)
    }

    fn picks(&self) -> bool {
        matches!(
            self.command,
            "pick" | "edit" | "reword" | "fixup" | "squash"
        )
    }
}

/// Read a list. Problems come as text beside it.
pub(super) async fn parse(repo: &Repo, text: &str) -> Res<(Vec<Item>, String)> {
    let comment = comment_char(repo);
    let mut items = Vec::new();
    let mut problems = String::new();
    let mut ready = file(repo, &at("done")).await?.is_some();
    for (n, line) in text.lines().enumerate() {
        repo.host.tick(1).await?;
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut item = match parse_line(repo, line, &comment).await? {
            Ok(item) => item,
            Err(why) => {
                problems.push_str(&format!("{why}error: invalid line {}: {line}\n", n + 1));
                Item::new(BAD, None, line)
            }
        };
        item.line = line.into();
        if !ready {
            if item.melds() {
                problems.push_str(&format!(
                    "error: cannot '{}' without a previous commit\n",
                    item.command
                ));
            } else {
                ready = !item.idle();
            }
        }
        items.push(item);
    }
    Ok((items, problems))
}

async fn parse_line(repo: &Repo, line: &str, comment: &str) -> Res<Result<Item, String>> {
    let blanks = [' ', '\t'];
    let line = line.trim_start_matches(blanks);
    let end = line.find([' ', '\t', '\r']).unwrap_or(line.len());
    let (word, rest) = line.split_at(end);
    let known = COMMANDS
        .iter()
        .find(|(nick, name)| word == *name || !nick.is_empty() && word == *nick);
    let Some((_, command)) = known else {
        return Ok(if line.is_empty() || line.starts_with(comment) {
            Ok(Item::new(COMMENT, None, line))
        } else {
            Err(format!("error: invalid command '{word}'\n"))
        });
    };
    let mut arg = rest.trim_start_matches(blanks);
    let mut item = Item::new(command, None, arg);
    match *command {
        "noop" | "break" => {
            return Ok(if arg.is_empty() {
                Ok(item)
            } else {
                // The rest of the text, where upstream only wants the line.
                Err(format!(
                    "error: {command} does not accept arguments: '{arg}\n'\n"
                ))
            });
        }
        _ if rest.is_empty() => {
            return Ok(Err(format!("error: missing arguments for {command}\n")));
        }
        "exec" | "reset" => return Ok(Ok(item)),
        "label" | "update-ref" => {
            let full = crate::refs::valid_name(arg) && arg.contains('/');
            let valid = crate::refs::valid_name(&format!("refs/{arg}")) && !arg.starts_with('/');
            return Ok(if *command == "label" {
                if arg == "#" || !valid {
                    Err(format!("error: '{arg}' is not a valid label\n"))
                } else {
                    Ok(item)
                }
            } else if !valid {
                Err(format!("error: '{arg}' is not a valid refname\n"))
            } else if !full {
                Err(format!(
                    "error: update-ref requires a fully qualified refname e.g. refs/heads/{arg}\n"
                ))
            } else {
                Ok(item)
            });
        }
        "fixup" | "merge" => {
            for flag in ['C', 'c'] {
                if item.flag == ' '
                    && let Some(after) = arg.strip_prefix(&format!("-{flag}"))
                {
                    item.flag = flag;
                    arg = after.trim_start_matches(blanks);
                }
            }
            if *command == "merge" && item.flag == ' ' {
                return Ok(Ok(item));
            }
        }
        _ => {}
    }
    let (name, tail) = arg.split_at(arg.find(blanks).unwrap_or(arg.len()));
    let found = match name {
        "" => None,
        name => repo.try_rev(name).await?,
    };
    let Some(oid) = found else {
        return Ok(Err(format!("error: could not parse '{name}'\n")));
    };
    let Ok(oid) = repo.peel_commit(oid).await else {
        return Ok(Err(format!(
            "error: object {oid} is a {}, not a commit\n",
            repo.odb
                .header(&oid)
                .await?
                .map_or("object".into(), |h| h.0.to_string())
        )));
    };
    item.oid = Some(oid);
    item.arg = tail.trim_start_matches(blanks).into();
    if repo.commit(&oid).await?.parents.len() > 1 {
        let (error, advice) = match *command {
            "merge" | "drop" => return Ok(Ok(item)),
            "fixup" | "squash" => {
                return Ok(Err(
                    "error: cannot squash merge commit into another commit\n".into(),
                ));
            }
            "reword" => (
                command,
                "'reword' does not take a merge commit. If you wanted to\n\
                 replay the merge and reword the commit message, use\n\
                 'merge -c' on the commit",
            ),
            "edit" => (
                command,
                "'edit' does not take a merge commit. If you wanted to\n\
                 replay the merge, use 'merge -C' on the commit, and then\n\
                 'break' to give the control back to you so that you can\n\
                 do 'git commit --amend && git rebase --continue'.",
            ),
            _ => (
                command,
                "'pick' does not take a merge commit. If you wanted to\n\
                 replay the merge, use 'merge -C' on the commit.",
            ),
        };
        return Ok(Err(format!(
            "error: '{error}' does not accept merge commits\n{}",
            hint_text(repo, "rebaseTodoError", advice)
        )));
    }
    Ok(Ok(item))
}

/// Write a list anew, with object names short or in full.
pub(super) async fn to_text(
    repo: &Repo,
    items: &[Item],
    short: bool,
    abbreviate: bool,
) -> Res<String> {
    let mut out = String::new();
    for item in items {
        repo.host.tick(1).await?;
        if matches!(item.command, COMMENT | BAD) {
            out.push_str(&format!("{}\n", item.arg));
            continue;
        }
        let nick = COMMANDS
            .iter()
            .find(|c| c.1 == item.command && !c.0.is_empty());
        out.push_str(match nick {
            Some((nick, _)) if abbreviate => nick,
            _ => item.command,
        });
        if let Some(oid) = item.oid {
            if item.flag != ' ' {
                out.push_str(&format!(" -{}", item.flag));
            }
            let name = match short {
                true => repo.short(&oid).await?,
                false => oid.hex(),
            };
            out.push_str(&format!(" {name}"));
        }
        if !item.arg.is_empty() {
            out.push_str(&format!(" {}", item.arg));
        }
        out.push('\n');
    }
    Ok(out)
}

pub(super) fn count(items: &[Item]) -> usize {
    items.iter().filter(|i| i.command != COMMENT).count()
}

async fn save_todo(repo: &Repo, items: &[Item]) -> Res<()> {
    let text: String = items.iter().map(|i| format!("{}\n", i.line)).collect();
    put(repo, "git-rebase-todo", &text).await
}

fn help_text(repo: &Repo, range: Option<(&str, usize)>) -> String {
    let c = comment_char(repo);
    let last = if strictness(repo).0 == Strict::Error {
        "Do not remove any line. Use 'drop' explicitly to remove a commit."
    } else {
        "If you remove a line here THAT COMMIT WILL BE LOST."
    };
    let mut lines = vec![
        "",
        "Commands:",
        "p, pick <commit> = use commit",
        "r, reword <commit> = use commit, but edit the commit message",
        "e, edit <commit> = use commit, but stop for amending",
        "s, squash <commit> = use commit, but meld into previous commit",
        "f, fixup [-C | -c] <commit> = like \"squash\" but keep only the previous",
        "                   commit's log message, unless -C is used, in which case",
        "                   keep only this commit's message; -c is same as -C but",
        "                   opens the editor",
        "x, exec <command> = run command (the rest of the line) using shell",
        "b, break = stop here (continue rebase later with 'git rebase --continue')",
        "d, drop <commit> = remove commit",
        "l, label <label> = label current HEAD with a name",
        "t, reset <label> = reset HEAD to a label",
        "m, merge [-C <commit> | -c <commit>] <label> [# <oneline>]",
        "        create a merge commit using the original merge commit's",
        "        message (or the oneline, if no original merge commit was",
        "        specified); use -c <commit> to reword the commit message",
        "u, update-ref <ref> = track a placeholder for the <ref> to be updated",
        "                      to this position in the new commits. The <ref> is",
        "                      updated at the end of the rebase",
        "",
        "These lines can be re-ordered; they are executed from top to bottom.",
        "",
        last,
        "",
    ];
    let mut out = String::new();
    match range {
        Some((range, count)) => {
            let s = if count == 1 { "" } else { "s" };
            out.push_str(&format!("\n{c} Rebase {range} ({count} command{s})\n"));
            lines.push("However, if you remove everything, the rebase will be aborted.");
        }
        None => lines.extend([
            "You are editing the todo file of an ongoing interactive rebase.",
            "To continue rebase after editing, run:",
            "    git rebase --continue",
        ]),
    }
    lines.push("");
    for line in lines {
        out.push_str(&if line.is_empty() {
            format!("{c}\n")
        } else {
            format!("{c} {line}\n")
        });
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Strict {
    Ignore,
    Warn,
    Error,
}

/// `rebase.missingCommitsCheck`, and what is wrong with it.
fn strictness(repo: &Repo) -> (Strict, String) {
    match repo.config.get("rebase.missingcommitscheck") {
        None => (Strict::Ignore, String::new()),
        Some(v) if v.eq_ignore_ascii_case("ignore") => (Strict::Ignore, String::new()),
        Some(v) if v.eq_ignore_ascii_case("warn") => (Strict::Warn, String::new()),
        Some(v) if v.eq_ignore_ascii_case("error") => (Strict::Error, String::new()),
        Some(v) => (
            Strict::Ignore,
            format!(
                "warning: unrecognized setting {v} for option rebase.missingCommitsCheck. Ignoring.\n"
            ),
        ),
    }
}

/// Tell of commits that are no longer in the list. True: go no further.
async fn missing(repo: &Repo, old: &[Item], new: &[Item]) -> Res<bool> {
    let (level, warning) = strictness(repo);
    repo.host.err(warning).await?;
    if level == Strict::Ignore {
        return Ok(false);
    }
    let mut seen: std::collections::HashSet<Oid> = new.iter().filter_map(|i| i.oid).collect();
    let mut list = String::new();
    for item in old.iter().rev() {
        if let Some(oid) = item.oid
            && seen.insert(oid)
        {
            list.push_str(&format!(" - {} {}\n", repo.short(&oid).await?, item.arg));
        }
    }
    if list.is_empty() {
        return Ok(false);
    }
    repo.host
        .err(format!(
            "Warning: some commits may have been dropped accidentally.\n\
             Dropped commits (newer to older):\n{list}\
             To avoid this message, use \"drop\" to explicitly remove a commit.\n\n\
             Use 'git config rebase.missingCommitsCheck' to change the level of warnings.\n\
             The possible behaviours are: ignore, warn, error.\n\n{ADVICE}"
        ))
        .await?;
    Ok(level == Strict::Error)
}

async fn missing_from_backup(repo: &Repo, new: &[Item]) -> Res<bool> {
    match file(repo, &at("git-rebase-todo.backup")).await? {
        Some(text) => {
            let (old, _) = parse(repo, &text).await?;
            missing(repo, &old, new).await
        }
        None => Ok(false),
    }
}

/// What came of showing the list to the user.
enum Edited {
    List(Vec<Item>),
    /// Nothing is left of it.
    Empty,
    /// It cannot be used as it is, which has been said.
    Unusable,
}

/// Let the user change the list. `range`: it is a new one.
async fn edit(
    repo: &Repo,
    items: &[Item],
    range: Option<&str>,
    wrong: bool,
    explicit: bool,
) -> Res<Edited> {
    let abbreviate = repo.config.bool("rebase.abbreviatecommands") == Some(true);
    let help = help_text(repo, range.map(|r| (r, count(items))));
    let shown = to_text(repo, items, true, abbreviate).await? + &help;
    put(repo, "git-rebase-todo", &shown).await?;
    let wrong = range.is_none() && (wrong || file(repo, &at("dropped")).await?.is_some());
    if !wrong {
        let text = to_text(repo, items, false, abbreviate).await? + &help;
        put(repo, "git-rebase-todo.backup", &text).await?;
    }
    if explicit {
        let path = vfs_join(&repo.git_dir, at("git-rebase-todo"));
        let given = repo
            .host
            .var_set("GIT_SEQUENCE_EDITOR")
            .or(repo.config.get("sequence.editor"))
            .map(str::to_string);
        match given {
            Some(editor) => {
                let host = repo.host.with_env(&[("GIT_EDITOR", &editor)]);
                host.edit(repo, &path).await?;
            }
            None => repo.host.edit(repo, &path).await?,
        }
    }
    let text = file(repo, &at("git-rebase-todo"))
        .await?
        .unwrap_or_default();
    let text = clean_message(&text, Cleanup::Strip, &comment_char(repo));
    if range.is_some() && text.is_empty() {
        return Ok(Edited::Empty);
    }
    let (new, problems) = parse(repo, &text).await?;
    if !problems.is_empty() {
        repo.host.err(format!("{problems}{ADVICE}")).await?;
        return Ok(Edited::Unusable);
    }
    let gone = match wrong {
        true => missing_from_backup(repo, &new).await?,
        false => missing(repo, items, &new).await?,
    };
    if gone {
        put(repo, "dropped", "").await?;
        return Ok(Edited::Unusable);
    }
    drop_files(repo, &[&at("dropped")]).await?;
    filter_refs(repo, &new).await?;
    Ok(Edited::List(new))
}

pub(super) async fn edit_todo(repo: &mut Repo) -> Res<i32> {
    let text = file(repo, &at("git-rebase-todo"))
        .await?
        .unwrap_or_default();
    let text = clean_message(&text, Cleanup::Strip, &comment_char(repo));
    let (items, problems) = parse(repo, &text).await?;
    repo.host.err(&problems).await?;
    match edit(repo, &items, None, !problems.is_empty(), true).await? {
        Edited::List(items) => {
            let abbreviate = repo.config.bool("rebase.abbreviatecommands") == Some(true);
            let text = to_text(repo, &items, false, abbreviate).await?;
            put(repo, "git-rebase-todo", &text).await?;
            Ok(0)
        }
        _ => Ok(1),
    }
}

// ---- Refs that move along ----

/// The old and the new place of each ref of `--update-refs`.
type Refs = BTreeMap<String, (Oid, Oid)>;

async fn load_refs(repo: &Repo) -> Res<Refs> {
    let text = file(repo, &at("update-refs")).await?.unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    Ok(lines
        .chunks(3)
        .filter_map(|l| match l {
            [name, old, new] => Some((name.to_string(), (Oid::parse(old)?, Oid::parse(new)?))),
            _ => None,
        })
        .collect())
}

async fn save_refs(repo: &Repo, refs: &Refs) -> Res<()> {
    if refs.is_empty() {
        return drop_files(repo, &[&at("update-refs")]).await;
    }
    let text: String = refs
        .iter()
        .map(|(name, (old, new))| format!("{name}\n{old}\n{new}\n"))
        .collect();
    put(repo, "update-refs", &text).await
}

/// Keep the refs that the list still names.
async fn filter_refs(repo: &Repo, items: &[Item]) -> Res<()> {
    let mut refs = load_refs(repo).await?;
    let named: Vec<&str> = items
        .iter()
        .filter(|i| i.command == "update-ref")
        .map(|i| i.arg.as_str())
        .collect();
    refs.retain(|name, (_, new)| *new != Oid::ZERO || named.contains(&name.as_str()));
    for name in named {
        if !refs.contains_key(name) {
            let old = repo.resolve_ref(name).await?.unwrap_or_default();
            refs.insert(name.into(), (old, Oid::ZERO));
        }
    }
    save_refs(repo, &refs).await
}

// ---- Begin ----

/// What a rebase is told to do, beyond the list.
pub(super) struct Start {
    pub(super) onto: Oid,
    pub(super) onto_name: String,
    pub(super) orig: Oid,
    /// The commits, for the head line of the list.
    pub(super) range: String,
    pub(super) explicit: bool,
    pub(super) force: bool,
}

/// Show the list, check out the new base and do the steps. The state is
/// written already.
pub(super) async fn begin(repo: &mut Repo, items: Vec<Item>, start: Start) -> Res<i32> {
    if count(&items) == 0 {
        finish_early(repo).await?;
        return Err(GitError::error(1, "nothing to do"));
    }
    let range = format!("{} onto {}", start.range, repo.short(&start.onto).await?);
    let edited = match edit(repo, &items, Some(&range), false, start.explicit).await {
        Ok(edited) => edited,
        Err(e) => {
            finish_early(repo).await?;
            return Err(e);
        }
    };
    let items = match edited {
        Edited::List(items) => items,
        Edited::Empty => {
            finish_early(repo).await?;
            return Err(GitError::error(1, "nothing to do"));
        }
        Edited::Unusable => {
            checkout_onto(repo, start.onto, &start.onto_name, start.orig).await?;
            return Ok(1);
        }
    };
    let text = to_text(repo, &items, false, false).await?;
    let (mut items, problems) = parse(repo, &text).await?;
    if !problems.is_empty() {
        return Err(stop(problems));
    }
    let total = count(&items);
    let mut onto = start.onto;
    if !start.force {
        // Steps that would only confirm what is there are not taken.
        let mut n = 0;
        while let Some(item) = items.get(n) {
            if !matches!(item.command, "noop" | "drop" | COMMENT) {
                let (Some(oid), "pick") = (item.oid, item.command) else {
                    break;
                };
                if repo.commit(&oid).await?.parents != [onto] {
                    break;
                }
                onto = oid;
            }
            n += 1;
        }
        if n > 0 {
            let done: Vec<Item> = items.drain(..n).collect();
            put(repo, "done", &to_text(repo, &done, false, false).await?).await?;
            put(repo, "msgnum", &format!("{n}\n")).await?;
            if next_melds(&items) {
                note_new(repo, onto, false).await?;
            }
        }
    }
    save_todo(repo, &items).await?;
    checkout_onto(repo, onto, &start.onto_name, start.orig).await?;
    if let Some(trouble) = dirt(repo).await? {
        return Err(stop(trouble));
    }
    put(repo, "end", &format!("{total}\n")).await?;
    run(repo, items).await
}

async fn checkout_onto(repo: &mut Repo, onto: Oid, label: &str, orig: Oid) -> Res<()> {
    let mut index = Index::load(repo).await?;
    let old = repo.head().await?.unwrap_or_default();
    let new = repo.commit(&onto).await?.tree;
    let switched = repo
        .switch_tree(
            &mut index,
            repo.head_tree().await?,
            Some(new),
            Local::Keep,
            "checkout",
        )
        .await;
    if let Err(e) = switched {
        finish_early(repo).await?;
        return Err(match e {
            GitError::Exit { message, .. } => {
                stop(format!("{message}error: could not detach HEAD\n"))
            }
            e => e,
        });
    }
    index.save(repo).await?;
    put_file(repo, "ORIG_HEAD", &format!("{orig}\n")).await?;
    let action = repo
        .host
        .var_set("GIT_REFLOG_ACTION")
        .unwrap_or("rebase")
        .to_string();
    repo.detach_head(onto, &format!("{action} (start): checkout {label}"))
        .await?;
    repo.host
        .hook(repo, "post-checkout", &[&old.hex(), &onto.hex(), "1"])
        .await?;
    Ok(())
}

/// What is not committed, as an error of a rebase.
pub(super) async fn dirt(repo: &Repo) -> Res<Option<String>> {
    let mut index = Index::load(repo).await?;
    let mut out = String::new();
    let changes = repo
        .diff_index_work(&mut index, &Pathspec::default())
        .await?;
    if index.has_conflicts() || !changes.is_empty() {
        out.push_str("error: cannot rebase: You have unstaged changes.\n");
    }
    let staged = repo
        .diff_tree_index(repo.head_tree().await?, &index, &Pathspec::default())
        .await?;
    if !staged.is_empty() || index.entries.iter().any(|e| e.has(crate::index::INTENT)) {
        out.push_str(if out.is_empty() {
            "error: cannot rebase: Your index contains uncommitted changes.\n"
        } else {
            "error: additionally, your index contains uncommitted changes.\n"
        });
    }
    Ok(Some(out).filter(|o| !o.is_empty()))
}

/// Remove the state and bring back the stashed changes.
pub(super) async fn finish_early(repo: &mut Repo) -> Res<()> {
    if let Some(oid) = read_oid(repo, "autostash").await? {
        unstash(repo, oid, true).await?;
    }
    remove_state(repo).await
}

pub(super) async fn remove_state(repo: &Repo) -> Res<()> {
    let labels = file(repo, &at("refs-to-delete")).await?.unwrap_or_default();
    for name in labels.lines().filter(|l| l.starts_with(LABELS)) {
        if repo.resolve_ref(name).await?.is_some() {
            repo.delete_ref(name, Expect::Anything).await?;
        }
    }
    repo.host.remove_all(&vfs_join(&repo.git_dir, DIR)).await
}

// ---- Do the steps ----

struct Flags {
    quiet: bool,
    verbose: bool,
    signoff: bool,
    adate: bool,
    now: bool,
    drop_empty: bool,
    keep_empty: bool,
    reschedule: bool,
    no_ff: bool,
    /// A strategy other than the usual one.
    how: Option<String>,
    strategy: Vec<String>,
    trailers: Vec<String>,
    action: String,
}

impl Flags {
    async fn load(repo: &Repo) -> Res<Self> {
        let has = async |name: &str| -> Res<bool> { Ok(file(repo, &at(name)).await?.is_some()) };
        let list = async |name: &str| -> Res<Vec<String>> {
            Ok(file(repo, &at(name))
                .await?
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect())
        };
        Ok(Self {
            quiet: has("quiet").await?,
            verbose: has("verbose").await?,
            signoff: has("signoff").await?,
            adate: has("cdate_is_adate").await?,
            now: has("ignore_date").await?,
            drop_empty: has("drop_redundant_commits").await?,
            keep_empty: has("keep_redundant_commits").await?,
            reschedule: has("reschedule-failed-exec").await?,
            no_ff: has("no-ff").await?,
            how: read(repo, "strategy")
                .await?
                .filter(|s| !matches!(s.as_str(), "ort" | "recursive")),
            strategy: list("strategy_opts").await?,
            trailers: list("trailer").await?,
            action: repo
                .host
                .var_set("GIT_REFLOG_ACTION")
                .unwrap_or("rebase")
                .to_string(),
        })
    }

    fn people(&self, repo: &Repo, author: &Ident) -> Res<(Ident, Ident)> {
        let (mut author, mut committer) = (author.clone(), repo.ident("committer")?);
        if self.now {
            // The clock, whatever dates the variables give.
            let now = repo.host.now();
            (author.time, author.zone) = (now, crate::date::local_zone(repo, now));
        }
        if self.adate {
            (committer.time, committer.zone) = (author.time, author.zone);
        }
        Ok((author, committer))
    }

    fn reason(&self, what: &str) -> String {
        format!("{} ({what})", self.action)
    }

    /// The variables for a `git commit` that is run for a step.
    async fn env(&self, repo: &Repo, what: &str, author: bool) -> Res<Vec<(String, String)>> {
        let mut out = vec![("GIT_REFLOG_ACTION".to_string(), self.reason(what))];
        let Some(who) = load_author(repo).await? else {
            return Ok(out);
        };
        let date = format!("@{} {}", who.time, crate::object::zone_text(who.zone));
        if author {
            out.push(("GIT_AUTHOR_NAME".into(), who.name));
            out.push(("GIT_AUTHOR_EMAIL".into(), who.email));
            let date = if self.now {
                String::new()
            } else {
                date.clone()
            };
            out.push(("GIT_AUTHOR_DATE".into(), date));
        }
        if self.adate {
            let date = if self.now { String::new() } else { date };
            out.push(("GIT_COMMITTER_DATE".into(), date));
        }
        Ok(out)
    }
}

async fn save_author(repo: &Repo, who: &Ident) -> Res<()> {
    let date = format!("@{} {}", who.time, crate::object::zone_text(who.zone));
    let text = format!(
        "GIT_AUTHOR_NAME={}\nGIT_AUTHOR_EMAIL={}\nGIT_AUTHOR_DATE={}\n",
        sq(&who.name),
        sq(&who.email),
        sq(&date)
    );
    put(repo, "author-script", &text).await
}

async fn load_author(repo: &Repo) -> Res<Option<Ident>> {
    let Some(text) = file(repo, &at("author-script")).await? else {
        return Ok(None);
    };
    let get = |key: &str| {
        let start = text.find(&format!("{key}='"))? + key.len() + 2;
        let rest = &text[start..];
        let mut out = String::new();
        let mut parts = rest.split("'\\''").peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() || part.contains("'\n") {
                out.push_str(part.split('\'').next().unwrap_or(""));
                break;
            }
            out.push_str(part);
            out.push('\'');
        }
        Some(out)
    };
    let (Some(name), Some(email), Some(date)) = (
        get("GIT_AUTHOR_NAME"),
        get("GIT_AUTHOR_EMAIL"),
        get("GIT_AUTHOR_DATE"),
    ) else {
        return Ok(None);
    };
    Ok(Some(Ident::parse(&format!(
        "{name} <{email}> {}",
        date.trim_start_matches('@')
    ))))
}

/// Run `git commit`. With `silent` it is heard of only when it fails.
async fn git_commit(
    repo: &mut Repo,
    env: &[(String, String)],
    args: &[&str],
    silent: bool,
) -> Res<i32> {
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    if silent {
        repo.host.capture_all();
    }
    let done = in_env(repo, &env, async |repo| {
        crate::roomy::roomy(|| super::commit::commit(repo, &args)).await
    })
    .await;
    let (code, mut text) = match done {
        Ok(code) => (code, Vec::new()),
        Err(GitError::Exit { code, message }) => (code, crate::object::bytes(&message)),
        Err(e) => {
            if silent {
                repo.host.end_capture();
            }
            return Err(e);
        }
    };
    if silent {
        let mut held = repo.host.end_capture();
        held.append(&mut text);
        text = held;
    }
    if code != 0 {
        repo.host.err(text).await?;
    }
    Ok(code)
}

/// Note which commit became which one. Those melded into one share it.
async fn note_new(repo: &Repo, old: Oid, last: bool) -> Res<()> {
    let mut waiting = file(repo, &at("rewritten-pending"))
        .await?
        .unwrap_or_default();
    waiting.push_str(&format!("{old}\n"));
    put(repo, "rewritten-pending", &waiting).await?;
    if last {
        flush_new(repo).await?;
    }
    Ok(())
}

async fn flush_new(repo: &Repo) -> Res<()> {
    let Some(waiting) = file(repo, &at("rewritten-pending")).await? else {
        return Ok(());
    };
    let new = repo.head().await?.unwrap_or_default();
    let mut list = file(repo, &at("rewritten-list")).await?.unwrap_or_default();
    for old in waiting.lines() {
        list.push_str(&format!("{old} {new}\n"));
    }
    put(repo, "rewritten-list", &list).await?;
    drop_files(repo, &[&at("rewritten-pending")]).await
}

fn next_melds(items: &[Item]) -> bool {
    items.iter().find(|i| !i.idle()).is_some_and(Item::melds)
}

/// What became of a commit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Picked {
    Done,
    Dropped,
    /// The user has to help.
    Stuck,
}

/// Do the steps, until one needs help.
async fn run(repo: &mut Repo, mut items: Vec<Item>) -> Res<i32> {
    let flags = Flags::load(repo).await?;
    drop_files(
        repo,
        &[
            &at("message"),
            &at("stopped-sha"),
            &at("amend"),
            &at("patch"),
            "MERGE_LABELS",
            "AUTO_MERGE",
            "REBASE_HEAD",
        ],
    )
    .await?;
    let number = async |name: &str| -> Res<Option<usize>> {
        Ok(read(repo, name).await?.and_then(|n| n.parse().ok()))
    };
    let mut n = number("msgnum").await?.unwrap_or(0);
    let mut total = number("end").await?.unwrap_or(n + count(&items));
    let mut done = file(repo, &at("done")).await?.unwrap_or_default();
    while !items.is_empty() {
        repo.host.tick(20).await?;
        let item = items.remove(0);
        save_todo(repo, &items).await?;
        done.push_str(&format!("{}\n", item.line));
        put(repo, "done", &done).await?;
        if item.command != COMMENT {
            n += 1;
            put(repo, "msgnum", &format!("{n}\n")).await?;
            if !flags.quiet {
                let end = if flags.verbose { "\n" } else { "\r" };
                repo.host
                    .err(format!("Rebasing ({n}/{total}){end}"))
                    .await?;
            }
        }
        drop_files(repo, &[&at("author-script"), "MERGE_HEAD"]).await?;
        // Whether a command may have changed the list.
        let mut check = false;
        let result = match item.command {
            "break" => {
                let text = match repo.head().await? {
                    Some(head) => format!(
                        "{} ({})",
                        repo.short(&head).await?,
                        repo.commit(&head).await?.subject()
                    ),
                    None => "HEAD".into(),
                };
                repo.host.err(format!("Stopped at {text}\n")).await?;
                return Ok(0);
            }
            "exec" => {
                check = true;
                let code = exec(repo, &item.arg, &flags).await?;
                if code != 0 && flags.reschedule {
                    Err(stop(""))
                } else {
                    Ok(code)
                }
            }
            "label" => label(repo, &item.arg).await.map(|()| 0),
            "reset" => reset(repo, &item.arg, &flags).await.map(|()| 0),
            "merge" => {
                let mut message = None;
                let merged = merge(repo, &item, &flags, &mut message, &mut check).await;
                if let (Ok(_), Some(oid)) = (&merged, item.oid) {
                    note_new(repo, oid, !next_melds(&items)).await?;
                }
                if let Ok(code @ 1..) = merged {
                    let oid = item.oid;
                    stopped(repo, oid, message.as_deref(), &item.arg, Some(false)).await?;
                    return Ok(code);
                }
                merged
            }
            "update-ref" => {
                let mut refs = load_refs(repo).await?;
                if let Some(entry) = refs.get_mut(&item.arg) {
                    entry.1 = repo.head().await?.unwrap_or_default();
                }
                save_refs(repo, &refs).await.map(|()| 0)
            }
            _ if item.picks() => match step(repo, &item, &items, &flags, &mut check).await {
                Ok(Some(code)) => return Ok(code),
                Ok(None) => Ok(0),
                Err(e) => Err(e),
            },
            _ => Ok(0),
        };
        match result {
            Ok(0) => {}
            Ok(code) => return Ok(code),
            Err(GitError::Exit { message, .. }) => {
                // The step is still to be done.
                let line = item.line.clone();
                let oid = item.oid;
                items.insert(0, item);
                save_todo(repo, &items).await?;
                repo.host
                    .err(format!(
                        "{message}hint: Could not execute the todo command\nhint:\nhint:     {line}\nhint:\nhint: It has been rescheduled; To edit the command before continuing, please\nhint: edit the todo list first:\nhint:\nhint:     git rebase --edit-todo\nhint:     git rebase --continue\n"
                    ))
                    .await?;
                if let Some(oid) = oid {
                    put_file(repo, "REBASE_HEAD", &format!("{oid}\n")).await?;
                }
                return Ok(1);
            }
            Err(e) => return Err(e),
        }
        if check {
            let text = file(repo, &at("git-rebase-todo"))
                .await?
                .unwrap_or_default();
            let old: String = items.iter().map(|i| format!("{}\n", i.line)).collect();
            if text != old {
                items = populate(repo).await?;
                n = number_of(&done, repo).await?;
                total = n + count(&items);
            }
        }
    }
    finish(repo, &flags).await
}

async fn number_of(done: &str, repo: &Repo) -> Res<usize> {
    Ok(count(&parse(repo, done).await?.0))
}

/// Read the list of what is still to do, and count.
async fn populate(repo: &Repo) -> Res<Vec<Item>> {
    let text = file(repo, &at("git-rebase-todo"))
        .await?
        .unwrap_or_default();
    let (items, problems) = parse(repo, &text).await?;
    if !problems.is_empty() {
        return Err(stop(format!("{problems}{FIX}")));
    }
    let done = file(repo, &at("done")).await?;
    if items.is_empty() && done.is_none() {
        return Err(GitError::error(1, "no commits parsed."));
    }
    let n = number_of(&done.unwrap_or_default(), repo).await?;
    put(repo, "end", &format!("{}\n", n + count(&items))).await?;
    Ok(items)
}

/// The end: move the branch, and all that goes with it.
async fn finish(repo: &mut Repo, flags: &Flags) -> Res<i32> {
    let name = read(repo, "head-name").await?.unwrap_or_default();
    let head = repo.head().await?.unwrap_or_default();
    let onto = read(repo, "onto").await?.unwrap_or_default();
    let orig = read_oid(repo, "orig-head").await?;
    if name.starts_with("refs/") {
        let reason = format!("{}: {name} onto {onto}", flags.reason("finish"));
        let expect = orig.map_or(Expect::Anything, Expect::Value);
        repo.update_ref(&name, head, expect, &reason).await?;
        let reason = format!("{}: returning to {name}", flags.reason("finish"));
        repo.set_symbolic("HEAD", &name, Some(&reason)).await?;
    }
    if flags.verbose
        && let Some(orig) = orig
    {
        let args = ["--stat".to_string(), orig.hex(), head.hex()];
        crate::roomy::roomy(|| super::diffs::diff_tree(repo, &args)).await?;
    }
    flush_new(repo).await?;
    let list = file(repo, &at("rewritten-list")).await?.unwrap_or_default();
    let pairs: Vec<(Oid, Oid)> = list
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter_map(|(a, b)| Some((Oid::parse(a)?, Oid::parse(b)?)))
        .collect();
    if !pairs.is_empty() {
        super::notes::rewritten(repo, "rebase", &pairs).await?;
    }
    if let Some(oid) = read_oid(repo, "autostash").await? {
        unstash(repo, oid, true).await?;
    }
    if !flags.quiet {
        repo.host
            .err(format!("Successfully rebased and updated {name}.\n"))
            .await?;
    }
    let (mut updated, mut left) = (String::new(), String::new());
    for (name, (old, new)) in load_refs(repo).await? {
        let expect = match old {
            Oid::ZERO => Expect::Missing,
            old => Expect::Value(old),
        };
        let moved = match new {
            Oid::ZERO => repo.delete_ref(&name, expect).await.map(|_| ()),
            new => {
                repo.update_ref(&name, new, expect, "rewritten during rebase")
                    .await
            }
        };
        match moved {
            Ok(()) => updated.push_str(&format!("\t{name}\n")),
            Err(GitError::Exit { message, .. }) => {
                repo.host
                    .err(message.replacen("fatal: ", "error: ", 1))
                    .await?;
                left.push_str(&format!("\t{name}\n"));
            }
            Err(e) => return Err(e),
        }
    }
    if !flags.quiet && !(updated.is_empty() && left.is_empty()) {
        let mut text = format!("Updated the following refs with --update-refs:\n{updated}");
        if !left.is_empty() {
            text.push_str(&format!(
                "Failed to update the following refs with --update-refs:\n{left}"
            ));
        }
        repo.host.err(text).await?;
    }
    if !left.is_empty() {
        return Ok(1);
    }
    remove_state(repo).await?;
    Ok(0)
}

async fn exec(repo: &mut Repo, command: &str, flags: &Flags) -> Res<i32> {
    if !flags.quiet {
        repo.host.err(format!("Executing: {command}\n")).await?;
    }
    let top = repo.top()?.to_path_buf();
    let Some(done) = repo
        .host
        .shell(
            "sh",
            vec!["-c".into(), command.into()],
            Vec::new(),
            &top,
            false,
        )
        .await?
    else {
        return Err(GitError::fatal("commands cannot run here"));
    };
    let dirt = dirt(repo).await?;
    repo.host.err(dirt.as_deref().unwrap_or("")).await?;
    let help = "You can fix the problem, and then run\n\n  git rebase --continue\n\n\n";
    if done.exit_code != 0 {
        let more = match dirt {
            Some(_) => "and made changes to the index and/or the working tree.\n",
            None => "",
        };
        repo.host
            .err(format!(
                "warning: execution failed: {command}\n{more}{help}"
            ))
            .await?;
        return Ok(1);
    }
    if dirt.is_some() {
        repo.host
            .err(format!(
                "warning: execution succeeded: {command}\nbut left changes to the index and/or the working tree.\nCommit or stash your changes, and then run\n\n  git rebase --continue\n\n\n"
            ))
            .await?;
        return Ok(1);
    }
    Ok(0)
}

// ---- Labels and merges ----

async fn label(repo: &Repo, name: &str) -> Res<()> {
    let Some(head) = repo.head().await? else {
        return Err(GitError::error(1, "could not read HEAD"));
    };
    let full = format!("{LABELS}{name}");
    let reason = format!("rebase (label) '{name}'");
    repo.update_ref(&full, head, Expect::Anything, &reason)
        .await?;
    let known = file(repo, &at("refs-to-delete")).await?.unwrap_or_default();
    put(repo, "refs-to-delete", &format!("{known}{full}\n")).await
}

async fn look_up(repo: &Repo, name: &str) -> Res<(Oid, String)> {
    let full = format!("{LABELS}{name}");
    if crate::refs::valid_name(&full)
        && let Some(oid) = repo.resolve_ref(&full).await?
    {
        return Ok((oid, full));
    }
    match repo.try_rev(name).await? {
        Some(oid) => Ok((repo.peel_commit(oid).await?, name.into())),
        None => Err(GitError::error(1, format!("could not resolve '{name}'"))),
    }
}

async fn reset(repo: &Repo, name: &str, flags: &Flags) -> Res<()> {
    let (oid, name) = if name == "[new root]" {
        let oid = match read_oid(repo, "squash-onto").await? {
            Some(oid) => oid,
            None => {
                let oid = fake_root(repo).await?;
                put(repo, "squash-onto", &oid.hex()).await?;
                oid
            }
        };
        (oid, name)
    } else {
        let name = name.split_whitespace().next().unwrap_or("");
        (look_up(repo, name).await?.0, name)
    };
    let mut index = Index::load(repo).await?;
    repo.switch_tree(
        &mut index,
        repo.head_tree().await?,
        Some(repo.commit(&oid).await?.tree),
        Local::Keep,
        "reset",
    )
    .await?;
    index.save(repo).await?;
    repo.detach_head(oid, &format!("{}: '{name}'", flags.reason("reset")))
        .await
}

/// An empty commit in place of a root, gone with the first pick.
pub(super) async fn fake_root(repo: &Repo) -> Res<Oid> {
    let tree = repo.odb.write(Kind::Tree, b"").await?;
    let commit = Commit {
        tree,
        parents: Vec::new(),
        author: repo.ident("author")?,
        committer: repo.ident("committer")?,
        extra: Vec::new(),
        message: String::new(),
    };
    repo.write_commit(&commit).await
}

/// Move to a commit without making one.
async fn forward(repo: &Repo, to: Oid) -> Res<()> {
    let mut index = Index::load(repo).await?;
    repo.switch_tree(
        &mut index,
        repo.head_tree().await?,
        Some(repo.commit(&to).await?.tree),
        Local::Keep,
        "merge",
    )
    .await?;
    index.save(repo).await?;
    repo.update_ref("HEAD", to, Expect::Anything, "rebase: fast-forward")
        .await
}

/// Merge labels or commits. 1: there are conflicts.
async fn merge(
    repo: &mut Repo,
    item: &Item,
    flags: &Flags,
    message: &mut Option<String>,
    check: &mut bool,
) -> Res<i32> {
    let Some(head) = repo.head().await? else {
        return Err(GitError::error(
            1,
            "cannot merge without a current revision",
        ));
    };
    let mut heads = Vec::new();
    let mut named = String::new();
    let mut oneline = None;
    let mut rest = item.arg.trim_start();
    while !rest.is_empty() {
        let (word, tail) = rest
            .split_once(|c: char| c.is_ascii_whitespace())
            .unwrap_or((rest, ""));
        if word == "#" {
            oneline = Some(tail.trim_start()).filter(|t| !t.is_empty());
            break;
        }
        let found = look_up(repo, word).await.map_err(|e| match e {
            GitError::Exit { message, .. } => {
                stop(format!("{message}error: unable to parse '{word}'\n"))
            }
            e => e,
        })?;
        heads.push(found);
        named = item.arg[..item.arg.len() - tail.len()].trim_end().into();
        rest = tail.trim_start();
    }
    let Some((other, other_name)) = heads.last().cloned() else {
        return Err(GitError::error(
            1,
            format!("nothing to merge: '{}'", item.arg),
        ));
    };
    if read_oid(repo, "squash-onto").await? == Some(head) {
        if heads.len() > 1 {
            return Err(GitError::error(
                1,
                "octopus merge cannot be executed on top of a [new root]",
            ));
        }
        forward(repo, other).await?;
        return Ok(0);
    }
    let reworded = item.flag != 'C';
    let commit = match item.oid {
        Some(oid) => Some(repo.commit(&oid).await?),
        None => None,
    };
    let fast = !flags.no_ff
        && commit.as_ref().is_some_and(|c| {
            c.parents.first() == Some(&head) && c.parents[1..].iter().eq(heads.iter().map(|h| &h.0))
        });
    let path = vfs_join(&repo.git_dir, "MERGE_MSG").display().to_string();
    if fast && let Some(oid) = item.oid {
        forward(repo, oid).await?;
    } else {
        let text = match &commit {
            Some(commit) => {
                save_author(repo, &commit.author).await?;
                commit.message.clone()
            }
            None => {
                save_author(repo, &repo.ident("author")?).await?;
                let s = if heads.len() > 1 { "es" } else { "" };
                oneline.map_or(format!("Merge branch{s} '{named}'"), str::to_string)
            }
        };
        put_file(repo, "MERGE_MSG", &text).await?;
        *message = Some(text);
        let how = flags
            .how
            .as_deref()
            .or((!flags.strategy.is_empty()).then_some("ort"));
        if how.is_some() || heads.len() > 1 {
            let mut args = vec!["-s".to_string(), how.unwrap_or("octopus").into()];
            if how.is_some() {
                args.extend(flags.strategy.iter().map(|o| format!("-X{o}")));
            }
            args.push(if reworded { "--edit" } else { "--no-edit" }.into());
            args.extend(["--no-ff", "--no-log", "--no-stat", "-F", &path].map(str::to_string));
            args.extend(heads.iter().map(|h| h.0.hex()));
            let mut env = flags.env(repo, "merge", true).await?;
            env.remove(0);
            let env: Vec<(&str, &str)> =
                env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            drop_files(repo, &["CHERRY_PICK_HEAD"]).await?;
            return in_env(repo, &env, async |repo| {
                crate::roomy::roomy(|| super::merging::merge(repo, &args)).await
            })
            .await;
        }
        if repo.is_ancestor(other, head).await? {
            return Ok(0);
        }
        put_file(repo, "MERGE_HEAD", &other.hex()).await?;
        put_file(repo, "MERGE_MODE", "no-ff").await?;
        let options = MergeOptions::from_config(repo, ["base", "HEAD", &other_name])?;
        let merged = repo.merge_commits(head, other, &options).await?;
        let mut index = Index::load(repo).await?;
        let tree = repo.commit(&head).await?.tree;
        let put = super::pick::put_merged(repo, &mut index, tree, &merged, "merge").await;
        if let Err(GitError::Exit { message, .. }) = put {
            drop_files(repo, &["MERGE_MSG"]).await?;
            return Err(stop(format!(
                "{message}error: could not even attempt to merge '{named}'\n"
            )));
        }
        put?;
        index.save(repo).await?;
        if !merged.conflicts.is_empty() {
            for message in &merged.messages {
                repo.host.out(format!("{message}\n")).await?;
            }
            return Ok(1);
        }
        let env = flags.env(repo, "merge", true).await?;
        let mut args = vec!["-n", "-F", &path];
        if !(flags.signoff) {
            args.push("--cleanup=verbatim");
        }
        args.push("--allow-empty-message");
        if git_commit(repo, &env, &args, true).await? != 0 {
            return Ok(1);
        }
    }
    if reworded {
        *check = true;
        let env = flags.env(repo, "merge", false).await?;
        let code = git_commit(repo, &env, &["--amend", "-e"], false).await?;
        return Ok(i32::from(code != 0));
    }
    Ok(0)
}

// ---- Commits ----

/// Pick one commit and see to what the command wants besides. A code ends
/// the run for now.
async fn step(
    repo: &mut Repo,
    item: &Item,
    items: &[Item],
    flags: &Flags,
    check: &mut bool,
) -> Res<Option<i32>> {
    let oid = item.oid.unwrap_or_default();
    let mut message = None;
    let picked = pick(repo, item, !next_melds(items), flags, &mut message, check).await?;
    if item.command == "edit" {
        if picked != Picked::Stuck {
            repo.host
                .err(format!(
                    "Stopped at {}...  {}\n",
                    repo.short(&oid).await?,
                    item.arg
                ))
                .await?;
        }
        let amend = match picked {
            Picked::Done => Some(true),
            Picked::Dropped => None,
            Picked::Stuck => Some(false),
        };
        stopped(repo, Some(oid), message.as_deref(), &item.arg, amend).await?;
        return Ok(Some(i32::from(picked == Picked::Stuck)));
    }
    match picked {
        Picked::Done => note_new(repo, oid, !next_melds(items)).await?,
        Picked::Dropped if item.melds() && !next_melds(items) => flush_new(repo).await?,
        Picked::Dropped => {}
        Picked::Stuck => {
            let mut amend = false;
            if item.melds() {
                let text = file(repo, &at("message-squash")).await?.unwrap_or_default();
                put(repo, "message", &text).await?;
                put_file(repo, "MERGE_MSG", &text).await?;
                amend = true;
            } else if item.command == "reword" {
                let head = repo.head().await?;
                amend = head == Some(oid)
                    || head.is_some() && read_oid(repo, "squash-onto").await? == head;
            }
            stopped(repo, Some(oid), message.as_deref(), &item.arg, Some(amend)).await?;
            return Ok(Some(1));
        }
    }
    Ok(None)
}

/// Leave word of where the rebase stopped. `amend`: what comes next goes
/// into the last commit; `None`: say nothing.
async fn stopped(
    repo: &mut Repo,
    oid: Option<Oid>,
    message: Option<&str>,
    arg: &str,
    amend: Option<bool>,
) -> Res<()> {
    let known = file(repo, &at("message")).await?.is_some();
    if let Some(message) = message
        && !known
    {
        put(repo, "message", message).await?;
    }
    if let Some(oid) = oid {
        put(repo, "stopped-sha", &format!("{oid}\n")).await?;
        put_file(repo, "REBASE_HEAD", &format!("{oid}\n")).await?;
        repo.host.capture();
        let args = ["-p".to_string(), "--no-commit-id".into(), oid.hex()];
        let shown = crate::roomy::roomy(|| super::diffs::diff_tree(repo, &args)).await;
        let patch = repo.host.end_capture();
        shown?;
        let path = vfs_join(&repo.git_dir, at("patch"));
        repo.host.write(&path, &patch).await?;
        if !known && message.is_none() {
            let mut text = repo.commit(&oid).await?.message;
            if !text.ends_with('\n') {
                text.push('\n');
            }
            put(repo, "message", &text).await?;
        }
    }
    let text = match (amend, oid) {
        (Some(true), _) => {
            let head = repo.head().await?.unwrap_or_default();
            put(repo, "amend", &format!("{head}\n")).await?;
            "You can amend the commit now, with\n\n  git commit --amend \n\nOnce you are satisfied with your changes, run\n\n  git rebase --continue\n".to_string()
        }
        (None, _) => String::new(),
        (_, Some(oid)) => format!("Could not apply {}... {arg}\n", repo.short(&oid).await?),
        (_, None) => format!("Could not merge {arg}\n"),
    };
    repo.host.err(text).await
}

/// Bring the texts of a chain of squashes up to date.
async fn meld_messages(repo: &Repo, item: &Item, commit: &Commit, flags: &Flags) -> Res<()> {
    let c = comment_char(repo);
    let chain = file(repo, &at("current-fixups")).await?.unwrap_or_default();
    let count = chain.lines().count();
    let squashed = item.command == "squash" || chain.lines().any(|l| l.starts_with("squash"));
    let replaces = item.command == "fixup" && item.flag != ' ';
    let comment = |text: &str| -> String {
        text.lines()
            .map(|l| match l {
                "" => format!("{c}\n"),
                l if l.starts_with('\t') => format!("{c}{l}\n"),
                l => format!("{c} {l}\n"),
            })
            .collect()
    };
    let mut text = if count > 0 {
        let old = file(repo, &at("message-squash")).await?.unwrap_or_default();
        let body = match old.starts_with(&c) {
            true => old.find('\n').map_or("", |n| &old[n..]),
            false => &old,
        };
        let text = format!("{c} This is a combination of {} commits.{body}", count + 2);
        match replaces && !squashed {
            true => skip_messages(&text, &c, &comment),
            false => text,
        }
    } else {
        let Some(head) = repo.head().await? else {
            return Err(GitError::error(1, "need a HEAD to fixup"));
        };
        let old = repo.commit(&head).await?.message;
        if !replaces && item.command == "fixup" {
            put(repo, "message-fixup", &old).await?;
        }
        let (title, old) = match replaces {
            true => ("The 1st commit message will be skipped:", comment(&old)),
            false => ("This is the 1st commit message:", old),
        };
        format!("{c} This is a combination of 2 commits.\n{c} {title}\n\n{old}")
    };
    let n = count + 2;
    if item.command == "squash" || replaces {
        text.push_str(&format!("\n{c} This is the commit message #{n}:\n\n"));
        let subject = commit.subject();
        let marked = subject.starts_with("amend!")
            || squashed && (subject.starts_with("squash!") || subject.starts_with("fixup!"));
        let mut body = commit.message.as_str();
        if marked {
            // The title only says where it belongs.
            let end = body.find("\n\n").map_or(body.len(), |n| n + 1);
            text.push_str(&comment(&body[..end]));
            body = &body[end..];
        }
        if replaces && !squashed {
            let mut body = body.to_string();
            if flags.signoff {
                let who = repo.ident("committer")?.person();
                body = crate::trailer::sign(repo, &body, &format!("Signed-off-by: {who}"), false)?;
            }
            if !flags.trailers.is_empty() {
                body = crate::trailer::add(repo, &body, &flags.trailers).await?;
            }
            text.push_str(&body);
            let alone = file(repo, &at("message-fixup")).await?.is_some()
                || file(repo, &at("message-squash")).await?.is_none();
            if item.flag == 'C' && alone {
                put(repo, "message-fixup", body.trim_start_matches('\n')).await?;
            } else {
                drop_files(repo, &[&at("message-fixup")]).await?;
            }
        } else {
            text.push_str(body);
            drop_files(repo, &[&at("message-fixup")]).await?;
        }
    } else {
        text.push_str(&format!(
            "\n{c} The commit message #{n} will be skipped:\n\n{}",
            comment(&commit.message)
        ));
    }
    put(repo, "message-squash", &text).await?;
    let flag = match (replaces, item.flag) {
        (true, 'c') => " -c",
        _ => "",
    };
    let before = if count > 0 {
        format!("{chain}\n")
    } else {
        String::new()
    };
    let line = format!("{}{flag} {}", item.command, item.oid.unwrap_or_default());
    put(repo, "current-fixups", &format!("{before}{line}")).await
}

/// Comment out the messages that a `fixup -C` replaces.
fn skip_messages(text: &str, c: &str, comment: &dyn Fn(&str) -> String) -> String {
    let title = |n: usize| match n {
        1 => (
            format!("{c} This is the 1st commit message:\n"),
            format!("{c} The 1st commit message will be skipped:\n"),
        ),
        n => (
            format!("{c} This is the commit message #{n}:\n"),
            format!("{c} The commit message #{n} will be skipped:\n"),
        ),
    };
    let mut out = String::new();
    let mut n = 1;
    let mut part = String::new();
    // Whether the message that is being read is to be commented out.
    let mut skipping = false;
    let flush = |part: &mut String, skipping: bool, more: bool, out: &mut String| {
        let blank = more && part.ends_with("\n\n");
        if blank {
            part.pop();
        }
        out.push_str(&match skipping {
            true => {
                let own: usize = part
                    .split_inclusive('\n')
                    .take_while(|l| l.starts_with(c))
                    .map(str::len)
                    .sum();
                format!("{}{}", &part[..own], comment(&part[own..]))
            }
            false => part.clone(),
        });
        if blank {
            out.push('\n');
        }
        part.clear();
    };
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let (used, skipped) = title(n);
        if line == used {
            flush(&mut part, skipping, true, &mut out);
            out.push_str(&skipped);
            if lines.peek() == Some(&"\n") {
                out.push('\n');
                lines.next();
            }
            skipping = true;
            n += 1;
        } else if line == skipped {
            flush(&mut part, skipping, true, &mut out);
            part.push_str(line);
            skipping = false;
            n += 1;
        } else {
            part.push_str(line);
        }
    }
    flush(&mut part, skipping, false, &mut out);
    out
}

/// Pick one commit. `message`: the text for a commit that the user makes.
async fn pick(
    repo: &mut Repo,
    item: &Item,
    last: bool,
    flags: &Flags,
    message: &mut Option<String>,
    check: &mut bool,
) -> Res<Picked> {
    let oid = item.oid.unwrap_or_default();
    let commit = repo.commit(&oid).await?;
    let Some(head) = repo.head().await? else {
        return Err(GitError::error(1, "cannot read HEAD"));
    };
    let head_commit = repo.commit(&head).await?;
    let on_fake = read_oid(repo, "squash-onto").await? == Some(head);
    let meld = item.melds();
    if on_fake && meld {
        return Err(GitError::error(1, "cannot fixup root commit"));
    }
    let mut index = Index::load(repo).await?;
    if index.has_conflicts()
        || !repo
            .diff_tree_index(Some(head_commit.tree), &index, &Pathspec::default())
            .await?
            .is_empty()
    {
        let mut text = "error: your local changes would be overwritten by rebase.\n".to_string();
        if repo.config.bool("advice.commitbeforemerge") != Some(false) {
            text.push_str("hint: commit your changes or stash them to proceed.\n");
        }
        return Err(stop(text));
    }
    let parent = parent_of(repo, oid, &commit, 0).await?;
    if !meld && !flags.no_ff && (parent == Some(head) || parent.is_none() && on_fake) {
        // It is there already.
        save_author(repo, &commit.author).await?;
        forward(repo, oid).await?;
        return match item.command {
            "reword" => reword(repo, flags, check).await,
            _ => Ok(Picked::Done),
        };
    }
    let mut text = commit.message.clone();
    if meld {
        meld_messages(repo, item, &commit, flags).await?;
    } else {
        if flags.signoff {
            let who = repo.ident("committer")?.person();
            text = crate::trailer::sign(repo, &text, &format!("Signed-off-by: {who}"), false)?;
        }
        if !flags.trailers.is_empty() {
            text = crate::trailer::add(repo, &text, &flags.trailers).await?;
        }
    }
    *message = Some(text.clone());
    save_author(repo, &commit.author).await?;
    let (strategy, how) = (&flags.strategy, flags.how.as_deref());
    let merged = match how {
        Some(how) => apply_by(repo, &mut index, how, &commit, parent).await?,
        None => Some(
            apply_change(
                repo, &mut index, oid, &commit, parent, false, strategy, "merge", true,
            )
            .await?,
        ),
    };
    let note = match &merged {
        Some(merged) if how.is_none() && !merged.conflicts.is_empty() => {
            conflict_note(repo, merged)
        }
        _ => String::new(),
    };
    text.push_str(&note);
    *message = Some(text.clone());
    put_file(repo, "MERGE_MSG", &text).await?;
    if !meld {
        put_file(repo, "CHERRY_PICK_HEAD", &format!("{oid}\n")).await?;
    }
    let Some(merged) = merged.filter(|m| m.conflicts.is_empty()) else {
        repo.host
            .err(format!(
                "error: could not apply {}... {}\n",
                repo.short(&oid).await?,
                commit.subject()
            ))
            .await?;
        hint(
            repo,
            "mergeConflict",
            "Resolve all conflicts manually, mark them as resolved with\n\"git add/rm <conflicted_files>\", then run \"git rebase --continue\".\n\
             You can instead skip this commit: run \"git rebase --skip\".\nTo abort and get back to the state before \"git rebase\", run \"git rebase --abort\".",
        )
        .await?;
        // Git takes the note away again, as its place is taken by its own.
        drop_files(repo, &["CHERRY_PICK_HEAD"]).await?;
        return Ok(Picked::Stuck);
    };
    let base_tree = match on_fake {
        true => repo.odb.write(Kind::Tree, b"").await?,
        false => head_commit.tree,
    };
    let mut allow = false;
    if merged.tree == base_tree {
        let old = match parent {
            Some(parent) => repo.commit(&parent).await?.tree,
            None => repo.odb.write(Kind::Tree, b"").await?,
        };
        allow = old == commit.tree || flags.keep_empty;
        if !allow && flags.drop_empty {
            drop_files(repo, &["CHERRY_PICK_HEAD", "MERGE_MSG", "AUTO_MERGE"]).await?;
            repo.host
                .err(format!(
                    "dropping {oid} {} -- patch contents already upstream\n",
                    commit.subject()
                ))
                .await?;
            if meld && last {
                end_chain(repo).await?;
            }
            return Ok(Picked::Dropped);
        }
    }
    let reason = flags.reason(item.command);
    let code = if meld {
        meld_commit(repo, item, merged.tree, last, allow, flags, check).await?
    } else if merged.tree == base_tree && !allow {
        // Git leaves it to `git commit` to say what is wrong.
        put_file(repo, "REBASE_HEAD", &format!("{oid}\n")).await?;
        let path = vfs_join(&repo.git_dir, "MERGE_MSG").display().to_string();
        let env = flags.env(repo, item.command, true).await?;
        let args = [
            "-n",
            "-F",
            &path,
            "--cleanup=verbatim",
            "--allow-empty-message",
        ];
        git_commit(repo, &env, &args, true).await?
    } else {
        let (author, committer) = flags.people(repo, &commit.author)?;
        let c = comment_char(repo);
        let clean = |t: &str| match flags.signoff {
            true => clean_message(t, Cleanup::Whitespace, &c),
            false => t.to_string(),
        };
        let parents = if on_fake { Vec::new() } else { vec![head] };
        record_hooked(
            repo,
            merged.tree,
            parents,
            [author, committer],
            clean(&text),
            &reason,
            clean,
        )
        .await?;
        drop_files(repo, &["CHERRY_PICK_HEAD", "MERGE_MSG"]).await?;
        0
    };
    if code != 0 {
        return Ok(Picked::Stuck);
    }
    if item.command == "reword" {
        return reword(repo, flags, check).await;
    }
    if meld && last {
        end_chain(repo).await?;
    }
    Ok(Picked::Done)
}

async fn reword(repo: &mut Repo, flags: &Flags, check: &mut bool) -> Res<Picked> {
    *check = true;
    let env = flags.env(repo, "reword", false).await?;
    let code = git_commit(repo, &env, &["--amend", "-e", "--allow-empty"], false).await?;
    Ok(if code == 0 {
        Picked::Done
    } else {
        Picked::Stuck
    })
}

async fn end_chain(repo: &Repo) -> Res<()> {
    drop_files(
        repo,
        &[
            &at("message-squash"),
            &at("message-fixup"),
            &at("current-fixups"),
        ],
    )
    .await
}

/// Put the change into the commit that is there.
async fn meld_commit(
    repo: &mut Repo,
    item: &Item,
    tree: Oid,
    last: bool,
    allow: bool,
    flags: &Flags,
    check: &mut bool,
) -> Res<i32> {
    let head = repo.head().await?.unwrap_or_default();
    let base = repo.commit(&head).await?;
    let alone = file(repo, &at("message-fixup")).await?;
    if last && alone.is_none() {
        // The user has the last word on the text.
        *check = true;
        let text = file(repo, &at("message-squash")).await?.unwrap_or_default();
        put_file(repo, "SQUASH_MSG", &text).await?;
        put_file(repo, "MERGE_MSG", &text).await?;
        let path = vfs_join(&repo.git_dir, "SQUASH_MSG").display().to_string();
        let mut args = vec!["-n", "--amend", "-F", &path, "-e"];
        if allow {
            args.push("--allow-empty");
        }
        // Whoever wrote the first commit stays its author.
        save_author(repo, &base.author).await?;
        let env = flags.env(repo, item.command, true).await?;
        return git_commit(repo, &env, &args, false).await;
    }
    let (name, text) = match alone.filter(|_| last) {
        Some(text) => ("message-fixup", text),
        None => (
            "message-squash",
            file(repo, &at("message-squash")).await?.unwrap_or_default(),
        ),
    };
    let old = match base.parents.first() {
        Some(parent) => repo.commit(parent).await?.tree,
        None => repo.odb.write(Kind::Tree, b"").await?,
    };
    if tree == old && !allow {
        let path = vfs_join(&repo.git_dir, at(name)).display().to_string();
        let env = flags.env(repo, item.command, true).await?;
        let args = [
            "-n",
            "--amend",
            "-F",
            &path,
            "--cleanup=verbatim",
            "--allow-empty-message",
        ];
        return git_commit(repo, &env, &args, true).await;
    }
    let (author, committer) = flags.people(repo, &base.author)?;
    let c = comment_char(repo);
    let clean = |t: &str| match flags.signoff {
        true => clean_message(t, Cleanup::Whitespace, &c),
        false => t.to_string(),
    };
    let reason = flags.reason(item.command);
    let (new, _) = record_hooked(
        repo,
        tree,
        base.parents,
        [author, committer],
        clean(&text),
        &reason,
        clean,
    )
    .await?;
    drop_files(repo, &["CHERRY_PICK_HEAD", "MERGE_MSG"]).await?;
    super::notes::rewritten(repo, "amend", &[(head, new)]).await?;
    Ok(0)
}

// ---- Go on ----

pub(super) async fn resume(repo: &mut Repo) -> Res<i32> {
    let mut index = Index::load(repo).await?;
    let changed = !repo
        .diff_index_work(&mut index, &Pathspec::default())
        .await?
        .is_empty();
    if index.has_conflicts() || changed {
        let mut text: String = index
            .conflicts()
            .keys()
            .map(|p| format!("{p}: needs merge\n"))
            .collect();
        text.push_str(
            "You must edit all merge conflicts and then\nmark them as resolved using git add\n",
        );
        repo.host.out(text).await?;
        return Ok(1);
    }
    go_on(repo).await
}

pub(super) async fn skip(repo: &mut Repo) -> Res<i32> {
    let mut index = Index::load(repo).await?;
    let tree = repo.head_tree().await?;
    repo.switch_tree(&mut index, None, tree, Local::Discard, "reset")
        .await?;
    index.save(repo).await?;
    end_operation(repo).await?;
    go_on(repo).await
}

async fn go_on(repo: &mut Repo) -> Res<i32> {
    let items = populate(repo).await?;
    if file(repo, &at("dropped")).await?.is_some() {
        if missing_from_backup(repo, &items).await? {
            return Ok(1);
        }
        drop_files(repo, &[&at("dropped")]).await?;
    }
    commit_staged(repo, &items).await?;
    if let Some(oid) = read_oid(repo, "stopped-sha").await? {
        note_new(repo, oid, !next_melds(&items)).await?;
    }
    run(repo, items).await
}

/// Commit what the user has put into the index.
async fn commit_staged(repo: &mut Repo, items: &[Item]) -> Res<()> {
    let flags = Flags::load(repo).await?;
    let index = Index::load(repo).await?;
    let head = repo.head().await?.unwrap_or_default();
    let clean = repo
        .diff_tree_index(repo.head_tree().await?, &index, &Pathspec::default())
        .await?
        .is_empty();
    let path = vfs_join(&repo.git_dir, at("message")).display().to_string();
    if !clean && file(repo, &at("message")).await?.is_none() {
        return Err(stop(
            "error: you have staged changes in your working tree\nIf these changes are meant to be squashed into the previous commit, run:\n\n  git commit --amend \n\nIf they are meant to go into a new commit, run:\n\n  git commit \n\nIn both cases, once you're done, continue with:\n\n  git rebase --continue\n\n",
        ));
    }
    let amend = read_oid(repo, "amend").await?;
    // Whether the text of a chain needs its last touch.
    let mut last = false;
    let mut edits = true;
    let chain = file(repo, &at("current-fixups")).await?.unwrap_or_default();
    let count = chain.lines().count();
    if let Some(amend) = amend {
        if !clean && amend != head {
            return Err(GitError::error(
                1,
                "\nYou have uncommitted changes in your working tree. Please, commit them\nfirst and then run 'git rebase --continue' again.",
            ));
        }
        if !clean || count == 0 {
        } else if amend != head || file(repo, &at("stopped-sha")).await?.is_none() {
            if !next_melds(items) {
                end_chain(repo).await?;
            }
        } else {
            // One of a chain was skipped.
            let lines: Vec<&str> = chain.lines().take(count - 1).collect();
            put(repo, "current-fixups", &lines.join("\n")).await?;
            if count > 1 && !next_melds(items) {
                last = true;
                edits = lines
                    .iter()
                    .any(|l| l.starts_with("squash") || l.starts_with("fixup -c"));
            } else if next_melds(items) {
                let text = repo.commit(&head).await?.message;
                put(repo, "message-squash", &text).await?;
            }
        }
    }
    if clean {
        drop_files(repo, &["CHERRY_PICK_HEAD", "MERGE_MSG"]).await?;
        if !last {
            return Ok(());
        }
    }
    let mut args = vec!["-n"];
    if amend.is_some() {
        args.push("--amend");
    }
    if !last {
        args.extend(["-F", &path]);
    } else if !edits {
        args.extend(["-C", "HEAD"]);
    }
    args.push(if edits { "-e" } else { "--cleanup=strip" });
    args.push("--allow-empty");
    if !edits {
        args.push("--allow-empty-message");
    }
    let on_fake = read_oid(repo, "squash-onto").await? == Some(head);
    // The place is taken by the note about the rebase.
    let env = flags
        .env(repo, "continue", !(last && amend.is_some()))
        .await?;
    drop_files(repo, &["CHERRY_PICK_HEAD"]).await?;
    if git_commit(repo, &env, &args, !edits).await? != 0 {
        return Err(GitError::error(1, "could not commit staged changes."));
    }
    if on_fake
        && amend.is_none()
        && let Some(new) = repo.head().await?
    {
        // The first commit has no parent after all.
        let commit = Commit {
            parents: Vec::new(),
            ..repo.commit(&new).await?
        };
        let oid = repo.write_commit(&commit).await?;
        repo.update_ref("HEAD", oid, Expect::Anything, &flags.reason("continue"))
            .await?;
    }
    drop_files(repo, &[&at("amend"), "MERGE_HEAD", "AUTO_MERGE"]).await?;
    if last {
        drop_files(repo, &[&at("message-fixup"), &at("message-squash")]).await?;
    }
    let left = file(repo, &at("current-fixups")).await?.unwrap_or_default();
    if !left.is_empty() {
        drop_files(repo, &[&at("current-fixups")]).await?;
    }
    Ok(())
}
