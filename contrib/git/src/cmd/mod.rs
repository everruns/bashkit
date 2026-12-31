//! The commands.

use std::sync::Arc;

use crate::config::Config;
use crate::error::{GitError, Res, bail};
use crate::host::Host;
use crate::repo::{Globals, Repo};

mod am;
mod apply;
mod bisect;
mod blame;
mod branch;
mod checkout;
mod clone;
pub(crate) mod commit;
mod configure;
pub(crate) mod describe;
mod diffs;
mod fetch;
mod files;
pub(crate) mod format;
mod grep;
mod hunks;
pub(crate) mod log;
mod merging;
mod notes;
mod objects;
mod pick;
mod push;
mod rebase;
mod reflist;
mod refs;
mod remotes;
mod revargs;
pub(crate) mod setup;
mod stash;
mod status;
mod steps;
mod upkeep;

pub(crate) use notes::indented as notes_text;

use crate::roomy::roomy;

/// A command that runs in a repository.
macro_rules! commands {
    ($($name:literal => $path:path),* $(,)?) => {
        const NAMES: &[&str] = &[$($name),*];
        async fn dispatch(repo: &mut Repo, name: &str, args: &[String]) -> Res<i32> {
            // Boxed: one future as large as all commands together would not
            // fit small stacks.
            match name {
                $($name => roomy(|| $path(repo, args)).await,)*
                _ => Err(not_a_command(name)),
            }
        }
    };
}

commands! {
    "add" => files::add,
    "am" => am::am,
    "apply" => apply::apply,
    "archive" => upkeep::archive,
    "bisect" => bisect::bisect,
    "blame" => blame::blame,
    "annotate" => blame::annotate,
    "branch" => branch::branch,
    "cat-file" => objects::cat_file,
    "check-attr" => objects::check_attr,
    "check-ignore" => objects::check_ignore,
    "check-mailmap" => objects::check_mailmap,
    "checkout" => checkout::checkout,
    "cherry" => log::cherry,
    "cherry-pick" => pick::cherry_pick,
    "clean" => files::clean,
    "commit" => commit::commit,
    "commit-tree" => objects::commit_tree,
    "count-objects" => objects::count_objects,
    "describe" => describe::command,
    "diff" => diffs::diff,
    "diff-files" => diffs::diff_files,
    "diff-index" => diffs::diff_index,
    "diff-tree" => diffs::diff_tree,
    "fetch" => fetch::fetch,
    "for-each-ref" => refs::for_each_ref,
    "format-patch" => format::format_patch,
    "fsck" => upkeep::fsck,
    "gc" => upkeep::gc,
    "grep" => grep::grep,
    "log" => log::log,
    "ls-files" => files::ls_files,
    "ls-tree" => objects::ls_tree,
    "merge" => merging::merge,
    "merge-base" => log::merge_base,
    "merge-file" => objects::merge_file,
    "merge-tree" => objects::merge_tree,
    "mktag" => objects::mktag,
    "mktree" => objects::mktree,
    "mv" => files::mv,
    "name-rev" => describe::name_rev,
    "notes" => notes::notes,
    "pack-refs" => upkeep::pack_refs,
    "prune" => upkeep::prune,
    "prune-packed" => upkeep::prune_packed,
    "pull" => fetch::pull,
    "push" => push::push,
    "read-tree" => objects::read_tree,
    "rebase" => rebase::rebase,
    "reflog" => log::reflog,
    "remote" => remotes::remote,
    "repack" => upkeep::repack,
    "rerere" => pick::rerere,
    "reset" => checkout::reset,
    "restore" => checkout::restore,
    "rev-list" => log::rev_list,
    "rev-parse" => refs::rev_parse,
    "revert" => pick::revert,
    "rm" => files::rm,
    "shortlog" => log::shortlog,
    "show" => log::show,
    "show-branch" => refs::show_branch,
    "show-ref" => refs::show_ref,
    "stage" => files::add,
    "stash" => stash::stash,
    "status" => status::status,
    "submodule" => setup::submodule,
    "switch" => checkout::switch,
    "symbolic-ref" => refs::symbolic_ref,
    "tag" => refs::tag,
    "unpack-file" => objects::unpack_file,
    "update-index" => files::update_index,
    "update-ref" => refs::update_ref,
    "verify-commit" => objects::verify_signature,
    "verify-tag" => objects::verify_tag,
    "whatchanged" => log::whatchanged,
    "worktree" => setup::worktree,
    "write-tree" => objects::write_tree,
}

