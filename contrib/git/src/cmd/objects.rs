//! Commands on single objects, and those that connect trees and the index.

use std::sync::Arc;

use crate::args::{Parsed, Unknown, parse, usage};
use crate::diff::list_tree;
use crate::error::{GitError, Res, bail, fatal};
use crate::hash::{Oid, object_id};
use crate::host::Host;
use crate::ignore::{Attr, Ignore};
use crate::index::{Entry, Index, join};
use crate::merge::{Favor, MergeOptions, TextOptions, merge_text};
use crate::object::{
    Commit, Kind, MODE_GITLINK, Tag, TreeEntry, encode_tree, mode_kind, name_from_bytes,
    parse_tree, quote, unquote,
};
use crate::pretty::Mailmap;
use crate::repo::Repo;

/// Put the files of a tree into an index below `dir` ("" or "a/").
pub(crate) async fn fill_index(repo: &Repo, index: &mut Index, tree: Oid, dir: &str) -> Res<()> {
    let sides = list_tree(repo, tree, dir).await?;
    let _lease = repo.host.lease(sides.len() * 100)?;
    let entries = sides.iter().map(|s| Entry::new(&s.path, s.mode, s.oid));
    if index.entries.is_empty() {
        index.set_all(entries.collect());
        index.know_tree(dir, tree);
    } else {
        entries.for_each(|e| index.put(e));
    }
    Ok(())
}

// ---- cat-file ----

/// The commit, tree and so on that an object leads to.
async fn as_kind(repo: &Repo, spec: &str, oid: Oid, kind: Kind) -> Res<Oid> {
    match kind {
        Kind::Commit => repo.peel_commit(oid).await,
        Kind::Tree => repo.tree_of(oid).await,
        Kind::Blob | Kind::Tag => {
            let mut at = oid;
            for _ in 0..100 {
                let object = repo.odb.read(&at).await?;
                if object.kind == kind {
                    return Ok(at);
                }
                if object.kind != Kind::Tag {
                    break;
                }
                at = Tag::parse(&object.data)?.target;
            }
            bail!("git cat-file {spec}: bad file")
        }
    }
}

fn tree_line(repo: &Repo, entry: &TreeEntry) -> String {
    let kind = mode_kind(entry.mode);
    format!(
        "{:06o} {kind} {}\t{}",
        entry.mode,
        entry.oid,
        repo.quote(&entry.name)
    )
}

pub(crate) async fn cat_file(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "cat-file",
        "t! s! e! p! batch? batch-check? batch-command? batch-all-objects! buffer unordered z! Z! \
         follow-symlinks! textconv! filters! path= allow-unknown-type use-mailmap mailmap",
        args,
        Unknown::Error,
    )?;
    let wrong = |text: String| usage("cat-file", &format!("fatal: {text}\n\n"));
    let modes: Vec<&str> = [
        "t",
        "s",
        "e",
        "p",
        "batch-all-objects",
        "textconv",
        "filters",
    ]
    .into_iter()
    .filter(|m| given.has(m))
    .collect();
    let dashed = |m: &str| match m.len() {
        1 => format!("-{m}"),
        _ => format!("--{m}"),
    };
    if let [a, b, ..] = modes[..] {
        return Err(GitError::error(
            129,
            format!(
                "options '{}' and '{}' cannot be used together",
                dashed(b),
                dashed(a)
            ),
        ));
    }
    let mode = modes.first().copied();
    let converts = matches!(mode, Some("textconv" | "filters"));
    if given.has("path") && !converts {
        return Err(wrong(
            "'--path=<path|tree-ish>' needs '--filters' or '--textconv'".into(),
        ));
    }
    let names = match given.has("mailmap") || given.has("use-mailmap") {
        true => Some(Mailmap::load(repo).await?),
        false => None,
    };
    for name in ["batch", "batch-check", "batch-command"] {
        if given.has(name) {
            if let Some(mode @ ("t" | "s" | "e" | "p")) = mode {
                return Err(wrong(format!("'-{mode}' is incompatible with batch mode")));
            }
            if !converts && !given.args.is_empty() {
                return Err(wrong("batch modes take no arguments".into()));
            }
            return batch(repo, &given, name, names.as_ref()).await;
        }
    }
    for name in ["follow-symlinks", "buffer", "batch-all-objects", "z", "Z"] {
        if given.has(name) {
            return Err(wrong(format!("'{}' requires a batch mode", dashed(name))));
        }
    }
    let repo = &*repo;
    let host = &repo.host;
    match (mode, given.args.len()) {
        (Some(m), 0) if converts => {
            return Err(wrong(format!("<rev> required with '{}'", dashed(m))));
        }
        (Some(m), 0) => return Err(wrong(format!("<object> required with '-{m}'"))),
        (Some(_), 1) | (None, 2) => {}
        (Some(_), _) => return Err(wrong("too many arguments".into())),
        (None, 0) => return Err(usage("cat-file", "")),
        (None, n) => {
            return Err(wrong(format!(
                "only two arguments allowed in <type> <object> mode, not {n}"
            )));
        }
    }
    if converts {
        let spec = &given.args[0];
        let oid = repo.rev(spec).await?;
        let path = given
            .value("path")
            .or_else(|| spec.split_once(':').map(|p| p.1));
        let Some(path) = path else {
            bail!("<object>:<path> required, only <object> '{spec}' given");
        };
        let blob = repo.odb.blob(&oid).await?;
        let done = match given.has("filters") {
            true => repo.smudge(path, &blob.data).await?,
            false => None,
        };
        host.out(done.as_deref().unwrap_or(&blob.data)).await?;
        return Ok(0);
    }
    let (spec, want) = match (mode, &given.args[..]) {
        (Some(_), [spec]) => (spec, None),
        (None, [kind, spec]) => {
            let kind = Kind::parse(kind.as_bytes())
                .ok_or_else(|| fatal!("invalid object type \"{kind}\""))?;
            (spec, Some(kind))
        }
        _ => return Err(usage("cat-file", "")),
    };
    let oid = match repo.try_rev(spec).await? {
        Some(oid) => oid,
        None => {
            let e = super::revargs::explain(repo, spec).await;
            if e.text().contains("ambiguous argument") {
                bail!("Not a valid object name {spec}");
            }
            return Err(e);
        }
    };
    if mode == Some("e") {
        return Ok(i32::from(!repo.odb.contains(&oid).await?));
    }
    if let Some("t" | "s") = mode {
        let Some((kind, size)) = repo.odb.header(&oid).await? else {
            bail!("git cat-file: could not get object info");
        };
        let text = match (mode, &names) {
            (Some("t"), _) => kind.to_string(),
            (_, Some(names)) if matches!(kind, Kind::Commit | Kind::Tag) => {
                let object = repo.odb.read(&oid).await?;
                map_people(names, &object.data).len().to_string()
            }
            _ => size.to_string(),
        };
        host.out(format!("{text}\n")).await?;
        return Ok(0);
    }
    let oid = match want {
        Some(kind) => as_kind(repo, spec, oid, kind).await?,
        None => oid,
    };
    let Some(object) = repo.odb.read_opt(&oid).await? else {
        bail!("Not a valid object name {spec}");
    };
    if mode == Some("p") && object.kind == Kind::Tree {
        for entry in parse_tree(&object.data)? {
            host.out(tree_line(repo, &entry) + "\n").await?;
        }
        return Ok(0);
    }
    match &names {
        Some(names) if matches!(object.kind, Kind::Commit | Kind::Tag) => {
            host.out(map_people(names, &object.data)).await?;
        }
        _ => host.out(&object.data).await?,
    }
    Ok(0)
}

