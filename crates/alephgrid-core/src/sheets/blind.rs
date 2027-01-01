//! Which results a copy of the sheets cannot tell for other values of a cell (#443).
//!
//! The What-if tools try values on a copy of the sheets ([`super::whatif::Trial`]). The sheet engine works the
//! copy out, and it knows no Table: what a formula takes from one stands in the formula's slot as a fixed
//! value, for the present cells. The results of a data table and the cells of a pivot are fixed values as well.
//! When such a value depends on the cell that is tried, every number made from it is wrong in the copy. Here is
//! decided whether a result depends on a tried cell in that way.
//!
//! What a slot holds tells which cells went into its fixed part: those the formula names and the content of the
//! slot does not name any more. `$A$1*2+SUMIFS(big[x],big[k],$A$1)` is held as `$A$1*2+1000`: the second `$A$1` is in
//! the 1000. Nothing about the functions has to be known, and when the same formula is held otherwise (a
//! Table grew past a limit) the answer follows. One thing about the router has to be known: for an average it
//! writes a cell twice ([`counted_again`]).

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::Instant;

use anyhow::Result;
use ironcalc::base::types::Cell;

use super::trace::{computes, moves, Block, DataTableCells, Formulas, Once};
use super::whatif::{late, Trial, SPOILS};
use super::walk::{Fixed, Ground, Marks, Parts, Place, Walk, MOST, REACHES};
use super::{column_name, Sheets, LINK_SHEET, SPILL_PREFIX};
use crate::formula_route::Places;
use crate::goalseek::CellPlace;
use crate::reads::Db;
use crate::sheetpivots::PivotSource;
use crate::table_formula::{parsed, references, BinaryOp, CellRef, Expr, ExprKind, RangeForm, RangeRef, Reference, Span};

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
    /// The cell belongs to a pivot.
    Pivot(String),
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
            What::Pivot(cell) => format!("{cell} is in a pivot table, and its numbers depend on {by}."),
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
            What::Pivot(cell) => format!("{cell} is in a pivot table"),
            What::TooMany => "too many formulas to follow".into(),
            What::Computed => "a formula on the way uses INDIRECT or OFFSET".into(),
        };
        format!("not worked out: {why}")
    }
}

/// What a formula names, so that two texts of it can be compared.
#[derive(PartialEq)]
enum Named {
    Cells(Vec<Block>),
    Name(String),
}

/// A pivot: its cells are fixed values, which go by its source.
#[derive(Debug, Clone, PartialEq)]
struct Pivot {
    /// The id of its sheet. The block does not name the sheet: its place can change.
    sheet: u32,
    area: Block,
    /// The cells it summarizes, with the id of their sheet.
    source: Option<(u32, Block)>,
    /// The cells behind the columns of the Table it summarizes.
    reads: Vec<Block>,
    /// It reads its own numbers and did not come to rest.
    restless: bool,
}

impl Pivot {
    fn source_now(&self, s: &Sheets) -> Option<Block> {
        self.source.and_then(|(id, b)| Some(Block { sheet: s.place_of(id)?, ..b }))
    }

    fn fixed(&self, s: &Sheets) -> Option<Fixed> {
        let reads = self.reads.iter().copied().chain(self.source_now(s)).collect();
        Some(Fixed { area: Block { sheet: s.place_of(self.sheet)?, ..self.area }, under: Vec::new(), own: Vec::new(), reads })
    }
}

/// What the sheets do not say themselves: the cells that table cells read through the calculated columns of
/// Tables, by slot, and what the pivots go by.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Through {
    pub(super) slots: HashMap<u32, Vec<Block>>,
    pivots: Vec<Pivot>,
}

impl Through {
    pub(crate) fn of(db: &Db) -> Result<Through> {
        Through::of_slots(db, &slots_of(db))
    }

