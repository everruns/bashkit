//! `log`, `show`, `reflog`, `rev-list` and others that walk history.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};

use super::revargs::{REV_OPTIONS, RevArgs, Role};
use crate::args::{Parsed, Unknown, parse, usage};
use crate::date::Format as DateFormat;
use crate::diff::{Change, Status};
use crate::error::{GitError, Res, bail};
use crate::graph::Graph;
use crate::hash::Oid;
use crate::object::{Commit, Ident, Kind, Tag};
use crate::patch::{DIFF_OPTIONS, DiffOptions};
use crate::pathspec::Pathspec;
use crate::pretty::{Chosen, Decorations, LogRef, Mailmap, Paint, Printer, Style, asks_for};
use crate::repo::Repo;
use crate::revs::{Found, Order, Walk};

pub(super) const LOG_OPTIONS: &str = "# n|max-count= skip= since= after= until= before= since-as-filter= max-age= min-age= \
    author= committer= grep= all-match! invert-grep! i|regexp-ignore-case! E|extended-regexp! \
    F|fixed-strings! P|perl-regexp! basic-regexp! merges! no-merges! min-parents= max-parents= \
    no-min-parents! no-max-parents! reverse first-parent! left-right! left-only! right-only! \
    cherry-pick! cherry-mark! cherry! boundary! ancestry-path? simplify-by-decoration! \
    full-history! simplify-merges! dense! sparse! show-pulls! follow graph graph-indent date-order! topo-order! \
    author-date-order! no-walk? do-walk! parents! children! decorate? decorate-refs= \
    decorate-refs-exclude= clear-decorations! source! date= relative-date! abbrev-commit \
    oneline! pretty? format= encoding= notes? show-notes? standard-notes show-signature m! c! cc! \
    diff-merges= dd! remerge-diff! g|walk-reflogs! mailmap use-mailmap log-size! expand-tabs? \
    show-linear-break? L= q! combined-all-paths! v! grep-reflog= remove-empty! always! t! r! \
    root! max-count-oldest= exclude-first-parent-only! full-diff!";
static LOG: LazyLock<String> =
    LazyLock::new(|| format!("{DIFF_OPTIONS} {REV_OPTIONS} {LOG_OPTIONS} bisect!"));
static REV_LIST: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{REV_OPTIONS} {} count! objects? objects-edge? objects-edge-aggressive! timestamp! header! \
         quiet! no-commit-header! commit-header! no-object-names! object-names! disk-usage? use-bitmap-index! \
         unpacked! bisect! bisect-all! bisect-vars! missing= filter= no-filter! in-commit-order! progress= abbrev? maximal-only! color?",
        LOG_OPTIONS.replace("m! c! cc! ", "").replace("L= ", "")
    )
});

/// The notes to show. `usual`: where nothing is said about them.
async fn notes_of(repo: &Repo, given: &Parsed, usual: bool) -> Res<Vec<(String, Oid)>> {
    let mut on = usual;
    let mut standard = None;
    let mut named = Vec::new();
    for (name, value) in &given.given {
        match (name.as_str(), value) {
            ("no-notes" | "no-show-notes", _) => {
                on = false;
                standard = None;
                named.clear();
            }
            ("notes", None) | ("show-notes", None) => (on, standard) = (true, Some(true)),
            ("notes" | "show-notes", Some(value)) => {
                on = true;
                named.push(value.clone());
                if name == "show-notes" && standard.is_none() {
                    standard = Some(true);
                }
            }
            ("standard-notes", _) => (on, standard) = (true, Some(true)),
            ("no-standard-notes", _) => standard = Some(false),
            _ => {}
        }
    }
    if !on {
        return Ok(Vec::new());
    }
    super::notes::to_show(repo, &named, standard.unwrap_or(named.is_empty())).await
}

/// Set up the text form that the options ask for.
pub(crate) async fn printer<'a>(repo: &'a Repo, style: Style, given: &Parsed) -> Res<Printer<'a>> {
    let date = match given.last_of(&["date", "relative-date"]) {
        Some("relative-date") => DateFormat::parse("relative")?,
        Some(_) => DateFormat::parse(given.value("date").unwrap_or("default"))?,
        None if style == Style::Reference => DateFormat::parse("short")?,
        None => match repo.config.get("log.date") {
            Some(date) => DateFormat::parse(date)?,
            None => DateFormat::DEFAULT,
        },
    };
    let wants_names =
        matches!(&style, Style::User(text, _) if asks_for(text, &["d", "D", "(decorate"]));
    let config = repo.config.get("log.decorate");
    let decorate = match given.last_of(&["decorate", "no-decorate"]) {
        Some("no-decorate") => None,
        Some(_) => Some(given.value("decorate").unwrap_or("short").to_string()),
        None if style == Style::Raw => None,
        None if repo
            .config
            .entries
            .iter()
            .rev()
            .find(|e| e.key == "log.decorate")
            .is_some_and(|e| e.value.is_none()) =>
        {
            Some("short".into())
        }
        None => config.map(|c| match crate::config::parse_bool(c) {
            Some(true) => "short".into(),
            Some(false) => "no".into(),
            None => c.to_string(),
        }),
    };
    let decorate = match decorate.as_deref() {
        Some("short") => Some(false),
        Some("full") => Some(true),
        // `auto` shows names on a terminal only.
        None | Some("no" | "auto") => wants_names.then_some(false),
        Some(other) => bail!("invalid --decorate option: {other}"),
    };
    let decorate = match decorate {
        Some(full) => {
            if repo
                .config
                .entries
                .iter()
                .any(|e| e.key == "log.excludedecoration" && e.value.is_none())
            {
                repo.host
                    .err("error: missing value for 'log.excludeDecoration'\n")
                    .await?;
            }
            Some(Decorations::load(repo, full, &Chosen::new(repo, given)).await?)
        }
        None => None,
    };
    let abbrev = match given.number("abbrev") {
        Ok(Some(n)) => n.clamp(4, 40) as usize,
        _ if given.flag("abbrev") == Some(false) => 40,
        _ => repo.abbrev_len().await?,
    };
    let use_mailmap = given
        .flag("mailmap")
        .or(given.flag("use-mailmap"))
        .or(repo.config.bool("log.mailmap"))
        .unwrap_or(true);
    let explicit = given.has("pretty") || given.has("format") || given.has("oneline");
    let wanted = !explicit || matches!(&style, Style::User(t, _) if t.contains("%N"));
    let known = notes_of(repo, given, wanted).await?;
    let color = match given.last_of(&["color", "no-color"]) {
        Some("color") => !matches!(given.value("color"), Some("never" | "auto")),
        Some(_) => false,
        None => matches!(
            repo.config
                .get("color.diff")
                .or(repo.config.get("color.ui")),
            Some("always")
        ),
    };
    Ok(Printer {
        repo,
        abbrev_commit: given
            .flag("abbrev-commit")
            .or(repo
                .config
                .bool("log.abbrevcommit")
                .filter(|_| style != Style::Raw))
            .unwrap_or(given.has("oneline")),
        style,
        date,
        abbrev,
        decorate,
        color,
        show_parents: given.has("parents"),
        show_children: None,
        mailmap: Mailmap::load(repo).await?,
        use_mailmap,
        notes: known,
        expand_tabs: match (given.flag("expand-tabs"), given.number("expand-tabs")?) {
            (Some(false), _) => 0,
            (_, Some(n)) => n.clamp(0, 1024) as usize,
            _ => 8,
        },
        trailers: crate::trailer::Rules::load(&repo.config)?.0,
        paint: Paint::load(repo)?,
        graph_width: 0,
        plumbing: false,
        source: None,
        show_source: given.has("source"),
    })
}

fn style_of(repo: &Repo, given: &Parsed, default: Style) -> Res<Style> {
    let Some(last) = given.last_of(&["pretty", "format", "oneline"]) else {
        return match repo.config.get("format.pretty") {
            Some(name) => Style::parse(repo, name),
            None => Ok(default),
        };
    };
    match (last, given.value(last)) {
        ("oneline", _) => Ok(Style::Oneline),
        // `--format=x` is `--pretty=tformat:x` unless it is a known name.
        (_, Some(text)) => Style::parse(repo, text),
        _ => Ok(Style::Medium),
    }
}

// ---- which commits ----

struct Filter {
    author: Vec<regex::Regex>,
    committer: Vec<regex::Regex>,
    grep: Vec<regex::Regex>,
    all: bool,
    invert: bool,
    min_parents: usize,
    max_parents: usize,
    since: Option<i64>,
    since_filter: Option<i64>,
    until: Option<i64>,
    mailmap: Option<Mailmap>,
    /// Notes in which `--grep` looks, too.
    notes: Vec<(String, Oid)>,
}

impl Filter {
    async fn new(repo: &Repo, given: &Parsed) -> Res<Self> {
        let regexes = |name: &str| -> Res<Vec<regex::Regex>> {
            let mut out = Vec::new();
            for text in given.values(name) {
                let kind = given.last_of(&[
                    "extended-regexp",
                    "fixed-strings",
                    "perl-regexp",
                    "basic-regexp",
                ]);
                let config = match repo.config.get("grep.patterntype") {
                    Some("extended") => Some("extended-regexp"),
                    Some("fixed") => Some("fixed-strings"),
                    Some("perl") => Some("perl-regexp"),
                    _ => None,
                };
                let pattern =
                    super::grep::translate(&text, kind.or(config).unwrap_or("basic-regexp"));
                out.push(super::grep::compile(
                    &pattern,
                    given.has("regexp-ignore-case"),
                )?);
            }
            Ok(out)
        };
        let date = |names: &[&str]| -> Option<i64> {
            let name = given.last_of(names)?;
            let value = given.value(name)?;
            match name.ends_with("-age") {
                true => value.parse().ok(),
                false => Some(crate::date::parse_loose(repo, value).0),
            }
        };
        let count = |name: &str| -> Res<Option<usize>> {
            Ok(integer(given, name)?.map(|n| if n < 0 { usize::MAX } else { n as usize }))
        };
        let mut min_parents = count("min-parents")?.unwrap_or(0);
        let mut max_parents = count("max-parents")?.unwrap_or(usize::MAX);
        let named = |name: &str| given.given.iter().any(|g| g.0 == name);
        if named("merges") {
            min_parents = min_parents.max(2);
        }
        if named("no-merges") || given.has("cherry") {
            max_parents = max_parents.min(1);
        }
        let author = regexes("author")?;
        let committer = regexes("committer")?;
        let map = !(author.is_empty() && committer.is_empty())
            && given
                .flag("mailmap")
                .or(given.flag("use-mailmap"))
                .unwrap_or(true);
        Ok(Self {
            author,
            committer,
            grep: regexes("grep")?,
            notes: Vec::new(),
            all: given.has("all-match"),
            invert: given.has("invert-grep"),
            min_parents,
            max_parents,
            since: date(&["since", "after", "max-age"]),
            since_filter: date(&["since-as-filter"]),
            until: date(&["until", "before", "min-age"]),
            mailmap: if map {
                Some(Mailmap::load(repo).await?)
            } else {
                None
            },
        })
    }

