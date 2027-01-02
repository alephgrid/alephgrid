//! Working out formulas over Tables after the change that made them out of date (slice 9).
//!
//! A change of a large Table commits as soon as its data is saved. The sheet cells that read
//! the Table keep their earlier result and are noted as *waiting*, each with the revision of
//! the change that did it (its ticket). [`Reader::waiting_results`] then works them out
//! beside the writer, all in one scan per Table and view, and [`Workbook::store_results`]
//! saves those whose ticket still stands: a later change of the same cell gave it a new one,
//! so its older result is dropped.
//!
//! The notes are in the file (`waiting_cells` of `_rf_meta`), written by the change itself:
//! a workbook closed in between goes on where it was when it is opened again.
//!
//! What takes no scan is still done within the change (see [`Workbook::sync_links`]): results
//! known from before, single cells, sums and counts moved by the difference an edit made (see
//! `formula_route::carry`), and all of it when the Tables are small.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::Ordering;

use anyhow::{anyhow, bail, Result};
use duckdb::Connection;

use crate::formula_route::{gather, Carried, CellsSet, Inputs, Places, Reads, Router};
use crate::links::cells_read;
use crate::model::ViewSpec;
use crate::storage::{self, TableCell};
use crate::table_formula::{CellRef, CellValue};
use crate::workbook::{Mutation, Reader, Workbook};

/// Table rows times formulas that a change may read before it commits. More is put off.
pub const READ_WITHIN_CHANGE: u64 = 1_000_000;
/// As [`READ_WITHIN_CHANGE`], for cells that have no result yet: those are waited for a
/// little longer, because there is nothing to show meanwhile.
pub const READ_ON_ENTRY: u64 = 25_000_000;
/// `_rf_meta` key of the waiting cells: `[[slot, ticket], …]`.
const WAITING: &str = "waiting_cells";
/// `_rf_meta` key of the Tables, in lower case, whose grid may show rows that its filters and
/// sort would not give, while formulas read them (see [`Workbook::note_shown_rows`]).
const SHOWN_ROWS: &str = "shown_rows";
/// The same note once more. 0.7.0 writes a list of its own in the place of the first, and leaves this one.
const SHOWN_ROWS_KEPT: &str = "shown_rows_kept";
/// What is noted under them. `at` is the revision of the workbook: versions up to 0.6.0 leave the note as
/// it is when they change something, and so it tells that one of them wrote after this one.
#[derive(serde::Serialize, serde::Deserialize)]
struct ShownRows {
    at: u64,
    tables: BTreeSet<String>,
}

fn shown_note(conn: &Connection) -> Option<ShownRows> {
    storage::meta_get(conn, SHOWN_ROWS).ok().flatten().and_then(|v| serde_json::from_str(&v).ok())
}

/// The last revision that a version which calculates hidden sheets is known to have made, or 0.
pub(crate) fn checked_until(conn: &Connection) -> u64 {
    let note = |key: &str| storage::meta_get(conn, key).ok().flatten();
    let Some(first) = note(SHOWN_ROWS) else { return 0 };
    let at = |v: &str| serde_json::from_str::<ShownRows>(v).ok().map(|n| n.at);
    at(&first).or_else(|| at(&note(SHOWN_ROWS_KEPT)?)).unwrap_or(0)
}

fn note_shown(conn: &Connection, note: &ShownRows) -> Result<()> {
    let note = serde_json::to_string(note)?;
    let sql = format!("UPDATE _rf_meta SET value = ? WHERE key IN ('{SHOWN_ROWS}', '{SHOWN_ROWS_KEPT}')");
    if conn.prepare_cached(&sql)?.execute([&note])? < 2 {
        storage::meta_set(conn, SHOWN_ROWS, &note)?;
        storage::meta_set(conn, SHOWN_ROWS_KEPT, &note)?;
    }
    Ok(())
}

/// The note holds for the change that makes `revision` as well.
pub(crate) fn keep_shown_note(conn: &Connection, revision: u64) -> Result<()> {
    match shown_note(conn).filter(|n| n.at + 1 == revision) {
        Some(n) => note_shown(conn, &ShownRows { at: revision, ..n }),
        None => Ok(()),
    }
}

