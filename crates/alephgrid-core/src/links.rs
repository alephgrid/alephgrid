//! Sheet cells read by table formulas (F.09): keeping formulas, anchors and saved values in
//! step with the sheets, inside the transaction of the change that moved them.
//!
//! Table reads never look at the live sheet model: they read each cell's value from
//! `_rf_links`, in their own snapshot, so a page of rows and the cell values it was computed
//! from always belong to the same committed revision.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{anyhow, bail, Result};

use crate::comesback::TextOf;
use crate::formula_route::{gather, tracked, tracker, Inputs, Places, Reads, Router};
use crate::reads::Db;
use crate::sheets::{Anchor, Feeding, SlotCell, LINK_SHEET};
use crate::storage::{self, Link};
use crate::table_formula::{references, rewrite_cells, CellRef, CellValue, Reference};
use crate::workbook::{Mutation, Workbook};

/// The revision whose saved values go by the dates of filters as they are read since 0.6.0. A
/// change by an older version makes a later revision and leaves this. Empty while cells wait for
/// results: an older version may work those out with its own reading and make no revision, so the
/// next open reads the dates of filters again.
const DATES_READ: &str = "filter_dates_read";

/// Go by the dates of filters as 0.6.0 read them: values that it saved belong to another view.
fn read_otherwise(places: &mut Places) {
    places.tables.iter_mut().filter(|t| t.read_anew).for_each(|t| t.state = !t.state);
}

/// The sheet cells a table formula reads, as written.
pub(crate) fn cells_read(formula: &str) -> Vec<CellRef> {
    references(formula).map(|refs| refs.into_iter().filter_map(|r| match r { Reference::Cell { cell, .. } => Some(cell), _ => None }).collect()).unwrap_or_default()
}

/// A cell as [`CellRef::same`] compares it.
fn place(c: &CellRef) -> (String, u32, u32) {
    (c.sheet.to_lowercase(), c.row, c.column)
}

/// The tables a formula reads whole columns of (lowercase).
pub(crate) fn tables_read(formula: &str) -> Vec<String> {
    references(formula)
        .map(|refs| refs.into_iter().filter_map(|r| match r { Reference::Column { table, .. } | Reference::Table { table, .. } | Reference::Columns { table, .. } => Some(table.to_lowercase()), _ => None }).collect())
        .unwrap_or_default()
}

/// The sheets whose cells a formula reads (lowercase).
pub(crate) fn sheets_read(formula: &str) -> Vec<String> {
    references(formula)
        .map(|refs| refs.into_iter().filter_map(|r| match r { Reference::Cell { cell, .. } => Some(cell.sheet.to_lowercase()), Reference::Range { range, .. } => Some(range.sheet.to_lowercase()), _ => None }).collect())
        .unwrap_or_default()
}

/// What a cell says whose formula lost a reference.
const LOST: &str = "a cell this formula reads is gone, or an earlier version lost track of it: enter the reference again where the formula says #REF!";

/// What the slots of a circle show.
pub(crate) const CIRCLE: &str = "#CIRC!";
/// And what they say.
const ROUND: &str = "circular reference: this formula depends on its own value through the Tables and cells it reads. Change one of them, or this formula";

/// Whether a table cell was found in a circle that an earlier version accepted ([`crate::mend`]).
pub(crate) fn is_circle(c: &storage::TableCell) -> bool {
    matches!(&c.value, Some(CellValue::Error(e)) if e == CIRCLE)
}

/// See [`Workbook::slots_fed`].
pub(crate) struct Fed {
    pub edges: BTreeMap<u32, BTreeSet<u32>>,
    /// Too much is behind hidden sheets to follow all of it: there can be a circle more.
    pub partly: bool,
}

/// Why table cells have no value, by slot.
pub(crate) fn refusals(cells: &[storage::TableCell]) -> HashMap<u32, String> {
    let why = |c: &storage::TableCell| match &c.value {
        Some(CellValue::Refused(why)) => Some(why.clone()),
        Some(CellValue::Error(e)) if e == "#REF!" && crate::table_formula::lost_reference(&c.formula) => Some(LOST.to_string()),
        _ if is_circle(c) => Some(ROUND.to_string()),
        _ => None,
    };
    cells.iter().filter_map(|c| Some((c.slot, why(c)?))).collect()
}

/// The view that the value of each table cell belongs to, by slot, as the cells are `placed`.
fn views_at(places: &Places, cells: &[storage::TableCell], placed: Vec<SlotCell>) -> HashMap<u32, u64> {
    let placed: HashMap<u32, CellRef> = placed.into_iter().map(|p| (p.slot, p.cell)).collect();
    cells.iter().filter(|c| c.value.is_some()).map(|c| (c.slot, places.reads(&c.formula, placed.get(&c.slot)).view)).collect()
}

/// The table cells that have a result.
pub(crate) fn with_value(cells: &[storage::TableCell]) -> BTreeSet<u32> {
    cells.iter().filter(|c| c.value.is_some()).map(|c| c.slot).collect()
}

/// What one pass over the anchors changed.
#[derive(Default)]
pub(crate) struct Delta {
    /// Linked cells whose saved value changed.
    cells: Vec<CellRef>,
    /// Tables (lowercase) whose formulas read those cells or were rewritten.
    tables: BTreeSet<String>,
    /// Table cells whose formulas were rewritten.
    slots: BTreeSet<u32>,
}

/// `None` when `input` is not a table formula: not a formula, or one the sheet engine reads.
/// Otherwise the formula as stored (bare cells qualified by their sheet, no `=`) when it can
/// be computed as a table cell's formula, reading sheet cells from the live sheets (entering
/// it links them), or what is wrong with it. A formula reads a table when it names one, or
/// points into the area of one by address or through a defined name.
pub(crate) fn table_cell_problem(db: &Db, sheet: u32, row: u32, column: u32, input: &str) -> Result<Option<std::result::Result<String, crate::sheets::FormulaProblem>>> {
    if !input.trim_start().starts_with('=') {
        return Ok(None);
    }
    let places = Places::load(db)?;
    let router = Router::new(db, &places, true, None);
    problem_in(db, &places, &router, sheet, row, column, input, true)
}