/// A commit or tag with its people as `.mailmap` has them.
fn map_people(names: &Mailmap, data: &[u8]) -> Vec<u8> {
    let head = data
        .windows(2)
        .position(|w| w == b"\n\n")
        .unwrap_or(data.len());
    let mut out = Vec::with_capacity(data.len());
    for line in data[..head].split_inclusive(|b| *b == b'\n') {
        let mapped = [&b"author "[..], b"committer ", b"tagger "]
            .iter()
            .find_map(|word| {
                let rest = line.strip_prefix(*word)?;
                let end = rest.iter().position(|b| *b == b'>')?;
                let open = rest[..end].iter().position(|b| *b == b'<')?;
                let old = crate::object::Ident {
                    name: name_from_bytes(rest[..open].trim_ascii()),
                    email: name_from_bytes(&rest[open + 1..end]),
                    ..Default::default()
                };
                let new = names.map(&old);
                let mut out = word.to_vec();
                out.extend_from_slice(&crate::object::name_to_bytes(&format!(
                    "{} <{}",
                    new.name, new.email
                )));
                out.extend_from_slice(&rest[end..]);
                Some(out)
            });
        match mapped {
            Some(mapped) => out.extend(mapped),
            None => out.extend_from_slice(line),
        }
    }
    out.extend_from_slice(&data[head..]);
    out
}

/// How `cat-file` prints in its batch modes.
struct Batch<'a> {
    format: &'a str,
    end: &'a str,
    /// A path or other text comes after the name.
    split: bool,
    follow: bool,
    convert: Option<&'a str>,
    names: Option<&'a Mailmap>,
}

async fn batch(repo: &Repo, given: &Parsed, mode: &str, names: Option<&Mailmap>) -> Res<i32> {
    let format = given
        .value(mode)
        .unwrap_or("%(objectname) %(objecttype) %(objectsize)");
    let mut rest = format;
    let mut split = false;
    while let Some(atom) = next_atom("cat-file", &mut rest, &mut String::new())? {
        match atom {
            "objectname" | "objecttype" | "objectsize" | "objectsize:disk" | "deltabase"
            | "objectmode" => {}
            "rest" => split = true,
            _ => bail!("bad cat-file format: %({atom})"),
        }
    }
    let input_nul = given.has("z") || given.has("Z");
    let convert = given.last_of(&["textconv", "filters"]);
    let run = Batch {
        format,
        end: if given.has("Z") { "\0" } else { "\n" },
        split: split || convert.is_some(),
        follow: given.has("follow-symlinks"),
        convert,
        names,
    };
    if given.has("batch-all-objects") {
        for oid in repo.odb.all().await? {
            batch_one(repo, &run, &oid.hex(), mode == "batch").await?;
        }
        return Ok(0);
    }
    let input = repo.host.read_stdin().await?;
    let by = if input_nul { 0 } else { b'\n' };
    if input.is_empty() {
        return Ok(0);
    }
    let input = input.strip_suffix(&[by]).unwrap_or(&input);
    for line in input.split(|b| *b == by) {
        repo.host.tick(1).await?;
        let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line));
        if mode != "batch-command" {
            batch_one(repo, &run, &line, mode == "batch").await?;
            continue;
        }
        if line.is_empty() {
            bail!("empty command in input");
        }
        if line.starts_with(|c: char| c.is_ascii_whitespace()) {
            bail!("whitespace before command: '{line}'");
        }
        let known = ["contents", "info", "flush"]
            .into_iter()
            .find_map(|c| Some((c, line.strip_prefix(c)?)));
        match known {
            Some(("flush", "")) if given.has("buffer") => {}
            Some(("flush", "")) => bail!("flush is only for --buffer mode"),
            Some(("flush", _)) => bail!("flush takes no arguments"),
            Some((command, rest)) => match rest.strip_prefix(' ') {
                Some(rest) => batch_one(repo, &run, rest, command == "contents").await?,
                None => bail!("{command} requires arguments"),
            },
            None => bail!("unknown command: '{line}'"),
        }
    }
    Ok(0)
}

/// `--follow-symlinks`: where a path of a tree leads to, or what to say.
async fn follow_links(repo: &Repo, spec: &str) -> Res<Result<Oid, String>> {
    let missing = || Err(format!("{spec} missing"));
    let Some((rev, path)) = spec.split_once(':').filter(|s| !s.0.is_empty()) else {
        return Ok(repo
            .try_rev(spec)
            .await?
            .ok_or_else(|| format!("{spec} missing")));
    };
    let Some(root) = repo.try_rev(rev).await? else {
        return Ok(missing());
    };
    let root = repo.tree_of(root).await?;
    let mut todo: Vec<String> = path.rsplit('/').map(str::to_string).collect();
    let mut dirs = vec![root];
    let mut last = None;
    let mut hops = 0;
    while let Some(part) = todo.pop() {
        repo.host.tick(1).await?;
        match part.as_str() {
            "" => continue,
            ".." => {
                dirs.pop();
                if dirs.is_empty() {
                    let rest: Vec<&str> = todo.iter().rev().map(String::as_str).collect();
                    let out = std::iter::once("..")
                        .chain(rest)
                        .collect::<Vec<_>>()
                        .join("/");
                    return Ok(Err(format!("symlink {}\n{out}", out.len())));
                }
                last = None;
                continue;
            }
            _ => {}
        }
        if last.is_some() {
            return Ok(Err(format!("notdir {}\n{spec}", spec.len())));
        }
        let Some((mode, oid)) = repo.lookup(dirs[dirs.len() - 1], &part).await? else {
            return Ok(match hops {
                0 => missing(),
                _ => Err(format!("dangling {}\n{spec}", spec.len())),
            });
        };
        if mode == crate::object::MODE_LINK {
            hops += 1;
            if hops > 40 {
                return Ok(Err(format!("loop {}\n{spec}", spec.len())));
            }
            let target = crate::object::text(&repo.odb.blob(&oid).await?.data);
            if target.starts_with('/') {
                return Ok(Err(format!("symlink {}\n{target}", target.len())));
            }
            todo.extend(target.rsplit('/').map(str::to_string));
        } else if mode_kind(mode) == Kind::Tree {
            dirs.push(oid);
        } else {
            last = Some(oid);
        }
    }
    Ok(Ok(last.unwrap_or(dirs[dirs.len() - 1])))
}

async fn batch_one(repo: &Repo, run: &Batch<'_>, line: &str, contents: bool) -> Res<()> {
    let host = &repo.host;
    let end = run.end;
    let (name, rest) = match line.split_once([' ', '\t']).filter(|_| run.split) {
        Some((name, rest)) => (name, rest.trim_start_matches([' ', '\t'])),
        None => (line, ""),
    };
    let resolved = match run.follow {
        true => match follow_links(repo, name).await? {
            Ok(oid) => Ok(Some(oid)),
            Err(text) => return host.out(text + end).await,
        },
        false => repo.try_rev(name).await,
    };
    let oid = match resolved {
        Ok(oid) => oid,
        Err(e) if e.is_recoverable() && e.text().contains("ambiguous") => {
            return host.out(format!("{name} ambiguous{end}")).await;
        }
        Err(e) if e.is_recoverable() => None,
        Err(e) => return Err(e),
    };
    let found = match oid {
        Some(oid) => repo.odb.header(&oid).await?.map(|h| (oid, h)),
        None => None,
    };
    let Some((oid, (kind, size))) = found else {
        return host.out(format!("{name} missing{end}")).await;
    };
    let mut out = String::new();
    let mut format = run.format;
    while let Some(atom) = next_atom("cat-file", &mut format, &mut out)? {
        match atom {
            "objectname" => out.push_str(&oid.hex()),
            "objecttype" => out.push_str(kind.name()),
            "objectsize" | "objectsize:disk" => out.push_str(&size.to_string()),
            "deltabase" => out.push_str(&Oid::ZERO.hex()),
            "rest" => out.push_str(rest),
            _ => {}
        }
    }
    host.out(out + end).await?;
    if !contents {
        return Ok(());
    }
    let object = repo.odb.read(&oid).await?;
    match (kind, run.convert, run.names) {
        (Kind::Blob, Some(_), _) if rest.is_empty() => bail!("missing path for '{oid}'"),
        (Kind::Blob, Some("filters"), _) => {
            let done = repo.smudge(rest, &object.data).await?;
            host.out(done.as_deref().unwrap_or(&object.data)).await?;
        }
        (Kind::Commit | Kind::Tag, _, Some(names)) => {
            host.out(map_people(names, &object.data)).await?;
        }
        _ => host.out(&object.data).await?,
    }
    host.out(end).await
}

// ---- writing objects ----