    fn of_slots(db: &Db, slots: &[(u32, String)]) -> Result<Through> {
        let placed = crate::sheetpivots::cells_of(db.conn)?;
        if slots.is_empty() && placed.is_empty() {
            return Ok(Through::default());
        }
        let places = Places::load(db)?;
        let of_slots = slots.iter().map(|(_, f)| places.columns_taken(f));
        let of_pivots = placed.iter().map(|(_, _, spec, _)| match &spec.source {
            PivotSource::Table { table } => {
                let mut read: Read = spec.reads().map(|c| (table.to_lowercase(), Some(c.to_lowercase()))).collect();
                if let Some(t) = places.tables.iter().find(|t| spec.slicers && t.table.eq_ignore_ascii_case(table)) {
                    // Which rows the slicers keep goes by their columns.
                    read.extend(crate::sheetpivots::sliced(db.conn, &t.table, t.view.filters.clone())?.iter().map(|f| (table.to_lowercase(), Some(f.column.to_lowercase()))));
                }
                Ok(read)
            }
            PivotSource::Cells { .. } => Ok(Read::new()),
        }).collect::<Result<Vec<_>>>()?;
        let mut cells = cells_through(db, of_slots.chain(of_pivots).collect())?.into_iter();
        let slots = slots.iter().map(|(slot, _)| *slot).zip(cells.by_ref()).collect();
        let pivots = placed.iter().zip(cells).map(|((sheet, area, spec, restless), reads)| {
            let source = match &spec.source { PivotSource::Cells { sheet_id, area } if area.rows > 0 => Some((*sheet_id, Block::of(0, area))), _ => None };
            Pivot { sheet: *sheet, area: Block::of(0, area), source, reads, restless: *restless }
        }).collect();
        Ok(Through { slots, pivots })
    }

    /// The cells of the pivots, as they are placed now.
    pub(super) fn pivots(&self, s: &Sheets) -> Vec<Fixed> {
        self.pivots.iter().filter_map(|p| p.fixed(s)).collect()
    }

    /// The cells of the pivots that did not come to rest.
    pub(super) fn restless(&self, s: &Sheets) -> Vec<Block> {
        self.pivots.iter().filter(|p| p.restless).filter_map(|p| p.fixed(s)).map(|p| p.area).collect()
    }
}

/// What is needed to decide, as the workbook is now. The formulas are read once, and only when some fixed
/// part depends on a cell at all.
pub(crate) struct Judge {
    parts: HashMap<u32, Parts>,
    tables: Vec<DataTableCells>,
    /// For its pivots.
    through: Through,
    formulas: OnceCell<Option<Rc<Formulas>>>,
    places: OnceCell<Slots>,
    /// What was followed so far. One is enough for [`MOST`] different cells that are tried.
    walks: RefCell<Vec<Walk>>,
}

/// What among the formulas and cells is not worked out in the copy.
struct Slots {
    /// The formulas that show a slot, by their place among all.
    at: Vec<(usize, u32)>,
    by: HashMap<usize, u32>,
    /// All formulas that work out a reference while they run, those over Tables too.
    computed: HashSet<usize>,
    /// The results of the data tables, and after them the pivots.
    fixed: Vec<Fixed>,
    data_tables: usize,
}

/// Columns of Tables, `None` for any of them; both in lower case.
type Read = Vec<(String, Option<String>)>;

impl Judge {
    pub(crate) fn of(db: &Db) -> Result<Judge> {
        let tables = crate::datatables::cells_of(db.conn)?;
        let slots = slots_of(db);
        let mut through = Through::of_slots(db, &slots)?;
        let s = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
        let parts = slots.iter().map(|(slot, formula)| {
            let mut p = s.parts(formula, &s.held_content(*slot));
            p.fixed.extend(through.slots.remove(slot).unwrap_or_default());
            (*slot, p)
        }).collect();
        Ok(Judge { parts, tables, through, formulas: OnceCell::new(), places: OnceCell::new(), walks: Default::default() })
    }

    /// Use these formulas, read from the sheets as they are.
    pub(crate) fn with(self, formulas: Option<Rc<Formulas>>) -> Judge {
        let _ = self.formulas.set(formulas);
        self
    }

