//! Which results a copy of the sheets cannot tell for other values of a cell (#443).
//!
//! The What-if tools try values on a copy of the sheets ([`super::whatif::Trial`]). The sheet engine works the
//! copy out, and it knows no Table: what a formula takes from one stands in the formula's slot as a fixed
//! value, for the present cells. The results of a data table are fixed values as well. When such a value
//! depends on the cell that is tried, every number made from it is wrong in the copy. Here is decided whether a
//! result depends on a tried cell in that way.
//!
//! What a slot holds tells which cells went into its fixed part: those the formula names and the content of the
//! slot does not name any more. `$A$1*2+SUMIFS(big[x],big[k],$A$1)` is held as `$A$1*2+1000`: the second `$A$1` is in
//! the 1000. Nothing about the functions has to be known, and when the same formula is held otherwise (a
//! Table grew past a limit) the answer follows.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;

use anyhow::Result;

use super::trace::{computes, Block, DataTableCells, Formulas, Waiting};
use super::{column_name, Sheets, LINK_SHEET, SPILL_PREFIX};
use crate::formula_route::Places;
use crate::goalseek::CellPlace;
use crate::reads::Db;
use crate::table_formula::{references, CellRef, RangeForm, RangeRef, Reference};

/// Times the formulas are gone through, down and up in turn. A chain in either direction needs one.
const MAX_ROUNDS: usize = 40;

/// Why the copy cannot tell a result.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Why {
    /// The tried cell, as the message names it.
    by: String,
    what: What,
}

#[derive(Debug, Clone, PartialEq)]
enum What {
    /// The cell holds a formula over a Table.
    Table(String),
    /// The same, and nobody may know the formula.
    Hidden,
    /// The cell is a result of a data table.
    Result(String),
    TooMany,
    Computed,
}

impl Why {
    /// What `who` says when it refuses.
    pub(crate) fn refusal(&self, who: &str) -> String {
        let by = &self.by;
        let why = match &self.what {
            What::Table(cell) => format!("{cell} reads a Table, and its result depends on {by}."),
            What::Hidden => format!("A formula between {by} and the result reads a Table."),
            What::Result(cell) => format!("{cell} is a result of a data table, and it depends on {by}."),
            What::TooMany => format!("This workbook has too many formulas to tell whether the result depends on {by} through a Table."),
            What::Computed => format!("Alephgrid cannot tell whether the result depends on {by} through a Table, because a formula on the way uses INDIRECT or OFFSET."),
        };
        format!("{why} {who} cannot work that out for other values yet.")
    }

    /// What stands in the place of a number.
    pub(crate) fn note(&self) -> String {
        let why = match &self.what {
            What::Table(cell) => format!("{cell} reads a Table"),
            What::Hidden => "a formula on the way reads a Table".into(),
            What::Result(cell) => format!("{cell} is a result of a data table"),
            What::TooMany => "too many formulas to follow".into(),
            What::Computed => "a formula on the way uses INDIRECT or OFFSET".into(),
        };
        format!("not worked out: {why}")
    }
}

/// The cells that go into the fixed part of a slot, and the ones its content leaves to the sheet engine.
#[derive(Default)]
struct Parts {
    fixed: Vec<Block>,
    left: Vec<Block>,
    /// It works out a reference while it runs.
    computed: bool,
}

/// What a formula names, so that two texts of it can be compared.
#[derive(PartialEq)]
enum Named {
    Cells(Vec<Block>),
    Name(String),
}

/// Where values spread to from the tried cells.
struct Spread {
    moved: Waiting,
    /// Cells with a fixed value that should have moved.
    blind: Waiting,
    /// It came to rest.
    settled: bool,
}

/// What is needed to decide, as the workbook is now. The formulas are read once, and only when some fixed
/// part depends on a cell at all.
pub(crate) struct Judge {
    parts: HashMap<u32, Parts>,
    tables: Vec<DataTableCells>,
    formulas: OnceCell<Option<Rc<Formulas>>>,
    places: OnceCell<Slots>,
    /// For the cells tried before, without and with doubt: a report asks for each of its results.
    spreads: RefCell<HashMap<Asked, Rc<Spread>>>,
}