    fn patterns(self) -> [Vec<regex::Regex>; 3] {
        [self.author, self.committer, self.grep]
    }

    async fn passes(&self, repo: &Repo, oid: &Oid, commit: &Commit) -> Res<bool> {
        let mut text = Cow::Borrowed(commit.message.as_str());
        if !self.grep.is_empty() {
            for (_, tree) in &self.notes {
                if let Some(note) = crate::pretty::note_in(repo, *tree, oid).await? {
                    text.to_mut().push_str(&format!("\n{note}"));
                }
            }
        }
        Ok(self.fits(commit, &text))
    }

    fn fits(&self, commit: &Commit, text: &str) -> bool {
        let time = commit.committer.time;
        if !(self.min_parents..=self.max_parents).contains(&commit.parents.len())
            || self.since.is_some_and(|s| time < s)
            || self.since_filter.is_some_and(|s| time < s)
            || self.until.is_some_and(|u| time > u)
        {
            return false;
        }
        let person = |list: &[regex::Regex], who: &Ident| {
            let text = self
                .mailmap
                .as_ref()
                .map_or_else(|| who.person(), |m| m.map(who).person());
            list.is_empty() || list.iter().any(|r| r.is_match(&text))
        };
        if !person(&self.author, &commit.author) || !person(&self.committer, &commit.committer) {
            return false;
        }
        if self.grep.is_empty() {
            return true;
        }
        let lines = |r: &regex::Regex| text.lines().any(|l| r.is_match(l));
        let hit = if self.all {
            self.grep.iter().all(lines)
        } else {
            self.grep.iter().any(lines)
        };
        hit != self.invert
    }
}

/// A commit to show.
struct Shown {
    found: Found,
    mark: &'static str,
    /// Parents after commits that are left out were skipped.
    parents: Vec<Oid>,
    log: Option<LogRef>,
}

struct Picker<'a> {
    repo: &'a Repo,
    walk: Option<Walk<'a>>,
    ready: VecDeque<Shown>,
    filter: Filter,
    skip: usize,
    left: usize,
    /// Commits that a graph draws lines to.
    drawn: Option<HashSet<Oid>>,
    children: Option<HashMap<Oid, Vec<Oid>>>,
    /// The names of tips are shown.
    named: bool,
}

fn integer(given: &Parsed, name: &str) -> Res<Option<i64>> {
    match given.value(name) {
        None => Ok(None),
        Some(v) => match v.parse() {
            Ok(n) => Ok(Some(n)),
            Err(_) => bail!("'{v}': not an integer"),
        },
    }
}

fn limit(given: &Parsed) -> Res<usize> {
    let number = match given.last_of(&["max-count", "#"]) {
        Some(name) => integer(given, name)?,
        None => None,
    };
    Ok(number.map_or(usize::MAX, |n| if n < 0 { usize::MAX } else { n as usize }))
}

impl<'a> Picker<'a> {
    async fn new(
        repo: &'a Repo,
        given: &Parsed,
        revs: &RevArgs,
        paths: &Pathspec,
        // Whether notes are shown without being asked for.
        notes: bool,
    ) -> Res<Picker<'a>> {
        let mut filter = Filter::new(repo, given).await?;
        if !filter.grep.is_empty() {
            let styled = ["pretty", "format", "oneline"].iter().any(|o| given.has(o));
            filter.notes = notes_of(repo, given, notes && !styled).await?;
        }
        let mut this = Picker {
            repo,
            walk: None,
            ready: VecDeque::new(),
            filter,
            skip: integer(given, "skip")?.unwrap_or(0).max(0) as usize,
            left: limit(given)?,
            drawn: None,
            children: None,
            named: given.has("source")
                || ["pretty", "format"]
                    .iter()
                    .any(|n| given.value(n).is_some_and(|t| asks_for(t, &["S"]))),
        };
        let graph = given.has("graph");
        let mut tips = Vec::new();
        for rev in &revs.revs {
            // References to trees and blobs do not take part.
            match repo.peel_commit(rev.oid).await {
                Ok(oid) => tips.push((oid, rev)),
                Err(e) if e.is_recoverable() && rev.name.starts_with("refs/") => {}
                Err(e) => return Err(e),
            }
        }
        let range = revs.revs.iter().any(|r| r.range || r.is_hidden());
        if given.has("no-walk") && !range {
            let mut list = Vec::new();
            let mut seen = HashSet::new();
            for (oid, _) in tips {
                if seen.insert(oid) {
                    list.push(found(repo, oid).await?);
                }
            }
            if given.value("no-walk") != Some("unsorted") {
                list.sort_by_key(|f: &Found| -f.commit.committer.time);
            }
            for f in list {
                if this.filter.passes(repo, &f.oid, &f.commit).await? {
                    this.ready.push_back(plain(f));
                }
            }
            return Ok(this);
        }
        let mut walk = Walk::new(repo);
        walk.first_parent = given.has("first-parent");
        walk.exclude_first_parent = given.has("exclude-first-parent-only");
        walk.show_pulls = given.has("show-pulls");
        walk.sparse = given.has("sparse");
        walk.order = match given.last_of(&["date-order", "topo-order", "author-date-order"]) {
            Some("date-order") => Order::Date,
            Some("author-date-order") => Order::AuthorDate,
            Some(_) => Order::Topo,
            None if graph
                || given.has("simplify-merges")
                || given.has("simplify-by-decoration") =>
            {
                Order::Topo
            }
            None => Order::Default,
        };
        walk.since = this.filter.since;
        let by_name = given.has("simplify-by-decoration");
        let simplify_merges = given.has("simplify-merges") || by_name;
        walk.full_history = given.has("full-history") || simplify_merges;
        if !given.has("follow") {
            walk.paths = paths.clone();
        }
        if this.named {
            let names = tips
                .iter()
                .rev()
                .filter(|t| !t.1.is_hidden())
                .map(|(oid, rev)| (*oid, Arc::from(rev.name.as_str())));
            walk.sources = Some(names.collect());
        }
        for (oid, rev) in &tips {
            match rev.role {
                Role::Left => walk.push_left(*oid).await?,
                _ => walk.push(*oid, rev.is_hidden()).await?,
            }
        }
        let sides = [
            "left-right",
            "left-only",
            "right-only",
            "cherry-pick",
            "cherry-mark",
            "cherry",
        ];
        let any = |names: &[&str]| names.iter().any(|n| given.has(n));
        let rewrite = any(&["parents", "children", "graph"]) || simplify_merges;
        let cherry = any(&["cherry-pick", "cherry-mark", "cherry"]);
        let collect = rewrite
            || cherry
            || any(&[
                "reverse",
                "boundary",
                "max-count-oldest",
                "ancestry-path",
                "left-only",
                "right-only",
            ]);
        if !collect && !any(&sides) {
            this.walk = Some(walk);
            return Ok(this);
        }
        walk.collect = true;
        let mut list = Vec::new();
        while let Some(found) = walk.next().await? {
            list.push(found);
        }
        let _lease = repo.host.lease(list.len() * 200)?;
        if given.has("ancestry-path") {
            let mut named = Vec::new();
            for spec in given.values("ancestry-path") {
                named.push(repo.rev_commit(&spec).await?);
            }
            // What is above the named commits, or above those left out.
            let mut keep: HashSet<Oid> = match named.is_empty() {
                true => tips
                    .iter()
                    .filter(|t| t.1.is_hidden())
                    .map(|t| t.0)
                    .collect(),
                false => named.iter().copied().collect(),
            };
            loop {
                let before = keep.len();
                for found in list.iter().rev() {
                    if found.commit.parents.iter().any(|p| keep.contains(p)) {
                        keep.insert(found.oid);
                    }
                }
                repo.host.tick(list.len() as u64).await?;
                if keep.len() == before {
                    break;
                }
            }
            // And what is below the named ones.
            let by_oid: HashMap<Oid, &Found> = list.iter().map(|f| (f.oid, f)).collect();
            let mut below: HashSet<Oid> = HashSet::new();
            while let Some(oid) = named.pop() {
                for parent in by_oid.get(&oid).map_or(&[][..], |f| &f.commit.parents) {
                    if below.insert(*parent) {
                        named.push(*parent);
                    }
                }
            }
            keep.extend(below);
            list.retain(|f| keep.contains(&f.oid));
        }
        let mut marks: HashMap<Oid, &'static str> = HashMap::new();
        if cherry {
            let same = same_patches(repo, &list, paths).await?;
            if given.has("cherry-pick") {
                list.retain(|f| !same.contains(&f.oid));
            } else {
                for found in &list {
                    marks.insert(found.oid, if same.contains(&found.oid) { "=" } else { "+" });
                }
            }
        }
        if given.has("left-right") {
            for found in &list {
                if marks.get(&found.oid) != Some(&"=") {
                    marks.insert(found.oid, if found.left { "<" } else { ">" });
                }
            }
        }
        if given.has("left-only") {
            list.retain(|f| f.left);
        }
        if given.has("right-only") || given.has("cherry") {
            list.retain(|f| !f.left);
        }
        if by_name {
            let names = Decorations::load(repo, false, &Chosen::new(repo, given)).await?;
            for found in &mut list {
                let empty = found.commit.tree == Oid::EMPTY_TREE;
                found.same = !names.by_oid.contains_key(&found.oid)
                    && (empty || !found.commit.parents.is_empty());
            }
        }
        let mut parents: HashMap<Oid, Vec<Oid>> =
            list.iter().map(|f| (f.oid, f.parents.clone())).collect();
        let mut left_out = HashSet::new();
        if rewrite && (!paths.is_empty() || by_name) {
            (parents, left_out) =
                rewrite_parents(repo, &list, simplify_merges, paths.clone(), by_name).await?;
        }
        let mut shown = Vec::with_capacity(list.len());
        for f in &list {
            let merge = rewrite && parents.get(&f.oid).is_some_and(|p| p.len() > 1);
            shown.push(
                (!f.same || merge)
                    && !(simplify_merges && left_out.contains(&f.oid))
                    && this.filter.passes(repo, &f.oid, &f.commit).await?,
            );
        }
        if let Some(most) = given
            .number("max-count-oldest")?
            .and_then(|n| usize::try_from(n).ok())
        {
            shown
                .iter_mut()
                .rev()
                .filter(|s| **s)
                .skip(most)
                .for_each(|s| *s = false);
        }
        let known: HashSet<Oid> = list
            .iter()
            .zip(&shown)
            .filter(|s| *s.1)
            .map(|f| f.0.oid)
            .collect();
        let mut boundary = Vec::new();
        if given.has("boundary") {
            let mut seen = HashSet::new();
            for (found, _) in list.iter().zip(&shown).filter(|s| *s.1) {
                for parent in &found.commit.parents {
                    if walk.is_hidden(parent) && seen.insert(*parent) {
                        boundary.push(self::found(repo, *parent).await?);
                    }
                }
            }
        }
        if given.has("children") {
            let mut children: HashMap<Oid, Vec<Oid>> = HashMap::new();
            for (oid, parents) in list
                .iter()
                .filter_map(|f| Some((f.oid, parents.get(&f.oid)?)))
            {
                for parent in parents {
                    children.entry(*parent).or_default().insert(0, oid);
                }
            }
            this.children = Some(children);
        }
        let mut out: Vec<Shown> = list
            .into_iter()
            .zip(shown)
            .filter(|s| s.1)
            .map(|(found, _)| Shown {
                mark: marks.get(&found.oid).copied().unwrap_or(""),
                parents: parents.remove(&found.oid).unwrap_or_default(),
                found,
                log: None,
            })
            .collect();
        let mut drawn = known;
        // They come last, in an order of their own.
        boundary.reverse();
        for found in crate::revs::sort_topo(repo, boundary, Order::Topo).await? {
            drawn.insert(found.oid);
            out.push(Shown {
                mark: "-",
                parents: Vec::new(),
                found,
                log: None,
            });
        }
        this.drawn = graph.then_some(drawn);
        if given.has("reverse") {
            // The limit counts from the newest.
            let kept: Vec<Shown> = out.into_iter().skip(this.skip).take(this.left).collect();
            (this.skip, this.left) = (0, usize::MAX);
            this.ready = kept.into_iter().rev().collect();
        } else {
            this.ready = out.into();
        }
        Ok(this)
    }

    async fn next(&mut self) -> Res<Option<Shown>> {
        if self.left == 0 {
            return Ok(None);
        }
        loop {
            let next = if let Some(shown) = self.ready.pop_front() {
                shown
            } else if let Some(walk) = &mut self.walk {
                match walk.next().await? {
                    None => return Ok(None),
                    Some(f)
                        if f.same || !self.filter.passes(self.repo, &f.oid, &f.commit).await? =>
                    {
                        continue;
                    }
                    Some(f) => plain(f),
                }
            } else {
                return Ok(None);
            };
            if self.skip > 0 {
                self.skip -= 1;
                continue;
            }
            if self.left != usize::MAX {
                self.left -= 1;
            }
            self.repo.host.tick(2).await?;
            return Ok(Some(next));
        }
    }
}