#[allow(clippy::too_many_arguments)]
fn problem_in(db: &Db, places: &Places, router: &Router, sheet: u32, row: u32, column: u32, input: &str, compute: bool) -> Result<Option<std::result::Result<String, crate::sheets::FormulaProblem>>> {
    // `[@column]` beside a Table is that Table's.
    let named = if input.contains("[@") {
        let name = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).name_of(sheet)?;
        places.name_this_row(input, &name, column + 1)
    } else {
        None
    };
    let input = named.as_deref().unwrap_or(input);
    let trimmed = input.trim_start();
    if !trimmed.starts_with('=') {
        return Ok(None);
    }
    let (found, home) = {
        let sheets = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
        (sheets.check_formula(sheet, row, column, input)?, sheets.name_of(sheet)?)
    };
    let qualified = crate::table_formula::qualify_cells(trimmed, &home);
    let refs = qualified.as_ref().ok().and_then(|(q, _)| references(q).ok()).unwrap_or_default();
    let addressed = places.addressed(&refs);
    // The sheet engine reports names it does not know as tables only after `name[`; a table
    // named alone (`SORT(orders)`) reads as an unknown name there, unless a name defines it.
    let unknown_table = found.as_ref().is_some_and(|p| p.message.starts_with("Table not found"));
    if addressed {
        // Anything else the sheet engine finds wrong is wrong here too.
        if let Some(p) = found.filter(|_| !unknown_table) {
            return Ok(Some(Err(p)));
        }
    } else {
        let names = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).names();
        let names_table = found.is_none() && refs.iter().any(|r| match r {
            Reference::Table { table, .. } => !names.iter().any(|n| n.name.eq_ignore_ascii_case(table)) && db.table_exists(table).unwrap_or(false),
            _ => false,
        });
        // A formula our reader cannot follow, although it points into a Table.
        let unread = qualified.is_err() && {
            let mut sheets = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
            sheets.set_table_areas(places.areas(), places.area_names());
            sheets.reads_table_area(&home, trimmed)
        };
        if let Some(p) = found.filter(|_| unread && !unknown_table) {
            return Ok(Some(Err(p)));
        }
        if let Some(problem) = qualified.as_ref().ok().and_then(|(q, _)| places.indirect(q, &home)) {
            return Ok(Some(Err(crate::sheets::FormulaProblem { message: problem, position: (input.chars().count() - trimmed.chars().count()) as u32 })));
        }
        if !unknown_table && !names_table && !unread {
            return Ok(None);
        }
    }
    if crate::sheets::mentions_link_sheet(trimmed) {
        return Ok(Some(Err(crate::sheets::FormulaProblem { message: format!("{LINK_SHEET} is reserved for Alephgrid's own use"), position: 0 })));
    }
    let lead = input.chars().count() - trimmed.chars().count();
    let problem = |message: String, at: usize| crate::sheets::FormulaProblem { message, position: (lead + at) as u32 };
    let (qualified, back) = match qualified {
        Ok(q) => q,
        Err(e) => return Ok(Some(Err(problem(e.message, e.span.start)))),
    };
    let at = CellRef { sheet: home, row: row + 1, column: column + 1 };
    let checked = if compute { router.route(&qualified, 1, Some(&at))?.map(|_| ()) } else { router.check(&qualified, Some(&at))?.map_or(Ok(()), Err) };
    Ok(Some(match checked {
        Ok(()) => Ok(qualified.trim_start_matches('=').to_string()),
        Err(r) => Err(problem(r.error.message, back(r.error.span.start))),
    }))
}

/// The table-formula type a cell value gets; a change of type changes the column's type.
fn kind(v: &CellValue) -> u8 {
    match v {
        CellValue::Text(_) => 1,
        CellValue::Bool(_) => 2,
        CellValue::Blank | CellValue::Number(_) | CellValue::Error(_) => 0,
        CellValue::Array(_) => 3,
        // Only slots hold these; a sheet cell never does.
        CellValue::Formula { .. } | CellValue::Refused(_) => 0,
    }
}

impl Workbook {
    /// Bring links and table cells up to date, inside the caller's transaction (see
    /// [`Self::sync_anchors`] and the module documentation). Table cells whose inputs
    /// changed are recomputed, in rounds, until no value changes: a table cell's value can
    /// change sheet cells that table formulas read, which can change other table cells.
    /// Circular references between sheets and tables are refused before anything is
    /// computed.
    pub(crate) fn sync_links(&mut self) -> Result<()> {
        let places = Places::load(&self.db())?;
        self.dates_anew = places.tables.iter().any(|t| t.read_anew);
        let digest = places.digest();
        // A change of the sheets syncs as part of it and again at the end of the transaction:
        // with nothing changed in between there is nothing to do.
        if self.synced.is_some() && self.synced == Some(self.sync_state(digest)?) {
            return Ok(());
        }
        // What formulas use was found out when they were stale, which may have been earlier in
        // this change.
        let used = std::mem::take(&mut self.carried).used;
        self.carried.used = used;
        self.route_strays(&places, digest)?;
        // Most workbooks have no links: one small query, before anything is parsed.
        let candidates: i64 = storage::one(
            &self.conn,
            "SELECT (SELECT count(*) FROM _rf_links) + (SELECT count(*) FROM _rf_table_cells)
                  + (SELECT count(*) FROM _rf_columns WHERE language = 'sheet' AND contains(formula, '!'))",
            [],
            |r| r.get(0),
        )?;
        self.rows_read.clear();
        if candidates > 0 {
            self.sync_slots(&places)?;
        }
        self.note_shown_rows()?;
        self.searched = Some((self.sheet_epoch, digest));
        self.synced = Some(self.sync_state(digest)?);
        Ok(())
    }

