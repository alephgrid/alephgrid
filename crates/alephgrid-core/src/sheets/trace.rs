//! What a formula of an ordinary cell reads, and which formulas read a cell: for the cells that
//! wait together with the ones they read, and for tracing (`Reader::sheet_trace`).
//!
//! Read from the parsed formulas the sheet engine holds. References worked out while a formula
//! runs (`INDIRECT`, `OFFSET`) are not seen.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use ironcalc::base::expressions::parser::Node;
use ironcalc::base::expressions::token::TokenType;
use ironcalc::base::types::{Cell, SheetState};

use super::links::{slot_of, tokens, Covered};
use super::walk::{Fixed, Ground, Parts, Walk};
use super::{CellArea, Sheets};

/// Formulas looked at, at most, for one answer, on the visible sheets. As many again on hidden ones:
/// those take nothing from what a workbook could do before they were looked at.
const MAX_FORMULAS: usize = 300_000;
#[cfg(test)]
thread_local! {
    /// A lower [`MAX_FORMULAS`] on this thread, for tests that go past it.
    pub(crate) static MOST_FORMULAS: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_FORMULAS) };
}
fn max_formulas() -> usize {
    #[cfg(test)]
    return MOST_FORMULAS.with(std::cell::Cell::get);
    #[cfg(not(test))]
    MAX_FORMULAS
}
/// Times the formulas are gone through while waiting spreads. A chain that runs down or to the
/// right needs one.
const MAX_ROUNDS: usize = 40;

/// Cells a formula reads, from 1, both ends in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Block {
    pub sheet: u32,
    pub r0: i32,
    pub c0: i32,
    pub r1: i32,
    pub c1: i32,
}

impl Block {
    /// An area, which counts from 0.
    pub(crate) fn of(sheet: u32, a: &CellArea) -> Block {
        Block { sheet, r0: a.row as i32 + 1, c0: a.column as i32 + 1, r1: (a.row + a.rows) as i32, c1: (a.column + a.columns) as i32 }
    }
    pub(crate) fn meets(&self, o: &Block) -> bool {
        self.sheet == o.sheet && self.r0 <= o.r1 && o.r0 <= self.r1 && self.c0 <= o.c1 && o.c0 <= self.c1
    }
}

/// A reference as the parser keeps it: a relative row or column is a distance from the cell.
#[derive(Clone, Copy)]
pub(super) struct Ref {
    sheet: u32,
    at: [(bool, i32); 4],
}

impl Ref {
    pub(super) fn from(&self, row: i32, column: i32) -> Block {
        let place = |(absolute, v): (bool, i32), here: i32| if absolute { v } else { v + here };
        let [r0, c0, r1, c1] = [place(self.at[0], row), place(self.at[1], column), place(self.at[2], row), place(self.at[3], column)];
        Block { sheet: self.sheet, r0: r0.min(r1), c0: c0.min(c1), r1: r0.max(r1), c1: c0.max(c1) }
    }
}

/// Whether a formula works out a reference while it runs.
pub(super) fn computes(formula: &str) -> bool {
    let upper = formula.to_uppercase();
    upper.contains("OFFSET(") || upper.contains("INDIRECT(")
}

/// Whether a formula gives another number each time it is worked out, whatever it reads.
pub(super) fn moves(formula: &str) -> bool {
    let upper = formula.to_uppercase();
    ["RAND(", "RANDBETWEEN(", "RANDARRAY("].iter().any(|f| upper.contains(f))
}