    /// Why one of `results` cannot be told for other values of the cells `tried`; `None` when all can.
    pub(crate) fn why(&self, s: &Sheets, tried: &[CellPlace], results: &[CellPlace]) -> Option<Why> {
        // Most workbooks end here, without a look at their formulas.
        if tried.is_empty() || self.nothing_fixed(s, tried) {
            return None;
        }
        let (which, what) = match self.formulas.get_or_init(|| Formulas::of(s).map(Rc::new)) {
            Some(f) => self.follow(s, f, tried, results)?,
            None => {
                let mut what = self.in_doubt(s, tried)?;
                // The cell to name is the one with which it begins: fewer cells never give more reasons.
                let (mut fine, mut not) = (0, tried.len());
                while not - fine > 1 {
                    let middle = fine + (not - fine) / 2;
                    match self.in_doubt(s, &tried[..middle]) {
                        Some(w) => (not, what) = (middle, w),
                        None => fine = middle,
                    }
                }
                (not - 1, what)
            }
        };
        let by = &tried[which];
        let by = if results.iter().all(|r| r.sheet == by.sheet) { format!("{}{}", column_name(by.column), by.row + 1) } else { s.cell_name(place(by)) };
        Some(Why { by, what })
    }

    /// Whether what is worked out from the cells `from` goes by the cells `own`, also through Tables, data tables
    /// and pivots. `None` when that cannot be told: a reference on the way is worked out as the formula runs, or
    /// there are too many formulas.
    fn comes_back(&self, s: &Sheets, from: &[Block], own: &[Block]) -> Option<bool> {
        self.way_back(s, from, own, &mut Vec::new())
    }

    /// Whether what stands in the cells `own` goes by itself: it is worked out from the cells `from`. Where a
    /// reference on the way is worked out as the formula runs, comparing two results tells it, but not beside
    /// random numbers, which never come to rest. There a copy of the sheets tells it. `tries` are the values that
    /// are tried on the way, each with its cells.
    pub(crate) fn circle(&self, s: &Sheets, from: &[Block], own: &Block, tries: &[Vec<(CellPlace, String)>]) -> Option<bool> {
        let mut met = Vec::new();
        let found = self.way_back(s, from, &[*own], &mut met);
        if found.is_some() {
            return found;
        }
        let (f, slots) = (self.formulas.get()?.as_ref()?, self.places.get()?);
        let random = met.iter().any(|i| {
            let (sheet, row, column) = f.reads[*i].0;
            let text = s.model().ok().and_then(|m| m.get_cell_content(sheet, row, column).ok()).unwrap_or_default();
            moves(&text) || slots.by.get(i).is_some_and(|slot| moves(&s.held_content(*slot)))
        });
        if random { self.spoils_itself(s, f, slots, from, own, tries).ok().flatten() } else { None }
    }