    /// Everything [`Self::sync_links`] goes by, in brief.
    fn sync_state(&self, digest: u64) -> Result<(u64, u64, u64, String)> {
        let state = storage::one(
            &self.conn,
            "SELECT concat_ws('/', (SELECT sum(gen) FROM _rf_tables), (SELECT count(*) FROM _rf_tables WHERE data_rev = -1),
                (SELECT sum(hash(slot, formula)) FROM _rf_table_cells),
                (SELECT sum(hash(table_name, name, formula)) FROM _rf_columns WHERE formula IS NOT NULL))",
            [],
            |r| r.get(0),
        )?;
        Ok((self.txn_revision, self.sheet_epoch, digest, state))
    }

    /// Turn formulas that point into a Table without being table cells into table cells. A
    /// typed formula is routed as it is entered; these came with a copy, a fill, an import,
    /// an undo, or a Table that was put over cells formulas already read.
    pub(crate) fn route_strays(&mut self, places: &Places, digest: u64) -> Result<()> {
        let moved = self.sheets().set_table_areas(places.areas(), places.area_names());
        if moved && self.sheets().reevaluate() {
            self.sheet_epoch += 1;
            self.derived_sheets = true;
            self.save_sheets()?;
        }
        let current = self.searched.is_some_and(|(epoch, d)| d == digest && (self.typing || epoch == self.sheet_epoch));
        if current || places.tables.is_empty() {
            return Ok(());
        }
        let strays = self.sheets().stray_formulas();
        if strays.is_empty() {
            return Ok(());
        }
        let mut held = Vec::new();
        for (index, cell, content) in strays {
            // One our own reader cannot follow is kept as it is, and says so in its cell.
            let formula = crate::table_formula::qualify_cells(&content, &cell.sheet).map(|(q, _)| q).unwrap_or(content);
            let formula = formula.trim_start_matches('=');
            let slot = storage::add_table_cell(&self.conn, formula)?;
            let spills = self.db().table_cell_spills(formula) || crate::formula_route::may_spill(formula);
            if spills {
                self.sheets().ensure_spill_sheet(slot)?;
            }
            held.push((index, cell, crate::sheets::slot_input(slot, spills)));
        }
        self.sheet_epoch += 1;
        self.derived_sheets = true;
        self.sheets().hold_slots(&held)?;
        self.save_sheets()
    }

    /// The views the values of address-reading table cells belong to, before a change: one
    /// that differs afterwards makes the value stale. And which table cells are on a sheet.
    pub(crate) fn note_routes(&mut self) -> Result<()> {
        if self.routed.is_some() && self.standing.is_some() {
            return Ok(());
        }
        let cells = storage::table_cells(&self.conn)?;
        let placed = if cells.is_empty() { Vec::new() } else { self.sheets().slot_cells() };
        self.standing = Some(placed.iter().map(|p| p.slot).collect());
        if self.routed.is_none() {
            let mut routed = HashMap::new();
            if !cells.is_empty() {
                let mut places = Places::load(&self.db())?;
                if places.tables.iter().any(|t| t.read_anew) && !self.dates_read()? {
                    read_otherwise(&mut places);
                }
                routed = views_at(&places, &cells, placed);
            }
            self.routed = Some(routed);
        }
        Ok(())
    }

    /// The view that the value of each table cell belongs to, by slot.
    fn views_of(&self, places: &Places, cells: &[storage::TableCell]) -> HashMap<u32, u64> {
        views_at(places, cells, self.sheets().slot_cells())
    }

    fn dates_read(&self) -> Result<bool> {
        Ok(storage::meta_get(&self.conn, DATES_READ)?.is_some_and(|r| storage::revision(&self.conn).is_ok_and(|now| r == now.to_string())))
    }

    /// At the end of a change: its values go by the dates of filters as they are read now.
    pub(crate) fn note_dates_read(&self, revision: u64) -> Result<()> {
        if self.dates_anew && self.waiting.is_empty() {
            storage::meta_set(&self.conn, DATES_READ, &revision.to_string())?;
        }
        Ok(())
    }

    /// Cells wait from here on, perhaps without a new revision. Should 0.6.0 open the file before
    /// they are worked out, it does that by its own reading of dates, and makes no revision either.
    pub(crate) fn forget_dates_read(&self) -> Result<()> {
        if storage::meta_get(&self.conn, DATES_READ)?.is_some_and(|r| !r.is_empty()) {
            storage::meta_set(&self.conn, DATES_READ, "")?;
        }
        Ok(())
    }

    /// After opening: results that 0.6.0 or older saved for a Table with a filter such as `4/1/27`,
    /// which it read as a day in the year 4, are marked as out of date, and the cells among them
    /// wait for [`crate::Reader::waiting_results`]. Reads no rows, and writes nothing where there
    /// is no such filter. True when pivots are to follow with [`Workbook::calculate_pivots`].
    pub fn renew_filter_dates(&mut self) -> Result<bool> {
        if self.in_txn() {
            bail!("a change is in progress");
        }
        let tables = crate::sheettables::tables_read_anew(&self.db())?;
        if tables.is_empty() {
            return Ok(false);
        }
        // Set by the change itself, with the places it loads.
        self.routed = Some(HashMap::new());
        let m = Mutation { id: None, op: crate::recalc::MARK, actor: None, summary: "Marked results as out of date".into() };
        let done = self.run_mutation(&m, None, |wb| wb.mark_dates(&tables), |_| None);
        if done.is_err() {
            // The next change goes by the file: what was not marked is worked out then.
            self.routed = None;
        }
        Ok(done?.1)
    }

    fn mark_dates(&mut self, tables: &[String]) -> Result<bool> {
        let cells = storage::table_cells(&self.conn)?;
        if !cells.is_empty() {
            let mut places = Places::load(&self.db())?;
            let views = self.views_of(&places, &cells);
            if !self.dates_read()? {
                read_otherwise(&mut places);
                let old = self.views_of(&places, &cells);
                let revision = storage::revision(&self.conn)?;
                let mut waiting = self.waiting.clone();
                let placed = self.sheets().slot_cells();
                for p in placed.iter().filter(|p| views.get(&p.slot) != old.get(&p.slot)) {
                    waiting.entry(p.slot).or_insert(revision);
                }
                self.set_waiting(waiting)?;
            }
            self.routed = Some(views);
        }
        crate::faults::check("mark_dates")?;
        self.mark_pivots(tables)
    }

    /// See [`Self::sync_links`].
    fn sync_slots(&mut self, places: &Places) -> Result<()> {
        let mut cells = storage::table_cells(&self.conn)?;
        let placed = if cells.is_empty() { Vec::new() } else { self.sheets().slot_cells() };
        let index: HashMap<u32, usize> = cells.iter().enumerate().map(|(i, c)| (c.slot, i)).collect();
        let in_use: BTreeSet<u32> = placed.iter().map(|p| p.slot).filter(|s| index.contains_key(s)).collect();
        let stood = self.standing.replace(in_use.clone()).unwrap_or_else(|| with_value(&cells));
        self.step.went.extend(stood.difference(&in_use));
        self.step.went.retain(|slot| !in_use.contains(slot));
        let delta = self.sync_anchors(&mut cells, &in_use, &stood)?;
        if cells.is_empty() {
            return self.set_waiting(Default::default());
        }
        // A cell that is gone is not kept up to date: if an undo brings it back, its value is
        // worked out again.
        for c in cells.iter_mut().filter(|c| c.value.is_some() && !in_use.contains(&c.slot)) {
            storage::clear_table_cell_value(&self.conn, c.slot)?;
            c.value = None;
        }
        self.sheets().set_table_cells(cells.iter().map(|c| (c.slot, c.formula.clone())).collect());
        if in_use.is_empty() {
            return self.set_waiting(Default::default());
        }
        let mut waiting = self.waiting.clone();
        waiting.retain(|slot, _| in_use.contains(slot));
        let readers = self.db().table_readers()?;
        let at: HashMap<u32, &CellRef> = placed.iter().map(|p| (p.slot, &p.cell)).collect();
        let mut reads: HashMap<u32, Reads> = cells.iter().filter(|c| in_use.contains(&c.slot)).map(|c| (c.slot, places.reads(&c.formula, at.get(&c.slot).copied()))).collect();
        let held_back = self.unmended.clone().unwrap_or_default();
        let (mut circle, partly) = self.check_cross_cycles(&cells, &reads, &placed, &in_use, &readers)?;
        waiting.retain(|slot, _| !circle.contains(slot) && !held_back.contains(slot));
        let from_rows = self.asked_from_rows(&placed)?;
        self.forget_kept(from_rows.iter().filter_map(|slot| reads.get(slot)), &readers);
        let mut carried = self.carry_over(places)?;
        carried.used = std::mem::take(&mut self.carried.used);
        let viewed = self.routed.clone().unwrap_or_default();
        let affected = |changed: BTreeSet<String>| -> BTreeSet<String> {
            let mut out = changed.clone();
            let mut stack: Vec<String> = changed.into_iter().collect();
            while let Some(t) = stack.pop() {
                for r in readers.get(&t).into_iter().flatten() {
                    if out.insert(r.clone()) {
                        stack.push(r.clone());
                    }
                }
            }
            out
        };
        let changing: BTreeSet<String> = storage::changing_tables(&self.conn)?.into_iter().map(|t| t.to_lowercase()).collect();
        let mut dirty = affected(changing.difference(&self.settled).cloned().chain(delta.tables.iter().cloned()).collect());
        let mut changed_cells = delta.cells;
        let mut rewritten = delta.slots;
        let mut wrote = !rewritten.is_empty();
        let rounds = in_use.len() + 2;
        // A circle too far behind hidden sheets to be found: what goes on changing shows `#CIRC!`. Then each
        // is worked out by itself, with the others as they are. One that this reaches again feeds itself and
        // stays in the circle; another only read it, and has a value of its own.
        let mut marked: std::collections::VecDeque<u32> = Default::default();
        if partly {
            let known: Vec<u32> = cells.iter().filter(|c| is_circle(c) && in_use.contains(&c.slot) && !circle.contains(&c.slot)).map(|c| c.slot).collect();
            // Those that take long are worked out after the change, like others.
            if !self.put_off(known.iter().filter_map(|slot| reads.get(slot)), false)? {
                circle.extend(&known);
                marked.extend(known);
            }
        }
        let mut tried: BTreeSet<u32> = marked.iter().copied().collect();
        let mut trying: Option<u32> = None;
        // Rounds since all was at rest.
        let mut unrest = 0;
        for round in 0.. {
            for c in cells.iter().filter(|c| rewritten.contains(&c.slot) && in_use.contains(&c.slot)) {
                reads.insert(c.slot, places.reads(&c.formula, at.get(&c.slot).copied()));
            }
            let reached = |r: &Reads| r.tables.iter().any(|t| dirty.contains(t)) || r.cells.iter().any(|r| changed_cells.iter().any(|x| x.same(r)));
            let itself = trying.filter(|slot| !rewritten.contains(slot) && reads.get(slot).is_some_and(reached));
            if let Some(slot) = itself {
                circle.insert(slot);
                waiting.remove(&slot);
                trying = None;
            }
            let stale: Vec<usize> = cells.iter().enumerate().filter(|(_, c)| in_use.contains(&c.slot) && !circle.contains(&c.slot) && !held_back.contains(&c.slot) && {
                let r = &reads[&c.slot];
                c.value.is_none()
                    || rewritten.contains(&c.slot)
                    || r.always
                    || (round == 0 && (from_rows.contains(&c.slot) || is_circle(c)))
                    || (round == 0 && viewed.get(&c.slot) != Some(&r.view))
                    || r.tables.iter().any(|t| dirty.contains(t) && !(round == 0 && carried.spares(t, r)))
                    || r.cells.iter().any(|r| changed_cells.iter().any(|x| x.same(r)))
            }).map(|(i, _)| i).collect();
            let mut writes: Vec<(u32, CellValue)> = Vec::new();
            let mut inputs: Vec<(u32, Inputs)> = Vec::new();
            if !stale.is_empty() {
                let used = crate::recalc::block_columns_used(&cells, &in_use);
                // Cells with an earlier result can show it for a while.
                let (all, kept) = (&cells, &reads);
                let of = |fresh: bool| stale.iter().map(move |i| &all[*i]).filter(move |c| c.value.is_none() == fresh).map(move |c| &kept[&c.slot]);
                let (later, fresh_later) = (self.put_off(of(false), false)?, self.put_off(of(true), true)?);
                let put_off = |c: &storage::TableCell| if c.value.is_some() { later } else { fresh_later };
                let db = self.db();
                let router = Router::new(&db, places, false, Some(&used));
                router.know(&carried);
                let place = |slot: u32| at.get(&slot).copied();
                if carried.adjusts() {
                    // What the stale cells need is what formulas use of the earlier values.
                    // Those left out are not known, so their cells wait, as they do for a scan.
                    let used = router.needs(&stale.iter().map(|i| (cells[*i].formula.as_str(), place(cells[*i].slot))).collect::<Vec<_>>(), later || fresh_later)?;
                    carried.used.extend(used);
                    carried.adjust(&db, self.plainly)?;
                    router.know(&carried);
                }
                let asked = |off: bool| stale.iter().map(|i| &cells[*i]).filter(|c| put_off(c) == off).map(|c| (c.formula.as_str(), place(c.slot))).collect::<Vec<_>>();
                let of_rows = router.gather_cells(&asked(true))?;
                let of_rows: HashSet<u32> = stale.iter().map(|i| &cells[*i]).filter(|c| put_off(c)).zip(of_rows).filter(|(_, rows)| *rows).map(|(c, _)| c.slot).collect();
                gather(&router, &asked(false))?;
                for i in &stale {
                    crate::faults::check("table_cell")?;
                    let c = &cells[*i];
                    let routed = if of_rows.contains(&c.slot) { None } else if put_off(c) { router.cheaply(&c.formula, c.slot, place(c.slot))? } else { Some(router.route(&c.formula, c.slot, place(c.slot))?) };
                    let Some(routed) = routed else {
                        waiting.insert(c.slot, self.txn_revision);
                        if c.value.is_none() {
                            // Nothing to show yet, and not the 0 a blank cell reads as.
                            writes.push((c.slot, CellValue::Text(String::new())));
                            inputs.push((c.slot, Inputs::default()));
                        }
                        continue;
                    };
                    waiting.remove(&c.slot);
                    let (value, needs) = crate::recalc::settle(routed, &reads[&c.slot]);
                    if c.value.as_ref() != Some(&value) {
                        writes.push((c.slot, value));
                        inputs.push((c.slot, needs));
                    }
                }
            }
            if let Some(slot) = itself {
                writes.push((slot, CellValue::Error(CIRCLE.into())));
                inputs.push((slot, Inputs::default()));
            }
            storage::set_table_cell_values(&self.conn, &writes)?;
            for (slot, value) in &writes {
                if let Some(c) = index.get(slot).and_then(|i| cells.get_mut(*i)) {
                    c.value = Some(value.clone());
                }
            }
            unrest += 1;
            // Results stored after a change that keep making others wait, too, are in such a circle.
            let chased = partly && writes.is_empty() && self.chained > in_use.len() + 2 && !waiting.is_empty();
            if chased {
                writes = waiting.keys().filter(|slot| in_use.contains(slot)).map(|slot| (*slot, CellValue::Error(CIRCLE.into()))).collect();
                waiting.clear();
            }
            if writes.is_empty() {
                let Some(slot) = marked.pop_front() else { break };
                circle.remove(&slot);
                trying = Some(slot);
                (dirty, changed_cells, rewritten, unrest) = (BTreeSet::new(), Vec::new(), BTreeSet::from([slot]), 0);
                continue;
            }
            if chased || unrest >= rounds && partly {
                // An earlier version took the circle, so it stands against no change.
                writes.iter_mut().for_each(|(_, v)| *v = CellValue::Error(CIRCLE.into()));
                storage::set_table_cell_values(&self.conn, &writes)?;
                for (slot, value) in &writes {
                    if let Some(c) = index.get(slot).and_then(|i| cells.get_mut(*i)) {
                        c.value = Some(value.clone());
                    }
                    circle.insert(*slot);
                    if !chased && tried.insert(*slot) {
                        marked.push_back(*slot);
                    }
                }
                waiting.retain(|slot, _| !circle.contains(slot));
                inputs = writes.iter().map(|(slot, _)| (*slot, Inputs::default())).collect();
                (trying, unrest) = (None, 0);
            } else if unrest >= rounds {
                bail!("the values of sheet cells and the tables they read kept changing; check for a circular reference through INDIRECT or OFFSET");
            }
            self.sheets().set_refusals(refusals(&cells));
            self.sheets().set_slot_values(&writes, &inputs)?;
            self.slots_written = true;
            wrote = true;
            let next = self.sync_anchors(&mut cells, &in_use, &in_use)?;
            dirty = affected(next.tables);
            changed_cells = next.cells;
            rewritten = next.slots;
        }
        if carried.adjusts() {
            // No cell was stale now: none needs them, or an earlier pass of this change did it.
            carried.adjust(&self.db(), self.plainly)?;
        }
        self.carried = carried;
        self.settled = storage::changing_tables(&self.conn)?.into_iter().map(|t| t.to_lowercase()).collect();
        self.routed = Some(reads.iter().map(|(slot, r)| (*slot, r.view)).collect());
        let by_place: BTreeSet<&str> = reads.values().filter(|r| r.addressed).flat_map(|r| r.tables.iter().map(String::as_str)).collect();
        for t in places.tables.iter().filter(|t| !t.view.is_identity() && by_place.contains(t.table.to_lowercase().as_str())) {
            let gen = storage::table_meta(&self.conn, &t.table)?.gen;
            self.rows_read.insert(t.table.clone(), (gen, t.view.clone()));
        }
        if wrote {
            self.sheet_epoch += 1;
            self.derived_sheets = true;
            self.save_sheets()?;
        }
        if !self.doubted.is_empty() {
            waiting.extend(cells.iter().filter(|c| !circle.contains(&c.slot) && reads.get(&c.slot).is_some_and(|r| self.doubts(r))).map(|c| (c.slot, self.txn_revision)));
        }
        waiting.extend(self.unsaved.iter().filter(|slot| in_use.contains(slot) && !held_back.contains(slot)).map(|slot| (*slot, self.txn_revision)));
        // This change worked out results that a calculation by hand waits for. They are read once
        // more: what reads them is worked out as they are stored, not within an edit.
        if !self.asked.is_empty() && self.sheets().calculation().options.manual {
            for slot in self.waiting.keys().filter(|slot| in_use.contains(slot)) {
                waiting.entry(*slot).or_insert(self.txn_revision);
            }
        }
        // Results that keep making others wait go round in a circle nothing else can see.
        if self.chained > in_use.len() + 2 && !waiting.is_empty() {
            bail!("these cells and the tables they read kept changing each other; check for a circular reference through INDIRECT or OFFSET");
        }
        self.set_waiting(waiting)
    }

    /// The slots whose formulas someone asked to calculate (see [`Workbook::calculate`]), once.
    fn asked_from_rows(&mut self, placed: &[SlotCell]) -> Result<BTreeSet<u32>> {
        let Some(sheet) = self.from_rows.take() else { return Ok(BTreeSet::new()) };
        let name = sheet.map(|s| self.sheets().name_of(s)).transpose()?;
        Ok(placed.iter().filter(|p| name.as_ref().is_none_or(|n| p.cell.sheet == *n)).map(|p| p.slot).collect())
    }

    /// Drop the totals and looked-up columns kept in memory of every Table that formulas with
    /// these `reads` reach, as if its data had changed. Not closed: a read that began before this
    /// can still hold an old looked-up column, and keep what it works out from it afterwards. The
    /// data revisions are the same, so that value is used until one of its Tables changes.
    fn forget_kept<'r>(&self, reads: impl Iterator<Item = &'r Reads>, readers: &HashMap<String, Vec<String>>) {
        let mut tables: BTreeSet<String> = reads.flat_map(|r| r.tables.iter().cloned()).collect();
        let mut next: Vec<String> = tables.iter().cloned().collect();
        while let Some(t) = next.pop() {
            next.extend(readers.iter().filter(|(_, by)| by.contains(&t)).map(|(read, _)| read.clone()).filter(|read| tables.insert(read.clone())));
        }
        if tables.is_empty() {
            return;
        }
        let of = |revisions: &[(String, u64)]| revisions.iter().any(|(t, _)| tables.contains(&t.to_lowercase()));
        self.shared().lookups.lock().unwrap_or_else(|e| e.into_inner()).forget(of);
        self.shared().routed.lock().unwrap_or_else(|e| e.into_inner()).forget(of);
    }

    /// Refuse circular references between table cells ([`Self::slots_fed`]). A circle that an earlier
    /// version accepted is there already and shows as one: it does not stand against changes, and
    /// its slots are given back.
    fn check_cross_cycles(&self, cells: &[storage::TableCell], slot_reads: &HashMap<u32, Reads>, placed: &[SlotCell], in_use: &BTreeSet<u32>, readers: &HashMap<String, Vec<String>>) -> Result<(BTreeSet<u32>, bool)> {
        let Fed { edges, partly } = self.slots_fed(slot_reads, placed, in_use, readers)?;
        // Those of a failed check too: the circle can be an old one that is not marked yet.
        let known: BTreeSet<u32> = cells.iter().filter(|c| is_circle(c)).map(|c| c.slot).chain(self.unmended.iter().flatten().copied()).collect();
        let mut out = BTreeSet::new();
        for circle in crate::mend::circles(&edges) {
            if circle.is_subset(&known) {
                out.extend(circle);
                continue;
            }
            let name = |slot: u32| placed.iter().find(|p| p.slot == slot).map(|p| p.cell.text((false, false))).unwrap_or_else(|| format!("table cell {slot}"));
            let start = *circle.iter().find(|s| !known.contains(s)).unwrap_or(&0);
            // The shortest way round.
            let mut from: BTreeMap<u32, u32> = BTreeMap::new();
            let mut queue = std::collections::VecDeque::from([start]);
            while let Some(s) = queue.pop_front().filter(|_| !from.contains_key(&start)) {
                for n in edges.get(&s).into_iter().flatten().filter(|n| circle.contains(n)) {
                    from.entry(*n).or_insert_with(|| { queue.push_back(*n); s });
                }
            }
            let mut path = vec![start];
            while let Some(s) = path.last().and_then(|s| from.get(s)).filter(|_| path.len() == 1 || path.last() != Some(&start)) {
                path.push(*s);
            }
            path.reverse();
            if path.len() == 2 {
                bail!("circular reference: {} depends on its own value through the tables and sheet cells its formula reads", name(start));
            }
            bail!("circular reference: {} (through the tables and sheet cells their formulas read)", path.into_iter().map(name).collect::<Vec<_>>().join(" → "));
        }
        Ok((out, partly))
    }

    /// The slots that feed each slot: a table cell reads tables (and the tables those read), whose
    /// formulas read sheet cells, which may depend on table cells through sheet formulas; the cells
    /// a table cell reads directly count too.
    pub(crate) fn slots_fed(&self, slot_reads: &HashMap<u32, Reads>, placed: &[SlotCell], in_use: &BTreeSet<u32>, readers: &HashMap<String, Vec<String>>) -> Result<Fed> {
        // Tables each table reads, from who reads whom.
        let mut reads: HashMap<String, Vec<String>> = HashMap::new();
        for (read, by) in readers {
            for r in by {
                reads.entry(r.clone()).or_default().push(read.clone());
            }
        }
        let mut table_cells: HashMap<String, Vec<CellRef>> = HashMap::new();
        for (t, _, f) in self.all_sheet_formulas()? {
            table_cells.entry(t.to_lowercase()).or_default().extend(cells_read(&f));
        }
        // 0.6.0 did not look at formulas on hidden sheets. One of those with too many cells to
        // follow must not stand against every change of a workbook that was fine.
        let hidden: HashSet<u32> = {
            let sheets = self.sheets();
            let mut shown: HashMap<&str, bool> = HashMap::new();
            placed.iter().filter(|p| !*shown.entry(p.cell.sheet.as_str()).or_insert_with(|| sheets.visible_sheet(&p.cell.sheet).is_some())).map(|p| p.slot).collect()
        };
        // What feeds the cells that Tables read, by the Tables: many formulas read the same.
        let mut through: HashMap<Vec<String>, Feeding> = HashMap::new();
        let mut edges: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        let mut partly = false;
        for (slot, own) in slot_reads {
            let mut first = own.tables.to_vec();
            first.sort_unstable();
            let of_tables = through.entry(first).or_insert_with_key(|first| {
                let mut tables: BTreeSet<String> = first.iter().cloned().collect();
                let mut stack = first.clone();
                while let Some(t) = stack.pop() {
                    for r in reads.get(&t).into_iter().flatten() {
                        if tables.insert(r.clone()) {
                            stack.push(r.clone());
                        }
                    }
                }
                let feed: Vec<CellRef> = tables.iter().flat_map(|t| table_cells.get(t).cloned().unwrap_or_default()).collect();
                if feed.is_empty() { Feeding::default() } else { self.sheets().slots_feeding(&feed, &[]) }
            });
            let own_cells = if own.cells.is_empty() { Feeding::default() } else { self.sheets().slots_feeding(&own.cells, &[]) };
            let mut feeds = BTreeSet::new();
            for found in [&*of_tables, &own_cells] {
                feeds.extend(found.slots.iter().copied());
                partly |= found.partly;
                if let Some(why) = found.refused.as_ref().filter(|_| !hidden.contains(slot)) {
                    bail!("{why}");
                }
            }
            // Ranges of ordinary cells are followed when there are few enough; the sheet engine
            // finds a circle through the others itself.
            if !own.ranges.is_empty() {
                feeds.extend(self.sheets().slots_feeding(&[], &own.ranges).slots);
            }
            edges.insert(*slot, feeds.into_iter().filter(|s| in_use.contains(s)).collect());
        }
        Ok(Fed { edges, partly })
    }

    /// Enter sheet cells. A formula naming a table (`=SUMIFS(orders[amount], …)`), which the
    /// sheet engine cannot read, becomes a table cell: its formula is checked and stored with
    /// a new result slot, and the sheet engine holds a reference to that slot.
    pub fn set_sheet_cells(&mut self, sheet: u32, inputs: &[crate::sheets::SheetInput]) -> Result<()> {
        self.set_sheet_cells_with(sheet, inputs, &[])
    }

    /// [`Self::set_sheet_cells`], with the rows that grow so that text of several lines shows.
    pub fn set_sheet_cells_with(&mut self, sheet: u32, inputs: &[crate::sheets::SheetInput], heights: &[crate::sheets::RowHeights]) -> Result<()> {
        let inputs = self.as_typed(sheet, inputs)?;
        self.set_sheet_results(sheet, &inputs, heights)
    }

    /// [`Self::set_sheet_cells_with`] for values that nobody typed (a scenario, what a tool worked
    /// out): a number is one in a cell with the format Text too, so that sums go on counting it.
    pub(crate) fn set_sheet_results(&mut self, sheet: u32, inputs: &[crate::sheets::SheetInput], heights: &[crate::sheets::RowHeights]) -> Result<()> {
        self.refuse_cells_under_tables(sheet, inputs)?;
        let mut inputs = inputs.to_vec();
        let new = self.table_formulas_of(sheet, &inputs)?;
        let spills: Vec<bool> = new.iter().map(|(_, f)| self.db().table_cell_spills(f) || crate::formula_route::may_spill(f)).collect();
        self.mutating("sheets", None, |wb| {
            for ((k, formula), spills) in new.iter().zip(spills) {
                let slot = storage::add_table_cell(&wb.conn, formula)?;
                if spills {
                    // The reference must find its sheet when the sheet engine reads it.
                    wb.sheet_epoch += 1;
                    wb.sheets().ensure_spill_sheet(slot)?;
                }
                inputs[*k].value = crate::sheets::slot_input(slot, spills);
            }
            wb.typing = true;
            let out = wb.with_sheets(|s| s.set_typed(sheet, &inputs, heights));
            wb.typing = false;
            out
        })
    }

    /// The table formulas among `inputs`, without their `=`, by place in the list (see
    /// [`Self::set_sheet_cells`]); an error says what is wrong with one.
    fn table_formulas_of(&self, sheet: u32, inputs: &[crate::sheets::SheetInput]) -> Result<Vec<(usize, String)>> {
        let formulas: Vec<(usize, &crate::sheets::SheetInput)> = inputs.iter().enumerate().filter(|(_, i)| i.value.trim_start().starts_with('=')).collect();
        let mut out = Vec::new();
        if formulas.is_empty() {
            return Ok(out);
        }
        let db = self.db();
        let places = Places::load(&db)?;
        // What the check asserts on goes by these places.
        self.sheets().set_table_areas(places.areas(), places.area_names());
        let router = Router::new(&db, &places, true, None);
        let mut compute = true;
        if !places.tables.is_empty() {
            let home = self.sheets().name_of(sheet)?;
            let qualified: Vec<(String, CellRef)> = formulas.iter().filter_map(|(_, i)| {
                let (q, _) = crate::table_formula::qualify_cells(i.value.trim_start(), &home).ok()?;
                Some((q, CellRef { sheet: home.clone(), row: i.row + 1, column: i.column + 1 }))
            }).collect();
            let reads: Vec<Reads> = qualified.iter().map(|(q, at)| places.reads(q, Some(at))).collect();
            compute = !self.put_off(reads.iter(), true)?;
            if compute && formulas.len() > 1 {
                // Read what they need together, not formula by formula.
                gather(&router, &qualified.iter().map(|(q, at)| (q.as_str(), Some(at))).collect::<Vec<_>>())?;
            }
        }
        for (k, i) in formulas {
            let at = format!("{}{}", crate::sheets::column_name(i.column), i.row + 1);
            if crate::sheets::slot_of(i.value.trim()).is_some() {
                bail!("{at}: {LINK_SHEET} is reserved for Alephgrid's own use");
            }
            match problem_in(&db, &places, &router, sheet, i.row, i.column, &i.value, compute)? {
                None => {}
                Some(Ok(formula)) => out.push((k, formula)),
                Some(Err(p)) => bail!("{at}: {} (at character {})", p.message, p.position + 1),
            }
        }
        Ok(out)
    }

    /// Bring the anchors and saved values of linked cells up to date, inside the caller's
    /// transaction:
    ///
    /// 1. follow anchors the sheet engine moved (row/column inserts and deletes, moves, sheet
    ///    renames, undo), rewriting the formulas that read those cells; a deleted cell
    ///    becomes `#REF!`;
    /// 2. keep exactly one anchor per cell that some formula reads;
    /// 3. save each cell's current value, and mark the tables whose inputs changed: a new
    ///    value changes their data revision, a new value type or a rewritten formula their
    ///    structure too.
    ///
    /// `slots` are the table cells in use; the cells their formulas read are linked too.
    /// Those of them that `stood` on a sheet before, too, follow moved cells like table formulas
    /// do. One that has just come is right as it stands. So is one that is on no sheet: nothing
    /// keeps its references, so it stays as it was when it went, and when undo brings it back
    /// after cells moved, `expect_same_cells` (`comesback.rs`) has looked at it. Earlier versions let
    /// these follow too, as far as they could: see `Loose` there.
    pub(crate) fn sync_anchors(&mut self, cells: &mut [storage::TableCell], slots: &BTreeSet<u32>, stood: &BTreeSet<u32>) -> Result<Delta> {
        let mut delta = Delta::default();
        let old = storage::links(&self.conn)?;
        let mut formulas = self.all_sheet_formulas()?;
        let slot_reads = |cells: &[storage::TableCell], without: &BTreeSet<u32>| -> Vec<CellRef> {
            cells.iter().filter(|c| slots.contains(&c.slot) && !without.contains(&c.slot)).flat_map(|c| cells_read(&c.formula)).collect()
        };
        let tracking = self.follow_ranges(cells, slots, stood, &mut delta)?;
        if old.is_empty() && formulas.iter().all(|(_, _, f)| cells_read(f).is_empty()) && slot_reads(cells, &BTreeSet::new()).is_empty() {
            if tracking {
                self.save_sheets()?;
            }
            return Ok(delta);
        }
        // 1. Where each anchor points now.
        let mut moved: Vec<(CellRef, Option<CellRef>)> = Vec::new();
        let mut missing: BTreeSet<u32> = BTreeSet::new();
        {
            let sheets = self.sheets();
            for l in &old {
                let now = match sheets.anchor(l.anchor) {
                    Anchor::At(c) => sheets.calculated_sheet(&c.sheet).map(|(_, sheet)| CellRef { sheet, ..c }),
                    Anchor::Gone => None,
                    Anchor::Missing => {
                        missing.insert(l.anchor);
                        sheets.calculated_sheet(&l.cell.sheet).map(|(_, sheet)| CellRef { sheet, ..l.cell.clone() })
                    }
                };
                if now.as_ref() != Some(&l.cell) {
                    moved.push((l.cell.clone(), now));
                }
            }
        }
        // Formulas can read thousands of cells, so they are looked up by their place.
        let mut moved_to: HashMap<(String, u32, u32), Option<CellRef>> = HashMap::new();
        for (from, to) in &moved {
            moved_to.entry(place(from)).or_insert_with(|| to.clone());
        }
        // The address in a formula that could not be checked may be that of another cell by now (`mend.rs`):
        // it is neither followed nor given an anchor that would vouch for it.
        let unchecked = self.unmended.clone().unwrap_or_default();
        let mut structure: BTreeSet<String> = BTreeSet::new();
        if !moved.is_empty() {
            // What is pasted over a cell takes its place. When formulas read both, nothing says after that
            // which of them each one read, so the step keeps what they said.
            let now_at = |l: &Link| match moved_to.get(&place(&l.cell)) {
                Some(to) => to.as_ref().map(place),
                None => Some(place(&l.cell)),
            };
            let mut ends: HashMap<(String, u32, u32), usize> = HashMap::new();
            old.iter().filter_map(now_at).for_each(|end| *ends.entry(end).or_default() += 1);
            let joined: HashSet<(String, u32, u32)> = old.iter().filter(|l| now_at(l).is_some_and(|end| ends[&end] > 1)).map(|l| place(&l.cell)).collect();
            let reads_joined = |f: &str| !joined.is_empty() && cells_read(f).iter().any(|c| joined.contains(&place(c)));
            for (t, name, f) in &formulas {
                let of = TextOf::Column { table: t.clone(), column: name.clone() };
                // Undo or redo has just given it the text that it has once the cells are back.
                if self.step.put.contains(&of) {
                    continue;
                }
                let map = |c: &CellRef| moved_to.get(&place(c)).cloned();
                let updated = rewrite_cells(f, map).map_err(|e| anyhow!("formula error: {e}"))?;
                let merged = reads_joined(f);
                if merged || updated.is_some() {
                    self.step_rewrites(of, f, merged);
                }
                if let Some(updated) = updated {
                    self.conn.execute("UPDATE _rf_columns SET formula = ? WHERE table_name = ? AND name = ?", duckdb::params![updated, t, name])?;
                    structure.insert(t.clone());
                }
            }
            if !structure.is_empty() {
                formulas = self.all_sheet_formulas()?;
            }
            for c in cells.iter_mut().filter(|c| slots.contains(&c.slot) && stood.contains(&c.slot) && !unchecked.contains(&c.slot)) {
                let map = |r: &CellRef| moved_to.get(&place(r)).cloned();
                // A formula only the sheet engine can read is left alone.
                let updated = rewrite_cells(&c.formula, map).unwrap_or(None);
                let merged = reads_joined(&c.formula);
                if merged || updated.is_some() {
                    self.step_rewrites(TextOf::Slot(c.slot), &c.formula, merged);
                }
                if let Some(updated) = updated {
                    storage::set_table_cell_formula(&self.conn, c.slot, &updated)?;
                    c.formula = updated;
                    delta.slots.insert(c.slot);
                }
            }
        }
        // 2. One anchor per cell read on a sheet, keeping existing anchors in place.
        let mut wanted: Vec<(CellRef, BTreeSet<String>)> = Vec::new();
        let mut known: HashMap<(String, u32, u32), usize> = HashMap::new();
        {
            let sheets = self.sheets();
            let mut names: HashMap<String, Option<String>> = HashMap::new();
            let mut want = |c: CellRef| -> Option<usize> {
                let sheet = names.entry(c.sheet.clone()).or_insert_with(|| sheets.calculated_sheet(&c.sheet).map(|(_, sheet)| sheet)).clone()?;
                let c = CellRef { sheet, ..c };
                Some(*known.entry(place(&c)).or_insert_with(|| {
                    wanted.push((c, BTreeSet::new()));
                    wanted.len() - 1
                }))
            };
            let mut by_tables = Vec::new();
            for (t, _, f) in &formulas {
                by_tables.extend(cells_read(f).into_iter().filter_map(|c| Some((want(c)?, t))));
            }
            slot_reads(cells, &unchecked).into_iter().for_each(|c| { want(c); });
            // An anchor there is stays.
            let there: HashSet<(String, u32, u32)> = old.iter().map(|l| place(&l.cell)).collect();
            cells.iter().filter(|c| unchecked.contains(&c.slot) && slots.contains(&c.slot)).flat_map(|c| cells_read(&c.formula)).filter(|c| there.contains(&place(c)) && !moved_to.contains_key(&place(c))).for_each(|c| { want(c); });
            for (at, t) in by_tables {
                wanted[at].1.insert(t.clone());
            }
        }
        let mut used: BTreeSet<u32> = BTreeSet::new();
        let mut assigned: Vec<(u32, CellRef, Option<&Link>)> = Vec::new();
        let mut held: Vec<Option<&Link>> = vec![None; wanted.len()];
        for l in &old {
            let now = moved_to.get(&place(&l.cell)).cloned().unwrap_or_else(|| Some(l.cell.clone()));
            if let Some(at) = now.and_then(|c| known.get(&place(&c))) {
                held[*at].get_or_insert(l);
            }
        }
        for ((w, _), l) in wanted.iter().zip(&held) {
            if let Some(l) = l {
                used.insert(l.anchor);
                assigned.push((l.anchor, w.clone(), Some(l)));
            }
        }
        let mut anchors: Vec<(u32, Option<CellRef>)> = Vec::new();
        // Undoing a step that moved cells has written the anchors back that were lost by it. They stay
        // in their rows, as doing the step again writes to the same ones.
        let mut back: HashMap<(String, u32, u32), u32> = HashMap::new();
        if self.is_flipping().is_some() && held.iter().any(Option::is_none) {
            back.extend(self.sheets().anchors_there().into_iter().filter(|(row, _)| !used.contains(row)).map(|(row, c)| (place(&c), row)));
        }
        let kept: BTreeSet<u32> = back.values().copied().collect();
        let mut next = 1u32;
        for (w, _) in wanted.iter().zip(&held).filter(|(_, l)| l.is_none()).map(|(w, _)| w) {
            let row = back.get(&place(w)).copied().unwrap_or_else(|| {
                while used.contains(&next) || kept.contains(&next) {
                    next += 1;
                }
                next
            });
            used.insert(row);
            assigned.push((row, w.clone(), None));
            anchors.push((row, Some(w.clone())));
        }
        for (anchor, cell, link) in &assigned {
            if link.is_some() && missing.contains(anchor) {
                anchors.push((*anchor, Some(cell.clone())));
            }
        }
        for l in &old {
            if !used.contains(&l.anchor) {
                anchors.push((l.anchor, None));
            }
        }
        // A new anchor may reuse the row of one being cleared: clear first.
        anchors.sort_by_key(|(_, c)| c.is_some());
        // 3. Current values, and what they change.
        let mut links: Vec<Link> = Vec::new();
        let mut data: BTreeSet<String> = BTreeSet::new();
        {
            let sheets = self.sheets();
            for (anchor, cell, link) in &assigned {
                let value = sheets.cell_value(cell).unwrap_or(CellValue::Blank);
                let readers = known.get(&place(cell)).map(|at| wanted[*at].1.clone()).unwrap_or_default();
                match link {
                    Some(l) if l.value == value => {}
                    Some(l) if kind(&l.value) == kind(&value) => data.extend(readers),
                    _ => structure.extend(readers),
                }
                if link.is_none_or(|l| l.value != value) {
                    delta.cells.push(cell.clone());
                }
                links.push(Link { anchor: *anchor, cell: cell.clone(), value });
            }
        }
        links.sort_by_key(|l| l.anchor);
        if links != old {
            storage::set_links(&self.conn, &links)?;
        }
        for t in &structure {
            storage::update_table(&self.conn, t, None, None)?;
        }
        for t in &data {
            self.linked.entry(t.clone()).or_insert(false);
        }
        for t in &structure {
            self.linked.insert(t.clone(), true);
        }
        for t in data.difference(&structure) {
            storage::touch_table(&self.conn, t)?;
        }
        if !data.is_empty() || !structure.is_empty() {
            self.link_rounds += 1;
            let round = self.link_rounds;
            self.linked_at.extend(data.union(&structure).map(|t| (t.to_lowercase(), round)));
        }
        if !anchors.is_empty() {
            self.sheet_epoch += 1;
            self.sheets().set_anchors(&anchors)?;
        }
        if tracking || !anchors.is_empty() {
            self.save_sheets()?;
        }
        delta.tables = data.union(&structure).map(|t| t.to_lowercase()).collect();
        Ok(delta)
    }

    /// Follow the ranges in table cells' formulas as rows and columns moved, and see that each
    /// slot in use has a tracker. Returns whether the sheets changed. For `slots` and `stood`
    /// see [`Self::sync_anchors`]: one that has just come gets a tracker that says what it says, or
    /// its ranges from the tracker that it has, as the look before undo found.
    fn follow_ranges(&mut self, cells: &mut [storage::TableCell], slots: &BTreeSet<u32>, stood: &BTreeSet<u32>, delta: &mut Delta) -> Result<bool> {
        let have = self.sheets().trackers(&cells.iter().map(|c| c.slot).filter(|slot| slots.contains(slot)).collect::<Vec<_>>());
        let mut write = Vec::new();
        for c in cells.iter_mut().filter(|c| slots.contains(&c.slot)) {
            let mut known = false;
            if let Some(now) = have.get(&c.slot).and_then(|t| tracked(&c.formula, t)) {
                let updated = crate::table_formula::rewrite_ranges(&c.formula, &now).unwrap_or(None);
                known = updated.is_none();
                let there = stood.contains(&c.slot);
                if let Some(updated) = updated.filter(|_| there || self.step.found.follow.contains(&c.slot)) {
                    if there {
                        self.step_rewrites(TextOf::Slot(c.slot), &c.formula, false);
                    }
                    storage::set_table_cell_formula(&self.conn, c.slot, &updated)?;
                    c.formula = updated;
                    delta.slots.insert(c.slot);
                    known = now.iter().all(Option::is_some);
                }
            }
            if !known {
                match tracker(&c.formula) {
                    Some(t) => write.push((c.slot, t)),
                    None if have.contains_key(&c.slot) => write.push((c.slot, String::new())),
                    None => {}
                }
            }
        }
        if write.is_empty() {
            return Ok(false);
        }
        self.sheet_epoch += 1;
        self.sheets().set_trackers(&write)?;
        Ok(true)
    }

    /// See [`Db::table_cells_in_use`].
    pub(crate) fn table_cells_in_use(&self) -> Result<Vec<(CellRef, String)>> {
        self.db().table_cells_in_use()
    }

    /// Rewrite every table cell's formula with `f` (`Ok(None)`: unchanged), in the caller's
    /// transaction. Cells no longer on a sheet are rewritten too, for undo.
    pub(crate) fn rewrite_table_cells(&self, f: impl Fn(&str) -> Result<Option<String>>) -> Result<()> {
        for c in storage::table_cells(&self.conn)? {
            if let Some(updated) = f(&c.formula)? {
                storage::set_table_cell_formula(&self.conn, c.slot, &updated)?;
            }
        }
        Ok(())
    }

    /// The table formulas (formula columns, and table cells on other sheets) that read cells
    /// of the sheet called `name`.
    pub(crate) fn sheet_readers(&self, name: &str) -> Result<Vec<String>> {
        let name = name.to_lowercase();
        let mut users = Vec::new();
        for (t, column, f) in self.all_sheet_formulas()? {
            if sheets_read(&f).contains(&name) {
                users.push(format!("formula column {t}.{column:?}"));
            }
        }
        for (place, f) in self.table_cells_in_use()? {
            if sheets_read(&f).contains(&name) && place.sheet.to_lowercase() != name {
                users.push(format!("sheet cell {}", place.text((false, false))));
            }
        }
        Ok(users)
    }

    /// Delete a sheet, refusing while a table lives on it or table formulas read its cells.
    pub fn delete_sheet(&mut self, index: u32) -> Result<()> {
        let name = self.sheets().name_of(index)?;
        self.refuse_deleting_table_sheet(index)?;
        let users = self.sheet_readers(&name)?;
        if !users.is_empty() {
            bail!("this sheet is read by {}; change or delete {} first", users.join(", "), if users.len() == 1 { "it" } else { "them" });
        }
        self.with_sheets(|s| s.delete(index))
    }

    /// Tables whose values changed in revision `revision` (the last mutation) without being
    /// what the change was about: tables whose formulas read sheet cells that changed, and
    /// tables whose formulas read, directly or through other tables, any table the revision
    /// changed. Each comes with whether its columns changed too (reopen views, not only
    /// refetch rows).
    pub fn changed_tables(&self, revision: u64) -> Result<Vec<(String, bool)>> {
        let direct: Vec<String> = storage::data_revisions(&self.conn)?.into_iter().filter(|(_, r)| *r == revision).map(|(t, _)| t).collect();
        if direct.is_empty() {
            return Ok(Vec::new());
        }
        let readers = self.db().table_readers()?;
        let names: HashMap<String, String> = storage::user_tables(&self.conn)?.into_iter().map(|t| (t.to_lowercase(), t)).collect();
        let mut out: std::collections::BTreeMap<String, bool> = self.linked.clone();
        let mut seen: BTreeSet<String> = direct.iter().cloned().collect();
        let mut stack: Vec<String> = direct;
        while let Some(t) = stack.pop() {
            for r in readers.get(&t.to_lowercase()).into_iter().flatten() {
                if let Some(actual) = names.get(r) {
                    if seen.insert(actual.clone()) {
                        out.entry(actual.clone()).or_insert(false);
                        stack.push(actual.clone());
                    }
                }
            }
        }
        Ok(out.into_iter().collect())
    }
}
