//! Commands on references: `tag`, `for-each-ref`, `show-ref`, `update-ref`,
//! `symbolic-ref`, `rev-parse`, `show-branch`, `check-ref-format`.

use bashkit::vfs_join;

use super::commit::{clean_message, cleanup_mode, comment_char};
use super::reflist::{self, FILTERS, Format, short_name};
use crate::args::{Parsed, Unknown, parse, usage};
use crate::column::{Columns, Frame};
use crate::error::{GitError, Res, bail};
use crate::hash::Oid;
use crate::host::Host;
use crate::object::sq;
use crate::object::{Kind, Tag};
use crate::refs::{Expect, Target, short, valid_branch, valid_name};
use crate::repo::Repo;
use crate::revs::{Order, Walk, sort_topo};

/// A pattern of `for-each-ref`: a glob, or a prefix up to a `/`.
fn below(pattern: &str, name: &str) -> bool {
    let bare = pattern.trim_end_matches('/');
    name.strip_prefix(bare)
        .is_some_and(|r| r.is_empty() || r.starts_with('/'))
        || crate::ignore::wildmatch(pattern, name, true, false)
}

pub(crate) async fn for_each_ref(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("for-each-ref", FILTERS, args, Unknown::Error)?;
    let mut patterns = given.args.clone();
    if given.has("stdin") {
        patterns = String::from_utf8_lossy(&repo.host.read_stdin().await?)
            .lines()
            .map(str::to_string)
            .collect();
    }
    let format = Format::parse(
        given
            .value("format")
            .unwrap_or("%(objectname) %(objecttype)\t%(refname)"),
        &given,
    )?;
    let mut list = reflist::load(repo, &given, &["refs/"], None).await?;
    let not = given.values("exclude");
    let fold = given.has("ignore-case");
    let hit = |p: &String, name: &str| match fold {
        true => below(&p.to_lowercase(), &name.to_lowercase()),
        false => below(p, name),
    };
    list.items.retain(|i| {
        (patterns.is_empty() || patterns.iter().any(|p| hit(p, &i.name)))
            && !not.iter().any(|p| hit(p, &i.name))
    });
    print(repo, &given, &format, &list, Columns::default()).await
}

pub(super) async fn print(
    repo: &Repo,
    given: &Parsed,
    format: &Format,
    list: &reflist::List,
    columns: Columns,
) -> Res<i32> {
    let mut lines = Vec::new();
    let count = given
        .number("count")?
        .map_or(usize::MAX, |n| if n <= 0 { usize::MAX } else { n as usize });
    for item in list.items.iter().take(count) {
        let line = format.show(repo, item, list).await?;
        if !line.is_empty() || !given.has("omit-empty") {
            match columns.on {
                true => lines.push(line),
                false => repo.host.out(format!("{line}\n")).await?,
            }
        }
    }
    if columns.on {
        let frame = Frame {
            width: crate::column::terminal(&repo.host) - 1,
            indent: "",
            end: "\n",
            padding: 2,
        };
        repo.host.out(columns.show(&lines, &frame)).await?;
    }
    Ok(0)
}