/// The references in a parsed formula, and the text behind the names it uses.
pub(super) fn collect(node: &Node, refs: &mut Vec<Ref>, names: &mut Vec<String>) {
    let both = |a: &Node, b: &Node, refs: &mut Vec<Ref>, names: &mut Vec<String>| {
        collect(a, refs, names);
        collect(b, refs, names);
    };
    match node {
        Node::ReferenceKind { sheet_index, absolute_row, absolute_column, row, column, .. } => {
            let (r, c) = ((*absolute_row, *row), (*absolute_column, *column));
            refs.push(Ref { sheet: *sheet_index, at: [r, c, r, c] });
        }
        Node::RangeKind { sheet_index, absolute_row1, absolute_column1, row1, column1, absolute_row2, absolute_column2, row2, column2, .. } => {
            refs.push(Ref { sheet: *sheet_index, at: [(*absolute_row1, *row1), (*absolute_column1, *column1), (*absolute_row2, *row2), (*absolute_column2, *column2)] });
        }
        Node::DefinedNameKind((_, _, text)) => names.push(text.clone()),
        Node::OpRangeKind { left, right } | Node::OpConcatenateKind { left, right } | Node::OpPowerKind { left, right } => both(left, right, refs, names),
        Node::OpSumKind { left, right, .. } | Node::OpProductKind { left, right, .. } | Node::CompareKind { left, right, .. } => both(left, right, refs, names),
        Node::UnaryKind { right, .. } => collect(right, refs, names),
        Node::ImplicitIntersection { child, .. } | Node::SpillRangeOperator { child } => collect(child, refs, names),
        Node::FunctionKind { args, .. } => args.iter().for_each(|a| collect(a, refs, names)),
        Node::NamedFunctionKind { name, args, .. } => {
            // A function that a defined name holds can read cells of its own.
            names.push(format!("={name}"));
            args.iter().for_each(|a| collect(a, refs, names));
        }
        Node::LambdaDefKind { body, .. } => collect(body, refs, names),
        Node::LambdaCallKind { lambda, args } => {
            collect(lambda, refs, names);
            args.iter().for_each(|a| collect(a, refs, names));
        }
        _ => {}
    }
}

/// Cells of every sheet, by column, so that a range is looked up quickly: those that wait, as a rule.
#[derive(Default)]
pub(super) struct Waiting(HashMap<(u32, i32), BTreeSet<i32>>);

impl Waiting {
    pub(super) fn add(&mut self, sheet: u32, row: i32, column: i32) -> bool {
        self.0.entry((sheet, column)).or_default().insert(row)
    }
    pub(super) fn has(&self, sheet: u32, row: i32, column: i32) -> bool {
        self.0.get(&(sheet, column)).is_some_and(|rows| rows.contains(&row))
    }
    fn cells(&self) -> impl Iterator<Item = (u32, i32, i32)> + '_ {
        self.0.iter().flat_map(|((sheet, column), rows)| rows.iter().map(|row| (*sheet, *row, *column)))
    }
    /// Add every cell of a block.
    pub(super) fn add_all(&mut self, b: &Block) {
        (b.r0..=b.r1).for_each(|r| (b.c0..=b.c1).for_each(|c| { self.add(b.sheet, r, c); }));
    }
    pub(super) fn any_in(&self, b: &Block) -> bool {
        let within = |rows: &BTreeSet<i32>| rows.range(b.r0..=b.r1).next().is_some();
        if ((b.c1 - b.c0) as usize) < self.0.len() {
            (b.c0..=b.c1).any(|c| self.0.get(&(b.sheet, c)).is_some_and(within))
        } else {
            self.0.iter().any(|((s, c), rows)| *s == b.sheet && *c >= b.c0 && *c <= b.c1 && within(rows))
        }
    }
}

/// The cells of a data table, from 1, as far as marks go by them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DataTableCells {
    /// The id of its sheet. The blocks do not name the sheet: its place can change.
    pub sheet: u32,
    /// Its results, which are plain values.
    pub results: Block,
    /// The cells whose formulas it works out.
    pub formulas: Block,
    /// The cells with the values it tries.
    pub values: Vec<Block>,
    /// The cells that take its values.
    pub inputs: Vec<(i32, i32)>,
    /// The results may be from an earlier state: the table takes too long to follow every change
    /// (`datatables.rs`), or the check of what an earlier version left failed (`mend.rs`).
    pub behind: bool,
}