/// The operation storing results is recorded as, when it changed what a Table shows. Only
/// [`Workbook::calculated`] marks a change as one that stores results.
pub(crate) const OP: &str = "calculate";
/// Only marks results as out of date (see [`Workbook::renew_filter_dates`]): nothing is worked out
/// within it, and it is no revision.
pub(crate) const MARK: &str = "mark_results";

pub(crate) type Waiting = BTreeMap<u32, u64>;

/// The cells of the file that wait for a result.
pub(crate) fn waiting(conn: &Connection) -> Result<Waiting> {
    let list: Vec<(u32, u64)> = storage::meta_get(conn, WAITING)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    Ok(list.into_iter().collect())
}

/// The Tables noted under [`SHOWN_ROWS`]. `None` in a file last changed by a version that did
/// not note them: any sorted or filtered Table may be one.
pub(crate) fn shown_rows(conn: &Connection) -> Option<BTreeSet<String>> {
    shown_rows_at(conn, storage::revision(conn).ok()?)
}

/// [`shown_rows`] of contents that were noted at another revision.
pub(crate) fn shown_rows_at(conn: &Connection, revision: u64) -> Option<BTreeSet<String>> {
    shown_note(conn).filter(|n| n.at == revision).map(|n| n.tables)
}

/// Results worked out beside the writer, with the tickets they were asked with.
pub struct WaitingResults {
    tickets: Vec<(u32, u64)>,
    values: Vec<(u32, CellValue, Inputs)>,
    /// The hidden sheet's columns as they were: results that use some fit only those.
    labels: BTreeMap<u32, (String, u32)>,
    /// Statements that read rows.
    pub scans: usize,
}

/// Whether rows of Tables that were just read go by earlier results of sheet cells: see
/// [`Reader::cells_behind_rows`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellsBehind {
    /// No: they read no sheet cell, or none that waits.
    AtRest,
    /// Yes: a cell that they read waits for a new result. Or that could not be told without waiting
    /// for a change that is being made on the sheets.
    Waiting,
    /// They read sheet cells, and the workbook changed since the read began. The rows can be from
    /// a moment when such a cell waited, although none does now.
    Moved,
}

/// What [`Reader::rows_behind`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowsBehind {
    pub state: CellsBehind,
    /// The cells that wait, by sheet and place. Empty unless `Waiting`, and also then when it could
    /// not be told which.
    pub cells: Vec<WaitingCell>,
}

/// A sheet cell that waits, and a Table with a formula column that reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingCell {
    /// As a formula names it: `Report!B1`.
    pub cell: String,
    pub table: String,
}

/// How long a read tries to get at the sheets while others hold them. A change that is being made is
/// not waited for at all.
const SHEETS_WITHIN: std::time::Duration = std::time::Duration::from_millis(5);

/// What [`Workbook::store_results`] did.
#[derive(Debug, Default)]
pub struct StoredCells {
    /// Cells shown on the sheets have new values.
    pub cells: bool,
    /// The revision this made: when formula columns of Tables read those cells. `None`
    /// otherwise, because no input changed.
    pub revision: Option<u64>,
    /// Cells still waiting: others changed since, or read these results.
    pub waiting: usize,
}

/// The value of a formula that could not be worked out.
pub(crate) fn settle(routed: std::result::Result<(CellValue, Inputs), crate::formula_route::Refusal>, reads: &Reads) -> (CellValue, Inputs) {
    match routed {
        Ok(found) => found,
        Err(r) if r.large || reads.addressed => (CellValue::Refused(r.error.message), Inputs::default()),
        // A formula that no longer compiles (what it read was renamed or deleted outside
        // Alephgrid, or an undo brought back an old formula) shows #REF!.
        Err(_) => (CellValue::Error("#REF!".into()), Inputs::default()),
    }
}

/// Columns of the hidden sheet that the table cells in use read.
pub(crate) fn block_columns_used(cells: &[TableCell], in_use: &BTreeSet<u32>) -> BTreeSet<u32> {
    cells.iter().filter(|c| in_use.contains(&c.slot)).filter_map(|c| match &c.value {
        Some(CellValue::Formula { content, .. }) => Some(crate::formula_route::block_columns(content)),
        _ => None,
    }).flatten().collect()
}