pub(crate) async fn tag(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = format!(
        "l|list! n? d|delete v|verify a|annotate m|message= F|file= trailer= e|edit s|sign cleanup= u|local-user= \
         f|force create-reflog column? {FILTERS}"
    );
    let given = parse("tag", &spec, args, Unknown::Error)?;
    if given.has("verify") && !given.has("delete") && !given.has("list") {
        return super::objects::check_tags(repo, &given.args, true).await;
    }
    let repo = &*repo;
    let filters = [
        "contains",
        "no-contains",
        "merged",
        "no-merged",
        "points-at",
    ];
    let has_message = given.has("message") || given.has("file");
    let create =
        given.has("annotate") || has_message || given.has("sign") || given.has("local-user");
    let list = given.has("list")
        || !(given.has("delete") || given.has("verify"))
            && (given.args.is_empty() && !create && !given.has("force")
                || given.has("n")
                || filters.iter().any(|f| given.has(f)));
    if list {
        if given.has("delete") || given.has("verify") {
            return Err(usage("tag", ""));
        }
        let sort = repo.config.get("tag.sort").map(str::to_string);
        let mut list = reflist::load(repo, &given, &["refs/tags/"], sort.as_deref()).await?;
        let fold = given.has("ignore-case");
        list.items.retain(|i| {
            let name = i.name.strip_prefix("refs/tags/").unwrap_or(&i.name);
            given.args.is_empty()
                || given
                    .args
                    .iter()
                    .any(|p| crate::ignore::wildmatch(p, name, false, fold))
        });
        if given.has("n") && given.value("format").is_none() {
            let n = given.number("n")?.unwrap_or(1).max(0);
            let format = format!("%(align:15)%(refname:strip=2)%(end) %(contents:lines={n})");
            let format = Format::parse(
                if n == 0 {
                    "%(refname:strip=2)"
                } else {
                    &format
                },
                &given,
            )?;
            return print(repo, &given, &format, &list, Columns::default()).await;
        }
        let format = Format::parse(
            given.value("format").unwrap_or("%(refname:strip=2)"),
            &given,
        )?;
        let columns = Columns::configured(&repo.config, "tag")?.given(&given)?;
        return print(repo, &given, &format, &list, columns).await;
    }
    if given.has("delete") {
        let mut code = 0;
        for name in &given.args {
            let full = format!("refs/tags/{name}");
            match repo.resolve_ref(&full).await? {
                Some(oid) => {
                    repo.delete_ref(&full, Expect::Anything).await?;
                    repo.host
                        .out(format!(
                            "Deleted tag '{name}' (was {})\n",
                            repo.short(&oid).await?
                        ))
                        .await?;
                }
                None => {
                    repo.host
                        .err(format!("error: tag '{name}' not found.\n"))
                        .await?;
                    code = 1;
                }
            }
        }
        return Ok(code);
    }
    if given.args.is_empty() && create {
        bail!("no tag name given");
    }
    if given.args.len() > 2 {
        bail!("too many arguments");
    }
    if given.has("sign") || given.has("local-user") {
        return Err(GitError::fatal("signing tags is not supported"));
    }
    let name = &given.args[0];
    let full = format!("refs/tags/{name}");
    if !valid_branch(name) {
        bail!("'{name}' is not a valid tag name.");
    }
    let rev = given.args.get(1).map_or("HEAD", String::as_str);
    let Some(target) = repo.try_rev(rev).await? else {
        bail!("Failed to resolve '{rev}' as a valid ref.");
    };
    let old = repo.resolve_ref(&full).await?;
    if old.is_some() && !given.has("force") {
        bail!("tag '{name}' already exists");
    }
    let mut oid = target;
    if create {
        let kind = repo.odb.read(&target).await?.kind;
        if kind == Kind::Tag && repo.config.bool("advice.nestedtag") != Some(false) {
            repo.host
                .err(format!(
                    "hint: You have created a nested tag. The object referred to by your new tag is\n\
                     hint: already a tag. If you meant to tag the object that it points to, use:\n\
                     hint:\n\
                     hint: \tgit tag -f {name} {rev}^{{}}\n\
                     hint: Disable this message with \"git config set --global advice.nestedTag false\"\n"
                ))
                .await?;
        }
        let mut message = given.values("message").join("\n\n");
        if let Some(file) = given.value("file") {
            let bytes = match file {
                "-" => repo.host.read_stdin().await?,
                path => match repo.host.read_opt(&repo.host.resolve(path)).await? {
                    Some(bytes) => bytes,
                    None => bail!("could not open or read '{path}': No such file or directory"),
                },
            };
            message = crate::object::text(&bytes);
        }
        if !given.values("trailer").is_empty() {
            message = crate::trailer::add(repo, &message, &given.values("trailer")).await?;
        }
        let edit = given.has("edit") || !has_message;
        let mode = cleanup_mode(repo, given.value("cleanup"), true)?;
        let comment = comment_char(repo);
        if edit {
            let path = vfs_join(&repo.git_dir, "TAG_EDITMSG");
            if !has_message
                && let Some(old) = old
                && let Ok(old) = repo.odb.tag(&old).await
            {
                message = old.message;
            }
            let c = &comment;
            let text = format!(
                "{message}\n{c}\n{c} Write a message for tag:\n{c}   {name}\n{c} Lines starting with '{c}' will be ignored.\n"
            );
            repo.host.write(&path, &crate::object::bytes(&text)).await?;
            let done = repo.host.edit(repo, &path).await;
            if let Err(GitError::Exit { code, message }) = done {
                return Err(GitError::Exit {
                    code,
                    message: format!(
                        "{message}Please supply the message using either -m or -F option.\n"
                    ),
                });
            }
            done?;
            message = crate::object::text(&repo.host.read(&path).await?);
            repo.host.remove(&path).await?;
        }
        message = clean_message(&message, mode, &comment);
        if !has_message && message.is_empty() {
            bail!("no tag message?");
        }
        let tag = Tag {
            target,
            kind,
            name: name.clone(),
            tagger: Some(repo.ident("committer")?),
            message,
        };
        oid = repo.odb.write(Kind::Tag, &tag.encode()).await?;
    }
    repo.update_ref(
        &full,
        oid,
        Expect::Anything,
        &format!("tag: tagging {}", target.hex()),
    )
    .await?;
    if given.has("create-reflog") && !repo.host.exists(&repo.log_path(&full)).await? {
        let what = match repo.commit(&target).await {
            Ok(commit) => format!(
                "{} ({}, {})",
                repo.short(&target).await?,
                commit.subject(),
                crate::date::Format::parse("short")?.show(repo, commit.committer.time, 0)
            ),
            Err(_) => repo.short(&target).await?,
        };
        repo.append_log(
            &repo.log_path(&full),
            old.unwrap_or_default(),
            oid,
            &format!("tag: tagging {what}"),
        )
        .await?;
    }
    if let Some(old) = old.filter(|o| *o != oid) {
        repo.host
            .out(format!(
                "Updated tag '{name}' (was {})\n",
                repo.short(&old).await?
            ))
            .await?;
    }
    Ok(0)
}

