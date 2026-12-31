//! `add -p` and its relatives: ask about every hunk, then apply the chosen
//! ones as a patch.
//!
//! The questions are git's own, also the parts of them that depend on the
//! state, so that answers written for git (`printf 'y\nn\n' | git add -p`)
//! mean the same here. Answers are lines of standard input; its end is `q`.

use crate::args::Parsed;
use crate::diff::{Change, Status};
use crate::error::{GitError, Res, bail};
use crate::index::Index;
use crate::patch::DiffOptions;
use crate::repo::Repo;

/// What the chosen hunks are for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PatchMode {
    /// Working tree into the index.
    Stage,
    /// The same, for `stash -p`.
    Stash,
    /// `reset -p`: the index back to a tree.
    Reset,
    /// `checkout -p`: index and working tree back to a tree.
    Checkout,
    /// `restore -p`: only the working tree.
    Worktree,
}

struct Words {
    /// `Stage`, and what follows the kind of hunk.
    verb: &'static str,
    place: &'static str,
    /// `stag`ing.
    stem: &'static str,
    /// The patch is taken back, not applied.
    reverse: bool,
    cached: bool,
    /// To the index and the working tree.
    both: bool,
}

fn words(mode: PatchMode, revision: Option<&str>) -> Words {
    let head = matches!(revision, Some("HEAD"));
    let (verb, place, reverse, cached) = match (mode, revision) {
        (PatchMode::Stage, _) => ("Stage", "", false, true),
        (PatchMode::Stash, _) => ("Stash", "", false, true),
        (PatchMode::Reset, None) => ("Unstage", "", true, true),
        (PatchMode::Reset, _) if head => ("Unstage", "", true, true),
        (PatchMode::Reset, _) => ("Apply", " to index", false, true),
        (PatchMode::Checkout | PatchMode::Worktree, None) => {
            ("Discard", " from worktree", true, false)
        }
        (PatchMode::Checkout, _) if head => ("Discard", " from index and worktree", true, false),
        (PatchMode::Checkout, _) => ("Apply", " to index and worktree", false, false),
        (PatchMode::Worktree, _) if head => ("Discard", " from worktree", true, false),
        (PatchMode::Worktree, _) => ("Apply", " to worktree", false, false),
    };
    Words {
        verb,
        place,
        stem: match verb {
            "Stage" => "stag",
            "Stash" => "stash",
            "Unstage" => "unstag",
            "Discard" => "discard",
            _ => "apply",
        },
        reverse,
        cached,
        both: mode == PatchMode::Checkout && revision.is_some(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Open,
    Yes,
    No,
}

#[derive(Clone)]
struct Hunk {
    /// Where it starts and how many lines it has: old, then new. Nothing for
    /// a change of the mode and for a whole deleted file.
    at: Option<[(usize, usize); 2]>,
    /// What follows the second `@@`.
    title: Vec<u8>,
    lines: Vec<Vec<u8>>,
    chosen: Use,
    edited: bool,
}

impl Hunk {
    fn new(at: Option<[(usize, usize); 2]>, title: Vec<u8>) -> Self {
        Self {
            at,
            title,
            lines: Vec::new(),
            chosen: Use::Open,
            edited: false,
        }
    }

    fn text(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(at) = self.at {
            out.extend(format!("@@ -{} +{} @@", range(at[0]), range(at[1])).into_bytes());
            out.extend(&self.title);
            out.push(b'\n');
        }
        out.extend(self.lines.concat());
        out
    }

    /// Runs of changed lines.
    fn runs(&self) -> usize {
        if self.at.is_none() {
            return 1;
        }
        let changed = |l: &Vec<u8>| matches!(l.first(), Some(b'+' | b'-' | b'\\'));
        let mut runs = 0;
        let mut inside = false;
        for line in &self.lines {
            runs += usize::from(changed(line) && !inside && line[0] != b'\\');
            inside = changed(line) && (inside || line[0] != b'\\');
        }
        runs
    }

    /// Count the lines again after they changed.
    fn count(&mut self) {
        if let Some(at) = &mut self.at {
            let has = |first: &[u8]| {
                self.lines
                    .iter()
                    .filter(|l| l.first().is_some_and(|c| first.contains(c)))
                    .count()
            };
            (at[0].1, at[1].1) = (has(b" \n-"), has(b" \n+"));
        }
    }

    /// One hunk for each run, which share the lines between them.
    fn split(&self) -> Vec<Self> {
        let Some(at) = self.at else {
            return vec![self.clone()];
        };
        let mut parts: Vec<Self> = Vec::new();
        let mut now = Self::new(Some(at), self.title.clone());
        let mut gap: Vec<Vec<u8>> = Vec::new();
        let mut next = [at[0].0, at[1].0];
        let mut changed = false;
        for line in &self.lines {
            let kind = line.first().copied().unwrap_or(b' ');
            if kind == b' ' || kind == b'\n' {
                gap.push(line.clone());
                next[0] += 1;
                next[1] += 1;
                continue;
            }
            if kind != b'\\' {
                if changed && !gap.is_empty() {
                    now.lines.append(&mut gap.clone());
                    now.count();
                    parts.push(now);
                    let start = [next[0] - gap.len(), next[1] - gap.len()];
                    now = Self::new(Some([(start[0], 0), (start[1], 0)]), Vec::new());
                }
                changed = true;
            }
            now.lines.append(&mut gap);
            now.lines.push(line.clone());
            next[0] += usize::from(kind == b'-');
            next[1] += usize::from(kind == b'+');
        }
        now.lines.append(&mut gap);
        now.count();
        parts.push(now);
        parts
    }
}

fn range((start, count): (usize, usize)) -> String {
    if count == 1 {
        start.to_string()
    } else {
        format!("{start},{count}")
    }
}

/// One file of the patch.
struct FileDiff {
    head: Vec<Vec<u8>>,
    /// The first hunk is the change of the mode.
    mode_change: bool,
    added: bool,
    deleted: bool,
    binary: bool,
    hunks: Vec<Hunk>,
    /// For a new file without content.
    whole: Use,
}

fn parse_hunk(line: &[u8]) -> Option<Hunk> {
    let text = line.strip_suffix(b"\n").unwrap_or(line);
    let rest = text.strip_prefix(b"@@ -")?;
    let end = rest.windows(3).position(|w| w == b" @@")?;
    let numbers = std::str::from_utf8(&rest[..end]).ok()?;
    let (old, new) = numbers.split_once(" +")?;
    let one = |text: &str| {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    Some(Hunk::new(
        Some([one(old)?, one(new)?]),
        rest[end + 3..].to_vec(),
    ))
}

fn parse_files(text: &[u8]) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    // Lines of the hunk that are still to come: old and new.
    let mut left = [0usize; 2];
    for line in text.split_inclusive(|b| *b == b'\n') {
        if left == [0, 0] && line.starts_with(b"diff ") {
            files.push(FileDiff {
                head: vec![line.to_vec()],
                mode_change: false,
                added: false,
                deleted: false,
                binary: false,
                hunks: Vec::new(),
                whole: Use::Open,
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if file.deleted {
            // All of it is one hunk.
            if let Some(hunk) = parse_hunk(line).filter(|_| left == [0, 0]) {
                left = hunk.at.map_or([0, 0], |at| [at[0].1, at[1].1]);
            } else {
                left[0] -= usize::from(line[0] == b'-' && left[0] > 0);
            }
            file.hunks[0].lines.push(line.to_vec());
            continue;
        }
        if left == [0, 0] && line[0] != b'\\' {
            if let Some(hunk) = parse_hunk(line) {
                left = hunk.at.map_or([0, 0], |at| [at[0].1, at[1].1]);
                file.hunks.push(hunk);
                continue;
            }
            if line.starts_with(b"deleted file") {
                file.deleted = true;
                let mut whole = Hunk::new(None, Vec::new());
                whole.lines.push(line.to_vec());
                file.hunks.push(whole);
                continue;
            }
            if line.starts_with(b"old mode ") {
                file.mode_change = true;
                file.hunks.push(Hunk::new(None, Vec::new()));
            }
            if line.starts_with(b"old mode ") || line.starts_with(b"new mode ") {
                if let Some(hunk) = file.hunks.last_mut() {
                    hunk.lines.push(line.to_vec());
                }
                continue;
            }
            file.added |= line.starts_with(b"new file");
            file.binary |= line.starts_with(b"Binary files ");
            file.head.push(line.to_vec());
            continue;
        }
        let kind = line[0];
        if matches!(kind, b' ' | b'-' | b'\n') {
            left[0] = left[0].saturating_sub(1);
        }
        if matches!(kind, b' ' | b'+' | b'\n') {
            left[1] = left[1].saturating_sub(1);
        }
        if let Some(hunk) = file.hunks.last_mut() {
            hunk.lines.push(line.to_vec());
        }
    }
    files
}

impl FileDiff {
    fn header(&self) -> Vec<u8> {
        let mut out = self.head[0].clone();
        if self.mode_change && self.hunks[0].chosen == Use::Yes {
            out.extend(self.hunks[0].lines.concat());
        }
        out.extend(self.head[1..].concat());
        out
    }

    /// The patch with the chosen hunks, or with `all`.
    fn patch(&self, all: bool, reverse: bool) -> Vec<u8> {
        let mut out = self.header();
        // Lines that the left out hunks would have added.
        let mut skipped = 0isize;
        let mut last: Option<Hunk> = None;
        for hunk in &self.hunks[usize::from(self.mode_change)..] {
            let Some(at) = hunk.at else {
                out.extend(hunk.text());
                continue;
            };
            if !all && hunk.chosen != Use::Yes {
                skipped += at[1].1 as isize - at[0].1 as isize;
                continue;
            }
            let mut hunk = hunk.clone();
            let mut at = at;
            let shift = |n: usize, by: isize| n.saturating_add_signed(by);
            if reverse {
                at[0].0 = shift(at[0].0, skipped);
            } else {
                at[1].0 = shift(at[1].0, -skipped);
            }
            hunk.at = Some(at);
            // Parts of one hunk share lines.
            let side = usize::from(reverse);
            if let Some(before) = &mut last
                && let Some(was) = before.at
                && let end = was[side].0 + was[side].1
                && at[side].0 < end
                && let shared = end - at[side].0
                && hunk.lines.len() >= shared
                && before.lines.ends_with(&hunk.lines[..shared])
            {
                before.lines.extend_from_slice(&hunk.lines[shared..]);
                before.count();
                continue;
            }
            if let Some(done) = last.replace(hunk) {
                out.extend(done.text());
            }
        }
        if let Some(done) = last {
            out.extend(done.text());
        }
        out
    }
}

struct Session<'a> {
    repo: &'a Repo,
    words: Words,
    answers: std::vec::IntoIter<String>,
}

impl Session<'_> {
    async fn say(&self, text: impl AsRef<[u8]>) -> Res<()> {
        self.repo.host.out(text).await
    }

    async fn apply(&self, args: &[&str], patch: &[u8]) -> Res<bool> {
        let mut all: Vec<String> = args.iter().map(ToString::to_string).collect();
        if self.words.reverse {
            all.push("-R".into());
        }
        let done = super::apply::apply_text(self.repo, &all, "<stdin>", patch.to_vec(), None).await;
        match done {
            Ok(code) => Ok(code == 0),
            Err(GitError::Exit { message, .. }) => {
                self.repo.host.err(message).await?;
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// `None`: no answer.
    async fn yes(&mut self, question: &str) -> Res<Option<bool>> {
        loop {
            self.say(question).await?;
            let Some(answer) = self.answers.next() else {
                return Ok(None);
            };
            match answer.to_ascii_lowercase().chars().next() {
                Some('y') => return Ok(Some(true)),
                Some('n') => return Ok(Some(false)),
                _ => {}
            }
        }
    }

    async fn finish(&mut self, file: &FileDiff) -> Res<()> {
        let any = file.hunks.iter().any(|h| h.chosen == Use::Yes)
            || file.hunks.is_empty() && file.whole == Use::Yes;
        if !any {
            return Ok(());
        }
        let patch = file.patch(false, self.words.reverse);
        if !self.words.both {
            let args: &[&str] = if self.words.cached {
                &["--cached"]
            } else {
                &[]
            };
            if !self.apply(args, &patch).await? {
                self.repo.host.err("error: 'git apply' failed\n").await?;
            }
            return Ok(());
        }
        let to_index = self.apply(&["--cached", "--check"], &patch).await?;
        let to_work = self.apply(&["--check"], &patch).await?;
        if to_index && to_work {
            self.apply(&["--cached"], &patch).await?;
            self.apply(&[], &patch).await?;
        } else if !to_index {
            self.say("The selected hunks do not apply to the index!\n")
                .await?;
            if self.yes("Apply them to the worktree anyway? ").await? == Some(true) {
                self.apply(&[], &patch).await?;
            } else {
                self.say("Nothing was applied.\n\n").await?;
            }
        } else {
            self.say(patch).await?;
        }
        Ok(())
    }

    /// Let the person change a hunk. `false`: it stays as it was.
    async fn edit(&mut self, file: &mut FileDiff, n: usize) -> Res<bool> {
        let repo = self.repo;
        let c = super::commit::comment_char(repo);
        let (minus, plus) = if self.words.reverse {
            ('+', '-')
        } else {
            ('-', '+')
        };
        let mut hint = format!(
            "---\nTo remove '{minus}' lines, make them ' ' lines (context).\nTo remove '{plus}' lines, delete them.\nLines starting with {c} will be removed.\n"
        );
        hint.push_str(&format!(
            "If the patch applies cleanly, the edited hunk will immediately be marked for {}ing.\n",
            self.words.stem
        ));
        hint.push_str("If it does not apply cleanly, you will be given an opportunity to\nedit again.  If all lines of the hunk are removed, then the edit is\naborted and the hunk is left unchanged.\n");
        let before = file.hunks[n].clone();
        loop {
            let mut text = format!("{c} Manual hunk edit mode -- see bottom for a quick guide.\n")
                .into_bytes();
            text.extend(before.text());
            for line in hint.lines() {
                text.extend(format!("{c} {line}\n").into_bytes());
            }
            let path = bashkit::vfs_join(&repo.git_dir, "addp-hunk-edit.diff");
            repo.host.write(&path, &text).await?;
            let edited = repo.host.edit(repo, &path).await;
            let text = repo.host.read_opt(&path).await?.unwrap_or_default();
            repo.host.remove(&path).await?;
            edited?;
            let mut lines: Vec<Vec<u8>> = text
                .split_inclusive(|b| *b == b'\n')
                .filter(|l| !l.starts_with(c.as_bytes()))
                .map(<[u8]>::to_vec)
                .collect();
            if lines.is_empty() {
                return Ok(false);
            }
            let hunk = &mut file.hunks[n];
            if let Some(head) = parse_hunk(&lines[0]) {
                (hunk.at, hunk.title) = (head.at, head.title);
                lines.remove(0);
            }
            hunk.lines = lines;
            hunk.edited = true;
            hunk.count();
            let patch = file.patch(true, self.words.reverse);
            let args: &[&str] = if self.words.cached {
                &["--check", "--cached"]
            } else {
                &["--check"]
            };
            if self.apply(args, &patch).await? {
                return Ok(true);
            }
            repo.host
                .err("error: 'git apply --cached' failed\n")
                .await?;
            file.hunks[n] = before.clone();
            let again = self
                .yes(
                    "Your edited hunk does not apply. Edit again (saying \"no\" discards!) [y/n]? ",
                )
                .await?;
            if again != Some(true) {
                return Ok(false);
            }
        }
    }

    async fn help(&self, extra: &str) -> Res<()> {
        let Words { verb, place, .. } = &self.words;
        let verb = verb.to_lowercase();
        let mut text = format!(
            "y - {verb} this hunk{place}\nn - do not {verb} this hunk{place}\n\
             q - quit; do not {verb} this hunk or any of the remaining ones\n\
             a - {verb} this hunk and all later hunks in the file\n\
             d - do not {verb} this hunk or any of the later hunks in the file\n"
        );
        for line in [
            "j - go to the next undecided hunk, roll over at the bottom",
            "J - go to the next hunk, roll over at the bottom",
            "k - go to the previous undecided hunk, roll over at the top",
            "K - go to the previous hunk, roll over at the top",
            "g - select a hunk to go to",
            "/ - search for a hunk matching the given regex",
            "s - split the current hunk into smaller hunks",
            "e - manually edit the current hunk",
            "p - print the current hunk",
            "P - print the current hunk using the pager",
            "? - print help",
        ] {
            if line.starts_with('?') || extra.contains(&line[..1]) {
                text.push_str(line);
                text.push('\n');
            }
        }
        self.say(text).await
    }

    /// `false`: no more files.
    async fn file(&mut self, file: &mut FileDiff) -> Res<bool> {
        if file.hunks.is_empty() && !file.added {
            return Ok(true);
        }
        self.say(file.header()).await?;
        let mut at = 0;
        let mut shown = None;
        let mut more = true;
        loop {
            let count = file.hunks.len();
            if at >= count {
                at = 0;
            }
            let open = |n: &usize| file.hunks[*n].chosen == Use::Open;
            let next = (at + 1..count).chain(0..at).find(open);
            let previous = (0..at).rev().chain((at + 1..count).rev()).find(open);
            let now = file.hunks.get(at).map_or(file.whole, |h| h.chosen);
            if next.is_none() && now != Use::Open {
                break;
            }
            let mut extra = String::new();
            if let Some(hunk) = file.hunks.get(at) {
                if shown != Some(at) {
                    self.say(hunk.text()).await?;
                    shown = Some(at);
                }
                for (on, text) in [
                    (previous.is_some(), ",k"),
                    (count > 1, ",K"),
                    (next.is_some(), ",j"),
                    (count > 1, ",J,g,/"),
                    (hunk.runs() > 1, ",s"),
                    (hunk.at.is_some() && !file.deleted, ",e"),
                    (true, ",p,P"),
                ] {
                    if on {
                        extra.push_str(text);
                    }
                }
            }
            let kind = if file.deleted {
                "deletion"
            } else if file.added {
                "addition"
            } else if file.mode_change && at == 0 {
                "mode change"
            } else {
                "this hunk"
            };
            let was = match now {
                Use::Open => "",
                Use::Yes => " (was: y)",
                Use::No => " (was: n)",
            };
            self.say(format!(
                "({}/{}) {} {kind}{}{was} [y,n,q,a,d{extra},?]? ",
                at + 1,
                count.max(1),
                self.words.verb,
                self.words.place
            ))
            .await?;
            let Some(answer) = self.answers.next() else {
                more = false;
                break;
            };
            let Some(first) = answer.chars().next() else {
                continue;
            };
            let low = first.to_ascii_lowercase();
            if answer.len() != 1 && low != 'g' && low != '/' {
                self.say(format!("Only one letter is expected, got '{answer}'\n"))
                    .await?;
                continue;
            }
            match (low, first) {
                ('y' | 'n', _) => {
                    let chosen = if low == 'y' { Use::Yes } else { Use::No };
                    match file.hunks.get_mut(at) {
                        Some(hunk) => hunk.chosen = chosen,
                        None => file.whole = chosen,
                    }
                    at = next.unwrap_or(count);
                }
                ('a' | 'd', _) => {
                    let chosen = if low == 'a' { Use::Yes } else { Use::No };
                    if file.hunks.is_empty() {
                        file.whole = chosen;
                    }
                    for hunk in &mut file.hunks[at..] {
                        if hunk.chosen == Use::Open {
                            hunk.chosen = chosen;
                        }
                    }
                    at = file
                        .hunks
                        .iter()
                        .position(|h| h.chosen == Use::Open)
                        .unwrap_or(0);
                }
                ('q', _) => {
                    more = false;
                    break;
                }
                (_, 'K') if count > 1 => at = at.checked_sub(1).unwrap_or(count - 1),
                (_, 'J') if count > 1 => at += 1,
                (_, 'J' | 'K') => self.say("No other hunk\n").await?,
                (_, 'k' | 'j') => match if first == 'k' { previous } else { next } {
                    Some(n) => at = n,
                    None => self.say("No other undecided hunk\n").await?,
                },
                (_, 'g') if count <= 1 => self.say("No other hunks to goto\n").await?,
                (_, 'g') => {
                    if let Some(n) = self.go(file, at, answer[1..].trim()).await? {
                        at = n;
                    }
                }
                (_, '/') if count <= 1 => self.say("No other hunks to search\n").await?,
                (_, '/') => {
                    let mut pattern = answer[1..].to_string();
                    if pattern.is_empty() {
                        self.say("search for regex? ").await?;
                        match self.answers.next() {
                            None => break,
                            Some(line) => pattern = line,
                        }
                    }
                    if pattern.is_empty() {
                        continue;
                    }
                    let regex = match super::grep::extended(&pattern) {
                        Ok(regex) => regex,
                        Err(_) => {
                            self.say(format!(
                                "Malformed search regexp {pattern}: Invalid regular expression\n"
                            ))
                            .await?;
                            continue;
                        }
                    };
                    let hit = (at..count).chain(0..at).find(|n| {
                        file.hunks[*n]
                            .text()
                            .split(|b| *b == b'\n')
                            .any(|line| regex.is_match(&String::from_utf8_lossy(line)))
                    });
                    match hit {
                        Some(n) => at = n,
                        None => self.say("No hunk matches the given pattern\n").await?,
                    }
                }
                (_, 's') if !extra.contains('s') => {
                    self.say("Sorry, cannot split this hunk\n").await?;
                }
                (_, 's') => {
                    let mut parts = file.hunks[at].split();
                    for part in &mut parts {
                        part.chosen = file.hunks[at].chosen;
                    }
                    self.say(format!("Split into {} hunks.\n", parts.len()))
                        .await?;
                    file.hunks.splice(at..=at, parts);
                    shown = None;
                }
                (_, 'e') if !extra.contains('e') => {
                    self.say("Sorry, cannot edit this hunk\n").await?;
                }
                (_, 'e') => {
                    if self.edit(file, at).await? {
                        file.hunks[at].chosen = Use::Yes;
                        at = next.unwrap_or(count);
                    }
                }
                ('p', _) => shown = None,
                (_, '?') => self.help(&extra).await?,
                _ => {
                    self.say(format!("Unknown command '{answer}' (use '?' for help)\n"))
                        .await?;
                }
            }
        }
        self.finish(file).await?;
        self.say("\n").await?;
        Ok(more)
    }

    /// `g`: the number of a hunk, after a list of them when none is given.
    async fn go(&mut self, file: &FileDiff, at: usize, given: &str) -> Res<Option<usize>> {
        const PAGE: usize = 20;
        let mut answer = given.to_string();
        let mut from = at
            .saturating_sub(PAGE / 2)
            .max(usize::from(file.mode_change));
        while answer.is_empty() {
            let to = file.hunks.len().min(from + PAGE);
            for (n, hunk) in file.hunks.iter().enumerate().take(to).skip(from) {
                let mark = match hunk.chosen {
                    Use::Yes => '+',
                    Use::No => '-',
                    Use::Open => ' ',
                };
                let [old, new] = hunk.at.unwrap_or_default();
                let mut line = format!(" -{},{} +{},{} ", old.0, old.1, new.0, new.1);
                line = format!("{line:<20}");
                if let Some(first) = hunk.lines.iter().find(|l| l[0] != b' ') {
                    line.push_str(String::from_utf8_lossy(first).trim_end_matches('\n'));
                }
                let line: String = line.chars().take(80).collect();
                self.say(format!("{mark}{:>2}: {line}\n", n + 1)).await?;
            }
            from = to;
            self.say(if to < file.hunks.len() {
                "go to which hunk (<ret> to see more)? "
            } else {
                "go to which hunk? "
            })
            .await?;
            match self.answers.next() {
                Some(line) => answer = line.trim().to_string(),
                None => break,
            }
        }
        let count = file.hunks.len();
        match answer.parse::<usize>() {
            Err(_) => self.say(format!("Invalid number: '{answer}'\n")).await?,
            Ok(n) if n > 0 && n <= count => return Ok(Some(n - 1)),
            Ok(_) => {
                let s = if count == 1 { "" } else { "s" };
                self.say(format!("Sorry, only {count} hunk{s} available.\n"))
                    .await?;
            }
        }
        Ok(None)
    }
}

/// How much context the hunks have, from the options.
pub(crate) fn context(given: &Parsed, wants: &str) -> Res<[Option<usize>; 2]> {
    let mut out = [None; 2];
    for (n, name) in ["unified", "inter-hunk-context"].into_iter().enumerate() {
        if let Some(value) = given.number(name)? {
            if value < -1 {
                bail!("'--{name}' cannot be negative");
            }
            // -1 stands for the default.
            out[n] = usize::try_from(value).ok();
        }
    }
    if !given.has("patch") {
        for name in ["unified", "inter-hunk-context"] {
            if given.has(name) {
                bail!("the option '--{name}' requires '{wants}'");
            }
        }
    }
    Ok(out)
}

/// Ask about every hunk. `revision`: what to compare with, by the name that
/// was given.
pub(crate) async fn patch_mode(
    repo: &Repo,
    mode: PatchMode,
    revision: Option<&str>,
    paths: &[String],
    context: [Option<usize>; 2],
) -> Res<i32> {
    let words = words(mode, revision);
    let spec = repo.pathspec(paths)?;
    let mut index = Index::load(repo).await?;
    let tree = match revision {
        None if mode != PatchMode::Reset => None,
        None | Some("HEAD") => repo.head_tree().await?,
        Some(name) => {
            let oid = repo.rev(name).await?;
            Some(repo.tree_of(oid).await?)
        }
    };
    let changes = match mode {
        PatchMode::Reset => repo.diff_tree_index(tree, &index, &spec).await?,
        _ if revision.is_none() => repo.diff_index_work(&mut index, &spec).await?,
        _ => repo.diff_tree_work(tree, &mut index, &spec).await?,
    };
    // Against another tree than HEAD the patch goes towards that tree.
    let back = !words.reverse && !matches!(mode, PatchMode::Stage | PatchMode::Stash);
    let mut options = DiffOptions::from_config(repo, true)?;
    let number = |key: &str| repo.config.get(key).and_then(|v| v.parse().ok());
    options.reverse = back;
    options.context = context[0]
        .or(number("diff.context"))
        .unwrap_or(options.context);
    options.between = context[1]
        .or(number("diff.interhunkcontext"))
        .unwrap_or(options.between);
    let mut files = Vec::new();
    let mut total = 0;
    for change in changes {
        if change.status == Status::Unmerged {
            continue;
        }
        let change: Change = if back { change.reversed() } else { change };
        let text = repo.patch(&change, &options).await?;
        total += text.len();
        files.push(text);
        repo.host.tick(1).await?;
    }
    let _lease = repo.host.lease(total)?;
    let mut files: Vec<FileDiff> = files.iter().flat_map(|t| parse_files(t)).collect();
    let answers = if files.is_empty() {
        String::new()
    } else {
        String::from_utf8_lossy(&repo.host.read_stdin().await?).into_owned()
    };
    let answers: Vec<String> = answers.lines().map(str::to_string).collect();
    let mut session = Session {
        repo,
        words,
        answers: answers.into_iter(),
    };
    if files.is_empty() {
        session.say("No changes.\n").await?;
    } else if files.iter().all(|f| f.binary && f.hunks.is_empty()) {
        session.say("Only binary files changed.\n").await?;
    }
    for file in &mut files {
        repo.host.tick(1).await?;
        if file.binary && file.hunks.is_empty() {
            continue;
        }
        if !session.file(file).await? {
            break;
        }
    }
    Ok(0)
}
