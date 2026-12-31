//! `describe` and `name-rev`: names of commits by the references near them.

use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::args::{Unknown, parse};
use crate::error::{Res, bail};
use crate::hash::Oid;
use crate::object::Kind;
use crate::repo::Repo;
use crate::revs::Walk;

#[derive(Clone, Debug)]
pub(crate) struct Options {
    /// 0: annotated tags, 1: all tags, 2: all references.
    pub(crate) level: u8,
    pub(crate) abbrev: Option<usize>,
    pub(crate) long: bool,
    pub(crate) first_parent: bool,
    pub(crate) candidates: usize,
    pub(crate) only: Vec<String>,
    pub(crate) not: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            level: 0,
            abbrev: None,
            long: false,
            first_parent: false,
            candidates: 10,
            only: Vec::new(),
            not: Vec::new(),
        }
    }
}

struct Name {
    text: String,
    rank: u8,
    time: i64,
}

async fn names(repo: &Repo, options: &Options) -> Res<HashMap<Oid, Name>> {
    let mut out: HashMap<Oid, Name> = HashMap::new();
    let bases: &[&str] = if options.level == 2 {
        &["refs/"]
    } else {
        &["refs/tags/"]
    };
    for base in bases {
        for (name, oid) in repo.list_refs(base).await? {
            repo.host.tick(2).await?;
            let is_tag = name.starts_with("refs/tags/");
            let short = name
                .strip_prefix("refs/tags/")
                .or(name.strip_prefix("refs/heads/"))
                .or(name.strip_prefix("refs/remotes/"));
            let bare = short.unwrap_or(&name);
            let hit = |p: &String| crate::ignore::wildmatch(p, bare, false, false);
            if !options.only.is_empty() && !options.only.iter().any(hit)
                || options.not.iter().any(hit)
            {
                continue;
            }
            let target = repo.peel(oid).await?;
            let annotated = is_tag && target != oid;
            let rank = if annotated { 2 } else { u8::from(is_tag) };
            if rank < 2 && options.level == 0 {
                // Real git remembers it, to say so when nothing else fits.
                continue;
            }
            let time = match annotated {
                true => repo.odb.tag(&oid).await?.tagger.map_or(0, |t| t.time),
                false => 0,
            };
            let text = if options.level == 2 {
                name.strip_prefix("refs/").unwrap_or(&name).to_string()
            } else {
                bare.to_string()
            };
            let better = out
                .get(&target)
                .is_none_or(|old| rank > old.rank || rank == 2 && old.rank == 2 && time > old.time);
            if better {
                out.insert(target, Name { text, rank, time });
            }
        }
    }
    Ok(out)
}

struct Candidate {
    oid: Oid,
    order: usize,
    depth: usize,
    flag: u64,
}