pub(crate) async fn show_ref(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "tags branches heads! verify! exists! head d|dereference s|hash? abbrev? q|quiet exclude-existing?";
    let given = parse("show-ref", spec, args, Unknown::Error)?;
    let repo = &*repo;
    if given.has("exclude-existing") {
        let input = String::from_utf8_lossy(&repo.host.read_stdin().await?).into_owned();
        let pattern = given.value("exclude-existing");
        for line in input.lines() {
            let line = line.strip_suffix("^{}").unwrap_or(line);
            let name = line.rsplit([' ', '\t']).next().unwrap_or(line);
            if pattern.is_some_and(|p| !name.starts_with(p)) {
                continue;
            }
            if !valid_name(name) {
                repo.host
                    .err(format!("warning: ref '{name}' ignored\n"))
                    .await?;
            } else if repo.resolve_ref(name).await?.is_none() {
                repo.host.out(format!("{line}\n")).await?;
            }
        }
        return Ok(0);
    }
    if given.has("exists") {
        let [name] = &given.args[..] else {
            bail!("--exists requires exactly one reference");
        };
        if repo.ref_target(name).await?.is_none() {
            return Err(GitError::error(2, "reference does not exist"));
        }
        return Ok(0);
    }
    let len = match given.last_of(&["hash", "abbrev"]) {
        Some(name) => given.number(name)?.map(|n| n.clamp(4, 40) as usize),
        None => None,
    };
    let abbrev = given.has("abbrev") || len.is_some();
    let show = async |name: &str, oid: Oid| -> Res<()> {
        if given.has("quiet") {
            return Ok(());
        }
        let hex = async |oid: &Oid| -> Res<String> {
            Ok(match (abbrev, len) {
                (true, Some(n)) => repo.odb.abbrev(oid, n).await?,
                (true, None) => repo.short(oid).await?,
                _ => oid.hex(),
            })
        };
        let line = async |oid: &Oid, name: String| -> Res<String> {
            Ok(if given.has("hash") {
                format!("{}\n", hex(oid).await?)
            } else {
                format!("{} {name}\n", hex(oid).await?)
            })
        };
        repo.host.out(line(&oid, name.into()).await?).await?;
        if given.has("dereference") {
            let real = repo.peel(oid).await?;
            if real != oid {
                repo.host
                    .out(line(&real, format!("{name}^{{}}")).await?)
                    .await?;
            }
        }
        Ok(())
    };
    if given.has("verify") {
        if given.args.is_empty() {
            bail!("--verify requires a reference");
        }
        for name in &given.args {
            let full = name.starts_with("refs/")
                || !name.is_empty() && name.chars().all(|c| c.is_ascii_uppercase() || c == '_');
            match repo.resolve_ref(name).await? {
                Some(oid) if full => show(name, oid).await?,
                _ if given.has("quiet") => return Ok(1),
                _ => bail!("'{name}' - not a valid ref"),
            }
        }
        return Ok(0);
    }
    let mut found = false;
    let matches = |name: &str| {
        given.args.is_empty()
            || given.args.iter().any(|p| {
                name.strip_suffix(p.as_str())
                    .is_some_and(|r| r.is_empty() || r.ends_with('/'))
            })
    };
    if given.has("head")
        && let Some(oid) = repo.head().await?
    {
        show("HEAD", oid).await?;
        found = true;
    }
    let (tags, heads) = (
        given.has("tags"),
        given.has("branches") || given.has("heads"),
    );
    for (name, oid) in repo.list_refs("refs/").await? {
        let kind = !tags && !heads
            || tags && name.starts_with("refs/tags/")
            || heads && name.starts_with("refs/heads/");
        if kind && matches(&name) {
            show(&name, oid).await?;
            found = true;
        }
    }
    Ok(i32::from(!found))
}

pub(crate) async fn symbolic_ref(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "symbolic-ref",
        "q|quiet d|delete short recurse m=",
        args,
        Unknown::Error,
    )?;
    let repo = &*repo;
    if given.has("m") && given.value("m") == Some("") {
        bail!("Refusing to perform update with empty message");
    }
    let (name, target) = match &given.args[..] {
        [name] => (name, None),
        [name, target] if !given.has("delete") => (name, Some(target)),
        _ => return Err(usage("symbolic-ref", "")),
    };
    let Some(target) = target else {
        let Some(Target::Symbolic(mut to)) = repo.ref_target(name).await? else {
            if given.has("delete") {
                bail!("Cannot delete {name}, not a symbolic ref");
            }
            if given.has("quiet") {
                return Ok(1);
            }
            bail!("ref {name} is not a symbolic ref");
        };
        if given.has("delete") {
            if name == "HEAD" {
                bail!("deleting '{name}' is not allowed");
            }
            repo.host.remove(&repo.ref_path(name)).await?;
            return Ok(0);
        }
        if given.flag("recurse") != Some(false) {
            to = repo.follow_ref(&to).await?.0;
        }
        let shown = if given.has("short") {
            short_name(repo, &to).await?
        } else {
            to
        };
        repo.host.out(format!("{shown}\n")).await?;
        return Ok(0);
    };
    if name == "HEAD" && !target.starts_with("refs/") {
        bail!("Refusing to point HEAD outside of refs/");
    }
    if !valid_name(target) {
        bail!("Refusing to set '{name}' to invalid ref '{target}'");
    }
    repo.set_symbolic(name, target, Some(given.value("m").unwrap_or("")))
        .await?;
    Ok(0)
}

/// One step of `update-ref --stdin`.
enum Step {
    Set(String, Oid, Expect),
    Drop(String, Expect),
    Check(String, Expect),
    Symbolic(String, String),
}