/// Tried cells (from 1), and whether computed references count.
type Asked = (Vec<(u32, i32, i32)>, bool);

/// The formulas that show a slot, by their place among all.
struct Slots {
    at: Vec<(usize, u32)>,
    by: HashMap<usize, u32>,
    /// All formulas that work out a reference while they run, those over Tables too.
    computed: HashSet<usize>,
}

impl Judge {
    pub(crate) fn of(db: &Db) -> Result<Judge> {
        let tables = crate::datatables::cells_of(db.conn)?;
        let slots: BTreeMap<u32, String> = {
            let s = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
            s.table_cells.iter().map(|(slot, f)| (*slot, f.clone())).collect()
        };
        let mut parts = HashMap::new();
        if !slots.is_empty() {
            let places = Places::load(db)?;
            let reads: Vec<(u32, crate::formula_route::Reads)> = slots.iter().map(|(slot, f)| (*slot, places.reads(f, None))).collect();
            let columns = Columns::of(db, reads.iter().flat_map(|(_, r)| r.tables.iter().cloned()))?;
            let mut through: HashMap<Vec<(String, Option<String>)>, Vec<Block>> = HashMap::new();
            for (slot, r) in &reads {
                let mut read = r.columns.clone();
                if r.addressed {
                    // Which rows an address shows can go by any column of the Table.
                    read.extend(r.tables.iter().map(|t| (t.clone(), None)));
                }
                read.sort_unstable();
                read.dedup();
                let of_tables = match through.get(&read) {
                    Some(b) => b.clone(),
                    None => {
                        let b = columns.cells(&read);
                        through.insert(read, b.clone());
                        b
                    }
                };
                let s = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
                let mut p = s.parts(&slots[slot], &s.held_content(*slot));
                p.fixed.extend(of_tables);
                parts.insert(*slot, p);
            }
        }
        Ok(Judge { parts, tables, formulas: OnceCell::new(), places: OnceCell::new(), spreads: Default::default() })
    }

    /// Use these formulas, read from the sheets as they are.
    pub(crate) fn with(self, formulas: Option<Rc<Formulas>>) -> Judge {
        let _ = self.formulas.set(formulas);
        self
    }

    /// Why one of `results` cannot be told for other values of the cells `tried`; `None` when all can.
    pub(crate) fn why(&self, s: &Sheets, tried: &[CellPlace], results: &[CellPlace]) -> Option<Why> {
        // Most workbooks end here, without a look at their formulas.
        if tried.is_empty() || self.parts.values().all(|p| p.fixed.is_empty()) && self.tables.iter().all(|t| self.only_inputs(s, t, tried)) {
            return None;
        }
        let judged = |n: usize| match self.formulas.get_or_init(|| Formulas::of(s).map(Rc::new)) {
            Some(f) => self.follow(s, f, &tried[..n], results),
            None => self.in_doubt(s, &tried[..n]).then_some(What::TooMany),
        };
        let mut what = judged(tried.len())?;
        // The cell to name is the one with which it begins: fewer cells never give more reasons.
        let (mut fine, mut not) = (0, tried.len());
        while not - fine > 1 {
            let middle = fine + (not - fine) / 2;
            match judged(middle) {
                Some(w) => (not, what) = (middle, w),
                None => fine = middle,
            }
        }
        let by = &tried[not - 1];
        let by = if results.iter().all(|r| r.sheet == by.sheet) { format!("{}{}", column_name(by.column), by.row + 1) } else { s.cell_name((by.sheet, by.row as i32 + 1, by.column as i32 + 1)) };
        Some(Why { by, what })
    }