    /// Spoil the cells `own` in a copy of the sheets, and see whether the cells `from` are spoiled by it, also
    /// through Tables, data tables and pivots. `None` when it takes too long.
    fn spoils_itself(&self, s: &Sheets, f: &Formulas, slots: &Slots, from: &[Block], own: &Block, tries: &[Vec<(CellPlace, String)>]) -> Result<Option<bool>> {
        let until = Instant::now() + crate::datatables::follow_time() / 2;
        let bytes = s.for_trial("a data table")?;
        let mut clean = Trial::open(&bytes)?;
        if !clean.work_out() {
            return Ok(None);
        }
        let mut spoiled_copy = None;
        for spoil in SPOILS {
            let mut trial = Trial::open(&bytes)?;
            let (mut next, mut done) = (vec![*own], HashSet::from([*own]));
            while !next.is_empty() {
                let cells: Vec<CellPlace> = next.iter().flat_map(|b| trial.filled(b)).collect();
                for c in cells {
                    trial.put(c, spoil)?;
                }
                if late(until) || !trial.work_out() {
                    return Ok(None);
                }
                let spoiled: Vec<Block> = trial.spoiled(&clean).iter().map(|c| one(place(c))).collect();
                let hit = |blocks: &[Block]| blocks.iter().any(|b| spoiled.iter().any(|c| c.meets(b)));
                if hit(from) {
                    return Ok(Some(true));
                }
                // The copy holds these as fixed values.
                let fixed = slots.fixed.iter().filter(|x| hit(&x.under) || hit(&x.reads)).map(|x| x.area);
                let over_tables = slots.by.iter().filter(|(_, slot)| hit(&self.parts[*slot].fixed)).map(|(i, _)| one(f.reads[*i].0));
                next = fixed.chain(over_tables).filter(|b| done.insert(*b)).collect();
            }
            spoiled_copy = Some(trial);
        }
        // A reference may reach the cells only with one of the values that are tried. One copy is enough for
        // each, so that this takes no longer than working the table out.
        let Some(mut trial) = spoiled_copy.filter(|_| !tries.is_empty()) else { return Ok(Some(false)) };
        let cells: Vec<CellPlace> = from.iter().flat_map(|b| trial.filled(b)).collect();
        for values in tries {
            values.iter().try_for_each(|(at, value)| trial.put(*at, value))?;
            if late(until) || !trial.work_out() {
                return Ok(None);
            }
            if cells.iter().any(|c| trial.held(*c).is_spoiled()) {
                // The value alone may give an error.
                values.iter().try_for_each(|(at, value)| clean.put(*at, value))?;
                if !clean.work_out() {
                    return Ok(None);
                }
                if cells.iter().any(|c| trial.held(*c).is_spoiled() && !clean.held(*c).is_spoiled()) {
                    return Ok(Some(true));
                }
            }
        }
        Ok(Some(false))
    }

    /// [`Self::comes_back`], with the formulas `met` on the way, by their place among all.
    fn way_back(&self, s: &Sheets, from: &[Block], own: &[Block], met: &mut Vec<usize>) -> Option<bool> {
        let f = self.formulas.get_or_init(|| Formulas::of(s).map(Rc::new)).as_ref()?;
        let slots = self.places.get_or_init(|| self.slots(s, f));
        let mut queue = from.to_vec();
        let (mut once, mut seen, mut computed) = (Once::default(), vec![false; slots.fixed.len()], false);
        while let Some(b) = queue.pop() {
            if own.iter().any(|o| b.meets(o)) {
                return Some(true);
            }
            for i in once.within(f, &b) {
                computed |= slots.computed.contains(&i);
                met.push(i);
                match slots.by.get(&i).map(|slot| &self.parts[slot]) {
                    Some(p) => queue.extend(p.left.iter().chain(&p.fixed)),
                    None => queue.extend(&f.reads[i].1),
                }
            }
            for (k, x) in slots.fixed.iter().enumerate() {
                if !seen[k] && x.area.meets(&b) {
                    seen[k] = true;
                    queue.extend(x.under.iter().chain(&x.reads));
                }
            }
        }
        if computed { None } else { Some(false) }
    }

    fn pivot_at(&self, s: &Sheets, sheet: u32, area: &crate::CellArea) -> Option<Fixed> {
        let here = Block::of(0, area);
        self.through.pivots.iter().find(|p| p.sheet == sheet && p.area == here)?.fixed(s)
    }

    /// Whether the pivot in this area goes by its own numbers (see [`Self::circle`]).
    pub(crate) fn pivot_comes_back(&self, s: &Sheets, sheet: u32, area: &crate::CellArea) -> Option<bool> {
        self.pivot_at(s, sheet, area).map_or(Some(false), |p| self.circle(s, &p.reads, &p.area, &[]))
    }

    /// Whether any pivot that is still worked out may go by the numbers of the pivots in these areas.
    pub(crate) fn pivots_go_by(&self, s: &Sheets, areas: &[(u32, crate::CellArea)]) -> bool {
        let own: Vec<Block> = areas.iter().filter_map(|(sheet, area)| self.pivot_at(s, *sheet, area)).map(|p| p.area).collect();
        let from: Vec<Block> = self.through.pivots.iter().filter(|p| !p.restless).filter_map(|p| p.fixed(s)).flat_map(|p| p.reads).collect();
        self.comes_back(s, &from, &own) != Some(false)
    }