impl Reader {
    /// Whether something is marked beside the results over Tables that `waiting` names: by the file,
    /// which says of a data table that it is behind, or in memory only. Asked in the snapshot of the rows.
    fn marked_otherwise(&self, db: &crate::reads::Db) -> Result<bool> {
        Ok(db.shared.marks_unsaved.load(Ordering::SeqCst) || crate::datatables::any_behind(db.conn)? || crate::sheetpivots::any_restless(db.conn)?)
    }

    /// How many cells wait for a result.
    pub fn waiting_cells(&self) -> Result<usize> {
        Ok(waiting(self.connection())?.len())
    }

    /// The revision now, and whether no cell waited at it. Rows read at that revision are final when
    /// none did, whatever has changed since.
    pub fn nothing_waits(&self) -> Result<(u64, bool)> {
        let db = self.db();
        db.snapshot(|| Ok((storage::revision(db.conn)?, waiting(db.conn)?.is_empty() && !self.marked_otherwise(&db)?)))
    }

    /// [`Self::rows_behind`] without the cells.
    pub fn cells_behind_rows(&self, read: &[(String, Option<Vec<String>>)], since: u64) -> Result<CellsBehind> {
        Ok(self.rows_behind(read, since)?.state)
    }

    /// Whether the rows that a read has just taken go by earlier results of sheet cells that wait
    /// (#321). The rows hold what was saved of those cells and cannot tell it themselves.
    ///
    /// `read`: the Tables, each with the columns the read shows, sorts by or filters by; `None` is
    /// all of them. They are followed to the columns and Tables that their formulas read.
    /// `since`: the revision before the rows were read. Asked after them, so that a result stored
    /// in between is noticed: rows and marks belong together only at one revision.
    ///
    /// Reads no rows, and never waits for a change that is being made. A Table whose formulas read
    /// no sheet cell takes one query of the formulas.
    pub fn rows_behind(&self, read: &[(String, Option<Vec<String>>)], since: u64) -> Result<RowsBehind> {
        let only = |state| Ok(RowsBehind { state, cells: Vec::new() });
        if read.is_empty() {
            return only(CellsBehind::AtRest);
        }
        let db = self.db();
        let found = db.snapshot(|| {
            // First by whole Tables: most read no cell, and to follow columns describes the Tables.
            let formulas = db.formulas_reached(read.iter().map(|(t, _)| t.clone()))?;
            if formulas.values().flatten().all(|f| cells_read(&f.formula).is_empty()) {
                return Ok(None);
            }
            let slots: HashSet<u32> = waiting(db.conn)?.into_keys().collect();
            let any = !slots.is_empty() || self.marked_otherwise(&db)?;
            if !any && storage::revision(db.conn)? == since {
                return Ok(None);
            }
            let mut columns = HashSet::new();
            for (table, names) in read {
                let table = table.to_lowercase();
                match names {
                    Some(names) => columns.extend(names.iter().map(|n| (table.clone(), n.to_lowercase()))),
                    None => columns.extend(formulas.get(&table).into_iter().flatten().map(|f| (table.clone(), f.column.to_lowercase()))),
                }
            }
            let from: Vec<(String, String)> = columns.iter().cloned().collect();
            columns.extend(db.graph_of(|t| formulas.contains_key(t))?.closure(&from));
            let mut cells: Vec<(CellRef, String)> = Vec::new();
            for (table, list) in &formulas {
                for f in list.iter().filter(|f| columns.contains(&(table.clone(), f.column.to_lowercase()))) {
                    cells.extend(cells_read(&f.formula).into_iter().map(|c| (c, f.table.clone())));
                }
            }
            Ok((!cells.is_empty()).then_some((cells, slots, any)))
        })?;
        let Some((cells, slots, any)) = found else { return only(CellsBehind::AtRest) };
        if any {
            // The change that stores results can take long, and nothing could end a wait for it.
            let Some(sheets) = db.shared.try_committed_sheets(SHEETS_WITHIN) else { return only(CellsBehind::Waiting) };
            let waiting = sheets.waiting_cells_with(&slots);
            let mut behind: Vec<WaitingCell> = Vec::new();
            for (c, table) in cells {
                if sheets.calculated_sheet(&c.sheet).is_some_and(|(sheet, _)| waiting.contains(&(sheet, c.row as i32, c.column as i32))) {
                    let cell = c.text((false, false));
                    if !behind.iter().any(|b| b.cell.eq_ignore_ascii_case(&cell)) {
                        behind.push(WaitingCell { cell, table });
                    }
                }
            }
            if !behind.is_empty() {
                return Ok(RowsBehind { state: CellsBehind::Waiting, cells: behind });
            }
        }
        // After the sheets, which can be of a later revision than the snapshot.
        only(if self.revision()? == since { CellsBehind::AtRest } else { CellsBehind::Moved })
    }