pub(crate) async fn hash_object(
    host: &Arc<Host>,
    found: Option<Repo>,
    args: &[String],
) -> Res<i32> {
    let given = parse(
        "hash-object",
        "t= w stdin stdin-paths no-filters! path= literally",
        args,
        Unknown::Error,
    )?;
    let wrong = if given.has("stdin-paths") {
        if given.has("stdin") {
            Some("Can't use --stdin-paths with --stdin")
        } else if !given.args.is_empty() {
            Some("Can't specify files with --stdin-paths")
        } else {
            given
                .has("path")
                .then_some("Can't use --stdin-paths with --path")
        }
    } else if given.has("path") && given.has("no-filters") {
        Some("Can't use --path with --no-filters")
    } else {
        (given.count("stdin") > 1).then_some("Multiple --stdin arguments are not supported")
    };
    if let Some(wrong) = wrong {
        return Err(usage("hash-object", &format!("error: {wrong}\n")));
    }
    let kind = given.value("t").unwrap_or("blob");
    let kind =
        Kind::parse(kind.as_bytes()).ok_or_else(|| fatal!("invalid object type \"{kind}\""))?;
    if given.has("w") && found.is_none() {
        bail!("not a git repository (or any of the parent directories): .git");
    }
    let mut inputs: Vec<(Option<String>, Vec<u8>)> = Vec::new();
    if given.has("stdin") {
        inputs.push((
            given.value("path").map(str::to_string),
            host.read_stdin().await?,
        ));
    }
    let mut paths = given.args.clone();
    if given.has("stdin-paths") {
        paths = super::files::path_lines(&host.read_stdin().await?, false);
    }
    let mut paths = paths.into_iter();
    loop {
        let (path, data) = if let Some(next) = inputs.pop() {
            next
        } else if let Some(path) = paths.next() {
            let full = host.resolve(&path);
            if host.is_dir(&full).await? {
                bail!("Unable to hash {path}");
            }
            let Some(data) = host.read_opt(&full).await? else {
                bail!("could not open '{path}' for reading: No such file or directory");
            };
            (Some(given.value("path").map_or(path, str::to_string)), data)
        } else {
            return Ok(0);
        };
        let data = match (&found, path) {
            (Some(repo), Some(path)) if kind == Kind::Blob && !given.has("no-filters") => {
                match repo.repo_path(&path) {
                    Ok(path) => repo.clean(&path, data).await?,
                    Err(_) => data,
                }
            }
            _ => data,
        };
        if !given.has("literally") {
            for (error, id, text) in super::upkeep::problems(kind, &data, true) {
                if error {
                    let more = if id == "badTree" {
                        "error: too-short tree object\n"
                    } else {
                        ""
                    };
                    return Err(GitError::Exit {
                        code: 128,
                        message: format!(
                            "{more}error: object fails fsck: {id}: {text}\nfatal: refusing to create malformed object\n"
                        ),
                    });
                }
            }
        }
        let oid = match &found {
            Some(repo) if given.has("w") => repo.odb.write(kind, &data).await?,
            _ => {
                host.tick(1 + data.len() as u64 / 64).await?;
                object_id(kind.name(), &data)
                    .ok_or_else(|| fatal!("this content is a known SHA-1 attack"))?
            }
        };
        host.out(format!("{oid}\n")).await?;
    }
}

/// The text of a format up to its next `%(atom)`, which is returned.
pub(crate) fn next_atom<'a>(
    command: &str,
    rest: &mut &'a str,
    out: &mut String,
) -> Res<Option<&'a str>> {
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        *rest = &rest[at + 1..];
        let byte = rest
            .strip_prefix('x')
            .and_then(|r| r.get(..2))
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if let Some(byte) = byte {
            out.push(byte as char);
            *rest = &rest[3..];
        } else if let Some(after) = rest.strip_prefix('%') {
            out.push('%');
            *rest = after;
        } else if let Some(after) = rest.strip_prefix('n') {
            out.push('\n');
            *rest = after;
        } else if let Some(after) = rest.strip_prefix('(') {
            let Some((atom, after)) = after.split_once(')') else {
                bail!("bad {command} format: element '{rest}' does not end in ')'");
            };
            *rest = after;
            return Ok(Some(atom));
        } else {
            bail!("bad {command} format: element '{rest}' does not start with '('");
        }
    }
    out.push_str(rest);
    *rest = "";
    Ok(None)
}

pub(crate) async fn mktag(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("mktag", "strict", args, Unknown::Error)?;
    let data = repo.host.read_stdin().await?;
    let mut wrong: Vec<(bool, String)> = Vec::new();
    if !data.windows(2).any(|w| w == b"\n\n") && !data.ends_with(b"\n") {
        wrong.push((true, "unterminatedHeader: unterminated header".into()));
    } else {
        for (error, id, text) in super::upkeep::problems(Kind::Tag, &data, true) {
            wrong.push((error, format!("{id}: {text}")));
        }
    }
    if wrong.is_empty() {
        let mut lines = data.split(|b| *b == b'\n').skip(2);
        let name = name_from_bytes(&lines.next().unwrap_or(b"")[4..]);
        if !crate::refs::valid_name(&format!("refs/tags/{name}")) {
            wrong.push((false, format!("badTagName: invalid 'tag' name: {name}")));
        }
        let mut next = lines.next().unwrap_or(b"");
        if next.starts_with(b"tagger ") {
            next = lines.next().unwrap_or(b"");
        } else {
            wrong.push((
                false,
                "missingTaggerEntry: invalid format - expected 'tagger' line".into(),
            ));
        }
        if !next.is_empty() && !next.starts_with(b"gpgsig") {
            wrong.push((
                false,
                "extraHeaderEntry: invalid format - extra header(s) after 'tagger'".into(),
            ));
        }
    }
    for (error, text) in wrong {
        let error = error || given.flag("strict") != Some(false);
        let word = if error { "error" } else { "warning" };
        repo.host
            .err(format!("{word}: tag input does not pass fsck: {text}\n"))
            .await?;
        if error {
            bail!("tag on stdin did not pass our strict fsck check");
        }
    }
    let tag =
        Tag::parse(&data).map_err(|_| fatal!("tag on stdin did not pass our strict fsck check"))?;
    match repo.odb.header(&tag.target).await? {
        Some((kind, _)) if kind == tag.kind => {}
        Some((kind, _)) => bail!(
            "object '{}' tagged as '{}', but is a '{kind}' type",
            tag.target,
            tag.kind
        ),
        None => bail!("could not read tagged object '{}'", tag.target),
    }
    let oid = repo.odb.write(Kind::Tag, &data).await?;
    repo.host.out(format!("{oid}\n")).await?;
    Ok(0)
}

pub(crate) async fn mktree(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("mktree", "z missing batch", args, Unknown::Error)?;
    let input = repo.host.read_stdin().await?;
    let nul = given.has("z");
    let end = if nul { 0 } else { b'\n' };
    let mut entries: Vec<TreeEntry> = Vec::new();
    let batch = given.has("batch");
    let lines = input.split_inclusive(|b| *b == end);
    for line in lines {
        repo.host.tick(1).await?;
        let line = line.strip_suffix(&[end]).unwrap_or(line);
        if line.is_empty() {
            if !batch {
                bail!("input format error: (blank line only valid in batch mode)");
            }
            let tree = encode_tree(&mut entries);
            let oid = repo.odb.write(Kind::Tree, &tree).await?;
            repo.host.out(format!("{oid}\n")).await?;
            entries.clear();
            continue;
        }
        let text = String::from_utf8_lossy(line).into_owned();
        let bad = || fatal!("input format error: {text}");
        let tab = line.iter().position(|b| *b == b'\t').ok_or_else(bad)?;
        let head = String::from_utf8_lossy(&line[..tab]).into_owned();
        let words: Vec<&str> = head.split(' ').collect();
        let [mode, kind, oid] = words[..] else {
            return Err(bad());
        };
        let mode = u32::from_str_radix(mode, 8).map_err(|_| bad())?;
        let oid = Oid::parse(oid).ok_or_else(bad)?;
        let name = match unquote(&line[tab + 1..]).filter(|_| !nul) {
            Some((name, _)) => name_from_bytes(&name),
            None => name_from_bytes(&line[tab + 1..]),
        };
        if mode_kind(mode).name() != kind {
            bail!(
                "entry '{name}' object type ({kind}) doesn't match mode type ({})",
                mode_kind(mode)
            );
        }
        if name.contains('/') {
            bail!("path {name} contains slash");
        }
        if mode != MODE_GITLINK && !given.has("missing") && !repo.odb.contains(&oid).await? {
            bail!("entry '{name}' object {oid} is unavailable");
        }
        entries.push(TreeEntry { mode, name, oid });
    }
    if batch && entries.is_empty() {
        return Ok(0);
    }
    let oid = repo
        .odb
        .write(Kind::Tree, &encode_tree(&mut entries))
        .await?;
    repo.host.out(format!("{oid}\n")).await?;
    Ok(0)
}

