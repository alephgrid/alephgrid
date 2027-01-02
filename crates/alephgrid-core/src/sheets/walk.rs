//! What is behind the formulas of a workbook, found in one walk.
//!
//! The walk goes from a formula to the cells it reads, and comes back with what it found there. Each formula
//! is visited once, whatever the order of rows and however long a chain is, and what was found is kept: the
//! next question goes on from there. Up to [`MOST`] cells are looked for at the same time, each with a bit of
//! its own, so that many data tables with different input cells share one walk.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::trace::{Block, Formulas};

/// Sheet, row and column, from 1.
pub(super) type Place = (u32, i32, i32);

/// Cells one walk looks for.
pub(super) const MOST: usize = 62;
const ALL: u64 = (1 << MOST) - 1;
/// In [`Marks::wrong`]: a formula that works out a reference while it runs is on the way.
pub(super) const REACHES: u64 = 1 << 63;
/// In [`Marks::sure`]: not finished yet.
const OPEN: u64 = 1 << 63;
/// Formulas of a column in a range that are looked at one by one.
const FEW: usize = 8;

/// What is known of a cell, with a bit for each cell that is looked for.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Marks {
    /// It depends on this cell.
    pub sure: u64,
    /// It may: a reference that is worked out while the formula runs can lead there.
    pub maybe: u64,
    /// A copy of the sheets with another value in this cell shows a wrong number here.
    pub wrong: u64,
    /// It may show one.
    pub doubt: u64,
}

impl Marks {
    fn join(self, o: Marks) -> Marks {
        Marks { sure: self.sure | o.sure, maybe: self.maybe | o.maybe, wrong: self.wrong | o.wrong, doubt: self.doubt | o.doubt }
    }
}

/// The cells that go into the fixed part of a formula over Tables, and the ones left to the sheet engine.
#[derive(Debug, Default)]
pub(super) struct Parts {
    pub fixed: Vec<Block>,
    pub left: Vec<Block>,
    /// It works out a reference while it runs.
    pub computed: bool,
    /// Such a reference went into the fixed part.
    pub unknown: bool,
}

/// Cells with fixed values that do not say where they come from: results of a data table, or a pivot.
pub(super) struct Fixed {
    pub area: Block,
    /// Formulas that are worked out with values of their own in the cells `own`.
    pub under: Vec<Block>,
    pub own: Vec<Place>,
    /// Everything else it goes by.
    pub reads: Vec<Block>,
}

/// What a walk goes over. A node is a formula, by its place among all, or after them one of `fixed`.
pub(super) struct Ground<'a> {
    pub formulas: &'a Formulas,
    /// What a formula over Tables reads, instead of what its cell holds.
    pub parts: &'a dyn Fn(usize) -> Option<&'a Parts>,
    pub computed: &'a HashSet<usize>,
    pub fixed: &'a [Fixed],
}

impl<'a> Ground<'a> {
    /// What a node reads: what the sheet engine follows, and what it does not.
    pub(super) fn blocks(&self, node: usize) -> [&'a [Block]; 2] {
        match node.checked_sub(self.formulas.reads.len()) {
            Some(k) => [&self.fixed[k].under, &self.fixed[k].reads],
            None => match (self.parts)(node) {
                Some(p) => [&p.left, &p.fixed],
                None => [&self.formulas.reads[node].1, &[]],
            },
        }
    }
}

/// How far a node was looked through: the block, and the column with formulas in it.
#[derive(Default)]
struct At {
    block: usize,
    column: usize,
}

pub(super) struct Walk {
    /// How many formulas there are.
    formulas: usize,
    /// The cells that are looked for.
    watch: HashMap<(u32, i32), BTreeMap<i32, u64>>,
    watched: u64,
    seen: Vec<bool>,
    marks: Vec<Marks>,
    /// For columns that ranges read: the next formula that may not have been visited.
    next: HashMap<(u32, i32), Vec<u32>>,
    /// The marks of such a column, joined in pairs up to the whole column.
    trees: HashMap<(u32, i32), Vec<Marks>>,
    /// See [`Walk::anywhere`].
    anywhere: Option<u64>,
}

impl Walk {
    pub(super) fn new(g: &Ground) -> Walk {
        let formulas = g.formulas.reads.len();
        let nodes = formulas + g.fixed.len();
        Walk {
            formulas,
            watch: HashMap::new(),
            watched: 0,
            seen: vec![false; nodes],
            marks: vec![Marks { sure: OPEN, ..Default::default() }; nodes],
            next: HashMap::new(),
            trees: HashMap::new(),
            anywhere: None,
        }
    }