    /// Work out every waiting cell from one snapshot; `None` when none waits. Interrupting
    /// this connection stops it.
    pub fn waiting_results(&self) -> Result<Option<WaitingResults>> {
        let db = self.db_for_reports();
        db.snapshot(|| {
            let tickets = waiting(db.conn)?;
            if tickets.is_empty() {
                return Ok(None);
            }
            let places = Places::load(&db)?;
            let cells = storage::table_cells(db.conn)?;
            let placed = db.shared.committed_sheets().slot_cells();
            let in_use: BTreeSet<u32> = placed.iter().map(|p| p.slot).collect();
            let at: HashMap<u32, &CellRef> = placed.iter().map(|p| (p.slot, &p.cell)).collect();
            let used = block_columns_used(&cells, &in_use);
            let labels = db.shared.committed_sheets().block_labels();
            let router = Router::new(&db, &places, false, Some(&used));
            let wanted: Vec<&TableCell> = cells.iter().filter(|c| tickets.contains_key(&c.slot) && in_use.contains(&c.slot)).collect();
            let place = |slot: u32| at.get(&slot).copied();
            gather(&router, &wanted.iter().map(|c| (c.formula.as_str(), place(c.slot))).collect::<Vec<_>>())?;
            let mut values = Vec::new();
            for c in &wanted {
                crate::faults::check("waiting_results")?;
                let (value, inputs) = settle(router.route(&c.formula, c.slot, place(c.slot))?, &places.reads(&c.formula, place(c.slot)));
                values.push((c.slot, value, inputs));
            }
            Ok(Some(WaitingResults { tickets: tickets.into_iter().collect(), values, labels, scans: router.scans() }))
        })
    }
}

impl Workbook {
    /// Put off results that take reading more than `rows` rows times formulas until after the
    /// change; `None` (the default) works out everything within it. Whoever sets this calls
    /// [`Reader::waiting_results`] and [`Workbook::store_results`] after changes.
    pub fn put_off_results(&mut self, rows: Option<u64>) {
        self.put_off_above = rows;
    }

    /// Whether a change of a few rows plans the sums it moves without the optimizer (the
    /// default). Turning it off changes how long an edit takes, not what it gives.
    pub fn plan_sums_plainly(&mut self, on: bool) {
        self.plainly = on;
    }

    /// Whether a change parses each formula once (the default). Turning it off changes how long
    /// an edit takes, not what it gives.
    pub fn remember_formulas(&mut self, on: bool) {
        self.remembers = on;
    }

    /// How many cells wait for a result, as of the last committed change.
    pub fn waiting_cells(&self) -> usize {
        self.waiting.len()
    }

    /// The waiting cells, by slot, with the revision each has waited since.
    pub fn waiting_tickets(&self) -> Vec<(u32, u64)> {
        self.waiting.iter().map(|(slot, t)| (*slot, *t)).collect()
    }

    /// Save results whose tickets still stand. Not a step of the undo log, and a revision
    /// only when Tables read the cells.
    pub fn store_results(&mut self, r: WaitingResults) -> Result<StoredCells> {
        self.calculated(move |wb| {
            let same_blocks = wb.sheets().block_labels() == r.labels;
            let asked: HashMap<u32, u64> = r.tickets.into_iter().collect();
            let (mut values, mut inputs) = (Vec::new(), Vec::new());
            for (slot, value, needs) in r.values {
                let stands = wb.waiting.get(&slot).is_some_and(|t| asked.get(&slot) == Some(t));
                // Its columns of the hidden sheet may be another formula's by now.
                if stands && (same_blocks || needs.blocks.is_empty()) {
                    values.push((slot, value));
                    inputs.push((slot, needs));
                }
            }
            wb.save_results(values, inputs)
        })
    }