    /// Whether the data table tries values in all these cells itself: its results do not go by what is in them.
    fn only_inputs(&self, s: &Sheets, t: &DataTableCells, tried: &[CellPlace]) -> bool {
        let Some(sheet) = s.place_of(t.sheet) else { return true };
        tried.iter().all(|c| c.sheet == sheet && t.inputs.contains(&(c.row as i32 + 1, c.column as i32 + 1)))
    }

    fn follow(&self, s: &Sheets, f: &Formulas, tried: &[CellPlace], results: &[CellPlace]) -> Option<What> {
        let slots = self.places.get_or_init(|| self.slots(s, f));
        let seeds: Vec<(u32, i32, i32)> = tried.iter().map(|c| (c.sheet, c.row as i32 + 1, c.column as i32 + 1)).collect();
        // To follow what the tried cells move goes through every formula. Most results have nothing behind
        // them that could be fixed.
        if !self.anything_fixed(s, f, slots, tried, results) {
            return None;
        }
        // First by what is known. Only then, what a computed reference may reach.
        for doubt in [false, true] {
            if doubt && slots.computed.is_empty() {
                break;
            }
            let spread = self.spread(s, f, slots, &seeds, doubt);
            if !spread.settled {
                return Some(What::TooMany);
            }
            if spread.blind.is_empty() {
                continue;
            }
            let mut queue: VecDeque<Block> = results.iter().map(|r| one((r.sheet, r.row as i32 + 1, r.column as i32 + 1))).collect();
            let mut blocks: HashSet<Block> = queue.iter().copied().collect();
            let mut followed: HashSet<usize> = HashSet::new();
            while let Some(b) = queue.pop_front() {
                if let Some(cell) = spread.blind.first_in(&b) {
                    return Some(if doubt { What::Computed } else { self.named(s, f, &slots.by, cell) });
                }
                if !spread.moved.any_in(&b) {
                    continue;
                }
                for i in f.within(&b) {
                    let (at, reads) = &f.reads[i];
                    if !spread.moved.has(at.0, at.1, at.2) || !followed.insert(i) {
                        continue;
                    }
                    if doubt && slots.computed.contains(&i) {
                        return Some(What::Computed);
                    }
                    let reads = slots.by.get(&i).map_or(reads, |slot| &self.parts[slot].left);
                    queue.extend(reads.iter().filter(|b| blocks.insert(**b)));
                }
            }
        }
        None
    }

    /// Whether a fixed value, or a reference that is worked out, is anywhere behind the results.
    fn anything_fixed(&self, s: &Sheets, f: &Formulas, slots: &Slots, tried: &[CellPlace], results: &[CellPlace]) -> bool {
        let others: Vec<Block> = self.tables.iter().filter(|t| !self.only_inputs(s, t, tried)).filter_map(|t| Some(Block { sheet: s.place_of(t.sheet)?, ..t.results })).collect();
        let mut queue: Vec<Block> = results.iter().map(|r| one((r.sheet, r.row as i32 + 1, r.column as i32 + 1))).collect();
        let mut blocks: HashSet<Block> = queue.iter().copied().collect();
        let mut followed: HashSet<usize> = HashSet::new();
        while let Some(b) = queue.pop() {
            if others.iter().any(|o| o.meets(&b)) {
                return true;
            }
            for i in f.within(&b) {
                if !followed.insert(i) {
                    continue;
                }
                let parts = slots.by.get(&i).map(|slot| &self.parts[slot]);
                if slots.computed.contains(&i) || parts.is_some_and(|p| !p.fixed.is_empty()) {
                    return true;
                }
                queue.extend(parts.map_or(&f.reads[i].1, |p| &p.left).iter().filter(|b| blocks.insert(**b)));
            }
        }
        false
    }