    /// Of the data tables and pivots that are still worked out: how many of the data tables may go by a pivot, and
    /// whether anything may go by itself.
    pub(crate) fn tables_over_pivots(&self, s: &Sheets) -> (usize, bool) {
        let tables: Vec<(Block, Vec<Block>)> = self.tables.iter().filter(|t| !t.behind).filter_map(|t| {
            let sheet = s.place_of(t.sheet)?;
            Some((Block { sheet, ..t.results }, t.reads(sheet)))
        }).collect();
        let pivots: Vec<(Block, Vec<Block>)> = self.through.pivots.iter().filter(|p| !p.restless).filter_map(|p| p.fixed(s)).map(|p| (p.area, p.reads)).collect();
        let areas: Vec<Block> = pivots.iter().map(|(area, _)| *area).collect();
        let over = tables.iter().filter(|(_, reads)| self.comes_back(s, reads, &areas) != Some(false)).count();
        (over, tables.iter().chain(&pivots).any(|(area, reads)| self.circle(s, reads, area, &[]) != Some(false)))
    }

    /// Whether the workbook has no fixed value at all that could go by another cell than its own inputs.
    fn nothing_fixed(&self, s: &Sheets, tried: &[CellPlace]) -> bool {
        let own = |t: &DataTableCells| self.only_inputs(s, t, tried) && !s.place_of(t.sheet).is_some_and(|sheet| t.values.iter().any(|b| s.has_formula(&Block { sheet, ..*b })));
        self.through.pivots.is_empty() && self.parts.values().all(|p| p.fixed.is_empty() && !p.unknown) && self.tables.iter().all(own)
    }

    /// Whether the data table tries values in all these cells itself: what its formulas give does not go by
    /// what is in them.
    fn only_inputs(&self, s: &Sheets, t: &DataTableCells, tried: &[CellPlace]) -> bool {
        let Some(sheet) = s.place_of(t.sheet) else { return true };
        tried.iter().all(|c| c.sheet == sheet && t.inputs.contains(&(c.row as i32 + 1, c.column as i32 + 1)))
    }

    /// Which of the tried cells cannot be tried, and why not.
    fn follow(&self, s: &Sheets, f: &Formulas, tried: &[CellPlace], results: &[CellPlace]) -> Option<(usize, What)> {
        let slots = self.places.get_or_init(|| self.slots(s, f));
        let parts = |i: usize| slots.by.get(&i).map(|slot| &self.parts[slot]);
        let ground = Ground { formulas: f, parts: &parts, computed: &slots.computed, fixed: &slots.fixed };
        let tried: Vec<Place> = tried.iter().map(place).collect();
        let results: Vec<Block> = results.iter().map(|r| one(place(r))).collect();
        let mut walks = self.walks.borrow_mut();
        // The input cells of all data tables at once: each of them asks next.
        let mut new: Vec<Place> = slots.fixed.iter().flat_map(|x| &x.own).chain(&tried).copied().filter(|c| walks.iter().all(|w| w.bit(*c) == 0)).collect();
        new.sort_unstable();
        new.dedup();
        for cells in new.chunks(MOST) {
            let mut walk = Walk::new(&ground);
            cells.iter().enumerate().for_each(|(i, c)| walk.look_for(*c, i));
            walks.push(walk);
        }
        // The first of the cells, by what is known, or else by what a computed reference may reach.
        let mut found: Option<(usize, usize, u64, bool)> = None;
        for (w, walk) in walks.iter_mut().enumerate() {
            if tried.iter().all(|c| walk.bit(*c) == 0) {
                continue;
            }
            let all: Vec<Marks> = results.iter().map(|b| walk.reach(&ground, b)).collect();
            let wrong = all.iter().fold(0, |bits, m| bits | m.wrong);
            let mut doubt = all.iter().fold(0, |bits, m| bits | m.doubt);
            if wrong & REACHES != 0 {
                doubt |= walk.anywhere(&ground, slots.at.iter().map(|(i, _)| *i));
            }
            for (i, c) in tried.iter().enumerate() {
                let bit = walk.bit(*c);
                if bit & (wrong | doubt) != 0 && found.is_none_or(|(before, ..)| i < before) {
                    found = Some((i, w, bit, bit & wrong != 0));
                }
            }
        }
        let (which, w, bit, known) = found?;
        let what = if known { self.named(s, &ground, slots, &mut walks[w], results, bit) } else { What::Computed };
        Some((which, what))
    }