    /// Work out the pivots that [`Workbook::renew_filter_dates`] marked. Not a step of the undo log,
    /// and a revision only when Tables read their cells.
    pub fn calculate_pivots(&mut self) -> Result<StoredCells> {
        self.calculated(|_| Ok(false))
    }

    /// Give up on waiting cells: they show an error that says `why`.
    pub fn fail_results(&mut self, tickets: &[(u32, u64)], why: &str) -> Result<StoredCells> {
        self.calculated(|wb| {
            let values = tickets.iter().filter(|(slot, t)| wb.waiting.get(slot) == Some(t)).map(|(slot, _)| (*slot, CellValue::Refused(format!("this could not be calculated: {why}")))).collect();
            wb.save_results(values, Vec::new())
        })
    }

    fn calculated(&mut self, f: impl FnOnce(&mut Self) -> Result<bool>) -> Result<StoredCells> {
        if self.in_txn() {
            bail!("results cannot be stored inside a change");
        }
        let before = self.revision()?;
        let m = Mutation { id: None, op: OP, actor: None, summary: "Calculated formulas over Tables".into() };
        self.storing = true;
        let (revision, cells) = self.run_mutation(&m, None, f, |_| None)?;
        Ok(StoredCells { cells: cells || self.derived_sheets, revision: (revision > before).then_some(revision), waiting: self.waiting.len() })
    }

    fn save_results(&mut self, values: Vec<(u32, CellValue)>, inputs: Vec<(u32, Inputs)>) -> Result<bool> {
        let mut left = self.waiting.clone();
        let cells = storage::table_cells(&self.conn)?;
        let had: HashMap<u32, &CellValue> = cells.iter().filter_map(|c| Some((c.slot, c.value.as_ref()?))).collect();
        let (mut new, mut needs) = (Vec::new(), BTreeSet::new());
        for (slot, value) in values {
            left.remove(&slot);
            if self.unmended.as_ref().is_some_and(|held| held.contains(&slot)) {
                continue;
            }
            if had.get(&slot) != Some(&&value) {
                needs.insert(slot);
                new.push((slot, value));
            }
        }
        storage::set_table_cell_values(&self.conn, &new)?;
        let kept: Vec<(u32, Inputs)> = inputs.into_iter().filter(|(slot, _)| needs.contains(slot)).collect();
        if !new.is_empty() {
            let cells = storage::table_cells(&self.conn)?;
            self.sheet_epoch += 1;
            self.sheets().set_refusals(crate::links::refusals(&cells));
            self.sheets().set_slot_values(&new, &kept)?;
            self.save_sheets()?;
        }
        // After the values, so that nobody waits for this change before it has any.
        self.set_waiting(left)?;
        self.go_on_calculating(!new.is_empty())?;
        Ok(!new.is_empty())
    }

    /// Note which cells wait, inside the caller's transaction.
    pub(crate) fn set_waiting(&mut self, waiting: Waiting) -> Result<()> {
        if waiting == self.waiting && self.unsaved.is_empty() {
            return Ok(());
        }
        storage::meta_set(&self.conn, WAITING, &serde_json::to_string(&waiting.iter().collect::<Vec<_>>())?)?;
        if !waiting.is_empty() {
            self.forget_dates_read()?;
        }
        self.show_waiting(waiting);
        // The marks changed, whether or not a value did.
        self.derived_sheets = true;
        crate::faults::check("set_waiting")
    }

    /// Go by the notes in the file, as after opening it or taking a change back.
    pub(crate) fn load_waiting(&mut self) {
        let waiting = waiting(&self.conn).unwrap_or_default();
        self.show_waiting(waiting);
        self.asked = crate::calculation::asked(&self.conn).unwrap_or_default();
    }