    /// Look for this cell, as the one with this number. Before the walk begins.
    pub(super) fn look_for(&mut self, (sheet, row, column): Place, number: usize) {
        *self.watch.entry((sheet, column)).or_default().entry(row).or_default() |= 1 << number;
        self.watched |= 1 << number;
    }

    /// The bit of a cell, 0 when it is not looked for.
    pub(super) fn bit(&self, (sheet, row, column): Place) -> u64 {
        self.watch.get(&(sheet, column)).and_then(|rows| rows.get(&row)).copied().unwrap_or(0)
    }

    /// What is behind these cells.
    pub(super) fn reach(&mut self, g: &Ground, b: &Block) -> Marks {
        let mut at = At::default();
        while let Some(node) = self.below(g, [std::slice::from_ref(b), &[]], &mut at) {
            self.visit(g, node);
        }
        self.look(g, b)
    }

    /// What is known of a node that was visited.
    pub(super) fn marks(&self, node: usize) -> Marks {
        self.marks[node]
    }

    pub(super) fn visit(&mut self, g: &Ground, root: usize) {
        if std::mem::replace(&mut self.seen[root], true) {
            return;
        }
        let (mut order, mut circle) = (Vec::new(), false);
        let mut path = vec![(root, At::default())];
        while let Some((node, at)) = path.last_mut() {
            let node = *node;
            if let Some(next) = self.below(g, g.blocks(node), at) {
                self.seen[next] = true;
                path.push((next, At::default()));
                continue;
            }
            // Everything it reads is finished, but for what reads it in turn.
            path.pop();
            let (marks, open) = self.work_out(g, node);
            circle |= open;
            self.keep(g, node, marks);
            order.push(node);
        }
        // Formulas in a circle learn from each other until nothing is new. Marks are only ever added.
        while circle {
            circle = false;
            for node in &order {
                let (marks, _) = self.work_out(g, *node);
                if marks != self.marks[*node] {
                    self.keep(g, *node, marks);
                    circle = true;
                }
            }
        }
    }

    /// The next node in these blocks that was not visited.
    fn below(&mut self, g: &Ground, blocks: [&[Block]; 2], at: &mut At) -> Option<usize> {
        while let Some(b) = blocks[0].iter().chain(blocks[1]).nth(at.block) {
            if at.column == 0 {
                if let Some(k) = (0..g.fixed.len()).find(|k| !self.seen[self.formulas + k] && g.fixed[*k].area.meets(b)) {
                    return Some(self.formulas + k);
                }
            }
            while let Some(column) = g.formulas.columns_of(b).get(at.column) {
                if let Some(node) = self.unseen(g.formulas, b, *column) {
                    return Some(node);
                }
                at.column += 1;
            }
            *at = At { block: at.block + 1, column: 0 };
        }
        None
    }

    fn unseen(&mut self, f: &Formulas, b: &Block, column: i32) -> Option<usize> {
        let (rows, from, to) = f.rows_of(b, column);
        if to - from <= FEW {
            return rows[from..to].iter().map(|(_, node)| *node).find(|node| !self.seen[*node]);
        }
        let next = self.next.entry((b.sheet, column)).or_insert_with(|| (0..=rows.len() as u32).collect());
        let mut at = from;
        loop {
            // To the first that may be new, and shorten the way for the next time.
            while next[at] as usize != at {
                next[at] = next[next[at] as usize];
                at = next[at] as usize;
            }
            if at >= to {
                return None;
            }
            if !self.seen[rows[at].1] {
                return Some(rows[at].1);
            }
            next[at] = at as u32 + 1;
        }
    }

    /// What is known of the cells of a block, when everything in it was visited.
    fn look(&mut self, g: &Ground, b: &Block) -> Marks {
        let mut out = Marks { sure: self.watched_in(b), ..Default::default() };
        for (k, x) in g.fixed.iter().enumerate() {
            if x.area.meets(b) {
                out = out.join(self.marks[self.formulas + k]);
            }
        }
        for column in g.formulas.columns_of(b) {
            let (rows, from, to) = g.formulas.rows_of(b, *column);
            if to - from <= FEW {
                out = rows[from..to].iter().fold(out, |m, (_, node)| m.join(self.marks[*node]));
                continue;
            }
            let marks = &self.marks;
            let tree = self.trees.entry((b.sheet, *column)).or_insert_with(|| {
                let mut tree = vec![Marks::default(); rows.len()];
                tree.extend(rows.iter().map(|(_, node)| marks[*node]));
                (1..rows.len()).rev().for_each(|i| tree[i] = tree[2 * i].join(tree[2 * i + 1]));
                tree
            });
            let (mut from, mut to) = (from + rows.len(), to + rows.len());
            while from < to {
                if from % 2 == 1 {
                    out = out.join(tree[from]);
                    from += 1;
                }
                if to % 2 == 1 {
                    to -= 1;
                    out = out.join(tree[to]);
                }
                (from, to) = (from / 2, to / 2);
            }
        }
        out
    }