impl DataTableCells {
    /// Everything the results come from, when the table is on the sheet with this place.
    pub(super) fn reads(&self, sheet: u32) -> Vec<Block> {
        std::iter::once(&self.formulas).chain(&self.values).map(|b| Block { sheet, ..*b }).collect()
    }
}

/// The formulas of the workbook by place, to follow what one reads.
pub(crate) struct Formulas {
    pub reads: Vec<((u32, i32, i32), Vec<Block>)>,
    /// Those that work out a reference while they run, by place in `reads`.
    pub computed: Vec<usize>,
    /// By sheet and column, the rows with their place in `reads`.
    at: HashMap<(u32, i32), Vec<(i32, usize)>>,
    /// The columns of each sheet that have formulas, in order.
    columns: HashMap<u32, Vec<i32>>,
    /// See [`Formulas::slots`].
    slots: std::cell::OnceCell<HashMap<usize, u32>>,
}

/// Goes from block to block and gives each formula once, however the blocks overlap.
#[derive(Default)]
pub(crate) struct Once(Covered);

impl Once {
    /// The formulas in these cells that were in no block before, by place in `Formulas::reads`.
    pub(crate) fn within(&mut self, f: &Formulas, b: &Block) -> Vec<usize> {
        let mut out = Vec::new();
        for column in f.columns_of(b) {
            for (r0, r1) in self.0.add(b.sheet, *column, b.r0, b.r1) {
                let (rows, from, to) = f.rows_of(&Block { r0, r1, ..*b }, *column);
                out.extend(rows[from..to].iter().map(|(_, i)| *i));
            }
        }
        out
    }
}

impl Formulas {
    /// `None` when there are too many formulas to follow.
    pub(crate) fn of(s: &Sheets) -> Option<Formulas> {
        let (reads, computed) = s.formulas()?;
        Some(Formulas::from_reads(reads, computed))
    }

    pub(super) fn from_reads(reads: Vec<((u32, i32, i32), Vec<Block>)>, computed: Vec<usize>) -> Formulas {
        let mut at: HashMap<(u32, i32), Vec<(i32, usize)>> = HashMap::new();
        for (i, ((sheet, row, column), _)) in reads.iter().enumerate() {
            at.entry((*sheet, *column)).or_default().push((*row, i));
        }
        // They come row by row, so this finds them in order.
        at.values_mut().for_each(|rows| rows.sort_unstable());
        let mut columns: HashMap<u32, Vec<i32>> = HashMap::new();
        at.keys().for_each(|(sheet, column)| columns.entry(*sheet).or_default().push(*column));
        columns.values_mut().for_each(|c| c.sort_unstable());
        Formulas { reads, computed, at, columns, slots: Default::default() }
    }

    /// The formulas that show a slot, by place in `reads`.
    pub(super) fn slots(&self, s: &Sheets) -> &HashMap<usize, u32> {
        self.slots.get_or_init(|| s.slot_formulas(self).into_iter().collect())
    }

    /// What the formula at this place in `reads` goes by that its cell does not name: what a formula over a
    /// Table leaves to the sheet engine is on a sheet of the engine's own. And whether it works out a reference
    /// while it runs.
    pub(crate) fn behind(&self, s: &Sheets, i: usize) -> (Vec<Block>, bool) {
        let (left, computed) = self.slots(s).get(&i).map_or_else(Default::default, |slot| s.blocks_behind(0, vec![s.held_content(*slot)]));
        (left, computed || self.computed.binary_search(&i).is_ok())
    }

    /// The columns of a block that have formulas anywhere.
    pub(super) fn columns_of(&self, b: &Block) -> &[i32] {
        let all = self.columns.get(&b.sheet).map_or(&[][..], Vec::as_slice);
        &all[all.partition_point(|c| *c < b.c0)..all.partition_point(|c| *c <= b.c1)]
    }