    /// As the workbook is opened: the grid builds its rows anew, without those that had left the
    /// filter but were still shown. Formulas that read them wait for a new result. Only a Table
    /// noted by [`Workbook::note_shown_rows`] had such rows; most files have none, and nothing is
    /// written. A file without a note was last changed by an earlier version, which could also save
    /// wrong totals (#285, #286): it gets the note, and every formula over a Table waits. When
    /// this fails those cells are shown as out of date all the same, and the next change writes the
    /// marks: it must not keep the file from opening.
    ///
    /// A cell in use without any result waits too. Versions up to 0.6.0 dropped the results of
    /// formulas on hidden sheets, and the sheets kept showing the earlier ones (#393).
    /// Nor are they marked in the file when it could not be `mended` ([`crate::mend`]): the next
    /// opening goes by what is missing there.
    pub(crate) fn doubt_shown_rows(&mut self, mended: bool) {
        let noted = shown_rows(&self.conn);
        self.shown_rows = noted.clone();
        let lost = self.without_result().unwrap_or_else(|e| {
            eprintln!("alephgrid-core: could not tell which formulas have no result: {e:#}");
            BTreeSet::new()
        });
        if mended && noted.as_ref().is_some_and(BTreeSet::is_empty) && lost.is_empty() {
            return;
        }
        self.doubted = match &noted {
            Some(tables) => tables.clone(),
            // Any Table, when it cannot be told which are sorted or filtered.
            None => self.sorted_or_filtered().or_else(|_| storage::user_tables(&self.conn).map(|all| all.iter().map(|t| t.to_lowercase()).collect())).unwrap_or_default(),
        };
        let mut doubted = self.doubted_cells(noted.is_none()).unwrap_or_else(|e| {
            eprintln!("alephgrid-core: could not tell which formulas read rows that were still shown, so all count: {e:#}");
            self.sheets().slot_cells().into_iter().map(|p| p.slot).collect()
        });
        let without = lost.clone();
        doubted.extend(lost);
        if !mended {
            // A number from an address that was out of date as well.
            let late: Vec<u32> = match self.shown_too_late(u64::MAX) {
                Ok(late) => late.into_keys().collect(),
                Err(e) => {
                    eprintln!("alephgrid-core: could not tell which numbers come from an address that was out of date, so all are held back: {e:#}");
                    self.sheets().slot_cells().into_iter().map(|p| p.slot).collect()
                }
            };
            let held: BTreeSet<u32> = without.into_iter().chain(late).collect();
            doubted.extend(&held);
            self.unmended = Some(held);
        }
        let marked = if mended { self.mark_doubted(&doubted) } else { Err(anyhow!("the formulas on hidden sheets were not checked")) };
        match marked {
            Ok(()) => self.doubted.clear(),
            Err(e) => {
                eprintln!("alephgrid-core: could not mark the formulas over rows that were still shown: {e:#}");
                self.shown_rows = noted;
                self.unsaved = doubted;
                self.load_waiting();
            }
        }
    }

    /// The cells in use that have no result and do not wait for one.
    pub(crate) fn without_result(&self) -> Result<BTreeSet<u32>> {
        let mut lost: BTreeSet<u32> = storage::table_cells(&self.conn)?.into_iter().filter(|c| c.value.is_none() && !self.waiting.contains_key(&c.slot)).map(|c| c.slot).collect();
        // Those of deleted formulas are kept for undo and are on no sheet.
        if !lost.is_empty() {
            let in_use: BTreeSet<u32> = self.sheets().slot_cells().into_iter().map(|p| p.slot).collect();
            lost.retain(|slot| in_use.contains(slot));
        }
        Ok(lost)
    }

    /// The Tables, in lower case, whose grid need not show every record in the stored order.
    pub(crate) fn sorted_or_filtered(&self) -> Result<BTreeSet<String>> {
        Ok(Places::load(&self.db())?.tables.iter().filter(|t| !t.view.is_identity()).map(|t| t.table.to_lowercase()).collect())
    }

    /// The cells in use whose formula goes by rows that are shown no more, or with `all` those
    /// that read a Table in any way. Not inside a
    /// transaction that writes the workbook: reading the columns of a Table can make a scratch
    /// table, and a transaction writes to one database only.
    fn doubted_cells(&self, all: bool) -> Result<BTreeSet<u32>> {
        let places = Places::load(&self.db())?;
        let in_use: BTreeSet<u32> = self.sheets().slot_cells().into_iter().map(|p| p.slot).collect();
        let cells = storage::table_cells(&self.conn)?;
        let counts = |r: Reads| self.doubts(&r) || all && (r.always || !r.tables.is_empty());
        // One in a circle has no other result to wait for.
        Ok(cells.iter().filter(|c| c.value.is_some() && !crate::links::is_circle(c) && in_use.contains(&c.slot) && counts(places.reads(&c.formula, None))).map(|c| c.slot).collect())
    }