    fn slots(&self, s: &Sheets, f: &Formulas) -> Slots {
        let own = s.slot_sheets();
        let at: Vec<(usize, u32)> = f.reads.iter().enumerate().filter_map(|(i, (_, reads))| match reads.as_slice() {
            [b] => own.get(&b.sheet).map(|slot| (i, if *slot == 0 { b.r0 as u32 } else { *slot })),
            _ => None,
        }).filter(|(_, slot)| self.parts.contains_key(slot)).collect();
        let computed = f.computed.iter().copied().chain(at.iter().filter(|(_, slot)| self.parts[slot].computed).map(|(i, _)| *i)).collect();
        Slots { by: at.iter().copied().collect(), at, computed }
    }

    fn named(&self, s: &Sheets, f: &Formulas, slots: &HashMap<usize, u32>, cell: (u32, i32, i32)) -> What {
        if !f.within(&one(cell)).iter().any(|i| slots.contains_key(i)) {
            return What::Result(s.cell_name(cell));
        }
        if s.hides_formula(cell) { What::Hidden } else { What::Table(s.cell_name(cell)) }
    }

    /// Everything that depends on the cells `seeds`; with `doubt` also on a reference that is worked out.
    fn spread(&self, s: &Sheets, f: &Formulas, slots: &Slots, seeds: &[(u32, i32, i32)], doubt: bool) -> Rc<Spread> {
        let key = (seeds.to_vec(), doubt);
        if let Some(known) = self.spreads.borrow().get(&key) {
            return known.clone();
        }
        let new = Rc::new(self.spread_anew(s, f, slots, seeds, doubt));
        self.spreads.borrow_mut().insert(key, new.clone());
        new
    }

    fn spread_anew(&self, s: &Sheets, f: &Formulas, slots: &Slots, seeds: &[(u32, i32, i32)], doubt: bool) -> Spread {
        let mut out = Spread { moved: Waiting::default(), blind: Waiting::default(), settled: false };
        seeds.iter().for_each(|c| { out.moved.add(c.0, c.1, c.2); });
        for i in slots.computed.iter().filter(|_| doubt) {
            let c = f.reads[*i].0;
            out.moved.add(c.0, c.1, c.2);
        }
        // A data table tries its own values in its input cells, whatever is in them. When one of those is
        // tried here, its results move only with the other cells.
        let mut tables: Vec<(Block, [Block; 2])> = Vec::new();
        for t in &self.tables {
            let Some(sheet) = s.place_of(t.sheet) else { continue };
            let (results, edge) = (Block { sheet, ..t.results }, t.edge.map(|b| Block { sheet, ..b }));
            let rest: Vec<(u32, i32, i32)> = seeds.iter().filter(|c| c.0 != sheet || !t.inputs.contains(&(c.1, c.2))).copied().collect();
            if rest.len() == seeds.len() {
                tables.push((results, edge));
            } else if !rest.is_empty() {
                let without = self.spread(s, f, slots, &rest, doubt);
                if !without.settled || edge.iter().any(|b| without.moved.any_in(b)) {
                    out.moved.add_all(&results);
                    out.blind.add_all(&results);
                }
            }
        }
        for round in 0..MAX_ROUNDS {
            let mut more = false;
            let mut look = |i: usize| {
                let ((sheet, row, column), reads) = &f.reads[i];
                if !out.moved.has(*sheet, *row, *column) && reads.iter().any(|b| out.moved.any_in(b)) {
                    more |= out.moved.add(*sheet, *row, *column);
                }
            };
            if round % 2 == 0 { (0..f.reads.len()).for_each(&mut look) } else { (0..f.reads.len()).rev().for_each(&mut look) }
            for (i, slot) in &slots.at {
                let (sheet, row, column) = f.reads[*i].0;
                let p = &self.parts[slot];
                if !out.blind.has(sheet, row, column) && p.fixed.iter().any(|b| out.moved.any_in(b)) {
                    out.blind.add(sheet, row, column);
                    more |= out.moved.add(sheet, row, column);
                } else if !out.moved.has(sheet, row, column) && p.left.iter().any(|b| out.moved.any_in(b)) {
                    more |= out.moved.add(sheet, row, column);
                }
            }
            tables.retain(|(results, edge)| {
                let reads = edge.iter().any(|b| out.moved.any_in(b));
                if reads {
                    out.moved.add_all(results);
                    out.blind.add_all(results);
                    more = true;
                }
                !reads
            });
            if !more {
                out.settled = true;
                break;
            }
        }
        out
    }