    fn watched_in(&self, b: &Block) -> u64 {
        let mut out = 0;
        let mut add = |rows: &BTreeMap<i32, u64>| {
            for (_, bits) in rows.range(b.r0..=b.r1) {
                if out == self.watched {
                    break;
                }
                out |= bits;
            }
        };
        if ((b.c1 - b.c0) as usize) < self.watch.len() {
            (b.c0..=b.c1).filter_map(|c| self.watch.get(&(b.sheet, c))).for_each(&mut add);
        } else {
            self.watch.iter().filter(|((s, c), _)| *s == b.sheet && *c >= b.c0 && *c <= b.c1).for_each(|(_, rows)| add(rows));
        }
        out
    }

    /// What goes into the fixed part of a formula over Tables that was visited.
    pub(super) fn fixed_part(&mut self, g: &Ground, node: usize) -> Marks {
        let Some(parts) = (g.parts)(node) else { return Marks::default() };
        let mut out = parts.fixed.iter().fold(Marks::default(), |m, b| m.join(self.look(g, b)));
        if parts.unknown {
            out.maybe = ALL;
        }
        out
    }

    /// The marks of a node, from those of what it reads, and whether some of that is not finished.
    fn work_out(&mut self, g: &Ground, node: usize) -> (Marks, bool) {
        let mut left = g.blocks(node)[0].iter().fold(Marks::default(), |m, b| m.join(self.look(g, b)));
        let of_fixed = node.checked_sub(self.formulas).map(|k| &g.fixed[k]);
        let mut fixed = match of_fixed {
            Some(x) => x.reads.iter().fold(Marks::default(), |m, b| m.join(self.look(g, b))),
            None => self.fixed_part(g, node),
        };
        let open = (left.sure | fixed.sure) & OPEN != 0;
        left.sure &= !OPEN;
        fixed.sure &= !OPEN;
        if let Some(x) = of_fixed {
            // It tries values of its own in its input cells, whatever is in them.
            let own = x.own.iter().fold(0, |bits, c| bits | self.bit(*c));
            let (sure, maybe) = (left.sure & !own | fixed.sure, left.maybe & !own | fixed.maybe);
            return (Marks { sure, maybe, wrong: sure, doubt: maybe }, open);
        }
        let mut out = Marks { sure: left.sure | fixed.sure, maybe: left.maybe | fixed.maybe, wrong: left.wrong | fixed.sure, doubt: left.doubt | fixed.maybe };
        if g.computed.contains(&node) {
            out.maybe = ALL;
            out.wrong |= REACHES;
        }
        (out, open)
    }

    fn keep(&mut self, g: &Ground, node: usize, marks: Marks) {
        self.marks[node] = marks;
        let Some(((sheet, row, column), _)) = g.formulas.reads.get(node) else { return };
        let Some(tree) = self.trees.get_mut(&(*sheet, *column)) else { return };
        let (_, at, _) = g.formulas.rows_of(&Block { sheet: *sheet, r0: *row, c0: *column, r1: *row, c1: *column }, *column);
        let mut i = tree.len() / 2 + at;
        tree[i] = marks;
        while i > 1 {
            i /= 2;
            let new = tree[2 * i].join(tree[2 * i + 1]);
            if new == tree[i] {
                break;
            }
            tree[i] = new;
        }
    }