pub(crate) async fn update_ref(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "update-ref",
        "m= d! deref z! stdin! create-reflog batch-updates!",
        args,
        Unknown::Error,
    )?;
    let repo = &*repo;
    let reason = given.value("m").unwrap_or("");
    if given.has("m") && reason.is_empty() {
        bail!("Refusing to perform update with empty message.");
    }
    let value = async |text: &str, what: &str| -> Res<Oid> {
        match repo.try_rev(text).await? {
            Some(oid) => Ok(oid),
            None if text.is_empty() || text.len() == 40 && text.bytes().all(|b| b == b'0') => {
                Ok(Oid::ZERO)
            }
            None => Err(GitError::fatal(format!("{text}: not a valid {what}"))),
        }
    };
    let expect = |oid: Option<Oid>| match oid {
        None => Expect::Anything,
        Some(Oid::ZERO) => Expect::Missing,
        Some(oid) => Expect::Value(oid),
    };
    let mut steps = Vec::new();
    if given.has("stdin") {
        if given.has("d") || !given.args.is_empty() {
            return Err(usage("update-ref", ""));
        }
        let input = String::from_utf8_lossy(&repo.host.read_stdin().await?).into_owned();
        let nul = given.has("z");
        let mut fields = input.split(if nul { '\0' } else { '\n' });
        let mut open = false;
        while let Some(line) = fields.next() {
            if line.is_empty() {
                continue;
            }
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            let mut words: Vec<String> = match nul {
                false => rest
                    .split(' ')
                    .filter(|w| !w.is_empty())
                    .map(str::to_string)
                    .collect(),
                true => vec![rest.to_string()],
            };
            if nul {
                let more = match word {
                    "update" => 2,
                    "create" | "delete" | "verify" | "symref-create" => 1,
                    _ => 0,
                };
                for _ in 0..more {
                    words.push(fields.next().unwrap_or("").to_string());
                }
            }
            let name = words.first().cloned().unwrap_or_default();
            if !matches!(word, "option" | "start" | "prepare" | "commit" | "abort")
                && !valid_name(&name)
            {
                bail!("invalid ref format: {name}");
            }
            let get = |n: usize| {
                words
                    .get(n)
                    .filter(|w| !w.is_empty() || nul && word != "update")
                    .cloned()
            };
            let shown = name.clone();
            let oid = async |n: usize, what: &str| -> Res<Option<Oid>> {
                match get(n) {
                    Some(text) => Ok(Some(value(&text, "object name").await.map_err(|_| {
                        GitError::fatal(format!("{word} {shown}: invalid <{what}>: {text}"))
                    })?)),
                    None => Ok(None),
                }
            };
            match word {
                "start" => {
                    open = true;
                    repo.host.out("start: ok\n").await?;
                }
                "prepare" => repo.host.out("prepare: ok\n").await?,
                "abort" => {
                    repo.host.out("abort: ok\n").await?;
                    steps.clear();
                }
                "commit" => {
                    apply(repo, std::mem::take(&mut steps), reason).await?;
                    open = false;
                    repo.host.out("commit: ok\n").await?;
                }
                "option" => {}
                "update" | "create" => {
                    let Some(new) = oid(1, "new-oid").await? else {
                        bail!("{word} {name}: missing <new-oid>");
                    };
                    if new.is_zero() && word == "create" {
                        bail!("create {name}: zero <new-oid>");
                    }
                    let old = if word == "create" {
                        Expect::Missing
                    } else {
                        expect(oid(2, "old-oid").await?)
                    };
                    steps.push(if new.is_zero() {
                        Step::Drop(name, old)
                    } else {
                        Step::Set(name, new, old)
                    });
                }
                "delete" => {
                    let old = oid(1, "old-oid").await?;
                    if old == Some(Oid::ZERO) {
                        bail!("delete {name}: zero <old-oid>");
                    }
                    steps.push(Step::Drop(name, expect(old)));
                }
                "verify" => steps.push(Step::Check(
                    name,
                    expect(Some(oid(1, "old-oid").await?.unwrap_or(Oid::ZERO))),
                )),
                "symref-create" | "symref-update" => {
                    let Some(target) = get(1) else {
                        bail!("{word} {name}: missing <new-target>");
                    };
                    steps.push(Step::Symbolic(name, target));
                }
                "symref-delete" => steps.push(Step::Drop(name, Expect::Anything)),
                _ => bail!("unknown command: {line}\n"),
            }
        }
        if !open {
            apply(repo, steps, reason).await?;
        }
        return Ok(0);
    }
    let (name, new, old) = match (&given.args[..], given.has("d")) {
        ([name], true) => (name, None, None),
        ([name, old], true) => (name, None, Some(old)),
        ([name, new], false) => (name, Some(new), None),
        ([name, new, old], false) => (name, Some(new), Some(old)),
        _ => return Err(usage("update-ref", "")),
    };
    let old = match old {
        Some(old) => Some(value(old, "old SHA1").await?),
        None => None,
    };
    let new = match new {
        Some(new) => Some(value(new, "SHA1").await?).filter(|o| !o.is_zero()),
        None => None,
    };
    if !valid_name(name) && !name.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
        bail!("update_ref failed for ref '{name}': refusing to update ref with bad name '{name}'");
    }
    let done = match new {
        Some(new) if given.flag("deref") == Some(false) && name == "HEAD" => {
            repo.detach_head(new, reason).await
        }
        Some(new)
            if given.flag("deref") == Some(false)
                && matches!(repo.ref_target(name).await?, Some(Target::Symbolic(_))) =>
        {
            repo.set_direct(name, new, reason).await
        }
        Some(new) => {
            if name.starts_with("refs/heads/")
                && repo.odb.header(&new).await?.map(|h| h.0) != Some(Kind::Commit)
            {
                bail!(
                    "update_ref failed for ref '{name}': trying to write non-commit object {new} to branch '{name}'"
                );
            }
            repo.update_ref(name, new, expect(old), reason).await
        }
        None => {
            let real = if given.flag("deref") == Some(false) {
                name.clone()
            } else {
                repo.follow_ref(name).await?.0
            };
            repo.delete_ref(&real, expect(old)).await
        }
    };
    match (done, new) {
        (Err(GitError::Exit { message, .. }), new) => {
            let text = message
                .trim_start_matches("fatal: ")
                .trim_start_matches("error: ")
                .trim_end();
            let own = format!("update_ref failed for ref '{name}': ");
            let text = text.strip_prefix(&own).unwrap_or(text);
            match new {
                Some(_) => Err(GitError::fatal(format!(
                    "update_ref failed for ref '{name}': {text}"
                ))),
                None => Err(GitError::error(1, text)),
            }
        }
        (done, _) => done.map(|()| 0),
    }
}

async fn apply(repo: &Repo, steps: Vec<Step>, reason: &str) -> Res<()> {
    // All conditions first, so that nothing is half done.
    for step in &steps {
        let (Step::Set(name, _, want) | Step::Drop(name, want) | Step::Check(name, want)) = step
        else {
            continue;
        };
        let now = repo.resolve_ref(name).await?;
        match (want, now) {
            (Expect::Missing, Some(_)) => {
                bail!("cannot lock ref '{name}': reference already exists")
            }
            (Expect::Value(want), Some(now)) if *want != now => {
                bail!("cannot lock ref '{name}': is at {now} but expected {want}")
            }
            (Expect::Value(_), None) => {
                bail!("cannot lock ref '{name}': unable to resolve reference '{name}'")
            }
            _ => {}
        }
    }
    for step in steps {
        match step {
            Step::Set(name, new, _) => {
                repo.update_ref(&name, new, Expect::Anything, reason)
                    .await?
            }
            Step::Drop(name, _) => repo.delete_ref(&name, Expect::Anything).await?,
            Step::Symbolic(name, target) => repo.set_symbolic(&name, &target, Some(reason)).await?,
            Step::Check(..) => {}
        }
    }
    Ok(())
}

/// The way up from a subdirectory, for a path inside the working tree.
fn nearby(repo: &Repo, path: &std::path::Path, natural: String) -> String {
    match &repo.work_tree {
        Some(top) if natural.starts_with('/') && !repo.prefix.is_empty() => {
            match path.strip_prefix(top) {
                Ok(rest) => format!(
                    "{}{}",
                    "../".repeat(repo.prefix.matches('/').count()),
                    rest.display()
                ),
                Err(_) => natural,
            }
        }
        _ => natural,
    }
}