    /// With too many formulas to follow all: whether a fixed value can depend on a tried cell, wherever it
    /// is. Only what feeds the fixed values is walked through.
    fn in_doubt(&self, s: &Sheets, tried: &[CellPlace]) -> bool {
        let sought: Vec<(u32, i32, i32)> = tried.iter().map(|c| (c.sheet, c.row as i32 + 1, c.column as i32 + 1)).collect();
        let in_use: HashSet<u32> = s.slot_cells().into_iter().map(|p| p.slot).collect();
        let mut next: Vec<Block> = self.parts.iter().filter(|(slot, _)| in_use.contains(slot)).flat_map(|(_, p)| p.fixed.iter().copied()).collect();
        for t in self.tables.iter().filter(|t| !self.only_inputs(s, t, tried)) {
            next.extend(s.place_of(t.sheet).into_iter().flat_map(|sheet| t.edge.map(|b| Block { sheet, ..b })));
        }
        let mut seen: HashSet<u32> = HashSet::new();
        while !next.is_empty() {
            next.sort_unstable();
            next.dedup();
            let ranges: Vec<RangeRef> = next.drain(..).filter_map(|b| s.range_of(&b)).collect();
            let found = s.feeding(&[], &ranges, &sought);
            if found.met || found.partly || found.refused.is_some() {
                return true;
            }
            // What a slot leaves to the sheet engine is not in its cell.
            next.extend(found.slots.into_iter().filter(|slot| seen.insert(*slot)).filter_map(|slot| self.parts.get(&slot)).flat_map(|p| p.left.iter().copied()));
        }
        false
    }
}

fn one((sheet, r, c): (u32, i32, i32)) -> Block {
    Block { sheet, r0: r, c0: c, r1: r, c1: c }
}

/// The cells that the calculated columns of Tables read.
struct Columns {
    /// By Table and column, in lower case.
    read: BTreeMap<(String, String), Vec<Block>>,
    graph: Option<crate::reads::Graph>,
}

impl Columns {
    fn of(db: &Db, tables: impl Iterator<Item = String>) -> Result<Columns> {
        let reached = db.formulas_reached(tables)?;
        let read: BTreeMap<(String, String), Vec<Block>> = {
            let s = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
            reached.iter().flat_map(|(t, list)| list.iter().map(move |f| (t, f))).map(|(t, f)| ((t.clone(), f.column.to_lowercase()), s.parts(&f.formula, "").fixed)).collect()
        };
        // To follow columns describes the Tables: only when one of them reads a cell.
        let graph = if read.values().all(Vec::is_empty) { None } else { Some(db.graph_of(|t| reached.contains_key(t))?) };
        Ok(Columns { read, graph })
    }

    /// The cells behind these columns (`None`: every column of the Table), through other columns and Tables too.
    fn cells(&self, columns: &[(String, Option<String>)]) -> Vec<Block> {
        let Some(graph) = &self.graph else { return Vec::new() };
        let mut from: HashSet<(String, String)> = HashSet::new();
        for (table, column) in columns {
            match column {
                Some(c) => { from.insert((table.clone(), c.clone())); }
                None => from.extend(self.read.keys().filter(|(t, _)| t == table).cloned()),
            }
        }
        let more = graph.closure(&from.iter().cloned().collect::<Vec<_>>());
        from.extend(more);
        from.iter().filter_map(|c| self.read.get(c)).flatten().copied().collect()
    }
}

impl Sheets {
    /// The place in the workbook of the sheet with this id.
    fn place_of(&self, id: u32) -> Option<u32> {
        self.model.as_ref()?.get_model().workbook.worksheets.iter().position(|w| w.sheet_id == id).map(|i| i as u32)
    }