/// Commands that work without a repository.
const FREE: &[&str] = &[
    "check-ref-format",
    "clone",
    "column",
    "config",
    "get-tar-commit-id",
    "help",
    "init",
    "init-db",
    "interpret-trailers",
    "ls-remote",
    "mailinfo",
    "mailsplit",
    "patch-id",
    "stripspace",
    "var",
    "version",
];

pub(crate) fn is_command(name: &str) -> bool {
    NAMES.contains(&name) || FREE.contains(&name) || name == "hash-object"
}

/// The first word that is not a global option.
pub(crate) fn command_name(args: &[String]) -> Option<&str> {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        match arg.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env" => at += 2,
            a if a.starts_with('-') => at += 1,
            a => return Some(a),
        }
    }
    None
}

fn not_a_command(name: &str) -> GitError {
    let mut near: Vec<(usize, &str)> = NAMES
        .iter()
        .chain(FREE)
        .map(|n| (distance(name, n), *n))
        .filter(|(d, n)| *d <= 2 && *d < n.len())
        .collect();
    near.sort_unstable();
    let best = near.first().map(|n| n.0);
    near.retain(|n| Some(n.0) == best);
    let mut text = format!("git: '{name}' is not a git command. See 'git --help'.\n");
    match &near[..] {
        [] => {}
        [one] => text.push_str(&format!("\nThe most similar command is\n\t{}\n", one.1)),
        many => {
            text.push_str("\nThe most similar commands are\n");
            for (_, n) in many {
                text.push_str(&format!("\t{n}\n"));
            }
        }
    }
    GitError::Exit {
        code: 1,
        message: text,
    }
}

