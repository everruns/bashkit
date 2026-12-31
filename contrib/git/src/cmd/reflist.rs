//! Lists of references: `for-each-ref`, `branch --list` and `tag --list`
//! share their filters, order and formats.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::args::Parsed;
use crate::date::Format as DateFormat;
use crate::error::GitError;
use crate::error::{Res, bail, fatal};
use crate::hash::Oid;
use crate::object::{Commit, Ident, Kind, Tag};
use crate::repo::Repo;

pub(crate) const FILTERS: &str = "sort= format= count= points-at= merged+! no-merged+! contains+! no-contains+! with+! without+! \
    i|ignore-case color? omit-empty abbrev? exclude= stdin! shell! perl! python! tcl! include-root-refs!";

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) name: String,
    pub(crate) oid: Oid,
}

enum Part {
    Text(String),
    Atom(String),
}

pub(crate) struct Format {
    parts: Vec<Part>,
    quote: Option<char>,
    color: bool,
}

/// What is loaded of an object for a format.
#[derive(Clone)]
struct Loaded {
    kind: Kind,
    size: u64,
    commit: Option<Commit>,
    tag: Option<Tag>,
    data: Vec<u8>,
}

impl Format {
    pub(crate) fn parse(text: &str, given: &Parsed) -> Res<Self> {
        let mut parts = Vec::new();
        let mut now = String::new();
        let mut rest = text;
        while let Some(at) = rest.find('%') {
            now.push_str(&rest[..at]);
            rest = &rest[at + 1..];
            if let Some(after) = rest.strip_prefix('(') {
                let Some(end) = after.find(')') else {
                    bail!("malformed format string %({after}");
                };
                parts.push(Part::Text(std::mem::take(&mut now)));
                parts.push(Part::Atom(after[..end].to_string()));
                rest = &after[end + 1..];
            } else if let Some(after) = rest.strip_prefix('%') {
                now.push('%');
                rest = after;
            } else if let Some(b) = rest.get(..2).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                now.push(b as char);
                rest = &rest[2..];
            } else {
                now.push('%');
            }
        }
        now.push_str(rest);
        parts.push(Part::Text(now));
        let this = Self {
            parts,
            quote: given
                .last_of(&["shell", "perl", "python", "tcl"])
                .and_then(|n| n.chars().next()),
            color: given.has("color") && given.value("color").is_none_or(|c| c == "always"),
        };
        for part in &this.parts {
            if let Part::Atom(atom) = part {
                check(atom)?;
            }
        }
        Ok(this)
    }

    fn quoted(&self, text: String) -> String {
        match self.quote {
            Some('s') => format!("'{}'", text.replace('\'', "'\\''").replace('!', "'\\!'")),
            Some('p') => format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'")),
            Some(_) => format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"")),
            None => text,
        }
    }

    pub(crate) async fn show(&self, repo: &Repo, item: &Item, list: &List) -> Res<String> {
        // Frames of `align` and `if`: what to do at `%(end)`.
        enum Frame {
            Top,
            Align(usize, char),
            If {
                equal: Option<(bool, String)>,
                then: Option<bool>,
                held: String,
            },
        }
        let mut stack: Vec<(Frame, String)> = vec![(Frame::Top, String::new())];
        let mut cache: HashMap<Oid, Loaded> = HashMap::new();
        for part in &self.parts {
            let atom = match part {
                Part::Text(text) => {
                    if let Some(top) = stack.last_mut() {
                        top.1.push_str(text);
                    }
                    continue;
                }
                Part::Atom(atom) => atom,
            };
            if let Some(spec) = atom.strip_prefix("align:") {
                let (mut width, mut side) = (0, 'l');
                for word in spec.split(',') {
                    let word = word.trim();
                    match word.strip_prefix("width=").unwrap_or(word).parse() {
                        Ok(n) => width = n,
                        Err(_) => {
                            side = word
                                .strip_prefix("position=")
                                .unwrap_or(word)
                                .chars()
                                .next()
                                .unwrap_or('l')
                        }
                    }
                }
                stack.push((Frame::Align(width, side), String::new()));
            } else if atom == "if" || atom.starts_with("if:") {
                let equal = if let Some(v) = atom.strip_prefix("if:equals=") {
                    Some((true, v.to_string()))
                } else {
                    atom.strip_prefix("if:notequals=")
                        .map(|v| (false, v.to_string()))
                };
                stack.push((
                    Frame::If {
                        equal,
                        then: None,
                        held: String::new(),
                    },
                    String::new(),
                ));
            } else if atom == "then" {
                let Some((Frame::If { equal, then, .. }, text)) = stack.last_mut() else {
                    bail!("format: %(then) atom used without an %(if) atom");
                };
                let value = std::mem::take(text);
                *then = Some(match equal {
                    Some((same, want)) => (value == *want) == *same,
                    None => !value.trim().is_empty(),
                });
            } else if atom == "else" {
                let Some((
                    Frame::If {
                        then: Some(_),
                        held,
                        ..
                    },
                    text,
                )) = stack.last_mut()
                else {
                    bail!("format: %(else) atom used without a %(then) atom");
                };
                *held = std::mem::take(text);
                held.push('\0');
            } else if atom == "end" {
                let Some((frame, text)) = stack.pop() else {
                    bail!("format: %(end) atom used without corresponding atom");
                };
                let done = match frame {
                    Frame::Top => bail!("format: %(end) atom used without corresponding atom"),
                    Frame::Align(width, side) => {
                        let left = width.saturating_sub(crate::pretty::width(&text));
                        let (a, b) = match side {
                            'l' => (0, left),
                            'r' => (left, 0),
                            _ => (left / 2, left - left / 2),
                        };
                        format!("{}{text}{}", " ".repeat(a), " ".repeat(b))
                    }
                    Frame::If { then, held, .. } => {
                        let (yes, no) = match held.strip_suffix('\0') {
                            Some(yes) => (yes.to_string(), text),
                            None => (text, String::new()),
                        };
                        match then {
                            Some(true) => yes,
                            Some(false) => no,
                            None => bail!("format: %(if) atom used without a %(then) atom"),
                        }
                    }
                };
                if let Some(top) = stack.last_mut() {
                    top.1.push_str(&done);
                }
            } else {
                let value = self.atom(repo, item, atom, list, &mut cache).await?;
                let nested = stack.len() > 1;
                if let Some(top) = stack.last_mut() {
                    top.1
                        .push_str(&if nested { value } else { self.quoted(value) });
                }
            }
        }
        if stack.len() != 1 {
            bail!("format: %(end) atom missing");
        }
        Ok(stack.pop().map(|s| s.1).unwrap_or_default())
    }

    async fn load(repo: &Repo, oid: Oid, cache: &mut HashMap<Oid, Loaded>) -> Res<Loaded> {
        if let Some(found) = cache.get(&oid) {
            return Ok(found.clone());
        }
        let Some(object) = repo.odb.read_opt(&oid).await? else {
            bail!("missing object {oid}");
        };
        let loaded = Loaded {
            kind: object.kind,
            size: object.data.len() as u64,
            commit: match object.kind {
                Kind::Commit => Some(repo.odb.commit(&oid).await?),
                _ => None,
            },
            tag: match object.kind {
                Kind::Tag => Some(Tag::parse(&object.data)?),
                _ => None,
            },
            data: if object.kind == Kind::Blob {
                object.data.clone()
            } else {
                Vec::new()
            },
        };
        cache.insert(oid, loaded.clone());
        Ok(loaded)
    }

    async fn atom(
        &self,
        repo: &Repo,
        item: &Item,
        atom: &str,
        list: &List,
        cache: &mut HashMap<Oid, Loaded>,
    ) -> Res<String> {
        let (star, atom) = match atom.strip_prefix('*') {
            Some(rest) => (true, rest),
            None => (false, atom),
        };
        let (name, arg) = atom.split_once(':').unwrap_or((atom, ""));
        match name {
            "refname" => {
                let text = shorten(repo, &item.name, arg).await?;
                return Ok(if star { format!("{text}^{{}}") } else { text });
            }
            "HEAD" => {
                return Ok(if list.head.as_deref() == Some(&item.name) {
                    "*"
                } else {
                    " "
                }
                .into());
            }
            "symref" => {
                return Ok(match repo.ref_target(&item.name).await? {
                    Some(crate::refs::Target::Symbolic(target)) => {
                        shorten(repo, &target, arg).await?
                    }
                    _ => String::new(),
                });
            }
            "color" => {
                return Ok(if self.color {
                    crate::pretty::color_code(arg)
                        .ok_or_else(|| fatal!("unrecognized color: %(color:{arg})"))?
                } else {
                    String::new()
                });
            }
            "worktreepath" => {
                let here = list.head.as_deref() == Some(&item.name);
                return Ok(match &repo.work_tree {
                    Some(top) if here => top.display().to_string(),
                    _ => String::new(),
                });
            }
            "upstream" | "push" => return upstream(repo, &item.name, name, arg).await,
            "ahead-behind" => {
                let base = repo.rev_commit(arg).await?;
                let oid = repo.peel(item.oid).await?;
                if !matches!(repo.odb.header(&oid).await?, Some((Kind::Commit, _))) {
                    return Ok(String::new());
                }
                let (ahead, behind) = repo.ahead_behind(oid, base).await?;
                return Ok(format!("{ahead} {behind}"));
            }
            "describe" => {
                return Ok(super::describe::describe(
                    repo,
                    repo.peel_commit(item.oid).await?,
                    &Default::default(),
                )
                .await?
                .unwrap_or_default());
            }
            _ => {}
        }
        let mut oid = item.oid;
        let mut it = Self::load(repo, oid, cache).await?;
        if star {
            if it.tag.is_none() {
                return Ok(String::new());
            }
            while let Some(tag) = &it.tag {
                oid = tag.target;
                it = Self::load(repo, oid, cache).await?;
            }
        }
        let message = it
            .commit
            .as_ref()
            .map(|c| c.message.clone())
            .or(it.tag.as_ref().map(|t| t.message.clone()));
        let hex = async |oid: &Oid| -> Res<String> {
            Ok(match arg {
                "" => oid.hex(),
                "short" => repo.short(oid).await?,
                _ => {
                    let n = arg
                        .strip_prefix("short=")
                        .and_then(|n| n.parse::<usize>().ok());
                    let Some(n) = n.filter(|n| *n > 0) else {
                        bail!("unrecognized %({name}) argument: {arg}");
                    };
                    repo.odb.abbrev(oid, n.clamp(4, 40)).await?
                }
            })
        };
        Ok(match name {
            "objecttype" => it.kind.to_string(),
            "objectsize" => it.size.to_string(),
            "deltabase" => Oid::ZERO.hex(),
            "objectname" => hex(&oid).await?,
            "tree" => match &it.commit {
                Some(c) => hex(&c.tree).await?,
                None => String::new(),
            },
            "parent" => {
                let mut out = Vec::new();
                for parent in it.commit.iter().flat_map(|c| &c.parents) {
                    out.push(hex(parent).await?);
                }
                out.join(" ")
            }
            "numparent" => it
                .commit
                .map_or(String::new(), |c| c.parents.len().to_string()),
            "object" => it.tag.map_or(String::new(), |t| t.target.hex()),
            "type" => it.tag.map_or(String::new(), |t| t.kind.to_string()),
            "tag" => it.tag.map_or(String::new(), |t| t.name),
            "raw" if arg == "size" => it.size.to_string(),
            "raw" => String::from_utf8_lossy(&repo.odb.read(&oid).await?.data).into_owned(),
            "subject" => {
                let text = message
                    .map(|m| crate::object::subject(&m))
                    .unwrap_or_default();
                if arg == "sanitize" {
                    crate::pretty::file_name(&text)
                } else {
                    text
                }
            }
            "body" => message
                .map(|m| crate::object::body(&m).to_string())
                .unwrap_or_default(),
            "trailers" => match message {
                Some(m) => trailers(repo, &m, arg)?,
                None => String::new(),
            },
            "contents" => {
                let text =
                    message.unwrap_or_else(|| String::from_utf8_lossy(&it.data).into_owned());
                let bare = text.split("-----BEGIN ").next().unwrap_or("").to_string();
                match arg {
                    "" => text,
                    "size" => text.len().to_string(),
                    "subject" => crate::object::subject(&text),
                    "body" => crate::object::body(&bare).to_string(),
                    "signature" => text[bare.len()..].to_string(),
                    _ => {
                        if let Some(n) = arg.strip_prefix("lines=") {
                            let n: usize = n.parse().map_err(|_| {
                                fatal!("positive value expected contents:lines={n}")
                            })?;
                            text.lines().take(n).collect::<Vec<_>>().join("\n    ")
                        } else if let Some(options) = arg.strip_prefix("trailers") {
                            trailers(repo, &text, options.trim_start_matches(':'))?
                        } else {
                            bail!("unrecognized %(contents) argument: {arg}")
                        }
                    }
                }
            }
            _ => {
                let person = |role: &str| -> Option<Ident> {
                    match role {
                        "author" => it.commit.as_ref().map(|c| c.author.clone()),
                        "committer" => it.commit.as_ref().map(|c| c.committer.clone()),
                        "tagger" => it.tag.as_ref().and_then(|t| t.tagger.clone()),
                        _ => it
                            .tag
                            .as_ref()
                            .and_then(|t| t.tagger.clone())
                            .or(it.commit.as_ref().map(|c| c.committer.clone())),
                    }
                };
                for role in ["author", "committer", "tagger", "creator"] {
                    let Some(part) = name.strip_prefix(role) else {
                        continue;
                    };
                    let Some(who) = person(role) else {
                        return Ok(String::new());
                    };
                    let who = match arg.contains("mailmap") {
                        true => crate::pretty::Mailmap::load(repo).await?.map(&who),
                        false => who,
                    };
                    return Ok(match part {
                        "" => who.to_string(),
                        "name" => who.name,
                        "email" if arg.contains("localpart") => {
                            who.email.split('@').next().unwrap_or("").into()
                        }
                        "email" if arg.contains("trim") => who.email,
                        "email" => format!("<{}>", who.email),
                        "date" => {
                            let format = if arg.is_empty() {
                                DateFormat::DEFAULT
                            } else {
                                DateFormat::parse(arg)?
                            };
                            format.show(repo, who.time, who.zone)
                        }
                        _ => bail!("unknown field name: {name}"),
                    });
                }
                bail!("unknown field name: {name}")
            }
        })
    }
}