    /// The first fixed value on the way back from the results that goes by the cell with this bit.
    fn named(&self, s: &Sheets, g: &Ground, slots: &Slots, walk: &mut Walk, results: Vec<Block>, bit: u64) -> What {
        let f = g.formulas;
        let mut queue = VecDeque::from(results);
        let mut once = Once::default();
        while let Some(b) = queue.pop_front() {
            let inside = once.within(f, &b);
            let mut first: Option<(i32, i32, Option<usize>)> = None;
            let mut see = |at: (i32, i32, Option<usize>)| if first.is_none_or(|f| at < f) { first = Some(at) };
            for i in &inside {
                if walk.fixed_part(g, *i).sure & bit != 0 {
                    let (_, row, column) = f.reads[*i].0;
                    see((column, row, None));
                }
            }
            for (k, x) in g.fixed.iter().enumerate() {
                if x.area.meets(&b) && walk.marks(f.reads.len() + k).wrong & bit != 0 {
                    see((x.area.c0.max(b.c0), x.area.r0.max(b.r0), Some(k)));
                }
            }
            if let Some((column, row, fixed)) = first {
                let cell = (b.sheet, row, column);
                return match fixed {
                    Some(k) if k < slots.data_tables => What::Result(s.cell_name(cell)),
                    Some(_) => What::Pivot(s.cell_name(cell)),
                    None if s.hides_formula(cell) => What::Hidden,
                    None => What::Table(s.cell_name(cell)),
                };
            }
            queue.extend(inside.iter().filter(|i| walk.marks(**i).wrong & bit != 0).flat_map(|i| g.blocks(*i)[0]));
        }
        // Never so: the marks say that there is one.
        What::Hidden
    }

    fn slots(&self, s: &Sheets, f: &Formulas) -> Slots {
        let at: Vec<(usize, u32)> = s.slot_formulas(f).into_iter().filter(|(_, slot)| self.parts.contains_key(slot)).collect();
        let computed = f.computed.iter().copied().chain(at.iter().filter(|(_, slot)| self.parts[slot].computed).map(|(i, _)| *i)).collect();
        let mut fixed: Vec<Fixed> = self.tables.iter().filter_map(|t| {
            let sheet = s.place_of(t.sheet)?;
            Some(Fixed {
                area: Block { sheet, ..t.results },
                under: vec![Block { sheet, ..t.formulas }],
                own: t.inputs.iter().map(|(row, column)| (sheet, *row, *column)).collect(),
                reads: t.values.iter().map(|b| Block { sheet, ..*b }).collect(),
            })
        }).collect();
        let data_tables = fixed.len();
        fixed.extend(self.through.pivots(s));
        Slots { by: at.iter().copied().collect(), at, computed, fixed, data_tables }
    }

