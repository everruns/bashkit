//! The lines of history that `log --graph` draws at the left.
//!
//! The picture is kept as lanes: one for each commit that is still to come.
//! Between two commits the lanes move from where they were to where they have
//! to be, at most one step to the left in each row.

use crate::hash::Oid;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Start,
    /// Lead to a commit that stands to the right of its lane.
    Lead,
    /// Make room for the arms of a merge with many parents.
    Widen(usize),
    Commit,
    /// The row with the arms of a merge.
    Arms,
    /// Lanes move to the left.
    Shift,
    Done,
}

#[derive(Default)]
struct Prior {
    after_arms: bool,
    after_shift: bool,
    arms: isize,
    lane: usize,
}

pub(crate) struct Graph {
    step: Step,
    oid: Oid,
    parents: Vec<Oid>,
    /// Lanes above and below the commit.
    above: Vec<Oid>,
    below: Vec<Oid>,
    /// Lane of the commit.
    lane: usize,
    /// For each character cell: the lane that a line there belongs to.
    cells: Vec<Option<usize>>,
    old_cells: Vec<Option<usize>>,
    width: usize,
    /// Where the first arm of a merge starts: 0 left of the commit, 1 below.
    slant: Option<usize>,
    /// Lanes that the commit adds.
    arms: isize,
    prior: Prior,
    first: bool,
    /// Lanes that lead to a parent of a merge other than its first.
    above_arm: Vec<bool>,
    below_arm: Vec<bool>,
    /// Do not move commits without parents to the right.
    pub(crate) flat: bool,
    /// How many such commits came one after the other, with this one.
    roots: usize,
    /// The first of them stayed in its lane.
    cascade: bool,
    /// Escape sequences to draw with; none for plain text.
    palette: Vec<String>,
    /// Color of each lane above and below.
    above_ink: Vec<usize>,
    below_ink: Vec<usize>,
    ink: usize,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            step: Step::Done,
            oid: Oid::ZERO,
            parents: Vec::new(),
            above: Vec::new(),
            below: Vec::new(),
            lane: 0,
            cells: Vec::new(),
            old_cells: Vec::new(),
            width: 0,
            slant: None,
            arms: 0,
            prior: Prior::default(),
            first: true,
            above_arm: Vec::new(),
            below_arm: Vec::new(),
            flat: false,
            roots: 0,
            cascade: false,
            palette: Vec::new(),
            above_ink: Vec::new(),
            below_ink: Vec::new(),
            ink: 0,
        }
    }
}

impl Graph {
    pub(crate) fn colored(palette: Vec<String>) -> Self {
        Self {
            ink: palette.len().saturating_sub(1),
            palette,
            ..Self::default()
        }
    }

    /// Cells that the picture takes next to the commit.
    pub(crate) fn width(&self) -> usize {
        self.width
    }

    /// Draw `c` in the color of a lane.
    fn draw(&self, row: &mut String, c: char, lane: Option<&usize>) {
        match lane.and_then(|ink| self.palette.get(*ink)) {
            Some(color) => {
                row.push_str(color);
                row.push(c);
                row.push_str("\x1b[m");
            }
            None => row.push(c),
        }
    }

    /// Go on to the next commit. `parents`: those that will be shown.
    /// `root`: it has none, and it is not at the border of what is shown.
    /// `ahead`: the same for the one or two commits after it.
    pub(crate) fn next_commit(
        &mut self,
        oid: Oid,
        parents: &[Oid],
        root: bool,
        ahead: &[(Oid, bool)],
    ) {
        let cut = !matches!(self.step, Step::Done);
        self.prior.lane = self.lane;
        self.prior.arms = self.arms;
        self.oid = oid;
        self.parents = parents.to_vec();
        self.above = std::mem::take(&mut self.below);
        self.above_ink = std::mem::take(&mut self.below_ink);
        self.above_arm = std::mem::take(&mut self.below_arm);
        self.place();
        // A commit without parents would seem to go on in the one below it.
        let next_root = ahead.len() > 1 && ahead[0].1;
        let apart = root
            && !self.above_arm.get(self.lane).is_some_and(|a| *a)
            && self.lane + 1 >= self.above.len()
            && ahead
                .first()
                .is_some_and(|n| !self.below.contains(&n.0) || self.roots > 0);
        if apart {
            if self.roots == 0 && next_root {
                self.cascade = true;
            }
            if !next_root && self.roots > 0 && self.roots.is_multiple_of(4) {
                self.cascade = false;
            }
            self.roots += 1;
        } else {
            (self.roots, self.cascade) = (0, false);
        }
        self.step = if cut && !self.first {
            Step::Start
        } else if apart && !self.cascade && !self.flat && self.lane < self.above.len() {
            Step::Lead
        } else {
            self.commit_step()
        };
        self.first = false;
    }

