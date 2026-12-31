//! Which lines differ between two files, with the choices that git makes.
//!
//! Decisions:
//! - Any shortest edit script is correct, but `diff`, `blame` and `--stat`
//!   show which one was found. On the Linux repository the `imara-diff` crate
//!   found another one than git for 1 of 200 files, so the search is ours; the
//!   crate still does `--histogram`.
//! - The search is Myers' "An O(ND) Difference Algorithm and Its Variations",
//!   from both ends at once. What git adds to it decides between results:
//!   lines without a partner are taken out first, frequent lines (blank ones,
//!   braces) too where they stand among such, and long searches are cut short.
//! - THREAT[TM-GIT-017]: that cut also bounds the time for two large files
//!   without much in common. `--minimal` has no cut, as in git; the caller
//!   charges the work.

use std::cmp::Ordering;
use std::ops::Range;

/// Marks for the lines of both files that are not in the other one.
pub(crate) struct Marks {
    pub(crate) old: Vec<bool>,
    pub(crate) new: Vec<bool>,
}

/// Lines are given as numbers: equal lines have equal numbers below `kinds`.
pub(crate) fn myers(old: &[u32], new: &[u32], kinds: usize, minimal: bool) -> Marks {
    let mut marks = Marks {
        old: vec![false; old.len()],
        new: vec![false; new.len()],
    };
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let a = Kept::new(
        old,
        new,
        head..old.len() - tail,
        kinds,
        minimal,
        &mut marks.old,
    );
    let b = Kept::new(
        new,
        old,
        head..new.len() - tail,
        kinds,
        minimal,
        &mut marks.new,
    );
    let diagonals = a.lines.len() + b.lines.len() + 3;
    let mut search = Search {
        forward: Front::new(b.lines.len(), diagonals),
        backward: Front::new(b.lines.len(), diagonals),
        patience: rough_root(diagonals).max(256) as i64,
    };
    let mut boxes = vec![(0..a.lines.len(), 0..b.lines.len(), minimal)];
    while let Some((mut x, mut y, exact)) = boxes.pop() {
        while !x.is_empty() && !y.is_empty() && a.lines[x.start] == b.lines[y.start] {
            x.start += 1;
            y.start += 1;
        }
        while !x.is_empty() && !y.is_empty() && a.lines[x.end - 1] == b.lines[y.end - 1] {
            x.end -= 1;
            y.end -= 1;
        }
        if x.is_empty() || y.is_empty() {
            a.places[x].iter().for_each(|n| marks.old[*n] = true);
            b.places[y].iter().for_each(|n| marks.new[*n] = true);
            continue;
        }
        let cut = search.cut(&a.lines[x.clone()], &b.lines[y.clone()], exact);
        let (mid_x, mid_y) = (x.start + cut.x, y.start + cut.y);
        boxes.push((mid_x..x.end, mid_y..y.end, cut.exact_after));
        boxes.push((x.start..mid_x, y.start..mid_y, cut.exact_before));
    }
    marks
}

/// Git's square root: a power of two that is near enough.
fn rough_root(mut n: usize) -> usize {
    let mut root = 1;
    while n > 0 {
        root <<= 1;
        n >>= 2;
    }
    root
}