    /// With too many formulas to follow all: whether a fixed value can depend on a tried cell, wherever it
    /// is. Only what feeds the fixed values is walked through.
    fn in_doubt(&self, s: &Sheets, tried: &[CellPlace]) -> Option<What> {
        let sought: Vec<Place> = tried.iter().map(place).collect();
        let in_use: HashSet<u32> = s.slot_cells().into_iter().map(|p| p.slot).collect();
        let shown = || self.parts.iter().filter(|(slot, _)| in_use.contains(slot)).map(|(_, p)| p);
        let mut next: Vec<Block> = shown().flat_map(|p| p.fixed.iter().copied()).collect();
        let mut computed = shown().any(|p| p.unknown);
        for t in &self.tables {
            let Some(sheet) = s.place_of(t.sheet) else { continue };
            let formulas = (!self.only_inputs(s, t, tried)).then_some(&t.formulas);
            next.extend(t.values.iter().chain(formulas).map(|b| Block { sheet, ..*b }));
        }
        for p in &self.through.pivots {
            next.extend(&p.reads);
            next.extend(p.source_now(s));
        }
        let mut seen: HashSet<u32> = HashSet::new();
        while !next.is_empty() {
            next.sort_unstable();
            next.dedup();
            let ranges: Vec<RangeRef> = next.drain(..).filter_map(|b| s.range_of(&b)).collect();
            let found = s.feeding(&[], &ranges, &sought);
            if found.met || found.partly || found.refused.is_some() {
                return Some(What::TooMany);
            }
            computed |= found.computed;
            // What a slot leaves to the sheet engine is not in its cell.
            for p in found.slots.into_iter().filter(|slot| seen.insert(*slot)).filter_map(|slot| self.parts.get(&slot)) {
                computed |= p.computed;
                next.extend(&p.left);
            }
        }
        computed.then_some(What::Computed)
    }
}

/// The formulas over Tables, by slot.
fn slots_of(db: &Db) -> Vec<(u32, String)> {
    let s = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<(u32, String)> = s.table_cells.iter().map(|(slot, f)| (*slot, f.clone())).collect();
    out.sort_unstable();
    out
}

/// The cells behind each of these sets of columns.
fn cells_through(db: &Db, wanted: Vec<Read>) -> Result<Vec<Vec<Block>>> {
    let columns = Columns::of(db, wanted.iter().flatten().map(|(t, _)| t.clone()))?;
    let mut known: HashMap<Read, Vec<Block>> = HashMap::new();
    Ok(wanted.into_iter().map(|read| known.entry(read).or_insert_with_key(|read| columns.cells(read)).clone()).collect())
}