fn check(atom: &str) -> Res<()> {
    let name = atom.trim_start_matches('*').split(':').next().unwrap_or("");
    const KNOWN: &[&str] = &[
        "refname",
        "HEAD",
        "symref",
        "color",
        "worktreepath",
        "upstream",
        "push",
        "ahead-behind",
        "describe",
        "objecttype",
        "objectsize",
        "deltabase",
        "objectname",
        "tree",
        "parent",
        "numparent",
        "object",
        "type",
        "tag",
        "raw",
        "subject",
        "body",
        "trailers",
        "contents",
        "author",
        "authorname",
        "authoremail",
        "authordate",
        "committer",
        "committername",
        "committeremail",
        "committerdate",
        "tagger",
        "taggername",
        "taggeremail",
        "taggerdate",
        "creator",
        "creatordate",
        "align",
        "end",
        "if",
        "then",
        "else",
    ];
    if atom == "align" {
        bail!("expected format: %(align:<width>,<position>)");
    }
    if !KNOWN.contains(&name) {
        bail!("unknown field name: {name}");
    }
    Ok(())
}

/// Shortest form that still names the reference.
pub(crate) async fn short_name(repo: &Repo, name: &str) -> Res<String> {
    let short = crate::refs::short(name);
    if name.starts_with("refs/remotes/")
        && let Some(remote) = short.strip_suffix("/HEAD")
    {
        return Ok(remote.to_string());
    }
    if short == name {
        return Ok(short.into());
    }
    // `heads/x` when a tag has the same name.
    for prefix in ["refs/", "refs/tags/", "refs/heads/", "refs/remotes/"] {
        let other = format!("{prefix}{short}");
        if other == name {
            break;
        }
        if repo.resolve_ref(&other).await?.is_some() {
            return Ok(name.strip_prefix("refs/").unwrap_or(name).into());
        }
    }
    Ok(short.into())
}