/// The lines of a file that take part in the search.
struct Kept {
    lines: Vec<u32>,
    places: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Partner {
    None,
    Some,
    /// So many that a match says little.
    Many,
}

impl Kept {
    fn new(
        own: &[u32],
        other: &[u32],
        part: Range<usize>,
        kinds: usize,
        minimal: bool,
        marks: &mut [bool],
    ) -> Self {
        let mut counts = vec![0usize; kinds];
        other.iter().for_each(|line| counts[*line as usize] += 1);
        let many = match minimal {
            true => usize::MAX,
            false => rough_root(own.len()).min(1024),
        };
        let partners: Vec<Partner> = own[part.clone()]
            .iter()
            .map(|line| match counts[*line as usize] {
                0 => Partner::None,
                n if n < many => Partner::Some,
                _ => Partner::Many,
            })
            .collect();
        let mut out = Self {
            lines: Vec::with_capacity(part.len()),
            places: Vec::with_capacity(part.len()),
        };
        for (n, partner) in partners.iter().enumerate() {
            let drop = match partner {
                Partner::None => true,
                Partner::Some => false,
                Partner::Many => among_lonely(&partners, n),
            };
            if drop {
                marks[part.start + n] = true;
            } else {
                out.lines.push(own[part.start + n]);
                out.places.push(part.start + n);
            }
        }
        out
    }
}

/// Whether a frequent line stands in a run of mostly lines without partner,
/// with some on both sides.
fn among_lonely(partners: &[Partner], at: usize) -> bool {
    const WINDOW: usize = 100;
    let count = |side: &mut dyn Iterator<Item = &Partner>| {
        let (mut lonely, mut many) = (0, 1);
        for partner in side.take(WINDOW).take_while(|p| **p != Partner::Some) {
            match partner {
                Partner::None => lonely += 1,
                _ => many += 1,
            }
        }
        (lonely, many)
    };
    let before = count(&mut partners[..at].iter().rev());
    if before.0 == 0 {
        return false;
    }
    let after = count(&mut partners[at + 1..].iter());
    let (lonely, many) = (before.0 + after.0, before.1 + after.1);
    after.0 > 0 && many * 4 < many + lonely
}

/// The furthest positions in the first file, by diagonal (x - y).
struct Front {
    x: Vec<i64>,
    zero: i64,
    low: i64,
    high: i64,
}

impl Front {
    fn new(rows: usize, diagonals: usize) -> Self {
        Self {
            x: vec![0; diagonals],
            zero: rows as i64 + 1,
            low: 0,
            high: 0,
        }
    }

    fn at(&self, diagonal: i64) -> i64 {
        self.x[(self.zero + diagonal) as usize]
    }

    fn set(&mut self, diagonal: i64, x: i64) {
        self.x[(self.zero + diagonal) as usize] = x;
    }

    fn start(&mut self, diagonal: i64, x: i64) {
        (self.low, self.high) = (diagonal, diagonal);
        self.set(diagonal, x);
    }

    /// One more diagonal on both sides, or one less at the edge of the box,
    /// so that every second one is looked at. `none`: worse than all.
    fn widen(&mut self, rows: i64, columns: i64, none: i64) {
        if self.low > -rows {
            self.low -= 1;
            self.set(self.low - 1, none);
        } else {
            self.low += 1;
        }
        if self.high < columns {
            self.high += 1;
            self.set(self.high + 1, none);
        } else {
            self.high -= 1;
        }
    }

    fn diagonals(&self) -> impl Iterator<Item = i64> + use<> {
        let low = self.low;
        std::iter::successors(Some(self.high), |d| Some(d - 2)).take_while(move |d| *d >= low)
    }