pub(crate) async fn rev_parse(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let repo = &*repo;
    if args.first().is_some_and(|a| a == "--sq-quote") {
        let text: String = args[1..].iter().map(|a| format!(" {}", sq(a))).collect();
        repo.host.out(format!("{text}\n")).await?;
        return Ok(0);
    }
    if args.first().is_some_and(|a| a == "--parseopt") {
        bail!("--parseopt is not supported");
    }
    let (
        mut verify,
        mut quiet,
        mut as_sq,
        mut not,
        mut revs_only,
        mut no_revs,
        mut flags,
        mut no_flags,
    ) = (false, false, false, false, false, false, false, false);
    let mut short_len: Option<usize> = None;
    let mut abbrev_ref: Option<bool> = None;
    let mut symbolic: Option<bool> = None;
    let mut absolute: Option<bool> = None;
    let mut default: Option<String> = None;
    let mut exclude: Vec<String> = Vec::new();
    let mut found: Vec<String> = Vec::new();
    let mut only_paths = false;
    let mut before = String::new();
    macro_rules! put {
        ($text:expr) => {{
            let text = $text;
            let line = if as_sq {
                format!("{} ", sq(&text))
            } else {
                format!("{text}\n")
            };
            repo.host.out(line).await?;
        }};
    }
    macro_rules! rev {
        ($name:expr, $oid:expr, $minus:expr) => {{
            let (name, oid, minus): (&str, Oid, bool) = ($name, $oid, $minus);
            if !(no_revs) {
                #[allow(unused_assignments)]
                {
                    default = None;
                }
                let mark = if minus { "^" } else { "" };
                let text = if let Some(full) = symbolic {
                    let real = repo.full_ref(name).await?;
                    match (full, real) {
                        (true, Some(real)) => Some(repo.follow_ref(&real).await?.0),
                        (true, None) => None,
                        (false, _) => Some(name.to_string()),
                    }
                } else if abbrev_ref.is_some() {
                    match repo.full_ref(name).await? {
                        Some(real) => {
                            let real = repo.follow_ref(&real).await?.0;
                            Some(short_name(repo, &real).await?)
                        }
                        None => None,
                    }
                } else {
                    Some(match short_len {
                        Some(0) => repo.short(&oid).await?,
                        Some(n) => repo.odb.abbrev(&oid, n).await?,
                        None => oid.hex(),
                    })
                };
                if let Some(text) = text {
                    if verify {
                        found.push(format!("{mark}{text}"))
                    } else {
                        put!(format!("{mark}{text}"))
                    }
                }
            }
        }};
    }
    // What stands in for a revision when none is given.
    macro_rules! usual {
        () => {
            if let Some(name) = default.take()
                && let Some(oid) = repo.try_rev(&name).await?
            {
                rev!(&name, oid, false);
            }
        };
    }
    let show_path = |path: &std::path::Path, absolute: Option<bool>, natural: String| match absolute
    {
        Some(true) => path.display().to_string(),
        Some(false) => {
            let here = repo.host.cwd.display().to_string();
            let mut there = path.display().to_string();
            if repo.host.cwd.starts_with(path) {
                there.push('/');
            }
            let out = crate::repo::relative(
                &format!("{}/", here.trim_matches('/')),
                there.trim_start_matches('/'),
            );
            if out.is_empty() { "./".into() } else { out }
        }
        None => natural,
    };
    let mut at = 0;
    while at < args.len() {
        let arg = &args[at];
        at += 1;
        if only_paths {
            if !(revs_only || flags) || verify {
                let path = format!("{before}{arg}");
                if verify { found.push(path) } else { put!(path) }
            }
            continue;
        }
        let (name, value) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v)),
            _ => (arg.as_str(), None),
        };
        match (name, value) {
            ("--", None) => {
                only_paths = true;
                usual!();
                if !revs_only && !flags {
                    put!("--".to_string())
                }
            }
            ("--verify", None) => verify = true,
            ("-q" | "--quiet", None) => quiet = true,
            ("--sq", None) => as_sq = true,
            ("--not", None) => not = !not,
            ("--revs-only", None) => revs_only = true,
            ("--no-revs", None) => no_revs = true,
            ("--flags", None) => flags = true,
            ("--no-flags", None) => no_flags = true,
            ("--short", v) => {
                verify = true;
                short_len = Some(match v {
                    Some(v) => v.parse::<usize>().unwrap_or(0).clamp(4, 40),
                    None => 0,
                });
            }
            ("--abbrev-ref", v) => match v {
                None | Some("strict" | "loose") => abbrev_ref = Some(true),
                Some(v) => bail!("unknown mode for --abbrev-ref: {v}"),
            },
            ("--symbolic", None) => symbolic = Some(false),
            ("--symbolic-full-name", None) => symbolic = Some(true),
            ("--default", None) => {
                default = args.get(at).cloned();
                if default.is_none() {
                    bail!("--default requires an argument");
                }
                at += 1;
            }
            ("--prefix", None) => {
                let Some(given) = args.get(at) else {
                    bail!("--prefix requires an argument");
                };
                before = given.clone();
                at += 1;
            }
            ("--shared-index-path", None) => {}
            ("--exclude", Some(p)) => exclude.push(p.to_string()),
            ("--all" | "--branches" | "--tags" | "--remotes" | "--glob", v) => {
                let base = match name {
                    "--branches" => "refs/heads/",
                    "--tags" => "refs/tags/",
                    "--remotes" => "refs/remotes/",
                    _ => "refs/",
                };
                let glob = v.map(|v| {
                    let v = if v.starts_with("refs/") {
                        v.to_string()
                    } else {
                        format!("{base}{v}")
                    };
                    if crate::ignore::has_glob(&v) {
                        v
                    } else {
                        format!("{}/*", v.trim_end_matches('/'))
                    }
                });
                let skip = std::mem::take(&mut exclude);
                for (full, oid) in repo.list_refs(base).await? {
                    let hit = glob
                        .as_ref()
                        .is_none_or(|g| crate::ignore::wildmatch(g, &full, false, false));
                    let bare = full.strip_prefix(base).unwrap_or(&full);
                    if hit
                        && !skip.iter().any(|p| {
                            crate::ignore::wildmatch(p, bare, false, false)
                                || crate::ignore::wildmatch(p, &full, false, false)
                        })
                    {
                        rev!(&full, oid, not);
                    }
                }
            }
            ("--disambiguate", Some(prefix)) => {
                for oid in repo.odb.with_prefix(prefix).await? {
                    put!(oid.hex());
                }
            }
            ("--local-env-vars", None) => {
                for name in [
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                    "GIT_CONFIG",
                    "GIT_CONFIG_PARAMETERS",
                    "GIT_CONFIG_COUNT",
                    "GIT_OBJECT_DIRECTORY",
                    "GIT_DIR",
                    "GIT_WORK_TREE",
                    "GIT_IMPLICIT_WORK_TREE",
                    "GIT_GRAFT_FILE",
                    "GIT_INDEX_FILE",
                    "GIT_NO_REPLACE_OBJECTS",
                    "GIT_REPLACE_REF_BASE",
                    "GIT_PREFIX",
                    "GIT_SHALLOW_FILE",
                    "GIT_COMMON_DIR",
                ] {
                    repo.host.out(format!("{name}\n")).await?;
                }
            }
            ("--path-format", Some(v)) => {
                absolute = match v {
                    "absolute" => Some(true),
                    "relative" => Some(false),
                    _ => bail!("unknown argument to --path-format: {v}"),
                }
            }
            ("--git-dir", None) => put!(show_path(&repo.git_dir, absolute, repo.show_git_dir())),
            ("--absolute-git-dir", None) => put!(repo.git_dir.display().to_string()),
            ("--git-common-dir", None) => {
                let natural = if repo.common_dir == repo.git_dir {
                    repo.show_git_dir()
                } else {
                    repo.common_dir.display().to_string()
                };
                let natural = nearby(repo, &repo.common_dir, natural);
                put!(show_path(&repo.common_dir, absolute, natural));
            }
            ("--git-path", None) => {
                let Some(rest) = args.get(at) else {
                    bail!("--git-path requires an argument");
                };
                at += 1;
                let path = match rest.as_str() {
                    "index" => repo.index_path(),
                    r if r.starts_with("hooks") && repo.config.get("core.hookspath").is_some() => {
                        let base = repo.work_tree.as_deref().unwrap_or(&repo.git_dir);
                        let dir = crate::config::expand_home(
                            &repo.host,
                            repo.config.get("core.hookspath").unwrap_or_default(),
                        );
                        crate::host::resolve(base, &format!("{dir}{}", &r[5..]))
                    }
                    r if is_common(r) => vfs_join(&repo.common_dir, r),
                    r => vfs_join(&repo.git_dir, r),
                };
                let natural = if path.starts_with(&repo.git_dir) {
                    nearby(repo, &path, repo.show_git_path(rest))
                } else {
                    path.display().to_string()
                };
                put!(show_path(&path, absolute, natural));
            }
            ("--show-toplevel", None) => {
                let Some(top) = &repo.work_tree else {
                    bail!("this operation must be run in a work tree");
                };
                put!(show_path(top, absolute, top.display().to_string()));
            }
            ("--show-prefix", None) => put!(repo.prefix.clone()),
            ("--show-cdup", None) => {
                let up = if repo.work_tree.is_none() {
                    String::new()
                } else {
                    "../".repeat(repo.prefix.matches('/').count())
                };
                put!(up);
            }
            ("--show-superproject-working-tree", None) => {}
            ("--show-object-format", v) => match v {
                None | Some("storage" | "input" | "output") => put!("sha1".to_string()),
                Some(v) => bail!("unknown mode for --show-object-format: {v}"),
            },
            ("--show-ref-format", None) => put!("files".to_string()),
            ("--is-inside-git-dir", None) => {
                put!(repo.host.cwd.starts_with(&repo.git_dir).to_string())
            }
            ("--is-inside-work-tree", None) => put!(
                (repo
                    .work_tree
                    .as_ref()
                    .is_some_and(|t| repo.host.cwd.starts_with(t))
                    && !repo.host.cwd.starts_with(&repo.git_dir))
                .to_string()
            ),
            ("--is-bare-repository", None) => put!(repo.bare.to_string()),
            ("--is-shallow-repository", None) => put!(
                repo.host
                    .exists(&vfs_join(&repo.common_dir, "shallow"))
                    .await?
                    .to_string()
            ),
            ("--since" | "--after" | "--until" | "--before", Some(v)) => {
                let time = crate::date::parse_loose(repo, v).0;
                put!(format!(
                    "--{}={time}",
                    if matches!(name, "--since" | "--after") {
                        "max-age"
                    } else {
                        "min-age"
                    }
                ));
            }
            _ if arg.starts_with('-') && arg.len() > 1 && !verify => {
                let takes_revs = arg.starts_with("--max-count")
                    || arg.starts_with("-n")
                    || arg[1..].bytes().all(|b| b.is_ascii_digit());
                if !(no_flags || revs_only && !takes_revs) {
                    put!(arg.clone());
                }
            }
            _ => {
                let (minus, text) = match arg.strip_prefix('^') {
                    Some(rest) => (!not, rest),
                    None => (not, arg.as_str()),
                };
                // Ranges.
                let mut done = false;
                if !arg.starts_with('^')
                    && let Some((a, b)) = text.split_once("..")
                {
                    let (three, b) = match b.strip_prefix('.') {
                        Some(b) => (true, b),
                        None => (false, b),
                    };
                    let left = if a.is_empty() { "HEAD" } else { a };
                    let right = if b.is_empty() { "HEAD" } else { b };
                    if !(a.is_empty() && b.is_empty() && !three)
                        && let (Some(x), Some(y)) =
                            (repo.try_rev(left).await?, repo.try_rev(right).await?)
                    {
                        rev!(right, y, not);
                        rev!(left, x, three == not);
                        if three {
                            let (x, y) = (repo.peel_commit(x).await?, repo.peel_commit(y).await?);
                            for base in repo.merge_bases(x, &[y]).await? {
                                rev!(&base.hex(), base, !not);
                            }
                        }
                        done = true;
                    }
                }
                for (mark, itself) in [("^@", false), ("^!", true), ("^-", true)] {
                    if !done && let Some(at) = text.rfind(mark) {
                        let (base, tail) = (&text[..at], &text[at + 2..]);
                        let nth: usize = if mark == "^-" {
                            if tail.is_empty() {
                                1
                            } else {
                                tail.parse().unwrap_or(0)
                            }
                        } else {
                            0
                        };
                        if mark != "^-" && !tail.is_empty() || mark == "^-" && nth == 0 {
                            continue;
                        }
                        if let Some(oid) = repo.try_rev(base).await? {
                            let commit = repo.commit(&repo.peel_commit(oid).await?).await?;
                            if itself {
                                rev!(base, oid, not);
                            }
                            for (n, parent) in commit.parents.iter().enumerate() {
                                if nth == 0 || nth == n + 1 {
                                    rev!(&format!("{base}^{}", n + 1), *parent, itself != not);
                                }
                            }
                            done = true;
                        }
                    }
                }
                if done {
                    continue;
                }
                match repo.try_rev(text).await {
                    Ok(Some(oid)) => rev!(text, oid, minus),
                    Ok(None) | Err(GitError::Exit { .. }) if verify => {
                        if quiet {
                            return Ok(1);
                        }
                        bail!("Needed a single revision");
                    }
                    Err(e @ GitError::Exit { .. }) if text.contains("@{") => return Err(e),
                    Err(e) if !matches!(e, GitError::Exit { .. }) => return Err(e),
                    _ => {
                        if revs_only {
                            continue;
                        }
                        only_paths = true;
                        if repo.host.lstat(&repo.host.resolve(text)).await?.is_none()
                            || arg.starts_with('^')
                        {
                            let e = super::revargs::explain(repo, arg).await;
                            if !e.text().contains("no upstream") {
                                put!(arg.clone());
                            }
                            return Err(e);
                        }
                        usual!();
                        if !flags {
                            put!(arg.clone());
                        }
                    }
                }
            }
        }
    }
    usual!();
    if verify {
        let [one] = &found[..] else {
            if quiet {
                return Ok(1);
            }
            bail!("Needed a single revision");
        };
        put!(one.clone());
    }
    Ok(0)
}