pub(crate) async fn describe(repo: &Repo, oid: Oid, options: &Options) -> Res<Option<String>> {
    let names = names(repo, options).await?;
    let suffix = async |depth: usize| -> Res<String> {
        let len = match options.abbrev {
            Some(n) => repo.odb.abbrev(&oid, n.max(4)).await?,
            None => repo.short(&oid).await?,
        };
        Ok(format!("-{depth}-g{len}"))
    };
    if let Some(name) = names.get(&oid) {
        let mut text = name.text.clone();
        if options.long && options.abbrev != Some(0) {
            text.push_str(&suffix(0).await?);
        }
        return Ok(Some(text));
    }
    if options.candidates == 0 || names.is_empty() {
        return Ok(None);
    }
    // Walk back by date; each candidate counts the commits it does not reach.
    let mut heap: BinaryHeap<(i64, std::cmp::Reverse<usize>, Oid)> = BinaryHeap::new();
    let mut flags: HashMap<Oid, u64> = HashMap::new();
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut found: Vec<Candidate> = Vec::new();
    let mut order = 0;
    let mut walked = 0;
    let max = options.candidates.min(63);
    let mut gave_up: Option<Oid> = None;
    heap.push((
        repo.commit(&oid).await?.committer.time,
        std::cmp::Reverse(0),
        oid,
    ));
    seen.insert(oid);
    while let Some((_, _, now)) = heap.pop() {
        repo.host.tick(1).await?;
        walked += 1;
        if let Some(_name) = names.get(&now) {
            if found.len() < max {
                let flag = 1u64 << found.len();
                found.push(Candidate {
                    oid: now,
                    order: found.len(),
                    depth: walked - 1,
                    flag,
                });
                *flags.entry(now).or_default() |= flag;
            } else {
                gave_up = Some(now);
                break;
            }
        }
        let bits = flags.get(&now).copied().unwrap_or(0);
        for candidate in &mut found {
            if bits & candidate.flag == 0 {
                candidate.depth += 1;
            }
        }
        // All that is left is reached by every candidate.
        if !found.is_empty() && bits != 0 && heap.is_empty() && found.len() >= names.len() {
            let mut all = 0;
            found.iter().for_each(|c| all |= c.flag);
            if bits == all {
                break;
            }
        }
        let commit = repo.commit(&now).await?;
        for parent in commit.parents {
            *flags.entry(parent).or_default() |= bits;
            if seen.insert(parent) {
                order += 1;
                heap.push((
                    repo.commit(&parent).await?.committer.time,
                    std::cmp::Reverse(order),
                    parent,
                ));
            }
            if options.first_parent {
                break;
            }
        }
    }
    found.sort_by_key(|c| (c.depth, c.order));
    if let Some(now) = gave_up {
        heap.push((
            repo.commit(&now).await?.committer.time,
            std::cmp::Reverse(0),
            now,
        ));
    }
    let Some(best) = found.first_mut() else {
        return Ok(None);
    };
    // The depth of the best one, to the end.
    while let Some((_, _, now)) = heap.pop() {
        repo.host.tick(1).await?;
        let bits = flags.get(&now).copied().unwrap_or(0);
        if bits & best.flag != 0 {
            if heap
                .iter()
                .all(|h| flags.get(&h.2).copied().unwrap_or(0) & best.flag != 0)
            {
                break;
            }
        } else {
            best.depth += 1;
        }
        for parent in repo.commit(&now).await?.parents {
            *flags.entry(parent).or_default() |= bits;
            if seen.insert(parent) {
                order += 1;
                heap.push((
                    repo.commit(&parent).await?.committer.time,
                    std::cmp::Reverse(order),
                    parent,
                ));
            }
            if options.first_parent {
                break;
            }
        }
    }
    let mut text = names[&best.oid].text.clone();
    if options.abbrev != Some(0) {
        text.push_str(&suffix(best.depth).await?);
    }
    Ok(Some(text))
}