impl Picker<'_> {
    /// For the graph: the next two, and whether they have no parents in it.
    fn ahead(&self) -> Vec<(Oid, bool)> {
        self.ready
            .iter()
            .skip(self.skip)
            .take(self.left.min(2))
            .map(|s| {
                let lone = |p: &Oid| self.drawn.as_ref().is_some_and(|d| !d.contains(p));
                (s.found.oid, s.mark != "-" && s.parents.iter().all(lone))
            })
            .collect()
    }
}

fn plain(found: Found) -> Shown {
    Shown {
        mark: "",
        parents: found.parents.clone(),
        found,
        log: None,
    }
}

async fn found(repo: &Repo, oid: Oid) -> Res<Found> {
    let commit = Arc::new(repo.commit(&oid).await?);
    Ok(Found {
        oid,
        parents: commit.parents.clone(),
        commit,
        same: false,
        left: false,
        source: None,
    })
}

/// Parents with commits skipped that do not matter.
async fn rewrite_parents(
    repo: &Repo,
    list: &[Found],
    simplify: bool,
    paths: Pathspec,
    by_name: bool,
) -> Res<(HashMap<Oid, Vec<Oid>>, HashSet<Oid>)> {
    let mut left_out = HashSet::new();
    let by_oid: HashMap<Oid, &Found> = list.iter().map(|f| (f.oid, f)).collect();
    // What stands for a commit: itself, one below it, or nothing.
    let mut stands: HashMap<Oid, Option<Oid>> = HashMap::new();
    let mut out: HashMap<Oid, Vec<Oid>> = HashMap::new();
    for tip in list {
        let mut stack = vec![tip.oid];
        while let Some(&oid) = stack.last() {
            repo.host.tick(1).await?;
            if stands.contains_key(&oid) {
                stack.pop();
                continue;
            }
            let Some(found) = by_oid.get(&oid) else {
                stands.insert(oid, Some(oid));
                stack.pop();
                continue;
            };
            let open: Vec<Oid> = found
                .parents
                .iter()
                .filter(|p| !stands.contains_key(*p))
                .copied()
                .collect();
            if !open.is_empty() {
                stack.extend(open);
                continue;
            }
            stack.pop();
            let mut parents: Vec<Oid> = Vec::new();
            for parent in &found.parents {
                if let Some(Some(parent)) = stands.get(parent)
                    && !parents.contains(parent)
                {
                    parents.push(*parent);
                }
            }
            if simplify && parents.len() > 1 {
                let all = parents.clone();
                for one in &all {
                    for other in &all {
                        if one != other
                            && parents.len() > 1
                            && repo.is_ancestor(*one, *other).await?
                        {
                            parents.retain(|p| p != one);
                            break;
                        }
                    }
                }
            }
            let mut same = found.same;
            if simplify && !by_name && !same && found.parents.len() > 1 && parents.len() == 1 {
                // Only the parent that is left counts now.
                for parent in &found.parents {
                    if stands.get(parent) == Some(&parents.first().copied()) {
                        let tree = repo.commit(parent).await?.tree;
                        same |= repo.same_at(Some(tree), found.commit.tree, &paths).await?;
                    }
                }
            }
            let gone = same && parents.len() < 2;
            if gone {
                left_out.insert(oid);
            }
            stands.insert(
                oid,
                if gone {
                    parents.first().copied()
                } else {
                    Some(oid)
                },
            );
            out.insert(oid, parents);
        }
    }
    Ok((out, left_out))
}

/// The commits that revisions and options name, in their order.
pub(super) async fn pick(
    repo: &Repo,
    given: &Parsed,
    revs: &RevArgs,
    paths: &Pathspec,
) -> Res<Vec<(Oid, Commit)>> {
    let mut picker = Picker::new(repo, given, revs, paths, false).await?;
    let mut out = Vec::new();
    while let Some(shown) = picker.next().await? {
        out.push((shown.found.oid, (*shown.found.commit).clone()));
    }
    Ok(out)
}

/// Adds up the numbers of the files of a patch, in whatever order they come.
#[derive(Default)]
struct PatchSum {
    file: crate::hash::Hasher,
    sum: [u8; 20],
}

impl PatchSum {
    fn add(&mut self, text: &[u8]) {
        let bare: Vec<u8> = text
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        self.file.update(&bare);
    }

    fn end_file(&mut self) {
        let Some(oid) = std::mem::take(&mut self.file).finish() else {
            return;
        };
        let mut carry = 0u16;
        for (sum, byte) in self.sum.iter_mut().zip(&oid.0) {
            carry += u16::from(*sum) + u16::from(*byte);
            *sum = carry as u8;
            carry >>= 8;
        }
    }
}

/// The number that `git patch-id --stable` gives a commit: what it changes,
/// without line numbers and whitespace.
pub(crate) async fn patch_id(repo: &Repo, commit: &Commit, paths: &Pathspec) -> Res<Option<Oid>> {
    if commit.parents.len() > 1 {
        return Ok(None);
    }
    let old = match commit.parents.first() {
        Some(parent) => Some(repo.commit(parent).await?.tree),
        None => None,
    };
    let mut options = DiffOptions::from_config(repo, true)?;
    options.context = 3;
    let mut sum = PatchSum::default();
    for change in repo.diff_trees(old, Some(commit.tree), paths).await? {
        let (a, b) = (change.old_path(), change.path());
        sum.add(format!("diff--gita/{a}b/{b}").as_bytes());
        let mode = |s: &Option<crate::diff::Side>| s.as_ref().map(|s| s.mode);
        let (one, two) = (mode(&change.old), mode(&change.new));
        match (one, two) {
            (None, Some(m)) => sum.add(format!("newfilemode{m:06o}").as_bytes()),
            (Some(m), None) => sum.add(format!("deletedfilemode{m:06o}").as_bytes()),
            (Some(x), Some(y)) if x != y => {
                sum.add(format!("oldmode{x:06o}newmode{y:06o}").as_bytes())
            }
            _ => {}
        }
        let patch = repo.patch(&change, &options).await?;
        let binary = patch.starts_with(b"diff ")
            && patch
                .split(|b| *b == b'\n')
                .any(|l| l.starts_with(b"Binary files "));
        if binary && !patch.windows(4).any(|w| w == b"\n@@ ") {
            for side in [&change.old, &change.new] {
                sum.add(side.as_ref().map_or(Oid::ZERO, |s| s.oid).hex().as_bytes());
            }
        } else {
            match (one, two) {
                (None, _) => sum.add(format!("---/dev/null+++b/{b}").as_bytes()),
                (_, None) => sum.add(format!("---a/{a}+++/dev/null").as_bytes()),
                _ => sum.add(format!("---a/{a}+++b/{b}").as_bytes()),
            }
            let lines = patch
                .split_inclusive(|b| *b == b'\n')
                .skip_while(|l| !l.starts_with(b"@@ "));
            for line in lines.filter(|l| !l.starts_with(b"@@ ") && !l.starts_with(b"\\ ")) {
                sum.add(line);
            }
        }
        sum.end_file();
    }
    Ok(Oid::from_bytes(&sum.sum))
}