    /// The formulas of a column, and the first and the end of those in the rows of a block.
    pub(super) fn rows_of(&self, b: &Block, column: i32) -> (&[(i32, usize)], usize, usize) {
        let rows = self.at.get(&(b.sheet, column)).map_or(&[][..], Vec::as_slice);
        (rows, rows.partition_point(|(r, _)| *r < b.r0), rows.partition_point(|(r, _)| *r <= b.r1))
    }
}

impl Sheets {
    /// Every cell of the sheets, hidden ones included, that has a formula or is filled by one, with the cells
    /// it reads. `None` when there are too many.
    #[allow(clippy::type_complexity)]
    pub(crate) fn formula_reads(&self) -> Option<Vec<((u32, i32, i32), Vec<Block>)>> {
        self.formulas().map(|f| f.0)
    }

    /// [`Self::formula_reads`], and which of them work out a reference while they run, by place in the list.
    #[allow(clippy::type_complexity)]
    pub(super) fn formulas(&self) -> Option<(Vec<((u32, i32, i32), Vec<Block>)>, Vec<usize>)> {
        let model = self.model.as_ref()?.get_model();
        let (mut out, mut computed) = (Vec::new(), Vec::new());
        let mut parsed: HashMap<(u32, i32), (Vec<Ref>, Vec<Block>, bool)> = HashMap::new();
        let (mut looked, most) = ([0usize; 2], max_formulas());
        for (index, _) in self.calculated_sheets() {
            let Ok(ws) = model.workbook.worksheet(index) else { continue };
            let looked = &mut looked[usize::from(ws.state != SheetState::Visible)];
            for (row, column, cell) in ws.sheet_data.cells() {
                let reads = match &*cell {
                    Cell::CellFormula { f, .. } | Cell::ArrayFormula { f, .. } => {
                        let (refs, fixed, computes) = parsed.entry((index, *f)).or_insert_with(|| {
                            let (mut refs, mut names) = (Vec::new(), Vec::new());
                            if let Some((node, _)) = model.parsed_formulas.get(index as usize).and_then(|s| s.get(*f as usize)) {
                                collect(node, &mut refs, &mut names);
                                model.spans_read(node).iter().for_each(|n| collect(n, &mut refs, &mut names));
                            }
                            let (fixed, behind) = self.blocks_behind(index, names);
                            (refs, fixed, behind || ws.shared_formulas.get(*f as usize).is_some_and(|t| computes(t)))
                        });
                        if *computes {
                            computed.push(out.len());
                        }
                        refs.iter().map(|r| r.from(row, column)).chain(fixed.iter().copied()).collect()
                    }
                    Cell::SpillCell { a, .. } => vec![Block { sheet: index, r0: a.0, c0: a.1, r1: a.0, c1: a.1 }],
                    _ => continue,
                };
                *looked += 1;
                if *looked > most {
                    return None;
                }
                out.push(((index, row, column), reads));
            }
        }
        Some((out, computed))
    }

    /// The cells that these formulas written on sheet `on` name, also through defined names, and whether one
    /// works out a reference while it runs.
    pub(super) fn blocks_behind(&self, on: u32, mut formulas: Vec<String>) -> (Vec<Block>, bool) {
        let (mut out, mut computed) = (Vec::new(), false);
        let mut known = None;
        let mut seen: HashSet<(String, Option<u32>)> = HashSet::new();
        while let Some(formula) = formulas.pop() {
            computed |= computes(&formula);
            out.extend(self.blocks_of(on, &formula));
            for t in tokens(&formula) {
                let TokenType::Ident(name) = t else { continue };
                let names = known.get_or_insert_with(|| self.model.as_ref().map(|m| m.get_model().workbook.get_defined_names_with_scope()).unwrap_or_default());
                // The sheet's own first, then the workbook's.
                let called = |scope: Option<u32>| names.iter().find(|(n, s, _)| *s == scope && n.to_lowercase() == name.to_lowercase());
                if let Some((n, scope, behind)) = called(Some(on)).or_else(|| called(None)) {
                    if seen.insert((n.to_lowercase(), *scope)) {
                        formulas.push(behind.clone());
                    }
                }
            }
        }
        (out, computed)
    }