pub(crate) async fn command(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "contains! debug all! tags! long first-parent! abbrev? exact-match! candidates= match= exclude= always dirty? broken?";
    let given = parse("describe", spec, args, Unknown::Error)?;
    if given.has("contains") {
        let mut args = vec!["--name-only".to_string(), "--no-undefined".into()];
        if !given.has("all") {
            args.push("--tags".into());
        }
        if given.has("always") {
            args.push("--always".into());
        }
        for p in given.values("match") {
            args.push(format!("--refs=refs/tags/{p}"));
        }
        for p in given.values("exclude") {
            args.push(format!("--exclude=refs/tags/{p}"));
        }
        args.extend(if given.args.is_empty() {
            vec!["HEAD".into()]
        } else {
            given.args.clone()
        });
        return name_rev(repo, &args).await;
    }
    let mut options = Options {
        level: if given.has("all") {
            2
        } else {
            u8::from(given.has("tags"))
        },
        abbrev: given
            .number("abbrev")?
            .map(|n| if n <= 0 { 0 } else { n.min(40) as usize }),
        long: given.flag("long") == Some(true),
        first_parent: given.has("first-parent"),
        candidates: given
            .number("candidates")?
            .map_or(10, |n| n.max(0) as usize),
        only: given.values("match"),
        not: given.values("exclude"),
    };
    if given.flag("abbrev") == Some(false) {
        options.abbrev = Some(0);
    }
    if options.long && options.abbrev == Some(0) {
        bail!("options '--long' and '--abbrev=0' cannot be used together");
    }
    if given.has("exact-match") {
        options.candidates = 0;
    }
    if !given.has("always") && none_at_all(repo, &options).await? {
        bail!("No names found, cannot describe anything.");
    }
    let dirty = given.has("dirty") || given.has("broken");
    if dirty && !given.args.is_empty() {
        bail!("option '--dirty' and commit-ishes cannot be used together");
    }
    let mark = if dirty {
        let mut index = crate::index::Index::load(repo).await?;
        let staged = repo
            .diff_tree_index(repo.head_tree().await?, &index, &Default::default())
            .await?;
        let changed = !staged.is_empty()
            || !repo
                .diff_index_work(&mut index, &Default::default())
                .await?
                .is_empty();
        let text = given
            .value("dirty")
            .or(given.value("broken"))
            .unwrap_or("-dirty");
        if changed {
            text.to_string()
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    let revs = if given.args.is_empty() {
        vec!["HEAD".to_string()]
    } else {
        given.args.clone()
    };
    for rev in revs {
        let Some(oid) = repo.try_rev(&rev).await? else {
            bail!("Not a valid object name {rev}");
        };
        let oid = repo.peel(oid).await?;
        match repo.odb.header(&oid).await?.map(|h| h.0) {
            Some(Kind::Commit) => {}
            Some(Kind::Blob) => {
                let Some((commit, path)) = first_with(repo, oid).await? else {
                    bail!("blob '{oid}' not reachable from HEAD");
                };
                let name = match describe(repo, commit, &options).await? {
                    Some(name) => name,
                    None if given.has("always") => repo.short(&commit).await?,
                    None => bail!(
                        "No tags can describe '{commit}'.\nTry --always, or create some tags."
                    ),
                };
                repo.host.out(format!("{name}:{path}\n")).await?;
                continue;
            }
            _ => bail!("{rev} is neither a commit nor blob"),
        }
        let text = match describe(repo, oid, &options).await? {
            Some(text) => text,
            None if given.has("always") => match options.abbrev {
                Some(n) if n > 0 => repo.odb.abbrev(&oid, n.max(4)).await?,
                Some(_) => oid.hex(),
                None => repo.short(&oid).await?,
            },
            None if options.candidates == 0 => bail!("no tag exactly matches '{oid}'"),
            None => {
                let loose = Options {
                    level: 1,
                    ..options.clone()
                };
                if options.level == 0 && describe(repo, oid, &loose).await?.is_some() {
                    bail!(
                        "No annotated tags can describe '{oid}'.\nHowever, there were unannotated tags: try --tags."
                    );
                }
                bail!("No tags can describe '{oid}'.\nTry --always, or create some tags.");
            }
        };
        repo.host.out(format!("{text}{mark}\n")).await?;
    }
    Ok(0)
}

/// The oldest commit with a blob, and its path there.
async fn first_with(repo: &Repo, blob: Oid) -> Res<Option<(Oid, String)>> {
    let mut walk = Walk::new(repo);
    walk.push(repo.rev_commit("HEAD").await?, false).await?;
    let mut list = Vec::new();
    while let Some(found) = walk.next().await? {
        list.push((found.oid, found.commit.tree));
    }
    for (commit, tree) in list.into_iter().rev() {
        repo.host.tick(4).await?;
        let sides = crate::diff::list_tree(repo, tree, "").await?;
        if let Some(side) = sides.into_iter().find(|s| s.oid == blob) {
            return Ok(Some((commit, side.path)));
        }
    }
    Ok(None)
}

#[derive(Clone)]
struct RevName {
    tip: String,
    time: i64,
    generation: usize,
    distance: usize,
    from_tag: bool,
}

impl RevName {
    fn text(&self) -> String {
        match self.generation {
            0 => self.tip.clone(),
            n => format!("{}~{n}", self.tip.strip_suffix("^0").unwrap_or(&self.tip)),
        }
    }

    /// Whether `new` is a better name than this one.
    fn worse_than(&self, new: &Self) -> bool {
        if new.from_tag && self.from_tag {
            return self.distance > new.distance;
        }
        if new.from_tag != self.from_tag {
            return new.from_tag;
        }
        if self.time != new.time {
            return self.time > new.time;
        }
        self.distance > new.distance
    }
}

pub(crate) async fn name_rev(repo: &mut Repo, args: &[String]) -> Res<i32> {
    let spec = "name-only! tags! refs= exclude= all! annotate-stdin! stdin! undefined always";
    let given = parse("name-rev", spec, args, Unknown::Error)?;
    let repo = &*repo;
    let mut targets = Vec::new();
    let mut oldest = i64::MAX;
    for rev in &given.args {
        let Some(oid) = repo.try_rev(rev).await? else {
            repo.host
                .err(format!("Could not get sha1 for {rev}. Skipping.\n"))
                .await?;
            continue;
        };
        let oid = repo.peel(oid).await?;
        if let Ok(commit) = repo.odb.commit(&oid).await {
            oldest = oldest.min(commit.committer.time);
        }
        targets.push((rev.clone(), oid));
    }
    let whole = given.has("all") || given.has("annotate-stdin") || given.has("stdin");
    if whole {
        oldest = i64::MIN;
    }
    let mut tips = Vec::new();
    for (name, oid) in repo.list_refs("refs/").await? {
        if given.has("tags") && !name.starts_with("refs/tags/") {
            continue;
        }
        let hit = |p: &String| {
            let mut at = Some(name.as_str());
            while let Some(part) = at {
                if crate::ignore::wildmatch(p, part, false, false) {
                    return true;
                }
                at = part.split_once('/').map(|s| s.1);
            }
            false
        };
        let (only, not) = (given.values("refs"), given.values("exclude"));
        if !only.is_empty() && !only.iter().any(hit) || not.iter().any(hit) {
            continue;
        }
        let target = repo.peel(oid).await?;
        let Ok(commit) = repo.odb.commit(&target).await else {
            continue;
        };
        let from_tag = name.starts_with("refs/tags/");
        let time = match target != oid {
            true => repo
                .odb
                .tag(&oid)
                .await?
                .tagger
                .map_or(commit.committer.time, |t| t.time),
            false => commit.committer.time,
        };
        let short = if from_tag && given.has("name-only") && given.has("tags") {
            name.strip_prefix("refs/tags/").unwrap_or(&name)
        } else {
            name.strip_prefix("refs/heads/")
                .or(name.strip_prefix("refs/"))
                .unwrap_or(&name)
        };
        let tip = if target != oid {
            format!("{short}^0")
        } else {
            short.to_string()
        };
        tips.push((
            time,
            from_tag,
            target,
            RevName {
                tip,
                time,
                generation: 0,
                distance: 0,
                from_tag,
            },
        ));
    }
    tips.sort_by_key(|t| (!t.1, t.0));
    let mut names: HashMap<Oid, RevName> = HashMap::new();
    for (_, _, target, name) in tips {
        let mut stack = vec![(target, name)];
        while let Some((oid, name)) = stack.pop() {
            repo.host.tick(1).await?;
            if names.get(&oid).is_some_and(|old| !old.worse_than(&name)) {
                continue;
            }
            let commit = repo.commit(&oid).await?;
            if commit.committer.time < oldest.saturating_sub(86400) {
                continue;
            }
            for (n, parent) in commit.parents.iter().enumerate().rev() {
                let next = match n {
                    0 => RevName {
                        generation: name.generation + 1,
                        distance: name.distance + 1,
                        ..name.clone()
                    },
                    n => {
                        let base = name.tip.strip_suffix("^0").unwrap_or(&name.tip);
                        let tip = match name.generation {
                            0 => format!("{base}^{}", n + 1),
                            g => format!("{base}~{g}^{}", n + 1),
                        };
                        RevName {
                            tip,
                            generation: 0,
                            distance: name.distance + 65535,
                            ..name.clone()
                        }
                    }
                };
                stack.push((*parent, next));
            }
            names.insert(oid, name);
        }
    }
    let show = async |label: &str, oid: &Oid| -> Res<()> {
        let text = match names.get(oid) {
            Some(name) => name.text(),
            None if given.flag("undefined") != Some(false) => "undefined".into(),
            None if given.has("always") => repo.short(oid).await?,
            None => {
                if !given.has("name-only") {
                    repo.host.out(format!("{label} ")).await?;
                }
                bail!("cannot describe '{oid}'")
            }
        };
        let line = if given.has("name-only") {
            format!("{text}\n")
        } else {
            format!("{label} {text}\n")
        };
        repo.host.out(line).await
    };
    if given.has("annotate-stdin") || given.has("stdin") {
        let input = String::from_utf8_lossy(&repo.host.read_stdin().await?).into_owned();
        let mut out = String::new();
        let mut run = String::new();
        for c in input.chars().chain(std::iter::once('\0')) {
            if c.is_ascii_hexdigit() && !c.is_ascii_uppercase() {
                run.push(c);
                continue;
            }
            let name = Oid::parse(&run).and_then(|o| names.get(&o));
            match name {
                Some(name) if given.has("name-only") => out.push_str(&name.text()),
                Some(name) => out.push_str(&format!("{run} ({})", name.text())),
                None => out.push_str(&run),
            }
            run.clear();
            if c != '\0' {
                out.push(c);
            }
        }
        repo.host.out(out).await?;
        return Ok(0);
    }
    if given.has("all") {
        let mut walk = Walk::new(repo);
        for (_, oid) in repo.list_refs("refs/").await? {
            if let Ok(oid) = repo.peel_commit(oid).await {
                walk.push(oid, false).await?;
            }
        }
        let mut all = Vec::new();
        while let Some(found) = walk.next().await? {
            all.push(found.oid);
        }
        super::upkeep::table_order(&mut all);
        for oid in &all {
            show(&oid.hex(), oid).await?;
        }
        return Ok(0);
    }
    for (label, oid) in &targets {
        show(label, oid).await?;
    }
    Ok(0)
}

/// No tag, or with `--all` no reference, that could describe anything.
async fn none_at_all(repo: &Repo, options: &Options) -> Res<bool> {
    let loose = Options {
        level: options.level.max(1),
        ..options.clone()
    };
    Ok(names(repo, &loose).await?.is_empty())
}
