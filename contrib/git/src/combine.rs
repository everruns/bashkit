//! The patch of a merge against all its parents at once (`--cc`, `-c`).

use crate::diff::{Side, line_edits, split_lines};
use crate::error::Res;
use crate::hash::Oid;
use crate::patch::{DiffOptions, put_line};
use crate::repo::Repo;
use crate::ws::Rule;

/// One line of the result, with what stood before it in some parents.
#[derive(Clone, Default)]
struct Line {
    /// Parents that do not have this line.
    added: u64,
    /// Lines before it that only parents have.
    lost: Vec<(Vec<u8>, u64)>,
}

impl Line {
    fn changed(&self) -> bool {
        self.added != 0 || !self.lost.is_empty()
    }
}

/// Lines of several parents as one list, equal ones together.
fn join_lost(lost: Vec<(Vec<u8>, u64)>, new: &[&[u8]], bit: u64) -> Vec<(Vec<u8>, u64)> {
    if lost.is_empty() {
        return new.iter().map(|l| (l.to_vec(), bit)).collect();
    }
    let old: Vec<&[u8]> = lost.iter().map(|l| l.0.as_slice()).collect();
    let edits = line_edits(&old, new, Default::default());
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    for edit in edits.iter().map(Some).chain([None]) {
        let end = edit.map_or(old.len(), |e| e.old.start);
        while i < end {
            out.push((lost[i].0.clone(), lost[i].1 | bit));
            i += 1;
            j += 1;
        }
        if let Some(edit) = edit {
            out.extend(lost[edit.old.clone()].iter().cloned());
            out.extend(new[edit.new.clone()].iter().map(|l| (l.to_vec(), bit)));
            i = edit.old.end;
            j = edit.new.end;
        }
    }
    let _ = j;
    out
}