/// `patch-id`: numbers for the patches on standard input.
pub(crate) async fn patch_ids(
    repo: Option<&Repo>,
    host: &crate::host::Host,
    args: &[String],
) -> Res<i32> {
    let given = parse(
        "patch-id",
        "stable! unstable! verbatim!",
        args,
        Unknown::Error,
    )?;
    let config = repo.map(|r| &r.config);
    let mode = given
        .last_of(&["stable", "unstable", "verbatim"])
        .map(str::to_string);
    let verbatim = mode.as_deref() == Some("verbatim")
        || mode.is_none() && config.and_then(|c| c.bool("patchid.verbatim")) == Some(true);
    let stable = verbatim
        || mode.as_deref() == Some("stable")
        || mode.is_none() && config.and_then(|c| c.bool("patchid.stable")) == Some(true);
    let data = host.read_stdin().await?;
    host.tick(data.len() as u64 / 256 + 1).await?;
    let oid_at_start = |line: &[u8]| {
        let named = [&b"commit "[..], b"From "]
            .iter()
            .find_map(|p| line.strip_prefix(*p))
            .unwrap_or(line);
        std::str::from_utf8(named.get(..40)?)
            .ok()
            .and_then(Oid::parse)
    };
    #[derive(PartialEq)]
    enum At {
        Outside,
        Head,
        /// Lines of the hunk that are still to come, on both sides.
        Hunk(usize, usize),
        Binary,
    }
    let mut commit = Oid::ZERO;
    let mut sum = PatchSum::default();
    let (mut at, mut any) = (At::Outside, false);
    let mut ids = String::new();
    let mut out = String::new();
    let mut flush = |sum: &mut PatchSum, any: &mut bool, commit: Oid| {
        sum.end_file();
        let done = std::mem::take(sum);
        if std::mem::take(any)
            && let Some(id) = Oid::from_bytes(&done.sum)
        {
            out.push_str(&format!("{id} {commit}\n"));
        }
    };
    for line in data.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"\\ ") && line.len() > 12 {
            if verbatim {
                sum.file.update(line);
            }
            continue;
        }
        if let Some(oid) = oid_at_start(line) {
            flush(&mut sum, &mut any, commit);
            (commit, at) = (oid, At::Outside);
            continue;
        }
        let new_file = line.starts_with(b"diff ");
        if at == At::Outside || !any {
            if !new_file {
                continue;
            }
            at = At::Head;
        }
        if at == At::Head {
            if line.starts_with(b"GIT binary patch") || line.starts_with(b"Binary files") {
                at = At::Binary;
                sum.file.update(ids.as_bytes());
                if stable {
                    sum.end_file();
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix(b"index ") {
                let text = String::from_utf8_lossy(rest);
                ids = text
                    .split([' ', '\n'])
                    .next()
                    .unwrap_or("")
                    .replacen("..", "", 1);
                continue;
            }
            if line.starts_with(b"--- ") {
                at = At::Hunk(1, 1);
            } else if !line[0].is_ascii_alphabetic() {
                flush(&mut sum, &mut any, commit);
                (commit, at) = (Oid::ZERO, At::Outside);
                continue;
            }
        }
        if at == At::Binary {
            if !new_file {
                continue;
            }
            at = At::Head;
        }
        if at == At::Hunk(0, 0) {
            if let Some(ranges) = line.strip_prefix(b"@@ -") {
                let text = String::from_utf8_lossy(ranges);
                let count = |t: Option<&str>| {
                    t.map_or(1, |t| {
                        t.split_once(',').map_or(1, |(_, n)| n.parse().unwrap_or(0))
                    })
                };
                let mut parts = text.split(' ');
                at = At::Hunk(count(parts.next()), count(parts.next()));
                continue;
            }
            if !new_file {
                flush(&mut sum, &mut any, commit);
                (commit, at) = (Oid::ZERO, At::Outside);
                continue;
            }
            if stable {
                sum.end_file();
            }
            at = At::Head;
        }
        if let At::Hunk(old, new) = &mut at {
            if matches!(line[0], b'-' | b' ') {
                *old = old.saturating_sub(1);
            }
            if matches!(line[0], b'+' | b' ') {
                *new = new.saturating_sub(1);
            }
        }
        any = true;
        if verbatim {
            sum.file.update(line)
        } else {
            sum.add(line)
        }
    }
    flush(&mut sum, &mut any, commit);
    host.out(out).await?;
    Ok(0)
}

/// Commits whose change is also on the other side.
async fn same_patches(repo: &Repo, list: &[Found], paths: &Pathspec) -> Res<HashSet<Oid>> {
    let mut sides: [HashMap<Oid, Vec<Oid>>; 2] = Default::default();
    if list.iter().all(|f| f.left) || list.iter().all(|f| !f.left) {
        return Ok(HashSet::new());
    }
    for found in list {
        if let Some(id) = patch_id(repo, &found.commit, paths).await? {
            sides[usize::from(found.left)]
                .entry(id)
                .or_default()
                .push(found.oid);
        }
    }
    let [right, left] = &sides;
    let both = right.keys().filter(|id| left.contains_key(*id));
    Ok(both
        .flat_map(|id| right[id].iter().chain(&left[id]))
        .copied()
        .collect())
}

// ---- how they are shown ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MergeDiff {
    None,
    First,
    Each,
    Combined,
    Dense,
}

fn merge_mode(repo: &Repo, given: &Parsed, default: MergeDiff) -> Res<MergeDiff> {
    let named = |name: &str| -> Res<MergeDiff> {
        Ok(match name {
            "off" | "none" => MergeDiff::None,
            "first-parent" | "1" => MergeDiff::First,
            "separate" => MergeDiff::Each,
            "m" | "on" => match repo.config.get("log.diffmerges") {
                Some("first-parent" | "1") => MergeDiff::First,
                Some("combined" | "c") => MergeDiff::Combined,
                Some("dense-combined" | "cc") => MergeDiff::Dense,
                _ => MergeDiff::Each,
            },
            "combined" | "c" => MergeDiff::Combined,
            "dense-combined" | "cc" => MergeDiff::Dense,
            "remerge" | "r" => bail!("option '--remerge-diff' is not supported"),
            _ => bail!("invalid value for '--diff-merges': '{name}'"),
        })
    };
    if given.flag("diff-merges") == Some(false) {
        return Ok(MergeDiff::None);
    }
    Ok(
        match given.last_of(&["m", "c", "cc", "dd", "diff-merges", "remerge-diff"]) {
            Some("dd") => MergeDiff::First,
            Some("diff-merges") => named(given.value("diff-merges").unwrap_or(""))?,
            Some("remerge-diff") => named("remerge")?,
            Some(name) => named(name)?,
            None if given.has("first-parent") => MergeDiff::First,
            None => default,
        },
    )
}

/// `--encoding` and the settings for it.
fn output_encoding(repo: &Repo, given: &Parsed) -> Option<String> {
    let name = given
        .value("encoding")
        .or(repo.config.get("i18n.logoutputencoding"))
        .or(repo.config.get("i18n.commitencoding"));
    name.filter(|e| !e.is_empty() && *e != "none")
        .map(str::to_string)
}

fn recode(encoding: &Option<String>, text: &str) -> Vec<u8> {
    let other = encoding
        .as_deref()
        .and_then(|e| crate::object::in_encoding(text, e));
    other.unwrap_or_else(|| crate::object::bytes(text))
}

struct Viewer<'a> {
    repo: &'a Repo,
    printer: Printer<'a>,
    options: DiffOptions,
    merges: MergeDiff,
    paths: Pathspec,
    /// Leave out commits whose diff is empty.
    only_changes: bool,
    root: bool,
    /// Path of `--follow`.
    follow: Option<String>,
    graph: Option<Graph>,
    first_parent: bool,
    shown_one: bool,
    end: char,
    /// `--encoding` or `i18n.logOutputEncoding`.
    encoding: Option<String>,
}