    /// Have `cells` wait and note that no Table shows other rows, in one transaction.
    fn mark_doubted(&mut self, cells: &BTreeSet<u32>) -> Result<()> {
        self.conn.execute_batch("BEGIN TRANSACTION;")?;
        let marked = (|| {
            if !self.doubted.is_empty() || !cells.is_empty() {
                crate::faults::check("shown_rows")?;
            }
            let now = storage::revision(&self.conn)?;
            let mut waiting = self.waiting.clone();
            waiting.extend(cells.iter().map(|slot| (*slot, now)));
            self.set_waiting(waiting)?;
            self.set_shown_rows(BTreeSet::new())?;
            Ok(self.conn.execute_batch("COMMIT;")?)
        })();
        if marked.is_err() {
            crate::workbook::take_back_change(&self.conn);
        }
        marked
    }

    /// Whether a formula goes by rows that are shown no more.
    pub(crate) fn doubts(&self, r: &Reads) -> bool {
        r.addressed && r.tables.iter().any(|t| self.doubted.contains(t))
    }

    /// Let grids built from calculated results that newer ones replaced be built again, and mark
    /// the formulas that read their rows as waiting in the same step. Gives those Tables too.
    pub fn replace_grids(&mut self) -> Result<(StoredCells, Vec<String>)> {
        let asked = std::mem::take(&mut *self.shared().outdated.lock().unwrap_or_else(|e| e.into_inner()));
        let mut grids = Vec::new();
        for table in asked.into_iter().filter(|t| self.rows_read.contains_key(t)) {
            let entry = self.shared().table_view(&table);
            let built = entry.slot().as_ref().and_then(|m| m.results.as_ref().map(|r| r.id));
            // Another request, or a change, may have done it.
            if built.is_some() && self.shared().committed_results(&table).is_some_and(|c| Some(c.id) != built) {
                grids.push((table, entry));
            }
        }
        if grids.is_empty() {
            return Ok((StoredCells { cells: false, revision: None, waiting: self.waiting.len() }, Vec::new()));
        }
        let doubted = self.doubted.clone();
        self.doubted.extend(grids.iter().map(|(t, _)| t.to_lowercase()));
        let mut gone = Vec::new();
        self.replacing = true;
        let done = self.calculated(|wb| {
            // The marks first: no one must find the new rows beside totals of the old ones.
            wb.sync_links()?;
            for (_, entry) in &grids {
                gone.push(entry.slot().put(None));
            }
            crate::faults::check("replace_grids")?;
            Ok(true)
        });
        self.replacing = false;
        if done.is_err() {
            for ((_, entry), was) in grids.iter().zip(gone) {
                let mut now = entry.slot();
                // Also over the new rows a reader built meanwhile: the totals are of the old.
                if was.as_ref().is_some_and(|was| now.as_ref().is_none_or(|now| now.gen == was.gen && now.spec == was.spec)) {
                    now.put(was);
                }
            }
            self.doubted = doubted;
        }
        Ok((done?, grids.into_iter().map(|(t, _)| t).collect()))
    }

    /// Note the Tables whose grid may show other rows than their filters and sort give, when
    /// formulas read those rows. Inside the change, after the formulas are up to date.
    pub(crate) fn note_shown_rows(&mut self) -> Result<()> {
        let mut noted = BTreeSet::new();
        for (table, (gen, view)) in &self.rows_read {
            if !self.doubted.contains(&table.to_lowercase()) && self.shows_others(table, *gen, view)? {
                noted.insert(table.to_lowercase());
            }
        }
        self.set_shown_rows(noted)
    }

    fn set_shown_rows(&mut self, tables: BTreeSet<String>) -> Result<()> {
        // The note would say that this version saw to everything.
        if self.unmended.is_none() && self.shown_rows.as_ref() != Some(&tables) {
            let note = ShownRows { at: storage::revision(&self.conn)?, tables: tables.clone() };
            note_shown(&self.conn, &note)?;
            self.shown_rows = Some(tables);
        }
        Ok(())
    }