pub(crate) async fn check_ref_format(host: &Host, args: &[String]) -> Res<i32> {
    if let [flag, name] = args
        && flag == "--branch"
    {
        if let Some(n) = name
            .strip_prefix("@{-")
            .and_then(|n| n.strip_suffix('}'))
            .and_then(|n| n.parse().ok())
        {
            let repo = Repo::discover(
                &std::sync::Arc::new(host.at(host.cwd.clone())),
                &Default::default(),
            )
            .await?;
            if let Some(repo) = repo
                && let Some(branch) = repo.previous_branch(n).await?
            {
                host.out(format!("{branch}\n")).await?;
                return Ok(0);
            }
        }
        if !valid_branch(name) {
            bail!("'{name}' is not a valid branch name");
        }
        host.out(format!("{name}\n")).await?;
        return Ok(0);
    }
    let given = parse(
        "check-ref-format",
        "normalize! print! allow-onelevel refspec-pattern!",
        args,
        Unknown::Error,
    )?;
    let [name] = &given.args[..] else {
        return Err(usage("check-ref-format", ""));
    };
    let mut name = name.clone();
    let normalize = given.has("normalize") || given.has("print");
    if normalize {
        name = name.trim_start_matches('/').to_string();
        while name.contains("//") {
            name = name.replace("//", "/");
        }
    }
    let checked = if given.has("refspec-pattern") {
        name.replacen('*', "x", 1)
    } else {
        name.clone()
    };
    let checked = if given.has("allow-onelevel") {
        format!("x/{checked}")
    } else {
        checked
    };
    if !valid_name(&checked) || !checked.contains('/') {
        return Ok(1);
    }
    if normalize {
        host.out(format!("{name}\n")).await?;
    }
    Ok(0)
}