    fn holds(&self, diagonal: i64) -> bool {
        (self.low..=self.high).contains(&diagonal)
    }
}

struct Cut {
    x: usize,
    y: usize,
    exact_before: bool,
    exact_after: bool,
}

struct Search {
    forward: Front,
    backward: Front,
    /// Edits after which the best position so far has to do.
    patience: i64,
}

/// Equal lines in a row that are worth to go for.
const RUN: i64 = 20;
const HARD: i64 = 256;

impl Search {
    /// Where to divide two parts that differ in their first and last lines.
    fn cut(&mut self, a: &[u32], b: &[u32], exact: bool) -> Cut {
        let (width, height) = (a.len() as i64, b.len() as i64);
        let last = width - height;
        let odd = last & 1 != 0;
        self.forward.start(0, 0);
        self.backward.start(last, width);
        let cut = |x: i64, y: i64, exact_before, exact_after| Cut {
            x: x as usize,
            y: y as usize,
            exact_before,
            exact_after,
        };
        let mut edits = 0;
        loop {
            edits += 1;
            let mut run = false;
            self.forward.widen(height, width, -1);
            for d in self.forward.diagonals() {
                let (right, down) = (self.forward.at(d - 1), self.forward.at(d + 1));
                let from = if right >= down { right + 1 } else { down };
                let (mut x, mut y) = (from, from - d);
                while x < width && y < height && a[x as usize] == b[y as usize] {
                    x += 1;
                    y += 1;
                }
                run |= x - from > RUN;
                self.forward.set(d, x);
                if odd && self.backward.holds(d) && self.backward.at(d) <= x {
                    return cut(x, y, true, true);
                }
            }
            self.backward.widen(height, width, i64::MAX);
            for d in self.backward.diagonals() {
                let (left, up) = (self.backward.at(d + 1), self.backward.at(d - 1));
                let from = if up < left { up } else { left - 1 };
                let (mut x, mut y) = (from, from - d);
                while x > 0 && y > 0 && a[x as usize - 1] == b[y as usize - 1] {
                    x -= 1;
                    y -= 1;
                }
                run |= from - x > RUN;
                self.backward.set(d, x);
                if !odd && self.forward.holds(d) && x <= self.forward.at(d) {
                    return cut(x, y, true, true);
                }
            }
            if exact {
                continue;
            }
            if run && edits > HARD {
                if let Some((x, y)) = self.promising(a, b, edits, true) {
                    return cut(x, y, true, false);
                }
                if let Some((x, y)) = self.promising(a, b, edits, false) {
                    return cut(x, y, false, true);
                }
            }
            if edits >= self.patience {
                let (mut best, mut to) = (-1, (0, 0));
                for d in self.forward.diagonals() {
                    let x = self.forward.at(d).min(width).min(height + d);
                    if 2 * x - d > best {
                        (best, to) = (2 * x - d, (x, x - d));
                    }
                }
                let (mut least, mut from) = (i64::MAX, (0, 0));
                for d in self.backward.diagonals() {
                    let x = self.backward.at(d).max(0).max(d);
                    if 2 * x - d < least {
                        (least, from) = (2 * x - d, (x, x - d));
                    }
                }
                return match width + height - least < best {
                    true => cut(to.0, to.1, true, false),
                    false => cut(from.0, from.1, false, true),
                };
            }
        }
    }

    /// A position that is far ahead for the edits it took, right after a run
    /// of equal lines (forward) or before one.
    fn promising(&self, a: &[u32], b: &[u32], edits: i64, forward: bool) -> Option<(i64, i64)> {
        let (width, height) = (a.len() as i64, b.len() as i64);
        let (front, middle) = match forward {
            true => (&self.forward, 0),
            false => (&self.backward, width - height),
        };
        let mut best = 4 * edits;
        let mut found = None;
        for d in front.diagonals() {
            let x = front.at(d);
            let y = x.saturating_sub(d);
            let way = if forward {
                x + y
            } else {
                (width - x).saturating_add(height - y)
            };
            let worth = way - (d - middle).abs();
            let inside = match forward {
                true => (RUN..width).contains(&x) && (RUN..height).contains(&y),
                false => (1..=width - RUN).contains(&x) && (1..=height - RUN).contains(&y),
            };
            if worth <= best || !inside {
                continue;
            }
            let start = if forward { (x - RUN, y - RUN) } else { (x, y) };
            let run = |lines: &[u32], at: i64| lines[at as usize..(at + RUN) as usize].to_vec();
            if run(a, start.0) == run(b, start.1) {
                best = worth;
                found = Some((x, y));
            }
        }
        found
    }
}

/// A run of marked lines, or the empty place between two unmarked ones.
/// Both files have the same number of these.
#[derive(Clone, Copy)]
struct Group {
    start: usize,
    end: usize,
}

struct Side<'a> {
    lines: &'a [u32],
    marks: &'a mut [bool],
}

impl Side<'_> {
    fn first(&self) -> Group {
        Group {
            start: 0,
            end: self.run(0),
        }
    }

    fn run(&self, from: usize) -> usize {
        from + self.marks[from..].iter().take_while(|m| **m).count()
    }

    fn back(&self, to: usize) -> usize {
        to - self.marks[..to].iter().rev().take_while(|m| **m).count()
    }

    fn next(&self, group: &mut Group) -> bool {
        if group.end == self.marks.len() {
            return false;
        }
        group.start = group.end + 1;
        group.end = self.run(group.start);
        true
    }

    fn previous(&self, group: &mut Group) {
        if group.start > 0 {
            group.end = group.start - 1;
            group.start = self.back(group.end);
        }
    }

    /// The same change one line further up, where the text allows it.
    fn up(&mut self, group: &mut Group) -> bool {
        if group.start == 0 || self.lines[group.start - 1] != self.lines[group.end - 1] {
            return false;
        }
        self.marks[group.start - 1] = true;
        self.marks[group.end - 1] = false;
        group.start = self.back(group.start - 1);
        group.end -= 1;
        true
    }

    fn down(&mut self, group: &mut Group) -> bool {
        if group.end == self.lines.len() || self.lines[group.start] != self.lines[group.end] {
            return false;
        }
        self.marks[group.start] = false;
        self.marks[group.end] = true;
        group.start += 1;
        group.end = self.run(group.end + 1);
        true
    }
}