pub(crate) async fn commit_tree(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("commit-tree", "p= m= F= S|gpg-sign?", args, Unknown::Error)?;
    let [tree] = &given.args[..] else {
        bail!("must give exactly one tree");
    };
    // As upstream, what is given has to be the thing itself.
    let exact = async |spec: &str, kind: Kind| -> Res<Oid> {
        let Some(oid) = repo.try_rev(spec).await? else {
            bail!("not a valid object name {spec}");
        };
        match repo.odb.header(&oid).await? {
            Some((found, _)) if found == kind => Ok(oid),
            _ => bail!("{oid} is not a valid '{kind}' object"),
        }
    };
    let tree = exact(tree, Kind::Tree).await?;
    if given.has("gpg-sign") {
        return Err(GitError::error(
            1,
            "cannot run gpg: No such file or directory\nerror: gpg failed to sign the data:\n(no gpg output)",
        ));
    }
    let mut parents = Vec::new();
    for spec in given.values("p") {
        let parent = exact(&spec, Kind::Commit).await?;
        if parents.contains(&parent) {
            repo.host
                .err(format!("error: duplicate parent {parent} ignored\n"))
                .await?;
        } else {
            parents.push(parent);
        }
    }
    let mut message = String::new();
    for (name, value) in &given.given {
        let Some(value) = value else { continue };
        let text = match name.as_str() {
            "m" if value.is_empty() || value.ends_with('\n') => value.clone(),
            "m" => format!("{value}\n"),
            "F" if value == "-" => crate::object::text(&repo.host.read_stdin().await?),
            "F" => match repo.host.read_opt(&repo.host.resolve(value)).await? {
                Some(data) => crate::object::text(&data),
                None => bail!("could not open '{value}' for reading: No such file or directory"),
            },
            _ => continue,
        };
        if !message.is_empty() {
            message.push('\n');
        }
        message.push_str(&text);
    }
    if message.is_empty() && given.values("m").is_empty() && given.values("F").is_empty() {
        message = crate::object::text(&repo.host.read_stdin().await?);
    }
    let commit = Commit {
        tree,
        parents,
        author: repo.ident("author")?,
        committer: repo.ident("committer")?,
        extra: Vec::new(),
        message,
    };
    let oid = repo.write_commit(&commit).await?;
    repo.host.out(format!("{oid}\n")).await?;
    Ok(0)
}

// ---- trees and the index ----

pub(crate) async fn ls_tree(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "ls-tree",
        "d r t l|long z name-only name-status object-only full-name full-tree abbrev? format=",
        args,
        Unknown::Error,
    )?;
    let kinds: Vec<&str> = ["long", "name-only", "name-status", "object-only"]
        .into_iter()
        .filter(|k| given.has(k))
        .collect();
    if let [a, b, ..] = kinds[..] {
        return Err(GitError::error(
            129,
            format!("options '--{b}' and '--{a}' cannot be used together"),
        ));
    }
    if given.has("format") && !kinds.is_empty() {
        return Err(usage(
            "ls-tree",
            "fatal: --format can't be combined with other format-altering options\n\n",
        ));
    }
    let Some((spec, paths)) = given.args.split_first() else {
        return Err(usage("ls-tree", ""));
    };
    let Some(oid) = repo.try_rev(spec).await? else {
        bail!("Not a valid object name {spec}");
    };
    let root = repo.tree_of(oid).await.map_err(|e| {
        if e.is_recoverable() {
            fatal!("not a tree object")
        } else {
            e
        }
    })?;
    let prefix = if given.has("full-tree") {
        String::new()
    } else {
        repo.prefix.clone()
    };
    let show = |path: &str| match given.has("full-name") || given.has("full-tree") {
        true => path.to_string(),
        false => crate::repo::relative(&prefix, path),
    };
    let abbrev = match (given.has("abbrev"), given.number("abbrev")?) {
        (false, _) => None,
        (_, Some(n)) => Some(n.clamp(4, 40) as usize),
        _ => Some(repo.abbrev_len().await?),
    };
    let mut wanted = Vec::new();
    for path in paths {
        let full = crate::pathspec::normalize(&prefix, path)
            .ok_or_else(|| fatal!("{path}: '{path}' is outside repository"))?;
        wanted.push((full, path.ends_with('/')));
    }
    if wanted.is_empty() && !prefix.is_empty() {
        wanted.push((prefix.trim_end_matches('/').to_string(), true));
    }
    wanted.sort();
    let end = if given.has("z") { '\0' } else { '\n' };
    // Depth first, in the order of the tree.
    let mut stack: Vec<(String, TreeEntry)> = Vec::new();
    let enter = |stack: &mut Vec<(String, TreeEntry)>, dir: &str, entries: Vec<TreeEntry>| {
        stack.extend(entries.into_iter().rev().map(|e| (join(dir, &e.name), e)));
    };
    enter(&mut stack, "", repo.odb.tree(&root).await?);
    while let Some((path, entry)) = stack.pop() {
        repo.host.tick(1).await?;
        let mut listed = wanted.is_empty();
        let mut inside = given.has("r");
        for (want, dir) in &wanted {
            if want.is_empty()
                || path.starts_with(&format!("{want}/"))
                || (path == *want && !(*dir && entry.is_tree()))
            {
                listed = true;
            } else if want.starts_with(&format!("{path}/")) || (path == *want && *dir) {
                inside = true;
            }
        }
        let on_the_way = !listed && inside && entry.is_tree();
        if !listed && !on_the_way {
            continue;
        }
        let descend = entry.is_tree()
            && (on_the_way || given.has("r"))
            && !(given.has("d") && !given.has("r") && listed);
        let shown = match entry.is_tree() {
            true if on_the_way => given.has("t"),
            true => !descend || given.has("t") || given.has("d"),
            false => !given.has("d") && listed,
        };
        if shown {
            let kind = mode_kind(entry.mode);
            let oid = match abbrev {
                Some(n) => repo.odb.abbrev(&entry.oid, n).await?,
                None => entry.oid.hex(),
            };
            let name = show(&path);
            let name = if given.has("z") {
                name
            } else {
                repo.quote(&name)
            };
            let size = match kind {
                Kind::Blob
                    if given.has("l") || given.has("long") || given.value("format").is_some() =>
                {
                    repo.odb
                        .header(&entry.oid)
                        .await?
                        .map_or("BAD".into(), |h| h.1.to_string())
                }
                _ => "-".into(),
            };
            let line = if let Some(format) = given.value("format") {
                let mut out = String::new();
                let mut rest = format;
                while let Some(atom) = next_atom("ls-tree", &mut rest, &mut out)? {
                    match atom {
                        "objectmode" => out.push_str(&format!("{:06o}", entry.mode)),
                        "objecttype" => out.push_str(kind.name()),
                        "objectname" => out.push_str(&oid),
                        "objectsize" => out.push_str(&size),
                        "objectsize:padded" => out.push_str(&format!("{size:>7}")),
                        "path" => out.push_str(&name),
                        _ => bail!("bad ls-tree format: %({atom})"),
                    }
                }
                out
            } else if given.has("name-only") || given.has("name-status") {
                name
            } else if given.has("object-only") {
                oid
            } else if given.has("long") {
                format!("{:06o} {kind} {oid} {size:>7}\t{name}", entry.mode)
            } else {
                format!("{:06o} {kind} {oid}\t{name}", entry.mode)
            };
            repo.host.out(format!("{line}{end}")).await?;
        }
        if descend {
            let entries = repo.odb.tree(&entry.oid).await?;
            enter(&mut stack, &path, entries);
        }
    }
    Ok(0)
}