pub(crate) async fn show_branch(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "a|all r|remotes color? no-color! more= list! no-name! current! sha1-name! merge-base! independent! \
        topo-order! topics! sparse! date-order! g|reflog?";
    let given = parse("show-branch", spec, args, Unknown::Error)?;
    let repo = &*repo;
    if given.has("reflog") {
        bail!("option '--reflog' is not supported");
    }
    let mut tips: Vec<(String, Oid)> = Vec::new();
    for arg in &given.args {
        match repo.try_rev(arg).await? {
            Some(oid) => tips.push((arg.clone(), repo.peel_commit(oid).await?)),
            None if crate::ignore::has_glob(arg) => {
                for (name, oid) in repo.list_refs("refs/").await? {
                    if crate::ignore::wildmatch(arg, short(&name), true, false) {
                        tips.push((short(&name).into(), repo.peel_commit(oid).await?));
                    }
                }
            }
            None => bail!("bad sha1 reference {arg}"),
        }
    }
    let head_ref = repo.head_ref().await?;
    let head = repo.head().await?;
    if given.args.is_empty() || given.has("all") || given.has("remotes") {
        let mut bases = Vec::new();
        if !given.has("remotes") || given.has("all") {
            bases.push("refs/heads/");
        }
        if given.has("remotes") || given.has("all") {
            bases.push("refs/remotes/");
        }
        for base in bases {
            for (name, oid) in repo.list_refs(base).await? {
                tips.push((short(&name).into(), oid));
            }
        }
    }
    let on = head_ref.as_deref().map(short).map(str::to_string);
    if given.has("current")
        && let (Some(on), Some(head)) = (&on, head)
        && !tips.iter().any(|t| t.0 == *on)
    {
        tips.push((on.clone(), head));
    }
    if tips.is_empty() {
        repo.host.err("No revs to be shown.\n").await?;
        return Ok(0);
    }
    if tips.len() > 26 {
        bail!("cannot handle more than 26 revs.");
    }
    let oids: Vec<Oid> = tips.iter().map(|t| t.1).collect();
    if given.has("merge-base") {
        let mut bases = vec![oids[0]];
        for oid in &oids[1..] {
            let mut next = Vec::new();
            for base in &bases {
                next.extend(repo.merge_bases(*base, &[*oid]).await?);
            }
            bases = next;
        }
        for base in &bases {
            repo.host.out(format!("{base}\n")).await?;
        }
        return Ok(i32::from(bases.is_empty()));
    }
    if given.has("independent") {
        for (n, oid) in oids.iter().enumerate() {
            let mut reached = false;
            for (m, other) in oids.iter().enumerate() {
                reached |=
                    m != n && (oid != other || m < n) && repo.is_ancestor(*oid, *other).await?;
            }
            if !reached {
                repo.host.out(format!("{oid}\n")).await?;
            }
        }
        return Ok(0);
    }
    let subject = async |oid: &Oid| -> Res<String> { Ok(repo.commit(oid).await?.subject()) };
    let is_head =
        |name: &str, oid: &Oid| head == Some(*oid) && on.as_deref().is_none_or(|on| on == name);
    let more = if given.has("list") {
        -1
    } else {
        given.number("more")?.unwrap_or(0)
    };
    if tips.len() > 1 || more < 0 {
        for (n, (name, oid)) in tips.iter().enumerate() {
            let mark = if is_head(name, oid) {
                '*'
            } else if more < 0 {
                ' '
            } else {
                '!'
            };
            let pad = if more < 0 {
                String::new()
            } else {
                " ".repeat(n)
            };
            repo.host
                .out(format!("{pad}{mark} [{name}] {}\n", subject(oid).await?))
                .await?;
        }
        if more < 0 {
            return Ok(0);
        }
        repo.host
            .out(format!("{}\n", "-".repeat(tips.len())))
            .await?;
    }
    // Which tips reach a commit.
    let mut walk = Walk::new(repo);
    for oid in &oids {
        walk.push(*oid, false).await?;
    }
    let mut commits = Vec::new();
    let mut shared_seen = 0;
    let mut reach: std::collections::HashMap<Oid, u32> = Default::default();
    for (n, oid) in oids.iter().enumerate() {
        *reach.entry(*oid).or_default() |= 1 << n;
    }
    while let Some(found) = walk.next().await? {
        let bits = reach.get(&found.oid).copied().unwrap_or(0);
        for parent in &found.parents {
            *reach.entry(*parent).or_default() |= bits;
        }
        let shared = bits.count_ones() as usize == oids.len();
        commits.push(found);
        if shared {
            shared_seen += 1;
            if shared_seen > more.max(0) {
                break;
            }
        }
    }
    let order = if given.has("date-order") {
        Order::Date
    } else {
        Order::Topo
    };
    if order == Order::Topo || order == Order::Date {
        commits = sort_topo(repo, commits, order).await?;
    }
    // Names by first parents: `main`, `main^`, `main~2`, then others.
    let mut names: std::collections::HashMap<Oid, (String, usize)> = Default::default();
    for (name, oid) in &tips {
        names.entry(*oid).or_insert_with(|| (name.clone(), 0));
    }
    let text = |(name, n): &(String, usize)| match n {
        0 => name.clone(),
        1 => format!("{name}^"),
        n => format!("{name}~{n}"),
    };
    loop {
        let mut changed = false;
        for found in &commits {
            let Some(own) = names.get(&found.oid).cloned() else {
                continue;
            };
            for (n, parent) in found.parents.iter().enumerate() {
                if names.contains_key(parent) {
                    continue;
                }
                let name = match n {
                    0 => (own.0.clone(), own.1 + 1),
                    n => (format!("{}^{}", text(&own), n + 1), 0),
                };
                names.insert(*parent, name);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut seen_shared = 0;
    for found in &commits {
        let bits = reach.get(&found.oid).copied().unwrap_or(0);
        let shared = bits.count_ones() as usize == oids.len();
        let merge = found.parents.len() > 1;
        if tips.len() > 1 {
            if merge && !given.has("sparse") && !oids.contains(&found.oid) && given.has("topics") {
                continue;
            }
            for (n, (name, oid)) in tips.iter().enumerate() {
                let mark = if bits & (1 << n) == 0 {
                    ' '
                } else if merge {
                    '-'
                } else if is_head(name, oid) {
                    '*'
                } else {
                    '+'
                };
                repo.host.out(mark.to_string()).await?;
            }
            repo.host.out(" ").await?;
        }
        if !given.has("no-name") {
            let name = match given.has("sha1-name") {
                true => repo.short(&found.oid).await?,
                false => names.get(&found.oid).map(&text).unwrap_or_default(),
            };
            repo.host.out(format!("[{name}] ")).await?;
        }
        repo.host
            .out(format!("{}\n", subject(&found.oid).await?))
            .await?;
        if shared {
            seen_shared += 1;
            if seen_shared > more.max(0) {
                break;
            }
        }
    }
    Ok(0)
}
/// Whether all working trees share what is there in the git directory.
fn is_common(path: &str) -> bool {
    let (top, rest) = path.split_once('/').unwrap_or((path, ""));
    match top {
        "refs" => !crate::refs::is_own(path),
        "logs" => rest.starts_with("refs") && !crate::refs::is_own(rest) || rest.is_empty(),
        "info" => rest != "sparse-checkout",
        "objects" | "packed-refs" | "config" | "hooks" | "branches" | "lost-found" | "remotes"
        | "rr-cache" | "worktrees" | "shallow" | "gc.pid" | "gc.log" | "common" => true,
        _ => false,
    }
}