fn place(c: &CellPlace) -> Place {
    (c.sheet, c.row as i32 + 1, c.column as i32 + 1)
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

    /// The formulas that show a slot, by their place among all.
    pub(super) fn slot_formulas(&self, f: &Formulas) -> Vec<(usize, u32)> {
        let own = self.slot_sheets();
        f.reads.iter().enumerate().filter_map(|(i, (_, reads))| match reads.as_slice() {
            [b] => own.get(&b.sheet).map(|slot| (i, if *slot == 0 { b.r0 as u32 } else { *slot })),
            _ => None,
        }).collect()
    }

    /// Whether one of these cells holds a formula, or is filled by one. For a few cells.
    fn has_formula(&self, b: &Block) -> bool {
        let Some(ws) = self.model.as_ref().and_then(|m| m.get_model().workbook.worksheet(b.sheet).ok()) else { return false };
        (b.r0..=b.r1).any(|r| (b.c0..=b.c1).any(|c| ws.cell(r, c).is_some_and(|c| matches!(&*c, Cell::CellFormula { .. } | Cell::ArrayFormula { .. } | Cell::SpillCell { .. }))))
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
    pub(super) fn parts(&self, formula: &str, held: &str) -> Parts {
        let mut fixed = self.named_in(formula, &[]);
        let upper = formula.to_uppercase();
        let averages = ["AVERAGE(", "SUBTOTAL(", "[#TOTALS]"].iter().any(|f| upper.contains(f));
        let left = self.named_in(held, &if averages { counted_again(bare(held)) } else { Vec::new() });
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
        Parts { fixed, left, computed, unknown: computes(formula) && !computes(held) }
    }

    /// What a formula names, but for what stands in one of `without`.
    fn named_in(&self, formula: &str, without: &[Span]) -> Vec<Named> {
        let cells = |sheet: &str, r0: u32, c0: u32, r1: u32, c1: u32| {
            let sheets: Vec<u32> = if sheet.contains(':') {
                self.model.as_ref().map(|m| m.get_model().sheets_meant(sheet)).unwrap_or_default()
            } else {
                self.calculated_sheet(sheet).map(|(i, _)| i).into_iter().collect()
            };
            let (r0, c0, r1, c1) = (r0 as i32, c0 as i32, r1.min(i32::MAX as u32) as i32, c1 as i32);
            Named::Cells(sheets.into_iter().map(|sheet| Block { sheet, r0: r0.min(r1), c0: c0.min(c1), r1: r0.max(r1), c1: c0.max(c1) }).collect())
        };
        let counts = |span: &Span| !without.iter().any(|w| w.start <= span.start && span.end <= w.end);
        references(bare(formula)).unwrap_or_default().into_iter().filter_map(|r| match r {
            Reference::Cell { span, .. } | Reference::Range { span, .. } | Reference::Table { span, .. } if !counts(&span) => None,
            Reference::Cell { cell, .. } => Some(cells(&cell.sheet, cell.row, cell.column, cell.row, cell.column)),
            Reference::Range { range: r, .. } => Some(cells(&r.sheet, r.row, r.column, r.end_row, r.end_column)),
            Reference::Table { table, .. } => Some(Named::Name(table.to_lowercase())),
            _ => None,
        }).collect()
    }
}

/// A formula without its equals sign.
fn bare(formula: &str) -> &str {
    formula.trim_start().trim_start_matches('=')
}

/// An average over a Table and other values is held as `SUM(sum,rest)/(count+COUNT(rest))`: what the person
/// wrote once is there twice. These are the places of the second time.
fn counted_again(held: &str) -> Vec<Span> {
    fn walk(e: &Expr, chars: &[char], out: &mut Vec<Span>) {
        // The arguments from this one on, as written.
        let text = |args: &[Expr], from: usize| Some((args.get(from)?.span.start, args.last()?.span.end)).map(|(a, b)| (Span { start: a, end: b }, &chars[a..b]));
        match &e.kind {
            ExprKind::Unary { expr, .. } => walk(expr, chars, out),
            ExprKind::Binary { op, left, right } => {
                walk(left, chars, out);
                if let (BinaryOp::Div, ExprKind::Call { name: sum, args: added }, ExprKind::Binary { op: BinaryOp::Add, right: count, .. }) = (op, &left.kind, &right.kind) {
                    if let ExprKind::Call { name, args } = &count.kind {
                        if let (Some((_, once)), Some((span, again)), "SUM", "COUNT") = (text(added, 1), text(args, 0), sum.as_str(), name.as_str()) {
                            if once == again {
                                out.push(span);
                                return;
                            }
                        }
                    }
                }
                walk(right, chars, out);
            }
            ExprKind::Call { args, .. } => args.iter().for_each(|a| walk(a, chars, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(known) = parsed(held) {
        walk(&known.ast, &held.chars().collect::<Vec<_>>(), &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_that_an_average_names_twice_counts_once() {
        let again = |held: &str| counted_again(held).iter().map(|s| held[s.start..s.end].to_string()).collect::<Vec<_>>();
        assert_eq!(again("SUM(5,A!$A$1)/(3+COUNT(A!$A$1))"), ["A!$A$1"]);
        assert_eq!(again("2*(SUM((-5),A!$A$1,A!B2:B9)/(3+COUNT(A!$A$1,A!B2:B9)))+A!$A$1"), ["A!$A$1,A!B2:B9"]);
        // An average in an average: its parts are named twice in the first half, and that half counts once.
        assert_eq!(again("SUM(5,SUM(1,A!C1)/(2+COUNT(A!C1)))/(3+COUNT(SUM(1,A!C1)/(2+COUNT(A!C1))))").len(), 2);
        for other in ["SUM(5,A!$A$1)/(3+COUNT(A!$A$2))", "SUM(5,A!$A$1)/(3+SUM(A!$A$1))", "SUM(5,A!$A$1)*(3+COUNT(A!$A$1))", "SUM(5)/(3+COUNT(A!$A$1))"] {
            assert_eq!(again(other), [""; 0], "{other}");
        }
    }
}