pub(crate) async fn write_tree(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("write-tree", "missing-ok prefix=", args, Unknown::Error)?;
    let mut index = Index::load(repo).await?;
    let conflicts: Vec<String> = index
        .entries
        .iter()
        .filter(|e| e.stage > 0)
        .map(|e| format!("{}: unmerged ({})\n", e.path, e.oid))
        .collect();
    if !conflicts.is_empty() {
        return Err(GitError::Exit {
            code: 128,
            message: format!(
                "{}fatal: git-write-tree: error building trees\n",
                conflicts.concat()
            ),
        });
    }
    let mut tree = index.write_tree(&repo.odb).await?;
    if let Some(prefix) = given.value("prefix") {
        let path = prefix.trim_matches('/');
        tree = match repo.lookup(tree, path).await? {
            Some((mode, oid)) if mode_kind(mode) == Kind::Tree => oid,
            _ => bail!("git-write-tree: prefix {prefix} not found"),
        };
    }
    // Saves the trees that are known now.
    index.save(repo).await?;
    repo.host.out(format!("{tree}\n")).await?;
    Ok(0)
}

pub(crate) async fn read_tree(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "read-tree",
        "m! reset! u! i! n|dry-run v prefix= empty! index-output= trivial! aggressive! q|quiet no-sparse-checkout! exclude-per-directory=",
        args,
        Unknown::Error,
    )?;
    let (merge, reset) = (given.has("m"), given.has("reset"));
    let prefix = given.value("prefix");
    if usize::from(merge) + usize::from(reset) + usize::from(prefix.is_some()) > 1 {
        bail!("Which one? -m, --reset, or --prefix?");
    }
    if prefix.is_some_and(|p| p.starts_with('/')) {
        bail!("Invalid prefix, prefix cannot start with '/'");
    }
    let mut index = Index::load(repo).await?;
    if (merge || prefix.is_some()) && index.has_conflicts() {
        bail!("You need to resolve your current index first");
    }
    let mut trees = Vec::new();
    for spec in &given.args {
        let Some(oid) = repo.try_rev(spec).await? else {
            bail!("Not a valid object name {spec}");
        };
        trees.push(repo.tree_of(oid).await.map_err(|e| {
            if e.is_recoverable() {
                fatal!("failed to unpack tree object {spec}")
            } else {
                e
            }
        })?);
    }
    let merges = merge || reset || prefix.is_some();
    if trees.is_empty() && !given.has("empty") && !merges {
        repo.host
            .err("warning: read-tree: emptying the index with no arguments is deprecated; use --empty\n")
            .await?;
    } else if !trees.is_empty() && given.has("empty") {
        bail!("passing trees as arguments contradicts --empty");
    }
    let (update, index_only) = (given.has("u"), given.has("i"));
    if update && index_only {
        bail!("-u and -i at the same time makes no sense");
    }
    if (update || index_only) && !merges {
        bail!(
            "{} is meaningless without -m, --reset, or --prefix",
            if update { "-u" } else { "-i" }
        );
    }
    let repo = &*repo;
    if merges {
        if trees.is_empty() {
            bail!("you must specify at least one tree to merge");
        }
        if !index_only {
            repo.top()?;
        }
        let run = Unpack {
            repo,
            ignore: Ignore::load(repo, true, &[]).await?,
            before: index.copy(&repo.host)?,
            update,
            index_only,
            reset,
            aggressive: given.has("aggressive"),
            dry: given.has("dry-run"),
        };
        run.run(&mut index, &trees, prefix).await?;
    } else {
        index = Index::default();
        for tree in trees {
            fill_index(repo, &mut index, tree, "").await?;
        }
    }
    if !given.has("dry-run") {
        match given.value("index-output") {
            Some(path) => {
                let bytes = index.encode()?;
                repo.host.write(&repo.host.resolve(path), &bytes).await?;
            }
            None => index.save(repo).await?,
        }
    }
    Ok(0)
}

type Version = (u32, Oid);

/// What a merge of trees makes of one path.
enum Outcome {
    Keep,
    Remove,
    Write(Version),
    Stages(Vec<(u8, Version)>),
}

/// `read-tree -m`, `--reset` and `--prefix`: put trees together with the
/// index, path by path. Contents are not merged.
struct Unpack<'a> {
    repo: &'a Repo,
    ignore: Ignore,
    before: Index,
    update: bool,
    index_only: bool,
    reset: bool,
    aggressive: bool,
    dry: bool,
}