/// `dense`: leave out hunks that take one parent as it was.
pub(crate) async fn combined(
    repo: &Repo,
    path: &str,
    parents: &[Option<Side>],
    result: Option<&Side>,
    options: &DiffOptions,
    dense: bool,
) -> Res<Vec<u8>> {
    let content = async |side: Option<&Side>| -> Res<Vec<u8>> {
        Ok(match side {
            Some(side) => repo.content(side).await?.to_vec(),
            None => Vec::new(),
        })
    };
    let new_text = content(result).await?;
    let mut old_texts = Vec::new();
    for parent in parents {
        old_texts.push(content(parent.as_ref()).await?);
    }
    let total = new_text.len() + old_texts.iter().map(Vec::len).sum::<usize>();
    let _lease = repo.host.lease(total * 2)?;
    repo.host.tick(total as u64 / 16).await?;
    let mut out = Vec::new();
    let name = repo.quote(path);
    let head = |out: &mut Vec<u8>, text: String| {
        out.extend(
            if options.color {
                format!("\x1b[1m{text}\x1b[m\n")
            } else {
                text + "\n"
            }
            .bytes(),
        );
    };
    head(
        &mut out,
        format!("diff --{} {name}", if dense { "cc" } else { "combined" }),
    );
    let mut ids = Vec::new();
    for side in parents.iter().map(Option::as_ref).chain([result]) {
        let oid = match side {
            None => Oid::ZERO,
            Some(side) => side.oid,
        };
        ids.push(match (options.full_index, oid.is_zero()) {
            (true, _) => oid.hex(),
            (_, true) => "0".repeat(repo.abbrev_len().await?),
            _ => repo.short(&oid).await?,
        });
    }
    let last = ids.pop().unwrap_or_default();
    head(&mut out, format!("index {}..{last}", ids.join(",")));
    let mode = |s: Option<&Side>| s.map_or(0, |s| s.mode);
    let modes: Vec<u32> = parents.iter().map(|p| mode(p.as_ref())).collect();
    let new_mode = mode(result);
    if modes.iter().any(|m| *m != new_mode) {
        if modes.iter().all(|m| *m == 0) {
            head(&mut out, format!("new file mode {new_mode:06o}"));
        } else {
            let list: Vec<String> = modes.iter().map(|m| format!("{m:06o}")).collect();
            match new_mode {
                0 => head(&mut out, format!("deleted file mode {}", list.join(","))),
                m => head(&mut out, format!("mode {}..{m:06o}", list.join(","))),
            }
        }
    }
    if !options.text
        && old_texts
            .iter()
            .chain([&new_text])
            .any(|t| crate::diff::is_binary(t))
    {
        out.extend(b"Binary files differ\n");
        return Ok(out);
    }
    let all_new = modes.iter().all(|m| *m == 0);
    let a = if all_new {
        "/dev/null".into()
    } else {
        repo.quote(&format!("{}{path}", options.prefixes.0))
    };
    let b = if new_mode == 0 {
        "/dev/null".into()
    } else {
        repo.quote(&format!("{}{path}", options.prefixes.1))
    };
    head(&mut out, format!("--- {a}"));
    head(&mut out, format!("+++ {b}"));
    let head_len = out.len();

    let new = split_lines(&new_text);
    let mut lines: Vec<Line> = vec![Line::default(); new.len() + 1];
    for (n, text) in old_texts.iter().enumerate() {
        let bit = 1 << n.min(63);
        let old = split_lines(text);
        for edit in line_edits(&old, &new, options.lines) {
            for line in &mut lines[edit.new.clone()] {
                line.added |= bit;
            }
            // Removed lines stand before what replaced them.
            let slot = &mut lines[edit.new.start];
            slot.lost = join_lost(std::mem::take(&mut slot.lost), &old[edit.old.clone()], bit);
        }
    }
    let every = if parents.len() >= 64 {
        u64::MAX
    } else {
        (1 << parents.len()) - 1
    };
    let mut keep: Vec<bool> = lines.iter().map(Line::changed).collect();
    if dense && !options.lines.whitespace.all {
        // Runs of changes that touch each other are kept or dropped as one.
        let mut at = 0;
        while at < keep.len() {
            if !keep[at] {
                at += 1;
                continue;
            }
            let start = at;
            let mut end = at + 1;
            let mut look = end;
            while look < keep.len() && look - end < options.context.max(1) * 2 {
                if keep[look] {
                    end = look + 1;
                }
                look += 1;
            }
            let mut one: Option<u64> = None;
            let mut interesting = false;
            for line in &lines[start..end] {
                for mask in line
                    .lost
                    .iter()
                    .map(|l| l.1)
                    .chain(Some(line.added).filter(|a| *a != 0))
                {
                    interesting |= one.is_some_and(|o| o != mask);
                    one = Some(mask);
                }
            }
            if !interesting && one != Some(every) {
                keep[start..end].fill(false);
            }
            at = end;
        }
    }
    let context = options.context;
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for (n, _) in keep.iter().enumerate().filter(|(_, k)| **k) {
        let start = n.saturating_sub(context);
        let end = (n
            + context
            + usize::from(
                lines[n].added != 0 || n < new.len() && context == 0 && lines[n].added != 0,
            ))
        .min(new.len());
        match hunks.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => hunks.push((start, end.max(start))),
        }
    }
    let marks = "@".repeat(parents.len() + 1);
    // Unlike other patches these look for it only since the hunk before.
    let names = |line: &&[u8]| {
        line.first()
            .is_some_and(|b| b.is_ascii_alphabetic() || b"_$".contains(b))
    };
    let mut before = 0;
    // Position in each parent before each line of the result.
    let mut at_parent = vec![vec![0usize; parents.len()]; lines.len() + 1];
    for (n, line) in lines.iter().enumerate() {
        for p in 0..parents.len() {
            let bit = 1 << p.min(63);
            let lost = line.lost.iter().filter(|l| l.1 & bit != 0).count();
            let own = usize::from(line.added & bit == 0 && n < new.len());
            at_parent[n + 1][p] = at_parent[n][p] + lost + own;
        }
    }
    for (start, end) in hunks {
        // What was lost right behind the last line belongs to the hunk.
        let tail = lines.get(end).filter(|_| keep[end]).map(|l| &l.lost);
        let mut text = marks.clone();
        for p in 0..parents.len() {
            let bit = 1 << p.min(63);
            let from = at_parent[start][p];
            let count = at_parent[end][p] - from
                + tail.map_or(0, |t| t.iter().filter(|l| l.1 & bit != 0).count());
            text.push_str(&format!(
                " -{},{count}",
                if count == 0 && context == 0 {
                    from
                } else {
                    from + 1
                }
            ));
        }
        let count = end - start;
        text.push_str(&format!(
            " +{},{count} {marks}",
            if count == 0 && context == 0 {
                start
            } else {
                start + 1
            }
        ));
        let text = if options.color {
            format!("\x1b[36m{text}\x1b[m")
        } else {
            text
        };
        out.extend(text.bytes());
        if let Some(line) = new[before..start].iter().rev().find(|l| names(l)) {
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            // The last character is missing in git too.
            let end = line[..line.len().min(40)]
                .iter()
                .rposition(|b| !b.is_ascii_whitespace())
                .unwrap_or(0);
            if end > 0 {
                out.push(b' ');
                out.extend_from_slice(&line[..end]);
            }
        }
        before = end;
        out.push(b'\n');
        let signs = |mask: u64, sign: char| -> String {
            (0..parents.len())
                .map(|p| {
                    if mask & (1 << p.min(63)) != 0 {
                        sign
                    } else {
                        ' '
                    }
                })
                .collect()
        };
        let put = |out: &mut Vec<u8>, marks: String, sign: u8, line: &[u8]| {
            let mut one = Vec::new();
            // Neither errors nor a missing end of the file are marked.
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            put_line(&mut one, sign, &[line, b"\n"].concat(), options, Rule::NONE);
            // `put_line` wrote one sign; a merge has one for each parent.
            if let Some(at) = one.iter().position(|b| *b == sign) {
                one.splice(at..at + 1, marks.bytes());
            }
            out.extend(one);
        };
        for n in start..=end {
            if n < end || tail.is_some() {
                for (line, mask) in &lines[n].lost {
                    put(&mut out, signs(*mask, '-'), b'-', line);
                }
            }
            if n < end {
                let added = lines[n].added;
                put(
                    &mut out,
                    signs(added, '+'),
                    if added != 0 { b'+' } else { b' ' },
                    new[n],
                );
            }
        }
    }
    if out.len() == head_len && dense && modes.iter().all(|m| *m == new_mode) {
        return Ok(Vec::new());
    }
    Ok(out)
}