async fn shorten(repo: &Repo, name: &str, how: &str) -> Res<String> {
    let parts: Vec<&str> = name.split('/').collect();
    let number = |n: &str| {
        n.parse::<isize>()
            .map_err(|_| fatal!("Integer value expected refname:{how}"))
    };
    let (from_left, n) = match how.split_once('=') {
        None if how.is_empty() => return Ok(name.into()),
        None if how == "short" => return short_name(repo, name).await,
        Some(("lstrip" | "strip", n)) => (true, number(n)?),
        Some(("rstrip", n)) => (false, number(n)?),
        _ => bail!("unrecognized %(refname) argument: {how}"),
    };
    let drop = if n >= 0 {
        n as usize
    } else {
        parts.len().saturating_sub(n.unsigned_abs())
    };
    if drop >= parts.len() {
        return Ok(String::new());
    }
    Ok(match from_left {
        true => parts[drop..].join("/"),
        false => parts[..parts.len() - drop].join("/"),
    })
}

/// `--forked`: upstreams by pattern, or by the name of a branch.
pub(super) async fn upstream_patterns(repo: &Repo, given: &[String]) -> Res<Vec<String>> {
    let mut out = Vec::new();
    for name in given {
        if name.contains(['*', '?', '[', '\\']) {
            out.push(name.clone());
            continue;
        }
        match repo.full_ref(name).await? {
            Some(full) if full.starts_with("refs/heads/") || full.starts_with("refs/remotes/") => {
                out.push(repo.follow_ref(&full).await?.0);
            }
            _ => bail!("'{name}' is not a valid branch or pattern"),
        }
    }
    Ok(out)
}