impl Unpack<'_> {
    async fn run(&self, index: &mut Index, trees: &[Oid], prefix: Option<&str>) -> Res<()> {
        let dir = match prefix {
            None | Some("") => String::new(),
            Some(prefix) => format!("{}/", prefix.trim_end_matches('/')),
        };
        let mut all: std::collections::BTreeMap<String, Vec<Option<Version>>> = Default::default();
        let mut leases = Vec::new();
        for (n, tree) in trees.iter().enumerate() {
            let sides = list_tree(self.repo, *tree, &dir).await?;
            leases.push(self.repo.host.lease(sides.len() * 120)?);
            for side in sides {
                let slot = all
                    .entry(side.path)
                    .or_insert_with(|| vec![None; trees.len()]);
                slot[n] = Some((side.mode, side.oid));
            }
        }
        for entry in &self.before.entries {
            all.entry(entry.path.to_string())
                .or_insert_with(|| vec![None; trees.len()]);
        }
        // A file where another tree has a directory, or the reverse.
        let clash = |n: usize, path: &str| {
            let above = |(at, _): (usize, &str)| {
                let parent = all.get(&path[..at]);
                parent.is_some_and(|versions| versions[n].is_some())
            };
            let below = format!("{path}/");
            path.match_indices('/').any(above)
                || all
                    .range(below.clone()..)
                    .take_while(|(p, _)| p.starts_with(&below))
                    .any(|(_, versions)| versions[n].is_some())
        };
        let unborn = self.before.entries.is_empty();
        let (mut remove, mut write) = (Vec::new(), Vec::new());
        for (path, versions) in &all {
            self.repo.host.tick(1).await?;
            let old = self.before.stage(path, 0).map(|e| (e.mode, e.oid));
            let conflicted = old.is_none() && self.before.has_path(path);
            let outcome = match versions[..] {
                [new] if prefix.is_some() => match (new, old) {
                    (Some(_), Some(_)) => {
                        return Err(GitError::error(
                            128,
                            format!("Entry '{path}' overlaps with '{path}'.  Cannot bind."),
                        ));
                    }
                    (Some(new), None) => self.put(path, new, None, false).await?,
                    _ => Outcome::Keep,
                },
                [Some(new)] if old == Some(new) => {
                    let entry = self.before.get(path);
                    match entry.filter(|_| self.reset && self.update) {
                        Some(e) if self.repo.is_changed(&self.before, e).await? => {
                            Outcome::Write(new)
                        }
                        _ => Outcome::Keep,
                    }
                }
                [Some(new)] => self.put(path, new, old, conflicted).await?,
                [None] => self.delete(path, old, conflicted).await?,
                [from, to] => self.two(path, [from, to], old, conflicted, unborn).await?,
                _ => {
                    let clashes = [versions.len() - 2, versions.len() - 1]
                        .map(|n| versions[n].is_none() && clash(n, path));
                    self.three(path, versions, clashes, old, conflicted).await?
                }
            };
            match outcome {
                Outcome::Keep => {}
                Outcome::Remove => remove.push(path.clone()),
                Outcome::Write((mode, oid)) => {
                    write.push(crate::diff::Side::object(path, mode, oid));
                }
                Outcome::Stages(stages) => {
                    index.remove(path);
                    for (stage, (mode, oid)) in stages {
                        let mut entry = Entry::new(path, mode, oid);
                        entry.stage = stage;
                        index.put(entry);
                    }
                }
            }
        }
        if self.update && !self.dry {
            return self.repo.apply_tree(index, remove, write).await;
        }
        for path in remove {
            index.remove(&path);
        }
        for side in write {
            index.put(Entry::new(&side.path, side.mode, side.oid));
        }
        Ok(())
    }

    fn overwritten<T>(&self, path: &str) -> Res<T> {
        Err(GitError::error(
            128,
            format!("Entry '{path}' would be overwritten by merge. Cannot merge."),
        ))
    }

    /// Whether the file is as the index has it.
    async fn uptodate(&self, path: &str) -> Res<()> {
        if self.index_only || self.reset {
            return Ok(());
        }
        let Some(entry) = self.before.get(path) else {
            return Ok(());
        };
        // As upstream, an entry that no file was compared with yet counts as
        // changed: scripts call `update-index --refresh` first.
        if self.repo.work_stat(path).await?.is_some()
            && (entry.mtime == Default::default()
                || self.repo.is_changed(&self.before, entry).await?)
        {
            return Err(GitError::error(
                128,
                format!("Entry '{path}' not uptodate. Cannot merge."),
            ));
        }
        Ok(())
    }

    async fn absent(&self, path: &str, version: Version, what: &str) -> Res<()> {
        if self.index_only || self.reset || !self.update {
            return Ok(());
        }
        let side = crate::diff::Side::object(path, version.0, version.1);
        let found = self
            .repo
            .untracked_in_way(&self.before, &side, &self.ignore)
            .await?;
        let Some(found) = found else { return Ok(()) };
        let text = match found.starts_with(&format!("{path}/")) {
            true => format!("Updating '{path}' would lose untracked files in it"),
            false => format!("Untracked working tree file '{found}' would be {what} by merge."),
        };
        Err(GitError::error(128, text))
    }

    async fn put(
        &self,
        path: &str,
        new: Version,
        old: Option<Version>,
        conflicted: bool,
    ) -> Res<Outcome> {
        if old == Some(new) {
            return Ok(Outcome::Keep);
        }
        if old.is_some() {
            self.uptodate(path).await?;
        } else if !conflicted {
            self.absent(path, new, "overwritten").await?;
        }
        Ok(Outcome::Write(new))
    }

    async fn delete(&self, path: &str, old: Option<Version>, conflicted: bool) -> Res<Outcome> {
        if old.is_none() && !conflicted {
            return Ok(Outcome::Keep);
        }
        self.uptodate(path).await?;
        Ok(Outcome::Remove)
    }

    async fn two(
        &self,
        path: &str,
        [from, to]: [Option<Version>; 2],
        old: Option<Version>,
        conflicted: bool,
        unborn: bool,
    ) -> Res<Outcome> {
        if conflicted {
            return match to {
                _ if from != to && !self.reset => self.overwritten(path),
                Some(to) => self.put(path, to, old, true).await,
                None => self.delete(path, old, true).await,
            };
        }
        match (old, from, to) {
            (Some(_), None, None) => Ok(Outcome::Keep),
            (Some(_), _, Some(_)) if old == to || from == to => Ok(Outcome::Keep),
            (Some(_), _, None) if old == from => self.delete(path, old, false).await,
            (Some(_), _, Some(to)) if old == from => self.put(path, to, old, false).await,
            (Some(_), ..) => self.overwritten(path),
            // Its removal was staged.
            (None, Some(_), Some(_)) if !unborn => match from == to {
                true => Ok(Outcome::Keep),
                false => self.overwritten(path),
            },
            (None, _, Some(to)) => self.put(path, to, None, false).await,
            (None, Some(from), None) => {
                self.absent(path, from, "removed").await?;
                Ok(Outcome::Keep)
            }
            (None, None, None) => Ok(Outcome::Keep),
        }
    }

    async fn three(
        &self,
        path: &str,
        versions: &[Option<Version>],
        [head_clash, remote_clash]: [bool; 2],
        old: Option<Version>,
        conflicted: bool,
    ) -> Res<Outcome> {
        let (bases, last) = versions.split_at(versions.len() - 2);
        let (head, remote) = (last[0], last[1]);
        let differ = head != remote;
        let head_match = differ && bases.contains(&head);
        let remote_match = differ && bases.contains(&remote);
        let in_index = old.is_some() || conflicted;
        if let Some(remote) = remote
            && !head_clash
            && head_match
            && !remote_match
        {
            if in_index && old != Some(remote) && (conflicted || old != head) {
                return self.overwritten(path);
            }
            return self.put(path, remote, old, conflicted).await;
        }
        if in_index && (conflicted || old != head) {
            return self.overwritten(path);
        }
        if let Some(head) = head
            && (!differ || !remote_clash && remote_match && !head_match)
        {
            return self.put(path, head, old, conflicted).await;
        }
        if head.is_none() && remote.is_none() && bases.contains(&None) {
            return Ok(Outcome::Keep);
        }
        if self.aggressive {
            let settled = match (head, remote) {
                (None, None) => true,
                (None, Some(_)) => remote_match,
                (Some(_), None) => head_match,
                _ => false,
            };
            if settled && in_index {
                return self.delete(path, old, conflicted).await;
            }
            if settled {
                if let Some(head) = head {
                    self.absent(path, head, "removed").await?;
                }
                return Ok(Outcome::Keep);
            }
        }
        self.uptodate(path).await?;
        let mut stages = Vec::new();
        if (!head_match || !remote_match)
            && let Some(base) = bases.iter().flatten().next()
        {
            stages.push((1, *base));
        }
        stages.extend(head.map(|v| (2, v)));
        stages.extend(remote.map(|v| (3, v)));
        Ok(Outcome::Stages(stages))
    }
}

/// Keep what is known about files that did not change.
pub(crate) fn keep_stats(new: &mut Index, old: &Index) {
    for entry in &mut new.entries {
        if let Some(known) = old.get(&entry.path)
            && known.oid == entry.oid
            && known.mode == entry.mode
        {
            *entry = known.clone();
        }
    }
}

pub(crate) async fn unpack_file(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let [spec] = args else {
        return Err(usage("unpack-file", ""));
    };
    let oid = repo.rev(spec).await?;
    let blob = repo.odb.blob(&oid).await?;
    let name = format!(".merge_file_{}", &oid.hex()[..6]);
    repo.host
        .write(&repo.host.resolve(&name), &blob.data)
        .await?;
    repo.host.out(format!("{name}\n")).await?;
    Ok(0)
}

// ---- questions ----

pub(crate) async fn check_ignore(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "check-ignore",
        "q|quiet v|verbose stdin z n|non-matching no-index!",
        args,
        Unknown::Error,
    )?;
    let mut paths = given.args.clone();
    if given.has("stdin") {
        if !paths.is_empty() {
            bail!("cannot specify pathnames with --stdin");
        }
        paths = super::files::path_lines(&repo.host.read_stdin().await?, given.has("z"));
    }
    if paths.is_empty() && !given.has("stdin") {
        bail!("no path specified");
    }
    if given.has("z") && !given.has("stdin") {
        bail!("-z only makes sense with --stdin");
    }
    if paths.iter().any(String::is_empty) {
        bail!(
            "empty string is not a valid pathspec. please use . instead if you meant to match all paths"
        );
    }
    let (verbose, quiet, nul) = (given.has("verbose"), given.has("quiet"), given.has("z"));
    if quiet && paths.len() > 1 {
        bail!("--quiet is only valid with a single pathname");
    }
    if quiet && verbose {
        bail!("cannot have both --quiet and --verbose");
    }
    if given.has("non-matching") && !verbose {
        bail!("--non-matching is only valid with --verbose");
    }
    let index = match given.has("no-index") {
        true => Index::default(),
        false => Index::load(repo).await?,
    };
    let ignore = Ignore::load(repo, true, &[]).await?;
    let mut found = false;
    for path in paths {
        let name = repo.repo_path(&path)?;
        let is_dir = path.ends_with('/') || repo.host.is_dir(&repo.full(&name)).await?;
        let mut rule = None;
        if !name.is_empty() && !index.has_path(&name) && !index.has_dir(&name) {
            // A directory that is out takes everything in it along.
            for (at, _) in name.match_indices('/') {
                rule = ignore
                    .rule_for(&name[..at], true)
                    .await?
                    .filter(|r| !r.negated);
                if rule.is_some() {
                    break;
                }
            }
            if rule.is_none() {
                rule = ignore.rule_for(&name, is_dir).await?;
            }
        }
        if rule.as_ref().is_some_and(|r| r.negated) && !verbose {
            rule = None;
        }
        found |= rule.is_some();
        if quiet {
            continue;
        }
        let line = match (&rule, verbose) {
            (None, true) if given.has("non-matching") => match nul {
                true => format!("\0\0\0{path}\0"),
                false => format!("::\t{}\n", repo.quote(&path)),
            },
            (None, _) => continue,
            (Some(r), true) if nul => format!("{}\0{}\0{}\0{path}\0", r.source, r.line, r.text),
            (Some(r), true) => format!(
                "{}:{}:{}\t{}\n",
                repo.quote(&r.source),
                r.line,
                r.text,
                repo.quote(&path)
            ),
            (Some(_), false) if nul => format!("{path}\0"),
            (Some(_), false) => format!("{}\n", repo.quote(&path)),
        };
        repo.host.out(line).await?;
    }
    Ok(i32::from(!found))
}