    /// The cells a formula written on sheet `on` names.
    pub(crate) fn blocks_of(&self, on: u32, formula: &str) -> Vec<Block> {
        // A reference to the same cells of several sheets is one block on each.
        let at = |sheet: &Option<String>| match sheet {
            Some(n) if n.contains(':') => self.model.as_ref().map(|m| m.get_model().sheets_meant(n)).unwrap_or_default(),
            Some(n) => self.calculated_sheet(n).map(|(i, _)| i).into_iter().collect(),
            None => vec![on],
        };
        tokens(formula)
            .into_iter()
            .flat_map(|t| {
                let (sheet, [r0, c0, r1, c1]) = match t {
                    TokenType::Reference { sheet, row, column, .. } => (sheet, [row, column, row, column]),
                    TokenType::Range { sheet, left, right } => {
                        (sheet, [left.row.min(right.row), left.column.min(right.column), left.row.max(right.row), left.column.max(right.column)])
                    }
                    _ => return Vec::new(),
                };
                at(&sheet).into_iter().map(|sheet| Block { sheet, r0, c0, r1, c1 }).collect()
            })
            .collect()
    }

    /// The cells of all sheets that wait for a result, or read one that does (from 1).
    pub(crate) fn waiting_cells(&self) -> &HashSet<(u32, i32, i32)> {
        self.waiting_cells.get_or_init(|| self.cells_behind(&self.waiting))
    }