    fn commit_step(&self) -> Step {
        match self.needs_room() {
            true => Step::Widen(0),
            false => Step::Commit,
        }
    }

    fn needs_room(&self) -> bool {
        self.parents.len() >= 3 && self.lane + 1 < self.above.len() && self.room_rows() > 0
    }

    fn room_rows(&self) -> usize {
        // Two for each arm that is drawn with dashes.
        ((self.parents.len() + self.slant.unwrap_or(1)).saturating_sub(3)) * 2
    }

    fn place(&mut self) {
        self.width = 0;
        self.slant = None;
        self.arms = 0;
        self.lane = self
            .above
            .iter()
            .position(|o| *o == self.oid)
            .unwrap_or(self.above.len());
        let most = 2 * (self.above.len() + self.parents.len() + 1);
        std::mem::swap(&mut self.cells, &mut self.old_cells);
        self.cells = vec![None; most];
        let mut lanes = self.above.clone();
        if self.lane == lanes.len() {
            lanes.push(self.oid);
        }
        for (n, lane) in lanes.iter().enumerate() {
            if n != self.lane {
                self.put(*lane, None);
                if self.above_arm.get(n) == Some(&true)
                    && let Some(to) = self.below.iter().position(|o| o == lane)
                {
                    self.below_arm[to] = true;
                }
                continue;
            }
            for parent in self.parents.clone() {
                // A merge, or a lane that starts here.
                if (self.parents.len() > 1 || self.lane == self.above.len())
                    && !self.palette.is_empty()
                {
                    self.ink = (self.ink + 1) % self.palette.len();
                }
                self.put(parent, Some(n));
            }
            if self.parents.is_empty() {
                self.width += 2;
            }
        }
        while self.cells.len() > 1 && self.cells.last() == Some(&None) {
            self.cells.pop();
        }
    }

    /// Give a commit a lane below, and a cell to start from.
    fn put(&mut self, oid: Oid, from: Option<usize>) {
        let to = self
            .below
            .iter()
            .position(|o| *o == oid)
            .unwrap_or_else(|| {
                let ink = self
                    .above
                    .iter()
                    .position(|o| *o == oid)
                    .and_then(|n| self.above_ink.get(n));
                self.below_ink.push(ink.copied().unwrap_or(self.ink));
                self.below.push(oid);
                self.below_arm.push(false);
                self.below.len() - 1
            });
        if from.is_some() && self.parents.len() > 1 && self.slant.is_some() {
            self.below_arm[to] = true;
        }
        let cell = match from {
            Some(from) if self.parents.len() > 1 && self.slant.is_none() => {
                // The first parent decides how the merge leans.
                let left = from.saturating_sub(to);
                let slant = usize::from(left == 0);
                let reach = if left > 1 { 2 * left - 3 } else { 1 };
                self.slant = Some(slant);
                self.arms = self.parents.len() as isize + slant as isize - 2;
                let cell = if slant == 0 {
                    self.width.saturating_sub(reach)
                } else {
                    self.width
                };
                self.width += 2 * slant;
                cell
            }
            _ if self.arms > 0 && self.width >= 2 && self.cells[self.width - 2] == Some(to) => {
                // The last arm runs into its neighbour.
                self.arms = -1;
                self.width - 2
            }
            _ => {
                self.width += 2;
                self.width - 2
            }
        };
        self.cells[cell] = Some(to);
    }

    fn settled(&self) -> bool {
        self.cells
            .iter()
            .enumerate()
            .all(|(n, c)| c.is_none_or(|c| c == n / 2))
    }

    fn after_commit(&self) -> Step {
        if self.settled() {
            Step::Done
        } else {
            Step::Shift
        }
    }

    /// Rows are left before the next commit may start.
    pub(crate) fn is_done(&self) -> bool {
        self.step == Step::Done
    }

    fn pad(&self, mut row: String) -> String {
        let len = crate::pretty::width(&row);
        row.push_str(&" ".repeat(self.width.saturating_sub(len)));
        row
    }