/// Move changes to where a reader expects them: beside a change of the other
/// file, else to a place that the indentation speaks for, else down.
/// `texts`: the lines as they are, for their indentation. `again`: find equal
/// lines in changes that grew together, which only `--histogram` needs.
pub(crate) fn settle(
    old: &[u32],
    new: &[u32],
    kinds: usize,
    marks: &mut Marks,
    texts: Option<(&[&[u8]], &[&[u8]])>,
    again: bool,
) {
    let Marks { old: a, new: b } = marks;
    let (mut a, mut b) = (
        Side {
            lines: old,
            marks: a,
        },
        Side {
            lines: new,
            marks: b,
        },
    );
    settle_one(&mut a, &mut b, kinds, texts.map(|t| t.0), again);
    settle_one(&mut b, &mut a, kinds, texts.map(|t| t.1), again);
}

fn settle_one(own: &mut Side, other: &mut Side, kinds: usize, text: Option<&[&[u8]]>, again: bool) {
    let (mut group, mut beside) = (own.first(), other.first());
    loop {
        if group.start < group.end {
            let before = group;
            let (mut size, mut highest, mut matching);
            loop {
                size = group.end - group.start;
                while own.up(&mut group) {
                    other.previous(&mut beside);
                }
                highest = group.end;
                matching = beside.start < beside.end;
                while own.down(&mut group) {
                    other.next(&mut beside);
                    matching |= beside.start < beside.end;
                }
                // It ran into another one: again with both.
                if size == group.end - group.start {
                    break;
                }
            }
            if group.end == highest {
                // It cannot move.
            } else if matching {
                while beside.start == beside.end && own.up(&mut group) {
                    other.previous(&mut beside);
                }
            } else if let Some(text) = text {
                let best = best_end(text, highest, group.end, size);
                while group.end > best && own.up(&mut group) {
                    other.previous(&mut beside);
                }
            }
            let moved = (group.start, group.end) != (before.start, before.end);
            if again && moved && beside.start < beside.end {
                let (x, y) = (group.start..group.end, beside.start..beside.end);
                let found = myers(&own.lines[x.clone()], &other.lines[y.clone()], kinds, false);
                own.marks[x].copy_from_slice(&found.old);
                other.marks[y].copy_from_slice(&found.new);
            }
        }
        if !own.next(&mut group) {
            return;
        }
        other.next(&mut beside);
    }
}

fn best_end(text: &[&[u8]], highest: usize, lowest: usize, size: usize) -> usize {
    let first = highest
        .max((lowest - size).saturating_sub(1))
        .max(lowest.saturating_sub(100));
    let mut best: Option<(Score, usize)> = None;
    for end in first..=lowest {
        let mut score = Score::default();
        score.add(text, end);
        score.add(text, end - size);
        if best.as_ref().is_none_or(|(b, _)| score.against(b) <= 0) {
            best = Some((score, end));
        }
    }
    best.map_or(lowest, |b| b.1)
}

/// Columns before the text. Nothing for a blank line.
fn indent(line: &[u8]) -> Option<i64> {
    let mut columns = 0;
    for byte in line {
        match byte {
            b' ' => columns += 1,
            b'\t' => columns += 8 - columns % 8,
            b'\n' | b'\r' | 0x0b | 0x0c => {}
            _ => return Some(columns),
        }
        if columns >= 200 {
            return Some(200);
        }
    }
    None
}

/// How odd it looks to divide a text at some places. The numbers are git's,
/// which took them from ratings of real changes by people.
#[derive(Default)]
struct Score {
    indent: i64,
    penalty: i64,
}