pub(super) fn upstream_matches(patterns: &[String], full: &str) -> bool {
    let short = crate::refs::short(full);
    patterns
        .iter()
        .any(|p| p == full || crate::ignore::wildmatch(p, short, true, false))
}

async fn upstream(repo: &Repo, name: &str, which: &str, arg: &str) -> Res<String> {
    let Some(branch) = name.strip_prefix("refs/heads/") else {
        return Ok(String::new());
    };
    let args: Vec<&str> = arg.split(',').collect();
    if which == "push" && args.contains(&"remotename") {
        let keys = [
            format!("branch.{branch}.pushremote"),
            "remote.pushdefault".into(),
            format!("branch.{branch}.remote"),
        ];
        return Ok(keys
            .iter()
            .find_map(|k| repo.config.get(k))
            .unwrap_or("")
            .into());
    }
    if args.contains(&"remotename") {
        return Ok(repo
            .config
            .get(&format!("branch.{branch}.remote"))
            .unwrap_or("")
            .into());
    }
    if args.contains(&"remoteref") {
        return Ok(repo
            .config
            .get(&format!("branch.{branch}.merge"))
            .unwrap_or("")
            .into());
    }
    let found = if which == "push" {
        repo.push_target(branch).await
    } else {
        repo.upstream_of(branch).await
    };
    let up = match found {
        Ok(Some(up)) => up,
        Ok(None) => return Ok(String::new()),
        Err(e) if e.is_recoverable() => return Ok(String::new()),
        Err(e) => return Err(e),
    };
    if which == "push" && args.contains(&"remoteref") {
        return Ok(name.into());
    }
    if args.contains(&"track") || args.contains(&"trackshort") {
        let bare = args.contains(&"nobracket");
        let wrap = |t: String| {
            if bare || t.is_empty() {
                t
            } else {
                format!("[{t}]")
            }
        };
        let (Some(ours), Some(theirs)) =
            (repo.resolve_ref(name).await?, repo.resolve_ref(&up).await?)
        else {
            return Ok(if args.contains(&"track") {
                wrap("gone".into())
            } else {
                String::new()
            });
        };
        let (ahead, behind) = repo.ahead_behind(ours, theirs).await?;
        return Ok(if args.contains(&"trackshort") {
            match (ahead, behind) {
                (0, 0) => "=",
                (_, 0) => ">",
                (0, _) => "<",
                _ => "<>",
            }
            .into()
        } else {
            wrap(match (ahead, behind) {
                (0, 0) => String::new(),
                (a, 0) => format!("ahead {a}"),
                (0, b) => format!("behind {b}"),
                (a, b) => format!("ahead {a}, behind {b}"),
            })
        });
    }
    shorten(repo, &up, arg).await
}