    /// [`Self::waiting_cells`] when the file said that `slots` wait. The file is read first, and a change
    /// may store results and take their marks off the sheets before these are looked at: so both count.
    /// While such a change is open, the sheets are not looked at (`Shared::try_committed_sheets`).
    pub(crate) fn waiting_cells_with(&self, slots: &HashSet<u32>) -> Cow<'_, HashSet<(u32, i32, i32)>> {
        if slots.is_subset(&self.waiting) {
            return Cow::Borrowed(self.waiting_cells());
        }
        Cow::Owned(self.cells_behind(&self.waiting.union(slots).copied().collect()))
    }

    /// The cells (from 1) that show the results `slots`, and those that read one of them. Also the results of
    /// data tables that may be from an earlier state, and what is made from those.
    fn cells_behind(&self, slots: &HashSet<u32>) -> HashSet<(u32, i32, i32)> {
        let mut out = HashSet::new();
        let restless = self.read_through.restless(self);
        if slots.is_empty() && restless.is_empty() && !self.data_tables.iter().any(|t| t.behind) {
            return out;
        }
        let Some(m) = self.model.as_ref() else { return out };
        let mut waiting = Waiting::default();
        // Finding them walks every cell.
        let placed = if slots.is_empty() { Vec::new() } else { self.slot_cells() };
        for c in placed.iter().filter(|c| slots.contains(&c.slot)) {
            if let Some((sheet, _)) = self.calculated_sheet(&c.cell.sheet) {
                waiting.add(sheet, c.cell.row as i32, c.cell.column as i32);
            }
        }
        // By place in the workbook: hidden sheets count as well.
        let ids: Vec<u32> = if self.data_tables.is_empty() { Vec::new() } else { self.every_sheet().into_iter().map(|(id, _)| id).collect() };
        let (behind, mut others): (Vec<_>, Vec<_>) = self.data_tables.iter().filter_map(|t| {
            let sheet = ids.iter().position(|id| *id == t.sheet)? as u32;
            Some((t.behind, Block { sheet, ..t.results }, t.reads(sheet)))
        }).partition(|t| t.0);
        let Some(formulas) = Formulas::of(self) else {
            // Too many to tell which of them read a cell that waits: any may. A result over a Table waits for
            // a short time only. A data table is not followed in such a workbook, and would be behind again
            // with the next change: because of one, no formula is marked, only its own results are.
            behind.iter().map(|t| &t.1).chain(&restless).for_each(|results| waiting.add_all(results));
            let sheets = if slots.is_empty() { Vec::new() } else { self.calculated_sheets() };
            if !slots.is_empty() {
                others.iter().for_each(|(_, results, _)| waiting.add_all(results));
            }
            for (sheet, _) in sheets {
                let Ok(ws) = m.get_model().workbook.worksheet(sheet) else { continue };
                let formulas = ws.sheet_data.cells().filter(|(_, _, c)| matches!(**c, Cell::CellFormula { .. } | Cell::ArrayFormula { .. } | Cell::SpillCell { .. }));
                out.extend(formulas.filter(|(row, column, _)| waiting.has(sheet, *row, *column) || slot_of(&m.get_cell_content(sheet, *row, *column).unwrap_or_default()).is_none()).map(|(row, column, _)| (sheet, row, column)));
            }
            out.extend(waiting.cells());
            return out;
        };
        if !behind.is_empty() || !restless.is_empty() {
            let fixed: Vec<Fixed> = others.iter().map(|(_, results, reads)| Fixed { area: *results, under: Vec::new(), own: Vec::new(), reads: reads.clone() }).collect();
            out.extend(self.built_on(&formulas, &behind.iter().map(|t| t.1).chain(restless).collect::<Vec<_>>(), fixed));
        }
        for _ in 0..MAX_ROUNDS {
            if slots.is_empty() {
                break;
            }
            let mut spread = false;
            for ((sheet, row, column), reads) in &formulas.reads {
                if !waiting.has(*sheet, *row, *column) && reads.iter().any(|b| waiting.any_in(b)) {
                    // A cell a table answers by itself has its own word on this.
                    let content = if self.table_cells.is_empty() { String::new() } else { m.get_cell_content(*sheet, *row, *column).unwrap_or_default() };
                    spread |= slot_of(&content).is_none() && waiting.add(*sheet, *row, *column);
                }
            }
            // The results of a data table go by its formulas, though the cells do not say so.
            others.retain(|(_, results, reads)| {
                let reads = reads.iter().any(|b| waiting.any_in(b));
                if reads {
                    waiting.add_all(results);
                    spread = true;
                }
                !reads
            });
            if !spread {
                break;
            }
        }
        out.extend(waiting.cells());
        out
    }

    /// The cells `marked`, which may be from an earlier state, and every cell that is made from them. Unlike a
    /// result that waits, they may never be renewed: so this goes on through formulas over Tables and through
    /// pivots, which are worked out from what is there.
    fn built_on(&self, f: &Formulas, marked: &[Block], mut fixed: Vec<Fixed>) -> Vec<(u32, i32, i32)> {
        fixed.extend(self.read_through.pivots(self));
        let shown: HashMap<usize, u32> = self.slot_formulas(f).into_iter().collect();
        let used: HashSet<u32> = shown.values().copied().collect();
        let parts: HashMap<u32, Parts> = self.table_cells.iter().filter(|(slot, _)| used.contains(slot)).map(|(slot, formula)| {
            let mut left = self.parts(formula, "").fixed;
            left.extend(self.read_through.slots.get(slot).into_iter().flatten().copied());
            (*slot, Parts { left, ..Default::default() })
        }).collect();
        let parts = |i: usize| shown.get(&i).and_then(|slot| parts.get(slot));
        let ground = Ground { formulas: f, parts: &parts, computed: &HashSet::new(), fixed: &fixed };
        let mut walk = Walk::new(&ground);
        let cells = |b: &Block| { let b = *b; (b.r0..=b.r1).flat_map(move |r| (b.c0..=b.c1).map(move |c| (b.sheet, r, c))) };
        let mut out: Vec<(u32, i32, i32)> = marked.iter().flat_map(cells).collect();
        out.iter().for_each(|c| walk.look_for(*c, 0));
        for node in 0..f.reads.len() + fixed.len() {
            walk.visit(&ground, node);
            if walk.marks(node).sure != 0 {
                match f.reads.get(node) {
                    Some((place, _)) => out.push(*place),
                    None => out.extend(cells(&fixed[node - f.reads.len()].area)),
                }
            }
        }
        out
    }

    /// What the formula of a cell reads (from 1), a table cell's by the formula it shows.
    pub(crate) fn precedents(&self, index: u32, row: u32, column: u32) -> Result<Vec<Block>> {
        self.check_index(index)?;
        let m = self.model()?;
        let model = m.get_model();
        let (r, c) = (row as i32 + 1, column as i32 + 1);
        let cell = model.workbook.worksheet(index).map_err(|e| anyhow!(e))?.cell(r, c).map(|c| c.into_owned());
        let mut out = match cell {
            Some(Cell::CellFormula { f, .. } | Cell::ArrayFormula { f, .. }) => {
                let content = m.get_cell_content(index, r, c).unwrap_or_default();
                if slot_of(&content).is_some() {
                    self.blocks_of(index, &self.shown_input(index, content))
                } else {
                    let (mut refs, mut names) = (Vec::new(), Vec::new());
                    if let Some((node, _)) = model.parsed_formulas.get(index as usize).and_then(|s| s.get(f as usize)) {
                        collect(node, &mut refs, &mut names);
                        model.spans_read(node).iter().for_each(|n| collect(n, &mut refs, &mut names));
                    }
                    refs.iter().map(|x| x.from(r, c)).chain(self.blocks_behind(index, names).0).collect()
                }
            }
            Some(Cell::SpillCell { a, .. }) => vec![Block { sheet: index, r0: a.0, c0: a.1, r1: a.0, c1: a.1 }],
            _ => vec![],
        };
        let mut seen = HashSet::new();
        out.retain(|b| seen.insert(*b));
        Ok(out)
    }

    /// The formulas on the visible sheets that read any of these cells (from 1), up to `limit`, and whether there are
    /// more or too many to look through.
    pub(crate) fn dependents(&self, of: Block, limit: usize) -> (Vec<(u32, i32, i32)>, bool) {
        let Some(formulas) = self.formula_reads() else { return (vec![], true) };
        let mut out: Vec<(u32, i32, i32)> = formulas.into_iter().filter(|(_, reads)| reads.iter().any(|b| b.meets(&of))).map(|(at, _)| at).collect();
        // Formulas over Tables may read ordinary cells too.
        for c in self.slot_cells() {
            let (Some(formula), Some((sheet, _))) = (self.table_cells.get(&c.slot), self.visible_sheet(&c.cell.sheet)) else { continue };
            if self.blocks_of(sheet, formula).iter().any(|b| b.meets(&of)) {
                out.push((sheet, c.cell.row as i32, c.cell.column as i32));
            }
        }
        // A hidden sheet cannot be gone to.
        out.retain(|(sheet, ..)| self.name_of(*sheet).is_ok());
        out.sort_unstable();
        out.dedup();
        let more = out.len() > limit;
        out.truncate(limit);
        (out, more)
    }
}