impl Score {
    fn add(&mut self, text: &[&[u8]], at: usize) {
        // Blank lines next to the place, and the indentation behind them.
        let look = |lines: &mut dyn Iterator<Item = &&[u8]>| {
            let mut blanks = 0;
            for line in lines {
                if let Some(columns) = indent(line) {
                    return (blanks, Some(columns));
                }
                blanks += 1;
                if blanks == 20 {
                    return (blanks, Some(0));
                }
            }
            (blanks, None)
        };
        let own = text.get(at).and_then(|line| indent(line));
        let (before, above) = look(&mut text[..at].iter().rev());
        let (after, below) = look(&mut text.iter().skip(at + 1));
        if above.is_none() && before == 0 {
            self.penalty += 1;
        }
        if at >= text.len() {
            self.penalty += 21;
        }
        let after = if own.is_none() { after + 1 } else { 0 };
        let blanks = before + after;
        self.penalty += -30 * blanks + 6 * after;
        let columns = own.or(below);
        self.indent += columns.unwrap_or(-1);
        let (Some(columns), Some(above)) = (columns, above) else {
            return;
        };
        let pick = |plain: i64, with_blanks: i64| if blanks > 0 { with_blanks } else { plain };
        self.penalty += match columns.cmp(&above) {
            Ordering::Greater => pick(-4, 10),
            Ordering::Equal => 0,
            Ordering::Less if below.is_some_and(|b| b > columns) => pick(24, 17),
            Ordering::Less => pick(23, 17),
        };
    }

    fn against(&self, other: &Self) -> i64 {
        60 * (self.indent - other.indent).signum() + self.penalty - other.penalty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marks(old: &str, new: &str, minimal: bool) -> (String, String) {
        let number = |s: &str| s.bytes().map(u32::from).collect::<Vec<_>>();
        let (a, b) = (number(old), number(new));
        let mut m = myers(&a, &b, 256, minimal);
        settle(&a, &b, 256, &mut m, None, false);
        let show = |s: &str, m: &[bool]| {
            s.chars()
                .zip(m)
                .filter(|(_, m)| **m)
                .map(|(c, _)| c)
                .collect()
        };
        (show(old, &m.old), show(new, &m.new))
    }

    #[test]
    fn finds_what_differs() {
        assert_eq!(marks("abc", "abc", false), ("".into(), "".into()));
        assert_eq!(marks("", "abc", false), ("".into(), "abc".into()));
        assert_eq!(marks("abc", "", false), ("abc".into(), "".into()));
        assert_eq!(
            marks("abcabba", "cbabac", false).0.len() + marks("abcabba", "cbabac", false).1.len(),
            5
        );
        assert_eq!(marks("xaby", "xacby", false), ("".into(), "c".into()));
    }

    /// What is left when the marked lines are out must be the same in both.
    #[test]
    fn what_is_not_marked_is_equal() {
        let mut seed = 7u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % below
        };
        for round in 0..300 {
            let kinds = 2 + round % 40;
            let len = 1 + next(900);
            let old: Vec<u32> = (0..len).map(|_| next(kinds)).collect();
            let mut new = old.clone();
            for _ in 0..next(40) {
                let at = next(new.len() as u32) as usize;
                if next(2) == 0 && new.len() > 1 {
                    new.remove(at);
                } else {
                    new.insert(at, next(kinds));
                }
            }
            for (minimal, again) in [(false, false), (true, false), (false, true)] {
                let mut m = myers(&old, &new, 64, minimal);
                settle(&old, &new, 64, &mut m, None, again);
                let rest = |lines: &[u32], marks: &[bool]| -> Vec<u32> {
                    lines
                        .iter()
                        .zip(marks)
                        .filter(|(_, m)| !**m)
                        .map(|(l, _)| *l)
                        .collect()
                };
                assert_eq!(rest(&old, &m.old), rest(&new, &m.new), "round {round}");
            }
        }
    }

    #[test]
    fn two_unlike_files_are_quick() {
        let old: Vec<u32> = (0..60_000u32)
            .map(|n| n.wrapping_mul(2_654_435_761) % 5000)
            .collect();
        let new: Vec<u32> = (0..60_000u32)
            .map(|n| n.wrapping_mul(1_640_531_527) % 5000)
            .collect();
        let start = std::time::Instant::now();
        let m = myers(&old, &new, 5000, false);
        assert!(m.old.iter().any(|m| *m));
        assert!(start.elapsed().as_secs() < 20);
    }
}