impl Viewer<'_> {
    /// What a commit changed, as one or several lists.
    async fn changes(&mut self, commit: &Commit) -> Res<Vec<Change>> {
        let repo = self.repo;
        let old = match commit.parents.first() {
            Some(parent) => Some(repo.commit(parent).await?.tree),
            None => None,
        };
        if let Some(path) = self.follow.clone() {
            let spec = Pathspec::exact(&path);
            let mut changes = repo.diff_trees(old, Some(commit.tree), &spec).await?;
            if let [one] = &changes[..]
                && one.status == Status::Added
                && old.is_some()
            {
                // Look for the name it had before.
                let all = repo
                    .diff_trees(old, Some(commit.tree), &Pathspec::default())
                    .await?;
                // A copy counts as well, also of a file that did not change.
                let options = crate::diff::RenameOptions {
                    copies: true,
                    harder: true,
                    ..self.options.renames.unwrap_or_default()
                };
                let more = match old {
                    Some(tree) => crate::diff::list_tree(repo, tree, "").await?,
                    None => Vec::new(),
                };
                let pairs = repo.find_renames(all, options, &more).await?;
                if let Some(pair) = pairs
                    .into_iter()
                    .find(|c| c.path() == path && c.old.is_some())
                {
                    self.follow = Some(pair.old_path().to_string());
                    changes = vec![pair];
                }
            }
            let options = DiffOptions {
                renames: None,
                ..self.options.clone()
            };
            return repo.refine(changes, &options, &[]).await;
        }
        let changes = repo.diff_trees(old, Some(commit.tree), &self.paths).await?;
        let more = match (self.options.renames, old) {
            (Some(r), Some(tree)) if r.harder => crate::diff::list_tree(repo, tree, "").await?,
            _ => Vec::new(),
        };
        repo.refine(changes, &self.options, &more).await
    }

    /// Print a text that may have several lines next to the graph.
    async fn put(&mut self, text: &[u8]) -> Res<()> {
        let host = &self.repo.host;
        let Some(graph) = &mut self.graph else {
            return host.out(text).await;
        };
        let mut out = Vec::new();
        for line in text.split_inclusive(|b| *b == b'\n') {
            out.extend(self.options.line_prefix.bytes());
            out.extend(graph.padding('*').bytes());
            out.extend_from_slice(line);
        }
        host.out(out).await
    }

    async fn header(&mut self, shown: &Shown, from: Option<Oid>) -> Res<()> {
        let repo = self.repo;
        let lead = self.options.line_prefix.clone();
        let mut out = String::new();
        let empty = matches!(&self.printer.style, Style::User(t, _) if t.is_empty());
        let separates = self.printer.style.separates();
        if self.shown_one && separates && !empty {
            if self.end == '\n' {
                out.push_str(&lead);
                if let Some(graph) = &mut self.graph {
                    out.push_str(&graph.padding('*'));
                }
            }
            out.push(self.end);
        }
        self.shown_one = true;
        let commit = &shown.found.commit;
        let mark = if self.graph.is_some() { "" } else { shown.mark };
        let mark = if matches!(self.printer.style, Style::User(..)) {
            shown.mark
        } else {
            mark
        };
        let spaced = self.printer.style == Style::Oneline && !mark.is_empty();
        let spaced = if spaced {
            format!("{mark} ")
        } else {
            String::new()
        };
        let mark = if spaced.is_empty() { mark } else { &spaced };
        self.printer.graph_width = self.graph.as_ref().map_or(0, Graph::width);
        let mut text = self
            .printer
            .show(&shown.found.oid, commit, mark, shown.log.as_ref())
            .await?;
        if let Some(from) = from
            && !matches!(self.printer.style, Style::User(..))
            && let Some(at) = text.find('\n').or(Some(text.len()))
        {
            let from = self.printer.hex(&from).await?;
            match self.printer.style {
                Style::Oneline => {
                    let at = text.find(' ').unwrap_or(text.len());
                    text.insert_str(at, &format!(" (from {from})"));
                }
                _ => text.insert_str(at, &format!(" (from {from})")),
            }
        }
        out.push_str(&lead);
        if let Some(graph) = &mut self.graph {
            let mark = match shown.mark {
                "" | "+" => '*',
                "-" => 'o',
                m => m.chars().next().unwrap_or('*'),
            };
            loop {
                // The same commit again, with its diff to another parent.
                let again = graph.is_done();
                let (row, own) = graph.row(mark);
                out.push_str(&row);
                if own || again {
                    break;
                }
                out.push('\n');
                out.push_str(&lead);
            }
            let ended = text.ends_with('\n');
            for (n, line) in text.split_inclusive('\n').enumerate() {
                if n > 0 {
                    out.push_str(&lead);
                    out.push_str(&graph.padding(mark));
                }
                out.push_str(line);
            }
            let last = ended && !separates;
            if !graph.is_done() {
                if !ended {
                    out.push('\n');
                }
                while !graph.is_done() {
                    out.push_str(&lead);
                    out.push_str(&graph.row(mark).0);
                    if !graph.is_done() {
                        out.push('\n');
                    }
                }
                if ended {
                    out.push('\n');
                }
            }
            if last {
                out.push_str(&lead);
                out.push_str(&graph.padding(mark));
            }
        } else {
            out.push_str(&text);
        }
        if !separates && !(empty && self.graph.is_none()) {
            out.push(self.end);
        }
        repo.host.out(self.encoded(&out)).await
    }

    /// The text in the encoding that the user reads.
    fn encoded(&self, text: &str) -> Vec<u8> {
        recode(&self.encoding, text)
    }

    /// The line between the message and the diff.
    async fn gap(&mut self) -> Res<()> {
        let empty = matches!(&self.printer.style, Style::User(t, _) if t.is_empty());
        if self.printer.style == Style::Oneline || empty {
            return Ok(());
        }
        let both = self.options.formats.stat && self.options.formats.patch;
        if self.graph.is_none() {
            self.repo
                .host
                .out(self.options.line_prefix.as_bytes())
                .await?;
        }
        self.put(if both { b"---\n" } else { b"\n" }).await
    }

    /// `ahead`: for the graph, see there.
    async fn show(&mut self, shown: &Shown, ahead: &[(Oid, bool)]) -> Res<bool> {
        let repo = self.repo;
        let commit = shown.found.commit.clone();
        self.printer.source = shown.found.source.clone();
        if let Some(graph) = &mut self.graph {
            let root = shown.parents.is_empty() && shown.mark != "-";
            graph.next_commit(shown.found.oid, &shown.parents, root, ahead);
        }
        let diff = self.options.formats.any() || self.only_changes;
        let merge = commit.parents.len() > 1;
        let skip = !diff
            || (merge && self.merges == MergeDiff::None)
            || (commit.parents.is_empty() && !self.root);
        if skip {
            if self.only_changes {
                return Ok(false);
            }
            self.header(shown, None).await?;
            return Ok(true);
        }
        if merge && matches!(self.merges, MergeDiff::Combined | MergeDiff::Dense) {
            let mut trees = Vec::new();
            for parent in &commit.parents {
                trees.push(repo.commit(parent).await?.tree);
            }
            let mut options = self.options.clone();
            if self.graph.is_some() {
                options.line_prefix.clear();
            }
            repo.host.capture();
            let dense = self.merges == MergeDiff::Dense;
            let result =
                super::diffs::merge_diff(repo, &trees, commit.tree, &self.paths, &options, dense)
                    .await;
            let text = repo.host.end_capture();
            let any = result?;
            if !any && self.only_changes {
                return Ok(false);
            }
            self.header(shown, None).await?;
            if any || !dense || !text.is_empty() {
                self.gap().await?;
                self.put(&text).await?;
            } else {
                self.gap().await?;
            }
            return Ok(true);
        }
        let mut lists = Vec::new();
        if merge && self.merges == MergeDiff::Each {
            // With `--first-parent` the others are not there.
            let most = if self.first_parent { 1 } else { usize::MAX };
            for parent in commit.parents.iter().take(most) {
                let one = Commit {
                    parents: vec![*parent],
                    ..(*commit).clone()
                };
                lists.push((Some(*parent), self.changes(&one).await?));
            }
        } else {
            lists.push((None, self.changes(&commit).await?));
        }
        let mut any = false;
        for (from, changes) in lists {
            if changes.is_empty() {
                if self.only_changes || from.is_some() {
                    continue;
                }
                self.header(shown, None).await?;
                return Ok(true);
            }
            any = true;
            self.header(shown, from).await?;
            if !self.options.formats.any() {
                continue;
            }
            self.gap().await?;
            if self.graph.is_some() {
                // `put` adds the prefix.
                let options = DiffOptions {
                    line_prefix: String::new(),
                    ..self.options.clone()
                };
                repo.host.capture();
                let result = repo.print_changes(&changes, &options, true).await;
                let text = repo.host.end_capture();
                result?;
                self.put(&text).await?;
            } else {
                repo.print_changes(&changes, &self.options, true).await?;
            }
        }
        if !any && !self.only_changes {
            self.header(shown, None).await?;
        }
        Ok(any || !self.only_changes)
    }
}

async fn viewer<'a>(
    repo: &'a Repo,
    given: &Parsed,
    style: Style,
    merges: MergeDiff,
    paths: Pathspec,
) -> Res<Viewer<'a>> {
    let mut options = DiffOptions::from_config(repo, false)?;
    options.apply(repo, given)?;
    options.pickaxe_fold = given.has("regexp-ignore-case");
    for (one, other) in [
        ("G", "S"),
        ("G", "find-object"),
        ("S", "find-object"),
        ("G", "pickaxe-regex"),
        ("pickaxe-all", "find-object"),
    ] {
        if given.has(one) && given.has(other) {
            let dash = |n: &str| {
                if n.len() == 1 {
                    format!("-{n}")
                } else {
                    format!("--{n}")
                }
            };
            bail!(
                "options '{}' and '{}' cannot be used together",
                dash(one),
                dash(other)
            );
        }
    }
    let merges = merge_mode(repo, given, merges)?;
    if !options.formats.set && given.last_of(&["c", "cc", "dd", "remerge-diff"]).is_some() {
        options.formats.patch = true;
    }
    if given.has("follow") && !paths.magic().is_empty() {
        let names: Vec<String> = paths.magic().iter().map(|n| format!("'{n}'")).collect();
        bail!(
            "pathspec magic not supported by --follow: {}",
            names.join(", ")
        );
    }
    let follow = match (given.has("follow"), paths.single()) {
        (false, _) => None,
        (true, Some(path)) => Some(path.to_string()),
        (true, None) => bail!("--follow requires exactly one pathspec"),
    };
    let mut printer = printer(repo, style, given).await?;
    let color = printer.color;
    if color && !given.has("invert-grep") {
        printer.paint.sought = Filter::new(repo, given).await?.patterns();
    }
    let mut palette = Vec::new();
    match repo.config.get("log.graphcolors") {
        Some(list) => {
            for one in list.split(',') {
                match crate::pretty::color_code(one) {
                    Some(code) => palette.push(code),
                    None => {
                        repo.host
                            .err(format!(
                                "warning: ignored invalid color '{one}' in log.graphColors\n"
                            ))
                            .await?
                    }
                }
            }
        }
        None => palette.extend(
            (1..=6)
                .map(|n| format!("\x1b[3{n}m"))
                .chain((1..=6).map(|n| format!("\x1b[1;3{n}m"))),
        ),
    }
    Ok(Viewer {
        repo,
        encoding: output_encoding(repo, given),
        printer,
        only_changes: options.pickaxe.is_some() || options.filter.is_some() || follow.is_some(),
        end: if options.nul { '\0' } else { '\n' },
        options,
        merges,
        paths: if given.has("full-diff") {
            Pathspec::default()
        } else {
            paths
        },
        root: repo.config.bool("log.showroot") != Some(false),
        follow,
        first_parent: given.has("first-parent"),
        graph: given.has("graph").then(|| {
            let mut graph = match color {
                true => Graph::colored(palette),
                false => Graph::default(),
            };
            graph.flat = flat_graph(repo, given);
            graph
        }),
        shown_one: false,
    })
}

fn flat_graph(repo: &Repo, given: &Parsed) -> bool {
    let indent = given.flag("graph-indent");
    !indent
        .or(repo.config.bool("log.graphindent"))
        .unwrap_or(true)
}

pub(super) fn refuse(given: &Parsed) -> Res<()> {
    for name in ["L", "log-size", "grep-reflog"] {
        if given.has(name) {
            let shown = if name.len() == 1 {
                format!("-{name}")
            } else {
                format!("--{name}")
            };
            bail!("option '{shown}' is not supported");
        }
    }
    if given.has("max-count-oldest") {
        for name in ["max-count", "skip"] {
            if given.has(name) || (name == "max-count" && given.has("#")) {
                bail!("options '--max-count-oldest' and '--{name}' cannot be used together");
            }
        }
    }
    if given.has("walk-reflogs") {
        if given.has("reverse") {
            bail!("options '--reverse' and '--walk-reflogs' cannot be used together");
        }
        let whole = [
            "simplify-by-decoration",
            "ancestry-path",
            "simplify-merges",
            "children",
            "topo-order",
            "date-order",
            "author-date-order",
        ];
        if !given.has("graph") && whole.iter().any(|n| given.has(n)) {
            bail!("cannot combine --walk-reflogs with history-limiting options");
        }
    }
    if given.has("graph") {
        for name in ["reverse", "walk-reflogs"] {
            if given.has(name) {
                bail!("options '--{name}' and '--graph' cannot be used together");
            }
        }
        if given.has("show-linear-break") {
            bail!("options '--show-linear-break' and '--graph' cannot be used together");
        }
        if given.has("no-walk") {
            bail!("options '--no-walk' and '--graph' cannot be used together");
        }
    }
    Ok(())
}

pub(super) async fn default_head(repo: &Repo, revs: &mut RevArgs) -> Res<()> {
    let any = revs.revs.iter().any(|r| !r.is_hidden()) || revs.all;
    if any {
        return Ok(());
    }
    let Some(head) = repo.head().await? else {
        let branch = repo.head_ref().await?.unwrap_or_default();
        bail!(
            "your current branch '{}' does not have any commits yet",
            crate::refs::short(&branch)
        );
    };
    revs.revs.push(super::revargs::Rev {
        name: "HEAD".into(),
        oid: head,
        role: Role::Plain,
        range: false,
    });
    Ok(())
}

pub(crate) async fn log(repo: &mut Repo, args: &[String]) -> Res<i32> {
    run(repo, "log", args, Style::Medium, MergeDiff::None).await
}

pub(crate) async fn whatchanged(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let mut all = vec!["--raw".to_string(), "--no-merges".to_string()];
    all.extend(args.iter().filter(|a| *a != "--i-still-use-this").cloned());
    run(repo, "whatchanged", &all, Style::Medium, MergeDiff::None).await
}