/// Cells a trace found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TracePlace {
    pub sheet: u32,
    pub area: super::CellArea,
    /// The formula of the first of them, or its value.
    pub text: String,
}

/// What a cell reads and what reads it, one step each way.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetTrace {
    pub reads: Vec<TracePlace>,
    pub read_by: Vec<TracePlace>,
    /// Tables and columns of Tables it reads, as formulas write them.
    pub reads_tables: Vec<String>,
    /// Calculated columns that read it, as `table[column]`.
    pub read_by_tables: Vec<String>,
    /// More formulas read it than are listed.
    pub more: bool,
}

/// Most formulas listed that read a cell.
const MAX_READERS: usize = 1_000;

impl crate::Reader {
    /// What the cell at (`row`, `column`), from 0, reads and is read by.
    pub fn sheet_trace(&self, sheet: u32, row: u32, column: u32) -> Result<SheetTrace> {
        use crate::table_formula::{references, Reference};
        // Before the sheets are taken: this takes them too.
        let tables: Vec<(u32, String, u32, Vec<String>)> = self.sheet_tables(None)?.into_iter()
            .map(|t| { let shown = t.shown_columns().into_iter().map(str::to_string).collect(); (t.sheet, t.table, t.column, shown) }).collect();
        let home = tables.iter().find(|(on, _, start, columns)| *on == sheet && column >= *start && column < start + columns.len() as u32);
        let mut out = SheetTrace::default();
        let db = self.db();
        let s = self.sheets();
        let tables_in = |formula: &str, out: &mut SheetTrace| {
            for r in references(formula).unwrap_or_default() {
                match r {
                    Reference::Column { table, column, .. } => out.reads_tables.push(format!("{table}[{column}]")),
                    Reference::Table { table, .. } | Reference::Columns { table, .. } => out.reads_tables.push(table),
                    Reference::Own { column, .. } => out.reads_tables.push(format!("[{column}]")),
                    _ => {}
                }
            }
        };
        let blocks = match &home {
            Some((_, table, start, columns)) => {
                let name = &columns[(column - start) as usize];
                match db.formulas(table)?.into_iter().find(|(n, _)| n == name) {
                    Some((_, f)) if db.sheet_formulas(table)?.contains(name) => { tables_in(&f, &mut out); s.blocks_of(sheet, &f) }
                    _ => vec![],
                }
            }
            None => {
                if s.is_veiled(sheet, row as i32 + 1, column as i32 + 1) { bail!("the formula of this cell is hidden"); }
                let input = s.shown_input(sheet, s.model()?.get_cell_content(sheet, row as i32 + 1, column as i32 + 1).unwrap_or_default());
                if input.starts_with('=') { tables_in(&input, &mut out); }
                s.precedents(sheet, row, column)?
            }
        };
        let place = |b: &Block| {
            let (r, c) = (b.r0.max(1), b.c0.max(1));
            let text = s.shown_input(b.sheet, s.seen_content(b.sheet, r, c));
            TracePlace { sheet: b.sheet, area: super::CellArea { row: r as u32 - 1, column: c as u32 - 1, rows: (b.r1 - r + 1).max(1) as u32, columns: (b.c1 - c + 1).max(1) as u32 }, text: text.chars().take(200).collect() }
        };
        out.reads = blocks.iter().map(place).collect();
        let here = Block { sheet, r0: row as i32 + 1, c0: column as i32 + 1, r1: row as i32 + 1, c1: column as i32 + 1 };
        if home.is_none() {
            let (mut readers, more) = s.dependents(here, MAX_READERS);
            out.more = more;
            // That a hidden formula reads this cell is part of the formula.
            readers.retain(|(i, r, c)| !s.is_veiled(*i, *r, *c));
            // A formula filled down is one entry.
            readers.sort_unstable_by_key(|(s, r, c)| (*s, *c, *r));
            let mut runs: Vec<Block> = Vec::new();
            for (sheet, r, c) in readers {
                match runs.last_mut() {
                    Some(b) if b.sheet == sheet && b.c0 == c && b.r1 + 1 == r => b.r1 = r,
                    _ => runs.push(Block { sheet, r0: r, c0: c, r1: r, c1: c }),
                }
            }
            out.read_by = runs.iter().map(place).collect();
            for (on, table, ..) in &tables {
                let sheet_formulas = db.sheet_formulas(table)?;
                for (name, f) in db.formulas(table)?.into_iter().filter(|(n, _)| sheet_formulas.contains(n)) {
                    if s.blocks_of(*on, &f).iter().any(|b| b.meets(&here)) {
                        out.read_by_tables.push(format!("{table}[{name}]"));
                    }
                }
            }
        }
        out.reads_tables.sort();
        out.reads_tables.dedup();
        Ok(out)
    }
}