/// Edits between two words, with a swap as one.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().take(64).collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<usize>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut best = (rows[i - 1][j] + 1)
                .min(row[j - 1] + 1)
                .min(rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            row.push(best);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

pub(crate) async fn run(host: &Arc<Host>, args: &[String]) -> Res<i32> {
    let mut host = host.clone();
    let mut globals = Globals::default();
    let at = match leading(&mut host, &mut globals, args).await? {
        Ok(at) => at,
        Err(code) => return Ok(code),
    };
    let Some(name) = args.get(at) else {
        help(&host, &globals, &[]).await?;
        return Ok(1);
    };
    if !crate::trace::is_on(&host) {
        return command(&host, globals, name, &args[at + 1..], &[]).await;
    }
    crate::trace::start(&host, args, at).await?;
    let result = command(&host, globals, name, &args[at + 1..], &[]).await;
    let code = match &result {
        Ok(code) => *code,
        Err(GitError::Exit { code, .. }) => *code,
        Err(_) => 128,
    };
    crate::trace::end(&host, code).await?;
    result
}

const USAGE: &str = "usage: git [-C <path>] [-c <name>=<value>] [--git-dir=<path>] [--work-tree=<path>] <command> [<args>]\n";

/// The options before the command: how many arguments they are, or the exit
/// code when they were all there is to do.
async fn leading(
    host: &mut Arc<Host>,
    globals: &mut Globals,
    args: &[String],
) -> Res<Result<usize, i32>> {
    let mut at = 0;
    let mut exec_path = String::from("/usr/lib/git-core");
    let need = |at: usize, name: &str| {
        args.get(at + 1).cloned().ok_or_else(|| GitError::Exit {
            code: 129,
            message: format!("no directory given for '{name}' option\n"),
        })
    };
    while let Some(arg) = args.get(at) {
        match arg.as_str() {
            "-C" => {
                let dir = need(at, "-C")?;
                if !dir.is_empty() {
                    let path = host.resolve(&dir);
                    if !host.is_dir(&path).await? {
                        bail!("cannot change to '{dir}': No such file or directory");
                    }
                    *host = Arc::new(host.at(path));
                }
                at += 1;
            }
            "-c" => {
                let given = args.get(at + 1).cloned().ok_or_else(|| GitError::Exit {
                    code: 129,
                    message: format!("-c expects a configuration string\n{USAGE}"),
                })?;
                let (key, value) = match given.split_once('=') {
                    Some((k, v)) => (k.to_string(), Some(v.to_string())),
                    None => (given, None),
                };
                globals.config.push((key, value));
                at += 1;
            }
            "--config-env" => {
                let spec = args.get(at + 1).ok_or_else(|| GitError::Exit {
                    code: 129,
                    message: "no config key given for --config-env\n".into(),
                })?;
                globals.config.push(from_variable(host, spec)?);
                at += 1;
            }
            a if a.starts_with("--config-env=") => {
                globals.config.push(from_variable(host, &a[13..])?)
            }
            "--git-dir" => {
                globals.git_dir = Some(need(at, "--git-dir")?);
                at += 1;
            }
            "--work-tree" => {
                globals.work_tree = Some(need(at, "--work-tree")?);
                at += 1;
            }
            "--bare" => {
                globals.bare = true;
                globals.git_dir = Some(host.cwd.display().to_string());
            }
            "--literal-pathspecs" => globals.literal_pathspecs = true,
            "--no-optional-locks" => globals.no_optional_locks = true,
            "--no-pager"
            | "-P"
            | "-p"
            | "--paginate"
            | "--no-replace-objects"
            | "--no-lazy-fetch" => {}
            "--glob-pathspecs" | "--icase-pathspecs" | "--noglob-pathspecs" | "--no-advice" => {
                let (name, value) = match arg.as_str() {
                    "--glob-pathspecs" => ("GIT_GLOB_PATHSPECS", "1"),
                    "--icase-pathspecs" => ("GIT_ICASE_PATHSPECS", "1"),
                    "--noglob-pathspecs" => ("GIT_NOGLOB_PATHSPECS", "1"),
                    _ => ("GIT_ADVICE", "0"),
                };
                *host = Arc::new(host.with_env(&[(name, value)]));
            }
            // Only servers divide their references so.
            "--namespace" => {
                need(at, "--namespace")?;
                at += 1;
            }
            a if a.starts_with("--namespace=") => {}
            a if a.starts_with("--exec-path=") => exec_path = a[12..].to_string(),
            "--html-path" | "--man-path" | "--info-path" => {
                host.out(match arg.as_str() {
                    "--html-path" => "/usr/share/doc/git\n",
                    "--man-path" => "/usr/share/man\n",
                    _ => "/usr/share/info\n",
                })
                .await?;
                return Ok(Err(0));
            }
            "--version" | "-v" => return version(host, &args[at + 1..]).await.map(Err),
            "--help" | "-h" => return help(host, globals, &args[at + 1..]).await.map(Err),
            "--exec-path" => {
                host.out(format!("{exec_path}\n")).await?;
                return Ok(Err(0));
            }
            a if a.starts_with("--git-dir=") => globals.git_dir = Some(a[10..].into()),
            a if a.starts_with("--work-tree=") => globals.work_tree = Some(a[12..].into()),
            a if a.starts_with('-') => {
                return Err(GitError::Exit {
                    code: 129,
                    message: format!("unknown option: {a}\n{USAGE}"),
                });
            }
            _ => break,
        }
        at += 1;
    }
    Ok(Ok(at))
}

/// `--config-env=name=VARIABLE`.
fn from_variable(host: &Host, spec: &str) -> Res<(String, Option<String>)> {
    let Some((key, variable)) = spec.rsplit_once('=') else {
        bail!("invalid config format: {spec}");
    };
    if variable.is_empty() {
        bail!("missing environment variable name for configuration '{key}'");
    }
    match host.var(variable) {
        Some(value) => Ok((key.into(), Some(value.into()))),
        None => bail!("missing environment variable '{variable}' for configuration '{key}'"),
    }
}

async fn command(
    host: &Arc<Host>,
    globals: Globals,
    name: &str,
    args: &[String],
    aliases: &[String],
) -> Res<i32> {
    if args.first().is_some_and(|a| a == "--help") && is_command(name) {
        return help(host, &globals, &[name.to_string()]).await;
    }
    let found = match name {
        "clone" => return roomy(|| clone::clone(host, &globals, args)).await,
        "init" | "init-db" => return setup::init(host, &globals, args).await,
        "version" => return version(host, args).await,
        "help" => return help(host, &globals, args).await,
        "check-ref-format" => return refs::check_ref_format(host, args).await,
        "get-tar-commit-id" => return upkeep::tar_commit_id(host, args).await,
        "stripspace" => return commit::stripspace(host, args).await,
        "mailsplit" => return am::mailsplit(host, args).await,
        _ => match Repo::discover(host, &globals).await {
            // The way to repair a repository of an unknown format.
            Err(e)
                if name == "config"
                    && (e.text().contains("git repo version")
                        || e.text().contains("extension")) =>
            {
                host.err(format!("warning: {}\n", e.text())).await?;
                let globals = Globals {
                    any_format: true,
                    ..globals.clone()
                };
                Repo::discover(host, &globals).await?
            }
            Ok(found) => found,
            Err(e) if FREE.contains(&name) && e.is_recoverable() && name != "config" => None,
            Err(e) if name == "config" && e.text().contains("not a git repository: '") => None,
            Err(e) => return Err(e),
        },
    };
    match name {
        "column" => {
            let config = match found {
                Some(repo) => repo.config,
                None => Config::everything(host, None, &globals.config).await?,
            };
            return crate::column::column(host, &config, args).await;
        }
        "interpret-trailers" => {
            let config = match found {
                Some(repo) => repo.config,
                None => Config::everything(host, None, &globals.config).await?,
            };
            return crate::trailer::interpret(host, &config, args).await;
        }
        "config" => return configure::config(host, &globals, found, args).await,
        "var" => return configure::var(host, &globals, found, args).await,
        "ls-remote" => return remotes::ls_remote(host, &globals, found, args).await,
        "mailinfo" => {
            let config = match found {
                Some(repo) => repo.config,
                None => Config::everything(host, None, &globals.config).await?,
            };
            return am::mailinfo(host, &config, args).await;
        }
        "patch-id" => return log::patch_ids(found.as_ref(), host, args).await,
        "hash-object" => return objects::hash_object(host, found, args).await,
        _ => {}
    }
    if !NAMES.contains(&name) {
        // An alias, perhaps.
        let config = match &found {
            Some(repo) => repo.config.clone(),
            None => Config::everything(host, None, &globals.config).await?,
        };
        let short = format!("alias.{}", name.to_ascii_lowercase());
        let names = [
            short,
            format!("alias..{}", name.to_ascii_lowercase()),
            format!("alias.{name}.command"),
        ];
        let entry = config.entries.iter().rev().find(|e| names.contains(&e.key));
        let alias = match entry {
            Some(e) if e.value.is_none() => {
                return Err(crate::config::missing_value(&e.key, &e.from, e.line));
            }
            e => e.and_then(|e| e.value.clone()),
        };
        let Some(alias) = alias else {
            return Err(not_a_command(name));
        };
        if let Some(seen) = aliases.iter().position(|a| a == name) {
            let mut text = format!(
                "alias loop detected: expansion of '{}' does not terminate:",
                aliases[0]
            );
            for (n, one) in aliases.iter().enumerate() {
                text.push_str(&format!("\n  {one}"));
                if n == seen {
                    text.push_str(" <==");
                } else if n + 1 == aliases.len() {
                    text.push_str(" ==>");
                }
            }
            bail!("{text}");
        }
        if let Some(script) = alias.strip_prefix('!') {
            let cwd = found
                .as_ref()
                .and_then(|r| r.work_tree.clone())
                .unwrap_or(host.cwd.clone());
            let mut words = vec![
                "-c".to_string(),
                format!("{script} \"$@\""),
                script.to_string(),
            ];
            words.extend_from_slice(args);
            let mut settings = Vec::new();
            if !globals.config.is_empty() {
                settings.push((
                    "GIT_CONFIG_PARAMETERS".to_string(),
                    crate::config::to_environment(host, &globals.config),
                ));
            }
            return match host.shell("sh", words, settings, &cwd, false).await? {
                Some(result) => Ok(result.exit_code),
                None => bail!("alias '{name}' cannot run a command here"),
            };
        }
        let mut words = split_words(&alias)
            .ok_or_else(|| crate::error::fatal!("bad alias.{name} string: unclosed quote"))?;
        if words.is_empty() {
            bail!("empty alias for {name}");
        }
        let (mut there, mut settings) = (host.clone(), globals.clone());
        match leading(&mut there, &mut settings, &words).await? {
            Ok(at) => drop(words.drain(..at)),
            Err(code) => return Ok(code),
        }
        if settings.git_dir != globals.git_dir
            || settings.work_tree != globals.work_tree
            || settings.bare != globals.bare
        {
            bail!(
                "alias '{name}' changes environment variables.\nYou can use '!git' in the alias to do this"
            );
        }
        words.extend_from_slice(args);
        if words.is_empty() {
            bail!("empty alias for {name}");
        }
        let next = words.remove(0);
        if next == name {
            bail!("recursive alias: {name}");
        }
        let mut aliases = aliases.to_vec();
        aliases.push(name.to_string());
        return roomy(|| command(&there, settings, &next, &words, &aliases)).await;
    }
    let mut repo = match found {
        Some(repo) => repo,
        None if name == "diff" => return diffs::no_index(host, args, &globals).await,
        None if name == "apply" => return apply::apply_free(host, &globals, args).await,
        None if name == "grep" => return grep::no_index(host, args, &globals).await,
        None => {
            bail!("not a git repository (or any of the parent directories): .git");
        }
    };
    dispatch(&mut repo, name, args).await
}

/// Words of an alias, with quotes and backslashes.
fn split_words(text: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    let mut quote = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            ('\'' | '"', None) => {
                quote = Some(c);
                current.get_or_insert_default();
            }
            ('\\', None | Some('"')) => current.get_or_insert_default().push(chars.next()?),
            (c, None) if c.is_whitespace() => out.extend(current.take()),
            (c, _) => current.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    out.extend(current);
    Some(out)
}

async fn version(host: &Host, args: &[String]) -> Res<i32> {
    host.out(format!("git version {}\n", crate::UPSTREAM_VERSION))
        .await?;
    if args.iter().any(|a| a == "--build-options") {
        // As `uname` in the shell, nothing about the host.
        host.out(concat!(
            "cpu: x86_64\nno commit associated with this build\nsizeof-long: 8\nsizeof-size_t: 8\nshell-path: /bin/sh\n",
            "rust: enabled\nSHA-1: SHA1_DC\ndefault-ref-storage-format: files\ndefault-hash: sha1\n",
        ))
        .await?;
    }
    Ok(0)
}

async fn help(host: &Arc<Host>, globals: &Globals, args: &[String]) -> Res<i32> {
    if let Some(name) = args.iter().find(|a| !a.starts_with('-'))
        && !NAMES.contains(&name.as_str())
    {
        let config = match Repo::discover(host, globals).await {
            Ok(Some(repo)) => repo.config,
            _ => Config::everything(host, None, &globals.config).await?,
        };
        if let Some(text) = config.get(&format!("alias.{}", name.to_ascii_lowercase())) {
            host.out(format!("'{name}' is aliased to '{text}'\n"))
                .await?;
            return Ok(0);
        }
    }
    let mut text = String::from(
        "usage: git [-C <path>] [-c <name>=<value>] [--git-dir=<path>] [--work-tree=<path>] <command> [<args>]\n\nCommands in this shell:\n",
    );
    let mut all: Vec<&str> = NAMES
        .iter()
        .chain(FREE)
        .copied()
        .chain(["hash-object"])
        .collect();
    all.sort_unstable();
    let mut line = String::from("  ");
    for name in all {
        if line.len() + name.len() > 76 {
            text.push_str(line.trim_end());
            text.push('\n');
            line = "  ".into();
        }
        line.push_str(name);
        line.push(' ');
    }
    text.push_str(line.trim_end());
    text.push_str("\n\n'git <command> -h' lists the options of a command.\n");
    host.out(text).await?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(
            split_words("log --format='%h %s'  -1").unwrap(),
            ["log", "--format=%h %s", "-1"]
        );
        assert_eq!(split_words("a \"b c\" d\\ e").unwrap(), ["a", "b c", "d e"]);
        assert!(split_words("a 'b").is_none());
        assert_eq!(distance("comit", "commit"), 1);
        assert_eq!(distance("statsu", "status"), 1);
    }
}