pub(crate) async fn check_attr(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "check-attr",
        "a|all cached stdin z source=",
        args,
        Unknown::Error,
    )?;
    let mut stored = None;
    if given.has("cached") || given.value("source").is_some() {
        let mut files = Vec::new();
        if let Some(source) = given.value("source") {
            let Some(oid) = repo.try_rev(source).await? else {
                bail!("{source}: not a valid tree-ish source");
            };
            let tree = repo.tree_of(oid).await?;
            files.extend(
                list_tree(repo, tree, "")
                    .await?
                    .into_iter()
                    .map(|s| (s.path, s.oid)),
            );
        } else {
            let index = Index::load(repo).await?;
            files.extend(index.entries.iter().map(|e| (e.path.to_string(), e.oid)));
        }
        let mut texts = std::collections::HashMap::new();
        for (path, oid) in files {
            if path.rsplit('/').next() == Some(".gitattributes") {
                texts.insert(path, repo.odb.blob(&oid).await?.data.clone());
            }
        }
        stored = Some(texts);
    }
    let known = crate::ignore::Attributes::load(repo, stored).await?;
    let all = given.has("all");
    let (names, mut paths): (Vec<String>, Vec<String>) = if all {
        (Vec::new(), given.args.clone())
    } else if given.dashdash.is_some() {
        let (a, b) = given.split();
        (a.to_vec(), b.to_vec())
    } else if given.has("stdin") {
        (given.args.clone(), Vec::new())
    } else {
        (
            given.args.iter().take(1).cloned().collect(),
            given.args.iter().skip(1).cloned().collect(),
        )
    };
    if !all && names.is_empty() {
        return Err(usage("check-attr", "error: No attribute specified\n"));
    }
    for name in &names {
        let good = !name.starts_with('-')
            && !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c));
        if !good {
            return Err(GitError::error(
                255,
                format!("{name}: not a valid attribute name"),
            ));
        }
    }
    let nul = given.has("z");
    if given.has("stdin") {
        paths = super::files::path_lines(&repo.host.read_stdin().await?, nul);
    } else if paths.is_empty() {
        return Err(usage("check-attr", "error: No file specified\n"));
    }
    for path in paths {
        let attrs = known.of(&repo.repo_path(&path)?).await?;
        let mut shown: Vec<(&str, Option<&Attr>)> = match all {
            true => attrs.iter().map(|(k, v)| (k.as_str(), Some(v))).collect(),
            false => names.iter().map(|n| (n.as_str(), attrs.get(n))).collect(),
        };
        if all {
            shown.sort_by_key(|s| known.rank(s.0));
        }
        for (name, value) in shown {
            let value = Attr::show(value);
            let line = match nul {
                true => format!("{path}\0{name}\0{value}\0"),
                false => format!("{}: {name}: {value}\n", quote(&path, true)),
            };
            repo.host.out(line).await?;
        }
    }
    Ok(0)
}

pub(crate) async fn check_mailmap(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "check-mailmap",
        "stdin mailmap-file= mailmap-blob=",
        args,
        Unknown::Error,
    )?;
    let mut people = given.args.clone();
    if given.has("stdin") {
        people.extend(
            String::from_utf8_lossy(&repo.host.read_stdin().await?)
                .lines()
                .map(str::to_string),
        );
    } else if people.is_empty() {
        bail!("no contacts specified");
    }
    let map = Mailmap::load(repo).await?;
    for person in people {
        let who = match person.contains('<') {
            true => crate::object::Ident::parse(&format!("{person} 0 +0000")),
            false => crate::object::Ident {
                email: person.clone(),
                ..Default::default()
            },
        };
        let who = map.map(&who);
        let line = match who.name.is_empty() {
            true => format!("<{}>\n", who.email),
            false => format!("{} <{}>\n", who.name, who.email),
        };
        repo.host.out(line).await?;
    }
    Ok(0)
}

pub(crate) async fn count_objects(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "count-objects",
        "v|verbose H|human-readable",
        args,
        Unknown::Error,
    )?;
    let loose = repo.odb.loose_objects().await?;
    let kib = loose.iter().map(|o| o.1.div_ceil(4096) * 4).sum::<u64>();
    let human = |kib: u64| match given.has("human-readable") {
        false => format!("{kib}"),
        true => match kib * 1024 {
            0 => "0 bytes".into(),
            b if b >= 1 << 30 => format!("{:.2} GiB", b as f64 / (1u64 << 30) as f64),
            b if b >= 1 << 20 => format!("{:.2} MiB", b as f64 / (1 << 20) as f64),
            b => format!("{:.2} KiB", b as f64 / 1024.0),
        },
    };
    let text = if given.has("verbose") {
        let (packs, objects, bytes) = repo.odb.pack_totals().await?;
        format!(
            "count: {}\nsize: {}\nin-pack: {objects}\npacks: {packs}\nsize-pack: {}\nprune-packable: 0\ngarbage: 0\nsize-garbage: {}\n",
            loose.len(),
            human(kib),
            human(bytes / 1024),
            human(0),
        )
    } else {
        let unit = if given.has("human-readable") {
            ""
        } else {
            " kilobytes"
        };
        format!("{} objects, {}{unit}\n", loose.len(), human(kib))
    };
    repo.host.out(text).await?;
    Ok(0)
}

pub(crate) async fn merge_file(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "merge-file",
        "p|stdout diff3! zdiff3! ours! theirs! union! diff-algorithm= marker-size= q|quiet L= object-id",
        args,
        Unknown::Error,
    )?;
    if given.values("L").len() > 3 {
        return Err(usage(
            "merge-file",
            "error: too many labels on the command line\n",
        ));
    }
    let [ours, base, theirs] = &given.args[..] else {
        return Err(usage("merge-file", ""));
    };
    let mut texts = Vec::new();
    for name in [ours, base, theirs] {
        texts.push(match given.has("object-id") {
            true => repo.odb.blob(&repo.rev(name).await?).await?.data.clone(),
            false => match repo.host.read_opt(&repo.host.resolve(name)).await? {
                Some(data) => data,
                None => {
                    return Err(GitError::error(
                        255,
                        format!("Could not stat {name}: No such file or directory"),
                    ));
                }
            },
        });
        if texts.last().is_some_and(|t| crate::diff::is_binary(t)) {
            return Err(GitError::error(
                255,
                format!("Cannot merge binary files: {name}"),
            ));
        }
    }
    let labels = given.values("L");
    let label = |n: usize, name: &String| labels.get(n).unwrap_or(name).clone();
    let names = [label(1, base), label(0, ours), label(2, theirs)];
    let mut options = TextOptions {
        simplify: true,
        ..Default::default()
    };
    options.lines.algorithm = crate::diff::LineAlgorithm::Myers;
    options.style = crate::merge::ConflictStyle::from_config(&repo.config)?;
    if let Some(style @ ("diff3" | "zdiff3")) = given.last_of(&["diff3", "zdiff3"]) {
        options.style = crate::merge::ConflictStyle::parse(style)?;
    }
    options.favor = match given.last_of(&["ours", "theirs", "union"]) {
        Some("ours") => Favor::Ours,
        Some("theirs") => Favor::Theirs,
        Some("union") => Favor::Union,
        _ => Favor::None,
    };
    if let Some(size) = given.number("marker-size")? {
        options.marker = size.clamp(1, 1000) as usize;
    }
    if let Some(name) = given.value("diff-algorithm") {
        options.lines.algorithm = crate::patch::algorithm(name)?;
    }
    let (out, conflicts) = merge_text(
        &texts[1],
        &texts[0],
        &texts[2],
        [&names[0], &names[1], &names[2]],
        &options,
    );
    if given.has("stdout") {
        repo.host.out(out).await?;
    } else if given.has("object-id") {
        let oid = repo.odb.write(Kind::Blob, &out).await?;
        repo.host.out(format!("{oid}\n")).await?;
    } else {
        repo.host.write(&repo.host.resolve(ours), &out).await?;
    }
    Ok(conflicts.min(127) as i32)
}