    /// Whether the rows built for a Table's grid may be others than would be built now. Rows that
    /// are only being built are in no total: a formula goes by those in place, or by the filters.
    fn shows_others(&self, table: &str, gen: i64, view: &ViewSpec) -> Result<bool> {
        let built = self.shared().table_view(table).rows();
        let Some(m) = built.filter(|m| m.gen == gen && m.spec == *view && m.perm.is_some()) else { return Ok(false) };
        let changed = storage::data_revisions(&self.conn)?;
        // 0 is a Table this very change is writing.
        let of = |t: &str| changed.iter().find(|(n, _)| n.to_lowercase() == t).map_or(0, |(_, r)| *r);
        let at = m.rows_at.load(Ordering::SeqCst);
        if at > 0 {
            return Ok(of(&table.to_lowercase()) != at && !self.carried.stands(&m));
        }
        // By a calculated column: the same while no Table it can read has changed. Functions can
        // give another result without that.
        let db = self.db();
        let settled = db.columns(table)?.iter().all(|c| c.formula.is_none() || c.formula_language == Some(crate::FormulaLanguage::Sheet)) && crate::functions::list(&self.conn)?.is_empty();
        Ok(!settled || db.graph()?.reach(&table.to_lowercase()).iter().any(|t| !(1..=m.built_at).contains(&of(t))))
    }

    /// A change was committed: it wrote the marks that could not be written before.
    pub(crate) fn doubts_settled(&mut self) {
        self.doubted.clear();
        // What the check did not see is still marked in memory only.
        let held = self.unmended.clone().unwrap_or_default();
        // Contents that came in place of others end the check that failed on those.
        let told = self.shared().marks_unsaved.load(Ordering::SeqCst);
        if std::mem::replace(&mut self.unsaved, held) != self.unsaved || self.unmended.is_some() || told {
            self.show_waiting(self.waiting.clone());
        }
    }

    fn show_waiting(&mut self, waiting: Waiting) {
        self.shared().marks_unsaved.store(!self.unsaved.is_empty() || self.unmended.is_some(), Ordering::SeqCst);
        self.mark_data_tables();
        self.sheets().set_waiting(waiting.keys().chain(&self.unsaved).copied().collect());
        self.waiting = waiting;
    }

    /// Whether working out `stale` cells reads too much to do it within the change. `fresh`
    /// ones have no result yet.
    pub(crate) fn put_off<'r>(&self, stale: impl Iterator<Item = &'r Reads>, fresh: bool) -> Result<bool> {
        let Some(most) = self.put_off_above.map(|n| if fresh { n.saturating_mul(READ_ON_ENTRY / READ_WITHIN_CHANGE) } else { n }) else { return Ok(false) };
        let db = self.db();
        // A formula may name a table that is gone, or something that never was one. Those are not
        // asked for: a statement that fails ends the transaction this runs in.
        let mut there: Option<Vec<String>> = None;
        let mut rows: HashMap<&'r str, u64> = HashMap::new();
        let mut total = 0u64;
        for r in stale {
            for t in &r.tables {
                let n = match rows.get(t.as_str()) {
                    Some(n) => *n,
                    None => {
                        let there = match &mut there {
                            Some(there) => there,
                            none => none.insert(storage::user_tables(&self.conn)?),
                        };
                        let n = match there.iter().find(|x| x.eq_ignore_ascii_case(t) || x.to_lowercase() == *t) {
                            Some(table) => db.count_rows(table)?,
                            None => 0,
                        };
                        rows.insert(t, n);
                        n
                    }
                };
                total = total.saturating_add(n);
            }
        }
        Ok(total > most)
    }

    /// Values known from before the change in progress that it left right, or moved by a
    /// difference: when all it did to a Table was to set cells of records it has.
    pub(crate) fn carry_over(&self, places: &Places) -> Result<Carried> {
        let Some((table, before, after, cells)) = crate::undo::cells_set(&self.conn, self.txn_revision)? else { return Ok(Carried::default()) };
        let Some(revision) = self.revisions_before.get(&table).copied().filter(|r| *r > 0) else { return Ok(Carried::default()) };
        if self.linked.keys().any(|t| t.eq_ignore_ascii_case(&table)) || !storage::changing_tables(&self.conn)?.contains(&table) {
            return Ok(Carried::default());
        }
        crate::formula_route::carry(&self.db(), places, &CellsSet { table, before, after, columns: cells, revision })
    }
}