async fn run(
    repo: &Repo,
    name: &str,
    args: &[String],
    style: Style,
    merges: MergeDiff,
) -> Res<i32> {
    let mut given = parse(name, &LOG, args, Unknown::Unrecognized)?;
    refuse(&given)?;
    let mut revs = RevArgs::read(repo, &given).await?;
    let paths = repo.pathspec(&revs.paths)?;
    if repo.config.bool("log.follow") == Some(true)
        && given.flag("follow").is_none()
        && paths.single().is_some()
        && paths.magic().is_empty()
    {
        given.given.push(("follow".into(), None));
        given.before.push(given.args.len());
    }
    let style = style_of(repo, &given, style)?;
    let mut view = viewer(repo, &given, style, merges, paths.clone()).await?;
    if given.has("walk-reflogs") {
        return walk_log(repo, &given, &revs, &mut view).await;
    }
    default_head(repo, &mut revs).await?;
    let limit = limit(&given)?;
    let mut picker = Picker::new(repo, &given, &revs, &paths, true).await?;
    if view.only_changes {
        // The limit counts commits that are shown.
        picker.left = usize::MAX;
    }
    view.printer.show_children = picker.children.take();
    let bar = given.has("show-linear-break").then(|| {
        given
            .value("show-linear-break")
            .unwrap_or("                    ..........")
            .to_string()
    });
    let mut before: Option<Vec<Oid>> = None;
    let mut shown = 0;
    while shown < limit
        && let Some(mut next) = picker.next().await?
    {
        if let Some(drawn) = &picker.drawn {
            next.parents.retain(|p| drawn.contains(p));
        }
        if let Some(bar) = &bar {
            if before
                .as_ref()
                .is_some_and(|p| !p.contains(&next.found.oid))
            {
                repo.host.out(format!("\n{bar}\n")).await?;
            }
            before = Some(next.parents.clone());
        }
        shown += usize::from(view.show(&next, &picker.ahead()).await?);
    }
    Ok(0)
}