    /// The engine's own sheets that cells show slots from: the slot, or 0 for the sheet with a row for each.
    fn slot_sheets(&self) -> HashMap<u32, u32> {
        let sheets = self.every_sheet();
        sheets.iter().enumerate().filter_map(|(i, (_, name))| Some((i as u32, if name == LINK_SHEET { 0 } else { name.strip_prefix(SPILL_PREFIX)?.parse().ok()? }))).collect()
    }

    /// Whether the formula of a cell (from 1) is hidden: a lock hides it from everyone, or from who reads.
    fn hides_formula(&self, (sheet, row, column): (u32, i32, i32)) -> bool {
        let covers = |h: &ironcalc::base::HiddenFormulas| self.place_of(h.sheet_id) == Some(sheet) && (h.first.0..=h.last.0).contains(&row) && (h.first.1..=h.last.1).contains(&column);
        self.is_veiled(sheet, row, column) || self.hidden_formulas.iter().any(covers)
    }

    /// A cell (from 1) with its sheet.
    fn cell_name(&self, (sheet, row, column): (u32, i32, i32)) -> String {
        let name = self.every_sheet().into_iter().nth(sheet as usize).map(|(_, n)| n).unwrap_or_default();
        CellRef { sheet: name, row: row as u32, column: column as u32 }.text((false, false))
    }

    fn range_of(&self, b: &Block) -> Option<RangeRef> {
        let sheet = self.every_sheet().into_iter().nth(b.sheet as usize)?.1;
        Some(RangeRef { sheet, row: b.r0 as u32, column: b.c0 as u32, end_row: b.r1 as u32, end_column: b.c1 as u32, fixed: [true; 4], form: RangeForm::Cells })
    }

    /// Which cells of a formula over Tables are still in the content its slot holds.
    fn parts(&self, formula: &str, held: &str) -> Parts {
        let mut fixed = self.named_in(formula);
        let left = self.named_in(held);
        for n in &left {
            if let Some(i) = fixed.iter().position(|f| f == n) {
                fixed.swap_remove(i);
            }
        }
        let mut computed = computes(formula);
        let mut cells = |all: Vec<Named>| {
            let (mut out, mut names) = (Vec::new(), Vec::new());
            for n in all {
                match n {
                    Named::Cells(b) => out.extend(b),
                    Named::Name(n) => names.push(format!("={n}")),
                }
            }
            if !names.is_empty() {
                let (blocks, behind) = self.blocks_behind(0, names);
                out.extend(blocks);
                computed |= behind;
            }
            out
        };
        let (fixed, left) = (cells(fixed), cells(left));
        Parts { fixed, left, computed }
    }

    fn named_in(&self, formula: &str) -> Vec<Named> {
        let cells = |sheet: &str, r0: u32, c0: u32, r1: u32, c1: u32| {
            let sheets: Vec<u32> = if sheet.contains(':') {
                self.model.as_ref().map(|m| m.get_model().sheets_meant(sheet)).unwrap_or_default()
            } else {
                self.calculated_sheet(sheet).map(|(i, _)| i).into_iter().collect()
            };
            let (r0, c0, r1, c1) = (r0 as i32, c0 as i32, r1.min(i32::MAX as u32) as i32, c1 as i32);
            Named::Cells(sheets.into_iter().map(|sheet| Block { sheet, r0: r0.min(r1), c0: c0.min(c1), r1: r0.max(r1), c1: c0.max(c1) }).collect())
        };
        references(formula.trim_start().trim_start_matches('=')).unwrap_or_default().into_iter().filter_map(|r| match r {
            Reference::Cell { cell, .. } => Some(cells(&cell.sheet, cell.row, cell.column, cell.row, cell.column)),
            Reference::Range { range: r, .. } => Some(cells(&r.sheet, r.row, r.column, r.end_row, r.end_column)),
            Reference::Table { table, .. } => Some(Named::Name(table.to_lowercase())),
            _ => None,
        }).collect()
    }
}