pub(crate) struct List {
    pub(crate) items: Vec<Item>,
    pub(crate) head: Option<String>,
}

/// Versions in numbers, the rest as text. `a-rc1` counts as after `a` unless
/// `versionsort.suffix` says otherwise, as in git.
pub(super) fn version_cmp(a: &str, b: &str, suffixes: &[String]) -> Ordering {
    let cut = |t: &str| {
        suffixes
            .iter()
            .enumerate()
            .filter_map(|(n, s)| t.find(s.as_str()).map(|at| (at, n)))
            .min_by_key(|(at, n)| (*at, suffixes[*n].len()))
    };
    let (x, y) = (cut(a), cut(b));
    let base = |t: &str, at: Option<(usize, usize)>| at.map_or(t.len(), |a| a.0);
    let (p, q) = (&a[..base(a, x)], &b[..base(b, y)]);
    if (x.is_some() || y.is_some()) && p == q {
        return match (x, y) {
            (Some(x), Some(y)) if x.1 != y.1 => x.1.cmp(&y.1),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => natural(a, b),
        };
    }
    natural(a, b)
}

fn natural(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let run =
                |t: &[u8], at: usize| t[at..].iter().take_while(|c| c.is_ascii_digit()).count();
            let (n, m) = (run(a, i), run(b, j));
            let trim = |t: &[u8]| t.iter().position(|c| *c != b'0').unwrap_or(t.len());
            let (x, y) = (&a[i..i + n], &b[j..j + m]);
            if x[0] == b'0' || y[0] == b'0' {
                // Like fractions.
                match x.cmp(y) {
                    Ordering::Equal => {}
                    other => return other,
                }
            }
            let (x, y) = (&x[trim(x)..], &y[trim(y)..]);
            match x.len().cmp(&y.len()).then_with(|| x.cmp(y)) {
                Ordering::Equal => {}
                other => return other,
            }
            i += n;
            j += m;
        } else {
            match a[i].cmp(&b[j]) {
                Ordering::Equal => {}
                other => return other,
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

/// The references below `bases` that pass the filters, in order.
pub(crate) async fn load(
    repo: &Repo,
    given: &Parsed,
    bases: &[&str],
    default_sort: Option<&str>,
) -> Res<List> {
    let mut items = Vec::new();
    for base in bases {
        items.extend(
            repo.list_refs(base)
                .await?
                .into_iter()
                .map(|(name, oid)| Item { name, oid }),
        );
    }
    if given.has("include-root-refs") {
        for entry in repo.host.list(&repo.git_dir).await? {
            let name = entry.name;
            let root = name == "AUTO_MERGE"
                || name.ends_with("HEAD") && !["FETCH_HEAD", "MERGE_HEAD"].contains(&&*name);
            if root
                && name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                && let Some(oid) = repo.resolve_ref(&name).await?
            {
                items.push(Item { name, oid });
            }
        }
        items.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let _lease = repo.host.lease(items.len() * 150)?;
    let head = repo.head_ref().await?;
    let list = List {
        items: Vec::new(),
        head,
    };
    if !given.values("points-at").is_empty() {
        let mut want = HashSet::new();
        for spec in given.values("points-at") {
            let Some(oid) = repo.try_rev(&spec).await? else {
                return Err(GitError::error(
                    129,
                    format!("malformed object name '{spec}'"),
                ));
            };
            want.insert(oid);
        }
        let mut kept = Vec::new();
        for item in items {
            if want.contains(&item.oid) || want.contains(&repo.peel(item.oid).await?) {
                kept.push(item);
            }
        }
        items = kept;
    }
    if given.has("forked") {
        let patterns = upstream_patterns(repo, &given.values("forked")).await?;
        let mut kept = Vec::new();
        for item in items {
            if let Some(branch) = item.name.strip_prefix("refs/heads/")
                && let Some(up) = repo.upstream_of(branch).await.ok().flatten()
                && upstream_matches(&patterns, &up)
            {
                kept.push(item);
            }
        }
        items = kept;
    }
    for (option, wanted) in [
        ("merged", true),
        ("no-merged", false),
        ("contains", true),
        ("no-contains", false),
    ] {
        let alias = match option {
            "contains" => "with",
            "no-contains" => "without",
            other => other,
        };
        let specs: Vec<Option<String>> = given
            .given
            .iter()
            .filter(|(n, _)| n == option || n == alias)
            .map(|(_, v)| v.clone())
            .collect();
        if specs.is_empty() {
            continue;
        }
        let mut targets = Vec::new();
        for spec in specs {
            let spec = spec.unwrap_or_else(|| "HEAD".into());
            let Some(oid) = repo.try_rev(&spec).await? else {
                let text = format!("malformed object name {spec}");
                return Err(if option.ends_with("merged") {
                    GitError::fatal(text)
                } else {
                    GitError::error(129, text)
                });
            };
            let Ok(oid) = repo.peel_commit(oid).await else {
                if option.ends_with("merged") {
                    return Err(GitError::error(
                        129,
                        format!("option `{option}' must point to a commit"),
                    ));
                }
                return Err(GitError::error(129, format!("no such commit {spec}")));
            };
            targets.push(oid);
        }
        let mut kept = Vec::new();
        for item in items {
            repo.host.tick(4).await?;
            let Ok(tip) = repo.peel_commit(item.oid).await else {
                continue;
            };
            let mut hit = false;
            for target in &targets {
                hit |= match option.ends_with("merged") {
                    true => repo.is_ancestor(tip, *target).await?,
                    false => repo.is_ancestor(*target, tip).await?,
                };
            }
            if hit == wanted {
                kept.push(item);
            }
        }
        items = kept;
    }
    let mut keys = given.values("sort");
    if keys.is_empty() {
        keys.extend(default_sort.map(str::to_string));
    }
    // The last key counts most.
    for key in keys.iter() {
        let (reverse, key) = match key.strip_prefix('-') {
            Some(key) => (true, key),
            None => (false, key.as_str()),
        };
        let (version, key) = match key.strip_prefix("version:").or(key.strip_prefix("v:")) {
            Some(key) => (true, key),
            None => (false, key),
        };
        check(key)?;
        let suffixes: Vec<String> = repo
            .config
            .all("versionsort.suffix")
            .map(str::to_string)
            .collect();
        let number = matches!(key, "objectsize" | "numparent")
            || key.trim_start_matches('*').ends_with("date")
            || key.contains("date:");
        let format = Format {
            parts: vec![Part::Atom(match key.split_once(':') {
                _ if key.contains("date") => {
                    format!("{}:unix", key.split(':').next().unwrap_or(key))
                }
                _ => key.to_string(),
            })],
            quote: None,
            color: false,
        };
        let mut values = Vec::new();
        for item in items {
            repo.host.tick(2).await?;
            values.push((format.show(repo, &item, &list).await?, item));
        }
        let fold = given.has("ignore-case");
        values.sort_by(|(a, x), (b, y)| {
            let order = if number {
                a.parse::<i64>().unwrap_or(0).cmp(&b.parse().unwrap_or(0))
            } else if version {
                version_cmp(a, b, &suffixes)
            } else if fold {
                a.to_lowercase().cmp(&b.to_lowercase())
            } else {
                a.cmp(b)
            };
            let order = if reverse { order.reverse() } else { order };
            // Several keys: keep what the one before decided.
            if keys.len() > 1 {
                order
            } else {
                order.then_with(|| x.name.cmp(&y.name))
            }
        });
        items = values.into_iter().map(|v| v.1).collect();
    }
    Ok(List { items, ..list })
}

/// `%(trailers:OPTIONS)`
fn trailers(repo: &Repo, message: &str, options: &str) -> Res<String> {
    let (rules, _) = crate::trailer::Rules::load(&repo.config)?;
    rules
        .placeholder(message, options)
        .map_err(|option| match option.as_str() {
            "key" => fatal!("expected %(trailers:key=<value>)"),
            option => fatal!("unknown %(trailers) argument: {option}"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        let mut list = vec!["v1.10", "v1.9", "v1.2-rc1", "v1.2", "v1.02"];
        list.sort_by(|a, b| version_cmp(a, b, &[]));
        assert_eq!(list, ["v1.02", "v1.2", "v1.2-rc1", "v1.9", "v1.10"]);
        list.sort_by(|a, b| version_cmp(a, b, &["-rc".into()]));
        assert_eq!(list, ["v1.02", "v1.2-rc1", "v1.2", "v1.9", "v1.10"]);
    }
}