/// `log -g` and `reflog show`.
async fn walk_log(repo: &Repo, given: &Parsed, revs: &RevArgs, view: &mut Viewer<'_>) -> Res<i32> {
    if let Some(rev) = revs.revs.iter().find(|r| r.is_hidden()) {
        bail!("cannot walk reflogs for {}", rev.name);
    }
    let mut names: Vec<String> = revs
        .revs
        .iter()
        .filter(|r| !r.is_hidden())
        .map(|r| r.name.clone())
        .collect();
    if names.is_empty() {
        names.push("HEAD".into());
    }
    if revs.all {
        // The other working trees have their own.
        let top = bashkit::vfs_join(&repo.common_dir, "worktrees");
        let mut others = repo.host.list(&top).await?;
        others.sort_by(|a, b| a.name.cmp(&b.name));
        names.extend(others.iter().map(|e| format!("worktrees/{}/HEAD", e.name)));
    }
    let filter = Filter::new(repo, given).await?;
    let mut skip = integer(given, "skip")?.unwrap_or(0).max(0) as usize;
    let mut left = limit(given)?;
    for given_name in names {
        let (name, at) = match given_name.split_once("@{") {
            Some((name, at)) => (
                if name.is_empty() { "HEAD" } else { name }.to_string(),
                at.strip_suffix('}').map(str::to_string),
            ),
            None => (given_name.clone(), None),
        };
        let number = at.as_ref().and_then(|a| a.parse::<usize>().ok());
        let dated = (at.is_some() && number.is_none())
            || given.has("date")
            || repo.config.get("log.date").is_some();
        let Some(full) = repo.full_ref(&name).await? else {
            continue;
        };
        // Shown as given only where the log can be found by that.
        let direct = name == "HEAD"
            || ["", "refs/", "refs/heads/"]
                .iter()
                .any(|top| full == format!("{top}{name}"));
        let name = if direct { name } else { full.clone() };
        let entries = repo.read_log(&full).await?.unwrap_or_default();
        let start = match (number, &at) {
            (Some(n), _) => n,
            (None, Some(date)) => {
                let time = crate::date::parse_loose(repo, date).0;
                entries
                    .iter()
                    .rev()
                    .position(|e| e.who.time <= time)
                    .unwrap_or(entries.len())
            }
            _ => 0,
        };
        for (n, entry) in entries.iter().rev().enumerate().skip(start) {
            if left == 0 {
                return Ok(0);
            }
            repo.host.tick(2).await?;
            if entry.new.is_zero() {
                continue;
            }
            let found = match self::found(repo, entry.new).await {
                Ok(found) => found,
                Err(e) if e.is_recoverable() => continue,
                Err(e) => return Err(e),
            };
            if !filter.passes(repo, &found.oid, &found.commit).await? {
                continue;
            }
            if !view.paths.is_empty() {
                let old = match found.commit.parents.first() {
                    Some(parent) => Some(repo.commit(parent).await?.tree),
                    None => None,
                };
                if repo.same_at(old, found.commit.tree, &view.paths).await? {
                    continue;
                }
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let mut shown = plain(found);
            shown.log = Some(LogRef {
                name: name.clone(),
                n,
                message: entry.message.clone(),
                who: entry.who.clone(),
                dated,
            });
            if view.show(&shown, &[]).await? {
                left -= usize::from(left != usize::MAX);
            }
        }
    }
    Ok(0)
}

pub(crate) async fn show(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let repo = &*repo;
    let mut given = parse("show", &LOG, args, Unknown::Unrecognized)?;
    refuse(&given)?;
    let mut revs = RevArgs::read(repo, &given).await?;
    if revs.revs.is_empty() && !revs.all {
        let Some(head) = repo.head().await? else {
            let branch = repo.head_ref().await?.unwrap_or_default();
            bail!(
                "your current branch '{}' does not have any commits yet",
                crate::refs::short(&branch)
            );
        };
        revs.revs.push(super::revargs::Rev {
            name: "HEAD".into(),
            oid: head,
            role: Role::Plain,
            range: false,
        });
    }
    let paths = repo.pathspec(&revs.paths)?;
    let mut view = viewer(
        repo,
        &given,
        style_of(repo, &given, Style::Medium)?,
        MergeDiff::Dense,
        paths.clone(),
    )
    .await?;
    if !view.options.formats.set {
        view.options.formats.patch = true;
    }
    if revs.revs.iter().any(|r| r.is_hidden()) {
        let mut picker = Picker::new(repo, &given, &revs, &paths, false).await?;
        while let Some(next) = picker.next().await? {
            view.show(&next, &[]).await?;
        }
        return Ok(0);
    }
    given
        .given
        .push(("no-walk".into(), Some("unsorted".into())));
    given.before.push(0);
    let filter = Filter::new(repo, &given).await?;
    let host = &repo.host;
    let mut shown = HashSet::new();
    for rev in &revs.revs {
        let mut oid = rev.oid;
        loop {
            let object = repo.odb.read(&oid).await?;
            match object.kind {
                Kind::Blob => {
                    host.out(&object.data).await?;
                    view.shown_one = false;
                }
                Kind::Tree => {
                    if view.shown_one {
                        host.out("\n").await?;
                    }
                    let head = format!("tree {}", rev.name);
                    host.out(match view.options.color {
                        true => format!("\x1b[33m{head}\x1b[m\n\n"),
                        false => format!("{head}\n\n"),
                    })
                    .await?;
                    for entry in repo.odb.tree(&oid).await? {
                        let slash = if entry.is_tree() { "/" } else { "" };
                        host.out(format!("{}{slash}\n", entry.name)).await?;
                    }
                    view.shown_one = true;
                }
                Kind::Tag => {
                    let tag = Tag::parse(&object.data)?;
                    if view.shown_one {
                        host.out("\n").await?;
                    }
                    let mut text = format!("tag {}\n", tag.name);
                    if let Some(who) = &tag.tagger {
                        text.push_str(&format!(
                            "Tagger: {}\nDate:   {}\n",
                            who.person(),
                            view.printer.date.show(repo, who.time, who.zone)
                        ));
                    }
                    text.push('\n');
                    text.push_str(&tag.message);
                    host.out(text).await?;
                    view.shown_one = true;
                    oid = tag.target;
                    continue;
                }
                Kind::Commit => {
                    let mut found = found(repo, oid).await?;
                    found.source = Some(Arc::from(rev.name.as_str()));
                    // Each commit once, however often it is named.
                    if filter.passes(repo, &found.oid, &found.commit).await? && shown.insert(oid) {
                        view.show(&plain(found), &[]).await?;
                    }
                }
            }
            break;
        }
    }
    Ok(0)
}

pub(crate) async fn reflog(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let repo = &*repo;
    let (command, rest) = match args.first().map(String::as_str) {
        Some(c @ ("show" | "expire" | "delete" | "exists" | "list" | "drop" | "write")) => {
            (c, &args[1..])
        }
        _ => ("show", args),
    };
    match command {
        "list" => {
            for name in ["HEAD".to_string()]
                .into_iter()
                .chain(repo.list_refs("refs/").await?.into_iter().map(|r| r.0))
            {
                if repo.host.is_file(&repo.log_path(&name)).await? {
                    repo.host.out(format!("{name}\n")).await?;
                }
            }
            Ok(0)
        }
        "exists" => {
            let [name] = rest else {
                return Err(usage("reflog exists", ""));
            };
            Ok(i32::from(!repo.host.is_file(&repo.log_path(name)).await?))
        }
        "drop" | "expire" | "delete" => {
            let given = parse(
                "reflog",
                "expire= expire-unreachable= updateref rewrite stale-fix n|dry-run verbose all! single-worktree!",
                rest,
                Unknown::Error,
            )?;
            let mut names = Vec::new();
            if command == "delete" && given.args.is_empty() {
                return Err(GitError::error(255, "no reflog specified to delete"));
            }
            if given.has("all") {
                names.push("HEAD".to_string());
                names.extend(repo.list_refs("refs/").await?.into_iter().map(|r| r.0));
            }
            for arg in &given.args {
                let name = arg.split("@{").next().unwrap_or("");
                let name = if name.is_empty() { "HEAD" } else { name };
                match repo.full_ref(name).await? {
                    Some(full) => names.push(full),
                    None => {
                        return Err(GitError::error(
                            255,
                            format!("reflog could not be found: '{arg}'"),
                        ));
                    }
                }
            }
            for (n, name) in names.iter().enumerate() {
                let Some(mut entries) = repo.read_log(name).await? else {
                    continue;
                };
                match command {
                    "drop" => {
                        repo.host.remove(&repo.log_path(name)).await?;
                        continue;
                    }
                    "delete" => {
                        let at = given
                            .args
                            .get(n)
                            .and_then(|a| a.split_once("@{"))
                            .map(|a| a.1.trim_end_matches('}'));
                        let Some(at) = at.and_then(|a| a.parse::<usize>().ok()) else {
                            return Err(GitError::error(
                                255,
                                format!("not a reflog: {}", given.args[n]),
                            ));
                        };
                        if at < entries.len() {
                            entries.remove(entries.len() - 1 - at);
                        }
                    }
                    _ => {
                        let cut = expiry(repo, name, given.value("expire"), "reflogexpire", 90)?;
                        let lost = expiry(
                            repo,
                            name,
                            given.value("expire-unreachable"),
                            "reflogexpireunreachable",
                            30,
                        )?
                        .max(cut);
                        let tip = repo.resolve_ref(name).await?;
                        let mut kept = Vec::new();
                        for entry in entries {
                            let time = entry.who.time;
                            let mut keep = time >= cut;
                            if keep && time < lost && !entry.new.is_zero() {
                                keep = match tip {
                                    Some(tip) => {
                                        repo.odb.contains(&entry.new).await?
                                            && repo.is_ancestor(entry.new, tip).await?
                                    }
                                    None => false,
                                };
                            }
                            if given.has("verbose") {
                                let what = match (keep, given.has("dry-run")) {
                                    (true, _) => "keep",
                                    (false, true) => "would prune",
                                    (false, false) => "prune",
                                };
                                repo.host.out(format!("{what} {}\n", entry.message)).await?;
                            }
                            if keep {
                                kept.push(entry);
                            }
                        }
                        entries = kept;
                    }
                }
                if !given.has("dry-run") {
                    repo.write_log(name, &entries).await?;
                }
            }
            Ok(0)
        }
        "write" => Err(GitError::fatal("'git reflog write' is not supported")),
        _ => {
            let mut all: Vec<String> = ["-g", "--abbrev-commit", "--pretty=oneline"]
                .map(String::from)
                .into();
            all.extend_from_slice(rest);
            run(repo, "reflog", &all, Style::Oneline, MergeDiff::None).await
        }
    }
}

/// Until when entries of a log go: the option, `gc.<pattern>.<key>`,
/// `gc.<key>`, or the usual number of days. The stash's log is its list, so
/// it stays unless told otherwise.
fn expiry(repo: &Repo, name: &str, option: Option<&str>, key: &str, days: i64) -> Res<i64> {
    let matching = || {
        let patterns = repo
            .config
            .subsections("gc")
            .into_iter()
            .filter(|p| crate::ignore::wildmatch(p, name, true, false));
        patterns
            .filter_map(|p| repo.config.get(&format!("gc.{p}.{key}")))
            .next()
    };
    let text = option.or_else(matching);
    let text = match text {
        None if name == "refs/stash" => return Ok(i64::MIN),
        None => repo.config.get(&format!("gc.{key}")),
        found => found,
    };
    Ok(match text {
        Some("never" | "false") => i64::MIN,
        Some("all" | "now") => i64::MAX,
        Some(date) => crate::date::parse_loose(repo, date).0,
        None => repo.host.now() - days * 86400,
    })
}

// ---- rev-list ----

/// Objects below some trees that are not in others, each with its path.
pub(crate) async fn objects_of(
    repo: &Repo,
    trees: &[Oid],
    hidden: &[Oid],
    paths: &Pathspec,
) -> Res<Vec<(Oid, String)>> {
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut out = Vec::new();
    for (list, keep) in [(hidden, false), (trees, true)] {
        for tree in list {
            let mut stack = vec![(*tree, String::new(), true)];
            while let Some((oid, path, is_tree)) = stack.pop() {
                repo.host.tick(1).await?;
                if !seen.insert(oid) {
                    continue;
                }
                if keep {
                    out.push((oid, path.clone()));
                }
                if !is_tree {
                    continue;
                }
                let entries = match repo.odb.tree(&oid).await {
                    Ok(entries) => entries,
                    Err(e) if !keep && e.is_recoverable() => continue,
                    Err(e) => return Err(e),
                };
                for entry in entries.into_iter().rev() {
                    if entry.mode == crate::object::MODE_GITLINK || seen.contains(&entry.oid) {
                        continue;
                    }
                    let is_tree = entry.is_tree();
                    let path = crate::index::join(&path, &entry.name);
                    if keep
                        && !paths.is_empty()
                        && !paths.matches(&path)
                        && !(is_tree && paths.may_match_below(&path))
                    {
                        continue;
                    }
                    stack.push((entry.oid, path, is_tree));
                }
            }
        }
    }
    Ok(out)
}

pub(crate) async fn rev_list(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let repo = &*repo;
    let given = parse("rev-list", &REV_LIST, args, Unknown::Error)?;
    refuse(&given)?;
    for name in ["filter", "missing"] {
        if given.has(name) {
            bail!("option '--{name}' is not supported");
        }
    }
    let revs = RevArgs::read(repo, &given).await?;
    if revs.revs.is_empty() && !revs.all && !given.has("bisect") {
        return Err(usage("rev-list", ""));
    }
    let host = &repo.host;
    let paths = repo.pathspec(&revs.paths)?;
    if ["bisect", "bisect-all", "bisect-vars"]
        .iter()
        .any(|n| given.has(n))
    {
        let (mut tips, mut hidden) = (Vec::new(), Vec::new());
        for rev in &revs.revs {
            let oid = repo.peel_commit(rev.oid).await?;
            match rev.is_hidden() {
                true => hidden.push(oid),
                false => tips.push(oid),
            }
        }
        return super::bisect::list(repo, &given, tips, hidden, &paths).await;
    }
    if given.has("objects-edge") {
        // The commits just outside, which the other side has.
        let mut picker = Picker::new(repo, &given, &revs, &paths, false).await?;
        let (mut inside, mut edge) = (HashSet::new(), Vec::new());
        while let Some(shown) = picker.next().await? {
            inside.insert(shown.found.oid);
            edge.extend(shown.found.commit.parents.iter().copied());
        }
        let mut told = HashSet::new();
        for oid in edge {
            if !inside.contains(&oid) && told.insert(oid) && !given.has("quiet") {
                host.out(format!("-{oid}\n")).await?;
            }
        }
    }
    let mut picker = Picker::new(repo, &given, &revs, &paths, false).await?;
    if given.has("count") {
        let (mut left, mut right, mut same) = (0, 0, 0);
        while let Some(shown) = picker.next().await? {
            match shown.mark {
                "=" => same += 1,
                _ if shown.found.left => left += 1,
                _ => right += 1,
            }
        }
        let sides = given.has("left-right");
        let marked = given.has("cherry-mark") || given.has("cherry");
        let text = match (sides, marked) {
            (true, true) => format!("{left}\t{right}\t{same}"),
            (true, false) => format!("{left}\t{right}"),
            (false, true) => format!("{}\t{same}", left + right),
            _ => (left + right + same).to_string(),
        };
        host.out(text + "\n").await?;
        return Ok(0);
    }
    let pretty = given.has("pretty")
        || given.has("format")
        || given.has("oneline")
        || given.has("header")
        || given.has("graph");
    let mut plain_style = given.clone();
    if given.has("header") {
        plain_style
            .given
            .push(("pretty".into(), Some("raw".into())));
        plain_style.before.push(0);
    }
    let style = if pretty
        && (!given.has("graph")
            || given.has("pretty")
            || given.has("format")
            || given.has("oneline"))
    {
        style_of(repo, &plain_style, Style::Medium)?
    } else {
        Style::User(String::new(), true)
    };
    let mut printer = printer(repo, style, &given).await?;
    printer.show_children = picker.children.take();
    printer.plumbing = true;
    printer.color &= given.has("color");
    if given.flag("abbrev-commit").is_none() {
        printer.abbrev_commit = given.has("oneline");
    }
    let encoding = output_encoding(repo, &given);
    let quiet = given.has("quiet");
    let mut trees = Vec::new();
    let mut parents = HashSet::new();
    let mut graph = given.has("graph").then(|| {
        let mut graph = Graph::default();
        graph.flat = flat_graph(repo, &given);
        graph
    });
    let mut oids = HashSet::new();
    while let Some(shown) = picker.next().await? {
        let commit = &shown.found.commit;
        let oid = shown.found.oid;
        if given.has("objects") || given.has("objects-edge") {
            trees.push(commit.tree);
            parents.extend(commit.parents.iter().copied());
            oids.insert(oid);
        }
        if quiet {
            continue;
        }
        let mut line = String::new();
        if given.has("timestamp") {
            line.push_str(&format!("{} ", commit.committer.time));
        }
        line.push_str(shown.mark);
        line.push_str(&printer.hex(&oid).await?);
        if given.has("parents") {
            for parent in &shown.parents {
                line.push(' ');
                line.push_str(&printer.hex(parent).await?);
            }
        }
        if let Some(children) = &printer.show_children {
            for child in children.get(&oid).into_iter().flatten() {
                line.push(' ');
                line.push_str(&printer.hex(child).await?);
            }
        }
        let user = matches!(printer.style, Style::User(..));
        let text = match &printer.style {
            Style::Oneline => {
                format!("{line} {}\n", commit.subject())
            }
            Style::User(text, _) if text.is_empty() => line + "\n",
            Style::User(..) => {
                let body = printer.show(&oid, commit, shown.mark, None).await?;
                let head = if given.has("no-commit-header") {
                    String::new()
                } else {
                    format!("commit {line}\n")
                };
                if body.is_empty() {
                    head
                } else {
                    format!("{head}{body}\n")
                }
            }
            _ => {
                // Without decorations: the walk is for programs.
                let body = printer.show(&oid, commit, "", None).await?;
                let body = body.split_once('\n').map_or("", |b| b.1);
                let head = if given.has("header") {
                    line
                } else {
                    format!("commit {line}")
                };
                format!(
                    "{head}\n{body}{}",
                    if given.has("header") { "\0" } else { "\n" }
                )
            }
        };
        let _ = user;
        if let Some(graph) = &mut graph {
            let mut near = shown.parents.clone();
            if let Some(drawn) = &picker.drawn {
                near.retain(|p| drawn.contains(p));
            }
            let root = near.is_empty() && shown.mark != "-";
            graph.next_commit(oid, &near, root, &picker.ahead());
            let mut out = String::new();
            let mut lines = text.lines();
            loop {
                let (row, own) = graph.row('*');
                out.push_str(&row);
                if own {
                    out.push_str(lines.next().unwrap_or(""));
                }
                out.push('\n');
                if own {
                    break;
                }
            }
            for line in lines {
                out.push_str(&graph.padding('*'));
                out.push_str(line);
                out.push('\n');
            }
            while !graph.is_done() {
                out.push_str(&graph.row('*').0);
                out.push('\n');
            }
            host.out(recode(&encoding, &out)).await?;
        } else {
            host.out(recode(&encoding, &text)).await?;
        }
    }
    if given.has("objects") || given.has("objects-edge") {
        let mut hidden = Vec::new();
        for parent in parents.iter().filter(|p| !oids.contains(p)) {
            if revs.revs.iter().any(|r| r.is_hidden()) {
                hidden.push(repo.commit(parent).await?.tree);
            }
        }
        for rev in revs.revs.iter().filter(|r| r.is_hidden()) {
            hidden.push(repo.tree_of(rev.oid).await?);
        }
        for rev in revs.revs.iter().filter(|r| !r.is_hidden()) {
            // Tags on the way to a commit are objects too.
            let mut oid = rev.oid;
            while let Some(object) = repo.odb.read_opt(&oid).await?
                && object.kind == Kind::Tag
            {
                host.out(format!("{oid} {}\n", Tag::parse(&object.data)?.name))
                    .await?;
                oid = Tag::parse(&object.data)?.target;
            }
        }
        for (oid, path) in objects_of(repo, &trees, &hidden, &paths).await? {
            let line =
                if given.last_of(&["object-names", "no-object-names"]) == Some("no-object-names") {
                    format!("{oid}\n")
                } else {
                    format!("{oid} {path}\n")
                };
            if !quiet {
                host.out(line).await?;
            }
        }
    }
    Ok(0)
}

// ---- merge-base, cherry, shortlog ----

pub(crate) async fn merge_base(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse(
        "merge-base",
        "a|all octopus! independent! is-ancestor! fork-point!",
        args,
        Unknown::Error,
    )?;
    let mut oids = Vec::new();
    for spec in &given.args {
        oids.push(repo.rev_commit(spec).await?);
    }
    let mut out = Vec::new();
    if given.has("is-ancestor") {
        let [a, b] = oids[..] else {
            bail!("--is-ancestor takes exactly two commits");
        };
        return Ok(i32::from(!repo.is_ancestor(a, b).await?));
    }
    if given.has("independent") {
        for (n, one) in oids.iter().enumerate() {
            let mut keep = !oids[..n].contains(one);
            for other in &oids {
                if keep && other != one && repo.is_ancestor(*one, *other).await? {
                    keep = false;
                }
            }
            if keep {
                out.push(*one);
            }
        }
    } else if given.has("fork-point") {
        let Some(name) = given.args.first() else {
            return Err(usage("merge-base", ""));
        };
        let tip = match oids.get(1) {
            Some(tip) => *tip,
            None => repo.head().await?.unwrap_or_default(),
        };
        out.extend(fork_point(repo, name, tip).await?);
    } else if given.has("octopus") {
        let Some((first, rest)) = oids.split_first() else {
            return Err(usage("merge-base", ""));
        };
        let mut bases = vec![*first];
        for next in rest {
            let mut found = Vec::new();
            for base in &bases {
                for oid in repo.merge_bases(*base, &[*next]).await? {
                    if !found.contains(&oid) {
                        found.push(oid);
                    }
                }
            }
            bases = found;
        }
        out = bases;
    } else {
        if oids.len() < 2 {
            return Err(usage("merge-base", ""));
        }
        out = repo.merge_bases(oids[0], &oids[1..]).await?;
    }
    if !given.has("all") && !given.has("independent") {
        out.truncate(1);
    }
    for oid in &out {
        repo.host.out(format!("{oid}\n")).await?;
    }
    Ok(i32::from(out.is_empty()))
}

/// Where a branch left another one, which may have been rewritten since.
pub(crate) async fn fork_point(repo: &Repo, name: &str, tip: Oid) -> Res<Option<Oid>> {
    let Some(full) = repo.full_ref(name).await? else {
        return Ok(None);
    };
    let mut tips: Vec<Oid> = repo.resolve_ref(&full).await?.into_iter().collect();
    for entry in repo.read_log(&full).await?.unwrap_or_default() {
        for oid in [entry.old, entry.new] {
            if !oid.is_zero() && !tips.contains(&oid) && repo.odb.contains(&oid).await? {
                tips.push(oid);
            }
        }
    }
    match repo.merge_bases(tip, &tips).await?[..] {
        [base] if tips.contains(&base) => Ok(Some(base)),
        _ => Ok(None),
    }
}

pub(crate) async fn cherry(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let given = parse("cherry", "v|verbose abbrev?", args, Unknown::Error)?;
    let repo = &*repo;
    let upstream = match given.args.first() {
        Some(name) => match repo.try_rev(name).await? {
            Some(oid) => repo.peel_commit(oid).await?,
            None => bail!("unknown commit {name}"),
        },
        None => match repo.try_rev("@{upstream}").await? {
            Some(oid) => oid,
            None => return Err(GitError::Exit {
                code: 129,
                message: "Could not find a tracked remote branch, please specify <upstream> manually.\nusage: git cherry [-v] [<upstream> [<head> [<limit>]]]\n".into(),
            }),
        },
    };
    let head = repo
        .rev_commit(given.args.get(1).map_or("HEAD", |s| s))
        .await?;
    let mut theirs = Walk::new(repo);
    theirs.push(upstream, false).await?;
    theirs.push(head, true).await?;
    let everything = Pathspec::default();
    let mut known = HashSet::new();
    while let Some(found) = theirs.next().await? {
        known.extend(patch_id(repo, &found.commit, &everything).await?);
    }
    let mut ours = Walk::new(repo);
    ours.push(head, false).await?;
    ours.push(upstream, true).await?;
    if let Some(limit) = given.args.get(2) {
        ours.push(repo.rev_commit(limit).await?, true).await?;
    }
    let mut list = Vec::new();
    while let Some(found) = ours.next().await? {
        list.push(found);
    }
    for found in list.iter().rev() {
        let Some(id) = patch_id(repo, &found.commit, &everything).await? else {
            continue;
        };
        let sign = if known.contains(&id) { '-' } else { '+' };
        let oid = if given.has("abbrev") {
            repo.short(&found.oid).await?
        } else {
            found.oid.hex()
        };
        let line = match given.has("verbose") {
            true => format!("{sign} {oid} {}\n", found.commit.subject()),
            false => format!("{sign} {oid}\n"),
        };
        repo.host.out(line).await?;
    }
    Ok(0)
}

static SHORTLOG: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{REV_OPTIONS} {} c|committer! numbered! s|summary! e|email! w? group=",
        LOG_OPTIONS
            .replace("n|max-count=", "max-count=")
            .replace("E|extended", "extended")
            .replace("committer= ", "")
            .replace("m! c! cc! ", "")
    )
});