    /// The next row, and whether it is the one of the commit itself.
    /// `mark`: what stands for the commit.
    pub(crate) fn row(&mut self, mark: char) -> (String, bool) {
        match self.step {
            Step::Done => {
                let mut row = String::new();
                for ink in &self.below_ink {
                    self.draw(&mut row, '|', Some(ink));
                    row.push(' ');
                }
                (self.pad(row), false)
            }
            Step::Start => {
                self.step = self.commit_step();
                (self.pad("...".into()), false)
            }
            Step::Lead => {
                let mut row = String::new();
                for lane in 0..self.above.len() {
                    let own = lane == self.lane;
                    if own {
                        row.push(' ');
                    }
                    self.draw(
                        &mut row,
                        if own { '\\' } else { '|' },
                        self.above_ink.get(lane),
                    );
                    row.push(' ');
                }
                self.step = Step::Commit;
                self.prior.after_arms = false;
                self.prior.after_shift = false;
                (self.pad(row), false)
            }
            Step::Widen(n) => {
                let row = self.widen_row(n);
                self.step = if n + 1 < self.room_rows() {
                    Step::Widen(n + 1)
                } else {
                    Step::Commit
                };
                self.prior.after_arms = false;
                self.prior.after_shift = false;
                (self.pad(row), false)
            }
            Step::Commit => {
                let row = self.commit_row(mark);
                self.prior.after_arms = false;
                self.prior.after_shift = false;
                self.step = if self.parents.len() > 1 {
                    Step::Arms
                } else {
                    self.after_commit()
                };
                (self.pad(row), true)
            }
            Step::Arms => {
                let row = self.arms_row();
                self.step = self.after_commit();
                self.prior.after_arms = true;
                self.prior.after_shift = false;
                (self.pad(row), false)
            }
            Step::Shift => {
                let row = self.shift_row();
                if self.settled() {
                    self.step = Step::Done;
                }
                self.prior.after_arms = false;
                self.prior.after_shift = true;
                (self.pad(row), false)
            }
        }
    }

    /// A row for text that stands before or after the commit.
    pub(crate) fn padding(&mut self, mark: char) -> String {
        if self.step != Step::Commit {
            return self.row(mark).0;
        }
        let mut row = String::new();
        for n in 0..self.above.len() {
            self.draw(&mut row, '|', self.above_ink.get(n));
            let gap = if n == self.lane && self.parents.len() > 2 {
                (self.parents.len() - 2) * 2
            } else {
                1
            };
            row.push_str(&" ".repeat(gap));
        }
        self.prior.after_arms = false;
        self.prior.after_shift = false;
        self.pad(row)
    }

    fn widen_row(&self, n: usize) -> String {
        let mut row = String::new();
        for lane in 0..self.above.len() {
            let ink = self.above_ink.get(lane);
            if lane == self.lane {
                self.draw(&mut row, '|', ink);
                row.push_str(&" ".repeat(n));
            } else if lane > self.lane
                && (n > 0 || (self.prior.after_arms && self.prior.lane < lane))
            {
                self.draw(&mut row, '\\', ink);
            } else {
                self.draw(&mut row, '|', ink);
            }
            row.push(' ');
        }
        row
    }

    fn commit_row(&mut self, mark: char) -> String {
        let lanes = self.above.len().max(self.lane + 1);
        let mut row = String::new();
        for lane in 0..lanes {
            let passed = lane > self.lane;
            let ink = self.above_ink.get(lane);
            if lane == self.lane {
                if self.roots > 0 && !self.flat {
                    let gap = (self.roots - usize::from(self.cascade)) % 4 * 2;
                    row.push_str(&" ".repeat(gap));
                    self.width += gap;
                }
                row.push(mark);
                if self.parents.len() > 2 {
                    // The arms of an octopus, up to its last one.
                    let dashes = self.parents.len() + self.slant.unwrap_or(1) - 3;
                    for n in 0..dashes {
                        let to = self.cells.get((self.lane + n + 2) * 2).copied().flatten();
                        let ink = to.and_then(|to| self.below_ink.get(to));
                        self.draw(&mut row, '-', ink);
                        self.draw(&mut row, if n + 1 == dashes { '.' } else { '-' }, ink);
                    }
                }
            } else if passed && self.arms > 1 {
                self.draw(&mut row, '\\', ink);
            } else if passed && self.arms == 1 {
                let leaning =
                    self.prior.after_arms && self.prior.arms > 0 && self.prior.lane < lane;
                self.draw(&mut row, if leaning { '\\' } else { '|' }, ink);
            } else if self.prior.after_shift
                && self.old_cells.get(2 * lane + 1).copied().flatten() == Some(lane)
                && self
                    .cells
                    .get(2 * lane)
                    .copied()
                    .flatten()
                    .is_some_and(|c| c < lane)
            {
                self.draw(&mut row, '/', ink);
            } else {
                self.draw(&mut row, '|', ink);
            }
            row.push(' ');
        }
        row
    }