    /// The cells on which some fixed value of the workbook depends, or may: a reference that is worked out can
    /// lead to any of them. `slots` are the formulas over Tables.
    pub(super) fn anywhere(&mut self, g: &Ground, slots: impl Iterator<Item = usize>) -> u64 {
        if let Some(known) = self.anywhere {
            return known;
        }
        let mut out = 0;
        for node in slots {
            self.visit(g, node);
            let m = self.fixed_part(g, node);
            out |= m.sure | m.maybe;
        }
        for node in self.formulas..self.marks.len() {
            self.visit(g, node);
            out |= self.marks[node].sure | self.marks[node].maybe;
        }
        self.anywhere = Some(out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn cells(r0: i32, c0: i32, r1: i32, c1: i32) -> Block {
        Block { sheet: 0, r0, c0, r1, c1 }
    }

    /// For formulas laid out at random, with circles, ranges and fixed values: the walk finds what
    /// following every reference until nothing is new finds, whatever is asked for first.
    #[test]
    fn a_walk_finds_what_following_every_reference_finds() {
        let mut n = 7u32;
        let mut pick = |below: i32| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((n >> 8) % below as u32) as i32
        };
        for round in 0..200 {
            let size = 30;
            let block = |pick: &mut dyn FnMut(i32) -> i32| {
                let (r, c) = (1 + pick(size), 1 + pick(4));
                let (down, right) = match pick(4) { 0 => (pick(size), 0), 1 => (pick(3), pick(3)), _ => (0, 0) };
                cells(r, c, r + down, c + right)
            };
            let mut reads = Vec::new();
            for row in 1..=size {
                for column in 1..=4 {
                    if pick(4) > 0 && !(column == 4 && row > 25) {
                        reads.push(((0, row, column), (0..pick(3)).map(|_| block(&mut pick)).collect::<Vec<_>>()));
                    }
                }
            }
            let computed: HashSet<usize> = (0..reads.len()).filter(|_| pick(25) == 0).collect();
            let parts: HashMap<usize, Parts> = (0..reads.len()).filter(|_| pick(6) == 0).collect::<Vec<_>>().into_iter()
                .map(|i| (i, Parts { fixed: vec![block(&mut pick)], left: vec![block(&mut pick)], ..Default::default() })).collect();
            let fixed = [Fixed { area: cells(26, 4, 28, 4), under: vec![block(&mut pick)], own: vec![(0, 2, 1)], reads: vec![block(&mut pick)] }];
            let f = Formulas::from_reads(reads, computed.iter().copied().collect());
            let of = |i: usize| parts.get(&i);
            let g = Ground { formulas: &f, parts: &of, computed: &computed, fixed: &fixed };
            let sought = [(0, 2, 1), (0, 5, 2), (0, 27, 3)];
            let bits = |b: &Block| sought.iter().enumerate().filter(|(_, c)| cells(c.1, c.2, c.1, c.2).meets(b)).fold(0u64, |m, (i, _)| m | 1 << i);

            // Every reference again and again until nothing is new.
            let nodes = f.reads.len() + 1;
            let mut right = vec![Marks::default(); nodes];
            loop {
                let look = |right: &[Marks], blocks: &[Block]| {
                    let mut m = Marks::default();
                    for b in blocks {
                        m.sure |= bits(b);
                        for (i, known) in right.iter().enumerate() {
                            let here = f.reads.get(i).map_or(fixed[0].area, |((_, r, c), _)| cells(*r, *c, *r, *c));
                            if here.meets(b) {
                                m = m.join(*known);
                            }
                        }
                    }
                    m
                };
                let new: Vec<Marks> = (0..nodes).map(|i| {
                    let [left, other] = g.blocks(i).map(|b| look(&right, b));
                    if i == nodes - 1 {
                        let (sure, maybe) = (left.sure & !1 | other.sure, left.maybe & !1 | other.maybe);
                        return Marks { sure, maybe, wrong: sure, doubt: maybe };
                    }
                    let mut m = Marks { sure: left.sure | other.sure, maybe: left.maybe | other.maybe, wrong: left.wrong | other.sure, doubt: left.doubt | other.maybe };
                    if computed.contains(&i) {
                        m.maybe = ALL;
                        m.wrong |= REACHES;
                    }
                    m
                }).collect();
                if new == right {
                    break;
                }
                right = new;
            }
            let mut walk = Walk::new(&g);
            sought.iter().enumerate().for_each(|(i, c)| walk.look_for(*c, i));
            for _ in 0..nodes {
                let i = pick(nodes as i32) as usize;
                walk.visit(&g, i);
                assert_eq!(walk.marks(i), right[i], "round {round}, node {i}");
            }
            for (i, known) in right.iter().enumerate() {
                walk.visit(&g, i);
                assert_eq!(walk.marks(i), *known, "round {round}, node {i}, at the end");
            }
        }
    }

    /// A chain of 200,000 formulas from the bottom to the top, and one that goes to and fro between two columns.
    #[test]
    fn a_long_chain_is_one_walk() {
        let size = 100_000;
        let mut reads = Vec::new();
        for row in 1..=size {
            reads.push(((0, row, 1), vec![cells(row, 2, row, 2)]));
            reads.push(((0, row, 2), vec![cells(row + 1, 1, row + 1, 1)]));
        }
        let f = Formulas::from_reads(reads, Vec::new());
        let none = |_: usize| None;
        let computed = HashSet::new();
        let g = Ground { formulas: &f, parts: &none, computed: &computed, fixed: &[] };
        let mut walk = Walk::new(&g);
        walk.look_for((0, size + 1, 1), 0);
        assert_eq!(walk.reach(&g, &cells(1, 1, 1, 1)).sure, 1);
    }
}