/// One merge of `merge-tree`. Gives whether it is clean.
async fn merge_trees_only(
    repo: &Repo,
    given: &Parsed,
    base: Option<&str>,
    sides: [&str; 2],
) -> Res<bool> {
    let host = &repo.host;
    let (quiet, stdin) = (given.has("quiet"), given.has("stdin"));
    let end = if stdin || given.has("z") { '\0' } else { '\n' };
    let mut options = MergeOptions::from_config(repo, [base.unwrap_or(""), sides[0], sides[1]])?;
    for option in given.values("strategy-option") {
        options.strategy(&option)?;
    }
    let merged = if let Some(base) = base {
        let mut trees = Vec::new();
        for name in [base, sides[0], sides[1]] {
            let Some(oid) = repo.try_rev(name).await? else {
                bail!("could not parse as tree '{name}'");
            };
            trees.push(repo.tree_of(oid).await?);
        }
        repo.merge_trees(Some(trees[0]), trees[1], trees[2], &options)
            .await?
    } else {
        let mut commits = Vec::new();
        for name in sides {
            let commit = match repo.try_rev(name).await? {
                Some(oid) => repo.peel_commit(oid).await.ok(),
                None => None,
            };
            let Some(commit) = commit else {
                return Err(GitError::Exit {
                    code: 1,
                    message: format!("merge-tree: {name} - not something we can merge\n"),
                });
            };
            commits.push(commit);
        }
        if !given.has("allow-unrelated-histories")
            && repo
                .merge_bases(commits[0], &[commits[1]])
                .await?
                .is_empty()
        {
            bail!("refusing to merge unrelated histories");
        }
        repo.merge_commits(commits[0], commits[1], &options).await?
    };
    let clean = merged.conflicts.is_empty();
    if quiet {
        return Ok(clean);
    }
    let mut out = String::new();
    if stdin {
        out.push_str(&format!("{}{end}", u8::from(clean)));
    }
    out.push_str(&format!("{}{end}", merged.tree));
    for (path, stages) in &merged.conflicts {
        let shown = match end {
            '\0' => path.clone(),
            _ => repo.quote(path),
        };
        if given.has("name-only") {
            out.push_str(&format!("{shown}{end}"));
            continue;
        }
        for (n, (mode, oid)) in stages
            .iter()
            .enumerate()
            .filter_map(|(n, s)| Some((n, (*s)?)))
        {
            out.push_str(&format!("{mode:06o} {oid} {}\t{shown}{end}", n + 1));
        }
    }
    if given.flag("messages").unwrap_or(!clean) {
        out.push(end);
        for (text, path) in merged.messages.iter().zip(&merged.about) {
            if end == '\n' {
                out.push_str(&format!("{text}\n"));
                continue;
            }
            // Programs read these: the paths, a fixed name, the text.
            let word = text.split_inclusive(')').next().unwrap_or("");
            let kind = match word {
                "CONFLICT (content)" => "CONFLICT (contents)",
                "CONFLICT (modify/delete)" | "CONFLICT (add/add)" => "CONFLICT (contents)",
                _ if text.starts_with("Auto-merging ") => "Auto-merging",
                _ if text.starts_with("warning: Cannot merge binary") => "CONFLICT (binary)",
                _ => bail!("option '-z' is not supported for a conflict like this: {text}"),
            };
            let kind = if word == "CONFLICT (modify/delete)" {
                word
            } else {
                kind
            };
            out.push_str(&format!("1\0{path}\0{kind}\0{text}\n\0"));
        }
    }
    if stdin {
        out.push(end);
    }
    host.out(out).await?;
    Ok(clean)
}

/// `merge-tree`: a merge that touches neither index nor files. Its first
/// form with three trees, which git calls deprecated, is refused.
pub(crate) async fn merge_tree(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "merge-tree",
        "write-tree! trivial-merge! messages quiet! z! name-only! allow-unrelated-histories! \
         stdin! merge-base= X|strategy-option=",
        args,
        Unknown::Error,
    )?;
    if given.has("quiet") {
        for (other, shown) in [
            ("messages", "--messages"),
            ("name-only", "--name-only"),
            ("stdin", "--stdin"),
            ("z", "-z"),
        ] {
            if given.has(other) {
                bail!("options '--quiet' and '{shown}' cannot be used together");
            }
        }
    }
    if given.has("trivial-merge")
        || given.args.len() == 3 && !given.has("write-tree") && !given.has("stdin")
    {
        bail!("option '--trivial-merge' is not supported");
    }
    let base = given.value("merge-base");
    if given.has("stdin") {
        if base.is_some() {
            bail!("options '--merge-base' and '--stdin' cannot be used together");
        }
        let text = crate::object::text(&repo.host.read_stdin().await?);
        for line in text.lines() {
            let words: Vec<&str> = line.split(' ').map(str::trim).collect();
            let (base, sides) = match words[..] {
                [base, "--", one, two] => (Some(base), [one, two]),
                [one, two] if two != "--" => (None, [one, two]),
                _ => bail!("malformed input line: '{line}'."),
            };
            merge_trees_only(repo, &given, base, sides).await?;
        }
        return Ok(0);
    }
    let [one, two] = &given.args[..] else {
        return Err(usage("merge-tree", ""));
    };
    let clean = merge_trees_only(repo, &given, base, [one, two]).await?;
    Ok(i32::from(!clean))
}

/// Signatures need keys and a program that this shell does not have.
pub(crate) async fn verify_signature(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "verify-commit",
        "v|verbose raw format=",
        args,
        Unknown::Error,
    )?;
    if given.args.is_empty() {
        return Err(usage("verify-commit", ""));
    }
    for spec in &given.args {
        let oid = repo.rev(spec).await?;
        let object = repo.odb.read(&oid).await?;
        let signed = String::from_utf8_lossy(&object.data).contains("-----BEGIN ");
        repo.host
            .err(match signed {
                true => "error: checking signatures is not supported here\n",
                false => "error: no signature found\n",
            })
            .await?;
    }
    Ok(1)
}

pub(crate) async fn verify_tag(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("verify-tag", "v|verbose raw format=", args, Unknown::Error)?;
    if given.args.is_empty() {
        return Err(usage("verify-tag", ""));
    }
    check_tags(repo, &given.args, given.has("verbose")).await
}

/// `verify-tag` and `tag -v`: the tag, and that it has no signature or that
/// it cannot be checked.
pub(super) async fn check_tags(repo: &Repo, names: &[String], verbose: bool) -> Res<i32> {
    let mut code = 0;
    for name in names {
        let found = match repo.resolve_ref(&format!("refs/tags/{name}")).await? {
            Some(oid) => Some(oid),
            None => repo.try_rev(name).await?,
        };
        let text = match found {
            None => format!("error: tag '{name}' not found.\n"),
            Some(oid) => {
                let object = repo.odb.read(&oid).await?;
                let text = crate::object::text(&object.data);
                if object.kind != Kind::Tag {
                    format!(
                        "error: {name}: cannot verify a non-tag object of type {}.\n",
                        object.kind
                    )
                } else if text.contains("-----BEGIN ") {
                    "error: checking signatures is not supported here\n".into()
                } else {
                    if verbose {
                        repo.host.out(&object.data).await?;
                    }
                    "error: no signature found\n".into()
                }
            }
        };
        repo.host.err(text).await?;
        code = 1;
    }
    Ok(code)
}