pub(crate) async fn shortlog(repo: &mut Repo, args: &[String]) -> Res<i32> {
    // Here `-n` sorts, and letters may be joined (`-sne`).
    let args: Vec<String> = args
        .iter()
        .flat_map(|a| match a.strip_prefix('-') {
            Some(letters) if !letters.is_empty() && letters.chars().all(|c| "nsec".contains(c)) => {
                letters
                    .chars()
                    .map(|c| {
                        if c == 'n' {
                            "--numbered".to_string()
                        } else {
                            format!("-{c}")
                        }
                    })
                    .collect()
            }
            _ => vec![a.clone()],
        })
        .collect();
    let repo = &*repo;
    let given = parse("shortlog", &SHORTLOG, &args, Unknown::Error)?;
    let mut revs = RevArgs::read(repo, &given).await?;
    let mut groups: Vec<String> = given.values("group");
    if given.has("committer") && groups.is_empty() {
        groups.push("committer".into());
    }
    if groups.is_empty() {
        groups.push("author".into());
    }
    let mut out: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    let mailmap = Mailmap::load(repo).await?;
    let person = |who: &Ident| {
        let who = mailmap.map(who);
        if given.has("email") {
            who.person()
        } else {
            who.name
        }
    };
    let input = match revs.revs.is_empty() && !revs.all {
        true => repo.host.read_stdin().await?,
        false => Vec::new(),
    };
    if !input.is_empty() {
        let text = String::from_utf8_lossy(&input).into_owned();
        let mut lines = text.lines().peekable();
        while let Some(line) = lines.next() {
            let key = if groups[0] == "committer" {
                "Commit: "
            } else {
                "Author: "
            };
            if let Some(name) = line
                .strip_prefix(key)
                .or_else(|| line.strip_prefix(&key.to_lowercase()))
            {
                let who = person(&Ident::parse(&format!("{} 0 +0000", name.trim())));
                while lines.next_if(|l| !l.is_empty()).is_some() {}
                while lines.next_if(|l| l.trim().is_empty()).is_some() {}
                let subject = lines.next().unwrap_or("").trim().to_string();
                out.entry(who).or_default().push(subject);
            }
        }
    } else {
        default_head(repo, &mut revs).await?;
        let paths = repo.pathspec(&revs.paths)?;
        let mut picker = Picker::new(repo, &given, &revs, &paths, false).await?;
        let format = match given.value("format").or(given.value("pretty")) {
            Some(text) => Some(printer(repo, Style::parse(repo, text)?, &given).await?),
            None => None,
        };
        while let Some(shown) = picker.next().await? {
            let commit = &shown.found.commit;
            let subject = match &format {
                Some(printer) => printer.show(&shown.found.oid, commit, "", None).await?,
                None => {
                    let subject = commit.subject();
                    let bare = subject
                        .strip_prefix("[PATCH")
                        .and_then(|s| s.split_once(']'))
                        .map(|s| s.1.trim_start().to_string());
                    bare.unwrap_or(subject)
                }
            };
            let mut names: Vec<String> = Vec::new();
            for group in &groups {
                match group.as_str() {
                    "author" => names.push(person(&commit.author)),
                    "committer" => names.push(person(&commit.committer)),
                    g => {
                        if let Some(key) = g.strip_prefix("trailer:") {
                            for (_, value) in crate::pretty::trailer_lines(&commit.message)
                                .into_iter()
                                .filter(|(k, _)| k.eq_ignore_ascii_case(key))
                            {
                                names.push(match value.contains('<') {
                                    true => person(&Ident::parse(&format!("{value} 0 +0000"))),
                                    false => value,
                                });
                            }
                        } else {
                            let format = g.strip_prefix("format:").unwrap_or(g);
                            if !format.contains('%') {
                                bail!("unknown group type: {g}");
                            }
                            let printer =
                                printer(repo, Style::User(format.into(), true), &given).await?;
                            names.push(printer.show(&shown.found.oid, commit, "", None).await?);
                        }
                    }
                }
            }
            names.sort();
            names.dedup();
            for name in names {
                out.entry(name).or_default().push(subject.clone());
            }
        }
    }
    let mut list: Vec<(String, Vec<String>)> = out.into_iter().collect();
    if given.has("numbered") {
        list.sort_by_key(|(_, l)| std::cmp::Reverse(l.len()));
    }
    let wrap = given.has("w").then(|| {
        let mut n = given
            .value("w")
            .unwrap_or("")
            .split(',')
            .map(|n| n.parse::<usize>().ok());
        let mut next = |default| n.next().flatten().unwrap_or(default);
        (next(76), next(6), next(9))
    });
    for (name, subjects) in list {
        if given.has("summary") {
            repo.host
                .out(format!("{:6}\t{name}\n", subjects.len()))
                .await?;
            continue;
        }
        let mut text = format!("{name} ({}):\n", subjects.len());
        // Oldest first.
        for subject in subjects.iter().rev() {
            match wrap {
                Some((width, first, next)) => {
                    text.push_str(&crate::pretty::wrap_text(subject, width, first, next));
                    text.push('\n');
                }
                None => text.push_str(&format!("      {subject}\n")),
            }
        }
        text.push('\n');
        repo.host.out(text).await?;
    }
    Ok(0)
}