    fn arms_row(&self) -> String {
        const ARMS: [char; 3] = ['/', '|', '\\'];
        let lanes = self.above.len().max(self.lane + 1);
        let first = self.parents.first();
        let mut row = String::new();
        let mut reached: Option<&usize> = None;
        for lane in 0..lanes {
            let ink = self.above_ink.get(lane);
            if lane == self.lane {
                let mut arm = self.slant.unwrap_or(1);
                for n in 0..self.parents.len() {
                    let to = self.below.iter().position(|o| *o == self.parents[n]);
                    self.draw(
                        &mut row,
                        ARMS[arm],
                        to.and_then(|to| self.below_ink.get(to)),
                    );
                    if arm == 2 {
                        if self.arms > 0 || n + 1 < self.parents.len() {
                            row.push(' ');
                        }
                    } else {
                        arm += 1;
                    }
                }
                if self.arms == 0 {
                    row.push(' ');
                }
            } else if lane > self.lane {
                self.draw(&mut row, if self.arms > 0 { '\\' } else { '|' }, ink);
                row.push(' ');
            } else {
                self.draw(&mut row, '|', ink);
                if self.slant != Some(0) || lane + 1 != self.lane {
                    self.draw(&mut row, if reached.is_some() { '_' } else { ' ' }, reached);
                }
            }
            if self.above.get(lane) == first {
                reached = ink.or(Some(&usize::MAX));
            }
        }
        row
    }

    /// Move each line one step towards its lane.
    fn shift_row(&mut self) -> String {
        let size = self.cells.len();
        self.old_cells = std::mem::replace(&mut self.cells, vec![None; size]);
        // Only one line at a time runs along several lanes.
        let mut long: Option<(usize, usize)> = None;
        for at in 0..size {
            let Some(to) = self.old_cells[at] else {
                continue;
            };
            if to * 2 == at {
                self.cells[at] = Some(to);
                continue;
            }
            let steps = match self.cells[at - 1] {
                None => 1,
                Some(other) if other == to => continue,
                Some(_) => 2,
            };
            self.cells[at - steps] = Some(to);
            if long.is_none() {
                long = Some((at + 1 - steps, to));
                for cell in (to * 2 + 3..at.saturating_sub(2)).step_by(2) {
                    self.cells[cell] = Some(to);
                }
            }
        }
        self.old_cells = self.cells.clone();
        if self.cells.last() == Some(&None) {
            self.cells.pop();
        }
        let mut row = String::new();
        let mut ran = false;
        for at in 0..self.cells.len() {
            match (self.cells[at], long) {
                (None, _) => row.push(' '),
                (Some(to), _) if to * 2 == at => self.draw(&mut row, '|', self.below_ink.get(to)),
                (Some(to), Some((edge, target))) if to == target && at + 1 != edge => {
                    // It has arrived here only where its next step starts.
                    if at != to * 2 + 3 {
                        self.cells[at] = None;
                    }
                    ran = true;
                    self.draw(&mut row, '_', self.below_ink.get(target));
                }
                (Some(to), long) => {
                    if ran && long.is_some_and(|(edge, _)| at < edge) {
                        self.cells[at] = None;
                    }
                    self.draw(&mut row, '/', self.below_ink.get(to));
                }
            }
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> Oid {
        Oid([n; 20])
    }

    fn draw(commits: &[(u8, &[u8])]) -> String {
        let mut graph = Graph::default();
        let mut out = String::new();
        for (oid, parents) in commits {
            let parents: Vec<Oid> = parents.iter().map(|p| id(*p)).collect();
            graph.next_commit(id(*oid), &parents, false, &[]);
            loop {
                let (row, own) = graph.row('*');
                out.push_str(&row);
                if own {
                    out.push_str(&oid.to_string());
                }
                out = out.trim_end().to_string() + "\n";
                if graph.is_done() {
                    break;
                }
            }
        }
        out
    }

    #[test]
    fn a_merge() {
        assert_eq!(
            draw(&[(5, &[3, 4]), (4, &[2]), (3, &[2]), (2, &[1]), (1, &[])]),
            "*   5\n|\\\n| * 4\n* | 3\n|/\n* 2\n* 1\n"
        );
    }

    #[test]
    fn a_merge_leaning_left() {
        // The first parent already has a lane to the left.
        assert_eq!(
            draw(&[(9, &[1, 8]), (8, &[1, 2]), (2, &[1]), (1, &[])]),
            "*   9\n|\\\n| * 8\n|/|\n| * 2\n|/\n* 1\n"
        );
    }
}
