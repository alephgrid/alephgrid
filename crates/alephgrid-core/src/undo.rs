//! Taking table rows back (7.09): the part of the undo log (`steps.rs`) that copies rows.
//!
//! An undoable change keeps two copies of the rows it touched, in hidden tables of the
//! workbook: *before* (the rows that existed before it and that it changed or deleted) and
//! *after* (the rows that exist after it and that it changed or inserted), with the columns
//! whose values it set. Copies are made with set-based SQL, never row by row.
//!
//! Undoing is a new change (a new revision, in the history) that brings those rows back to
//! *before*: rows it inserted are deleted, rows it deleted come back with their ids and
//! their old place in the order, and the cells it set get their old values. It is refused
//! with a [`Conflict`] when anything it would take back changed since, so nobody's later
//! work is silently lost:
//!
//! * a cell it set holds another value now, or its row was deleted;
//! * a row it inserted was edited or deleted;
//! * a row it deleted is back, or another row took its place in the order;
//! * a column whose cells it set was deleted, or changed its type.
//!
//! Changes to other cells and rows never block it, nor do other columns: the copies follow a
//! renamed column, a column added since stays as it is (a row the change added must be empty
//! in it), and a column deleted since is left out (a row it deleted cannot come back while the
//! column its values were in is gone). The undo's own entry swaps the two copies, so undoing
//! an undo is redo, under the same rules.
//!
//! Which change an undo takes back, and how long copies are kept, is decided in `steps.rs`. A
//! change that touches more than [`MAX_UNDO_ROWS`] rows cannot be undone.

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use duckdb::{Connection, OptionalExt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::model::Conflict;
use crate::sql::{id_list, ident, lit};
use crate::steps::{gone_name, is_gone, Kinds};
use crate::storage::{self, ID, ORD};
use crate::workbook::Workbook;

/// Undoable changes kept per workbook.
pub const UNDO_KEEP: i64 = crate::limits::UNDO_STEPS as i64;
/// Rows one change may copy for its undo (before or after).
pub const MAX_UNDO_ROWS: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum UndoKind {
    /// A change made by someone.
    Change,
    /// It took back another entry.
    Undo,
    /// It took back an undo.
    Redo,
}

impl UndoKind {
    fn as_str(self) -> &'static str {
        match self {
            UndoKind::Change => "change",
            UndoKind::Undo => "undo",
            UndoKind::Redo => "redo",
        }
    }

    pub(crate) fn parse(s: &str) -> UndoKind {
        match s {
            "undo" => UndoKind::Undo,
            "redo" => UndoKind::Redo,
            _ => UndoKind::Change,
        }
    }
}

/// How a history entry can be taken back.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct UndoState {
    pub table: String,
    pub kind: UndoKind,
    /// The revision this entry took back (undo and redo entries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub undoes: Option<u64>,
    /// The revision that took this entry back, if one did; it cannot be undone again (undo
    /// that one instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub undone_by: Option<u64>,
}

/// What an undo or redo did.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct UndoOutcome {
    pub table: String,
    /// The revision taken back.
    pub undone: u64,
    /// `undo` or `redo`.
    pub kind: UndoKind,
    /// Rows deleted, restored or changed.
    pub rows: u64,
}

/// One cell (or row) that later work changed since a change wrote it: what a three-way revert
/// leaves for a person. Base = what the change left (`wrote`), theirs = before it (`before`),
/// ours = now (`now`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CellConflict {
    /// The row (`_rf_id`).
    #[ts(type = "number")]
    pub row: i64,
    /// The row's key as people read it (`id=17`), when the caller named key columns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub key: Option<String>,
    /// The column; `None`: the whole row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub column: Option<String>,
    /// `changed` (a cell holds another value now), `deleted` (the row went since), `back` (a
    /// row the change deleted is back), `place_taken` (another row took its place),
    /// `at_source` (it changed at the source the change was written to).
    pub kind: String,
    #[ts(type = "CellValue")]
    pub before: serde_json::Value,
    #[ts(type = "CellValue")]
    pub wrote: serde_json::Value,
    #[ts(type = "CellValue")]
    pub now: serde_json::Value,
}

/// What taking a change back would do now, by three-way merge: the rows later work left
/// untouched (a revert takes them back) and, per cell, what later work changed (left for a
/// person).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct RevertPlan {
    pub table: String,
    #[ts(type = "number")]
    pub revision: u64,
    /// Rows the change inserted, changed or deleted.
    #[ts(type = "number")]
    pub rows: u64,
    /// Rows a revert takes back.
    #[ts(type = "number")]
    pub untouched: u64,
    /// Rows left as they are: at least one conflict.
    #[ts(type = "number")]
    pub conflicted: u64,
    /// Up to [`CONFLICTS_SHOWN`] conflicts, by row.
    pub conflicts: Vec<CellConflict>,
    #[ts(type = "number")]
    pub conflicts_total: u64,
    /// SHA-256 over the revision and the conflicted rows: a partial revert takes back exactly
    /// the plan a person saw, or nothing.
    pub digest: String,
}

/// Conflicts a plan lists.
pub const CONFLICTS_SHOWN: usize = 200;

/// Rows a plan leaves as they are besides its own conflicts: those whose key columns hold one
/// of `keys` (text), in the change's copies (a source that moved since the change).
pub struct ExcludeKeys<'a> {
    pub columns: &'a [String],
    pub keys: &'a [Vec<Option<String>>],
}

/// Columns whose values a change set, each with its records (`None`: every row in both
/// copies).
pub(crate) type Cells = BTreeMap<String, Option<Vec<i64>>>;

/// Rows copied before a change, waiting for the change to finish.
pub(crate) struct Capture {
    table: String,
    before: String,
}

struct Entry {
    revision: u64,
    table: String,
    kind: UndoKind,
    undone_by: Option<u64>,
    before: String,
    after: String,
    cells: Cells,
}

pub(crate) fn side_table(revision: u64, which: &str) -> String {
    format!("_rf_undo_{revision}_{which}")
}

/// `(name, type)` of a table's stored columns, by name.
fn columns(conn: &Connection, table: &str) -> Result<BTreeMap<String, String>> {
    Ok(conn
        .prepare(
            "SELECT column_name, data_type FROM duckdb_columns()
             WHERE schema_name = 'main' AND database_name = current_database() AND table_name = ?",
        )?
        .query_map([table], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<_, _>>()?)
}

fn count(conn: &Connection, sql: &str) -> Result<u64> {
    Ok(conn.query_row(sql, [], |r| r.get::<_, i64>(0))? as u64)
}

/// Drop row copies nothing refers to any more.
pub(crate) fn drop_unused(conn: &Connection) -> Result<()> {
    let unused: Vec<String> = conn
        .prepare_cached(&format!(
            "SELECT table_name FROM duckdb_tables()
             WHERE schema_name = 'main' AND database_name = current_database() AND starts_with(table_name, '_rf_undo_')
               AND table_name NOT IN (SELECT before_rows FROM _rf_undo UNION ALL SELECT after_rows FROM _rf_undo UNION ALL {} UNION ALL {})",
            crate::steps::column_copies(),
            crate::tablekeep::copies()
        ))?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for t in unused {
        conn.execute_batch(&format!("DROP TABLE main.{};", ident(&t)))?;
    }
    Ok(())
}

/// The copies of `table`'s rows follow a renamed column.
pub(crate) fn rename_column(conn: &Connection, table: &str, from: &str, to: &str) -> Result<()> {
    let rows: Vec<(i64, String, String, String)> = conn
        .prepare("SELECT revision, before_rows, after_rows, cells FROM _rf_undo WHERE table_name = ?")?
        .query_map([table], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    // An undo and the change it took back share their copies.
    let copies: std::collections::BTreeSet<&String> = rows.iter().flat_map(|(_, b, a, _)| [b, a]).collect();
    for copy in copies {
        if columns(conn, copy)?.contains_key(from) {
            conn.execute_batch(&format!("ALTER TABLE main.{} RENAME COLUMN {} TO {};", ident(copy), ident(from), ident(to)))?;
        }
    }
    for (revision, _, _, cells) in &rows {
        let mut cells: Cells = serde_json::from_str(cells)?;
        if let Some(ids) = cells.remove(from) {
            cells.insert(to.to_string(), ids);
            conn.execute("UPDATE _rf_undo SET cells = ? WHERE revision = ? AND table_name = ?", duckdb::params![serde_json::to_string(&cells)?, revision, table])?;
        }
    }
    Ok(())
}

/// The columns a change's copies and the table have in common, and what differs since.
struct Shape {
    /// In the table and in both copies.
    common: Vec<String>,
    /// Added to the table since.
    added: Vec<String>,
    /// Deleted from the table since.
    gone: Vec<String>,
}

fn shape(conn: &Connection, e: &Entry, what: &str) -> Result<Shape> {
    if count(conn, &format!("SELECT count(*) FROM _rf_tables WHERE table_name = {}", lit(&e.table)))? == 0 {
        bail!(Conflict::moved(format!("{what}: its table {:?} no longer exists", e.table)));
    }
    let now = columns(conn, &e.table)?;
    let copy = columns(conn, &e.before)?;
    if columns(conn, &e.after)? != copy {
        bail!("{what}: its copies of the rows do not match each other");
    }
    if let Some((c, _)) = copy.iter().find(|(c, ty)| now.get(*c).is_some_and(|t| t != *ty)) {
        bail!(Conflict::moved(format!("{what}: column {c:?} of {:?} has another type now", e.table)));
    }
    if let Some(c) = e.cells.keys().find(|c| !now.contains_key(*c)) {
        bail!(Conflict::moved(format!("{what}: column {:?} of {:?} was deleted since", gone_name(c), e.table)));
    }
    let shape = Shape {
        common: copy.keys().filter(|c| now.contains_key(*c)).cloned().collect(),
        added: now.keys().filter(|c| !copy.contains_key(*c)).cloned().collect(),
        gone: copy.keys().filter(|c| !now.contains_key(*c)).cloned().collect(),
    };
    // Rows it deleted would come back without what they held in a column that is gone.
    for c in &shape.gone {
        let (b, a, c_) = (ident(&e.before), ident(&e.after), ident(c));
        let n = count(conn, &format!("SELECT count(*) FROM main.{b} b WHERE b.{c_} IS NOT NULL AND b.{ID} NOT IN (SELECT {ID} FROM main.{a})"))?;
        if n > 0 {
            let name = if is_gone(c) { gone_name(c) } else { c };
            bail!(Conflict::moved(format!("{what}: column {name:?} was deleted since, and {} to bring back had values in it", crate::words::counted(n, "row"))));
        }
    }
    Ok(shape)
}

impl Shape {
    /// The columns as a select list.
    fn list(&self) -> String {
        self.common.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ")
    }

    fn data(&self) -> impl Iterator<Item = &String> {
        self.common.iter().filter(|c| c.as_str() != ID && c.as_str() != ORD)
    }
}

fn entry(conn: &Connection, condition: &str) -> Result<Option<Entry>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT revision, table_name, kind, undone_by, before_rows, after_rows, cells FROM _rf_undo WHERE {condition}
                 ORDER BY revision DESC LIMIT 1"
            ),
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            },
        )
        .optional()?;
    let Some((revision, table, kind, undone_by, before, after, cells)) = row else { return Ok(None) };
    Ok(Some(Entry {
        revision,
        table,
        kind: UndoKind::parse(&kind),
        undone_by: undone_by.map(|v| v as u64),
        before,
        after,
        cells: serde_json::from_str(&cells)?,
    }))
}

/// The table, the copies before and after, and the columns set, when all revision `revision`
/// did to rows was to set cells of one table's records. Not for an undo: its copies may show
/// other cells of those rows as they once were.
#[allow(clippy::type_complexity)]
pub(crate) fn cells_set(conn: &Connection, revision: u64) -> Result<Option<(String, String, String, Vec<String>)>> {
    let Some(e) = entry(conn, &format!("revision = {revision} AND kind = 'change'"))? else { return Ok(None) };
    let same = count(conn, &format!(
        "SELECT count(*) FROM (SELECT {ID} FROM main.{b}) FULL JOIN (SELECT {ID} FROM main.{a}) a USING ({ID}) WHERE a.{ID} IS NULL",
        b = ident(&e.before), a = ident(&e.after)
    ))? == 0 && count(conn, &format!("SELECT count(*) FROM main.{}", ident(&e.before)))? == count(conn, &format!("SELECT count(*) FROM main.{}", ident(&e.after)))?;
    Ok((same && !e.cells.is_empty()).then(|| (e.table, e.before, e.after, e.cells.into_keys().collect())))
}

impl Workbook {
    /// Copy the rows of `table` matching `condition` before a change touches them. `None`
    /// when they are too many to keep (the change is then not undoable).
    pub(crate) fn undo_begin(&mut self, table: &str, condition: &str) -> Result<Option<Capture>> {
        let t = ident(table);
        // Rows of a connected Table are its source's (drafts.rs).
        self.refuse_connected(table)?;
        // Period locks (locks.rs): the rows the change targets, before it runs.
        self.refuse_locked(table, &format!("SELECT * FROM main.{t} WHERE {condition}"))?;
        if count(&self.conn, &format!("SELECT count(*) FROM main.{t} WHERE {condition}"))? > MAX_UNDO_ROWS {
            // Too large to keep, and too large to track who wrote what (provenance.rs).
            crate::provenance::forget(&self.conn, table)?;
            self.block_step(format!("it changed more than {} rows of {table:?}", crate::words::grouped(MAX_UNDO_ROWS)));
            return Ok(None);
        }
        let before = side_table(self.txn_revision, "b");
        self.conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS main.{b}; CREATE TABLE main.{b} AS SELECT * FROM main.{t} WHERE {condition};",
            b = ident(&before)
        ))?;
        Ok(Some(Capture { table: table.to_string(), before }))
    }

    /// Finish a change begun with [`Self::undo_begin`]: copy the rows matching `condition`
    /// after it and record how to take it back. `cells` are the columns whose values it set.
    pub(crate) fn undo_finish(&mut self, table: &str, capture: Option<Capture>, condition: &str, cells: Cells) -> Result<()> {
        // Period locks (locks.rs): the rows the change changed or added, after it ran.
        self.refuse_locked(table, &format!("SELECT * FROM main.{} WHERE {condition}", ident(table)))?;
        let Some(Capture { table, before }) = capture else { return Ok(()) };
        // Who set these cells (provenance.rs), before anything below can return early.
        self.record_provenance(&table, condition, &cells)?;
        let revision = self.txn_revision;
        // Two changes of rows in one transaction cannot be taken back separately: neither is.
        let twice = count(&self.conn, &format!("SELECT count(*) FROM _rf_undo WHERE revision = {revision}"))? > 0;
        let t = ident(&table);
        let rows = count(&self.conn, &format!("SELECT (SELECT count(*) FROM main.{t} WHERE {condition}) + (SELECT count(*) FROM main.{})", ident(&before)))?;
        if twice || rows > 2 * MAX_UNDO_ROWS {
            self.block_step(if twice { "it changed rows in two ways at once".to_string() } else { format!("it changed more than {} rows of {table:?}", crate::words::grouped(MAX_UNDO_ROWS)) });
            self.conn.execute(&format!("DELETE FROM _rf_undo WHERE revision = {revision}"), [])?;
            return drop_unused(&self.conn);
        }
        let after = side_table(revision, "a");
        self.conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS main.{a}; CREATE TABLE main.{a} AS SELECT * FROM main.{t} WHERE {condition};",
            a = ident(&after)
        ))?;
        self.conn.execute(
            "INSERT INTO _rf_undo VALUES (?, ?, ?, 'change', NULL, NULL, ?, ?, ?)",
            duckdb::params![revision as i64, table, self.txn_actor, before, after, serde_json::to_string(&cells)?],
        )?;
        self.note_rows(&table, rows);
        Ok(())
    }

    /// Take back (or put back) the step whose latest revision is `revision`, or without one the
    /// caller's own latest step that changed rows (`redo`: the one they undid last). `None`
    /// when there is nothing to take back; an error when that step cannot be undone. See the
    /// module docs for what is refused.
    pub fn undo_change(&mut self, revision: Option<u64>, redo: bool) -> Result<Option<UndoOutcome>> {
        self.mutating(if redo { "redo" } else { "undo" }, None, |wb| wb.undo_in_txn(revision, redo))
    }

    pub(crate) fn undo_in_txn(&mut self, revision: Option<u64>, redo: bool) -> Result<Option<UndoOutcome>> {
        let (undone, out) = match revision {
            Some(r) => (r, self.flip_step(self.step_of_revision(r)?, None)?),
            None => {
                let Some(found) = self.flip_next(redo, Kinds::Rows)? else { return Ok(None) };
                found
            }
        };
        let table = out.table.or_else(|| out.tables.into_iter().next()).unwrap_or_default();
        Ok(Some(UndoOutcome { table, undone, kind: out.kind, rows: out.rows }))
    }

    /// Take back the rows of the entry of `revision`, whatever step it is part of, and write
    /// the entry that puts them back. `what` starts the message of a refusal.
    pub(crate) fn undo_rows(&mut self, revision: u64, what: &str) -> Result<u64> {
        let found = self.revertible(revision)?;
        if let Err(e) = self.refuse_connected(&found.table) {
            bail!("{what}: {e:#}");
        }
        let rows = self.take_back(&found, what)?;
        let kind = if found.kind == UndoKind::Undo { UndoKind::Redo } else { UndoKind::Undo };
        let now = self.txn_revision;
        // The inverse swaps the copies: undoing it is redo.
        self.conn.execute(
            "INSERT INTO _rf_undo VALUES (?, ?, ?, ?, ?, NULL, ?, ?, ?)",
            duckdb::params![
                now as i64,
                found.table,
                self.txn_actor,
                kind.as_str(),
                found.revision as i64,
                found.after,
                found.before,
                serde_json::to_string(&found.cells)?
            ],
        )?;
        self.conn.execute("UPDATE _rf_undo SET undone_by = ? WHERE revision = ?", duckdb::params![now as i64, found.revision as i64])?;
        Ok(rows)
    }

    /// The three-way plan of taking back revision `revision` now (see [`RevertPlan`]):
    /// `key_columns` name each conflict's row by key, `exclude` leaves more rows as they are.
    /// Writes nothing (its scratch tables are temporary and dropped).
    pub fn revert_plan(&self, revision: u64, key_columns: &[String], exclude: Option<&ExcludeKeys>) -> Result<RevertPlan> {
        let e = self.revertible(revision)?;
        let plan = self.plan_of(&e, key_columns, exclude);
        let _ = self.conn.execute_batch("DROP TABLE IF EXISTS temp._rf_revert_conflicts; DROP TABLE IF EXISTS temp._rf_revert_exclude;");
        plan
    }

    /// Run `f` with what a partial revert of revision `revision` would leave as it is: its
    /// table, the names of the copies before and after the change, and a query of the ids of
    /// the rows left. Writes nothing.
    pub(crate) fn with_rows_left<T>(&self, revision: u64, key_columns: &[String], exclude: Option<&ExcludeKeys>, f: impl FnOnce(&str, &str, &str, &str) -> Result<T>) -> Result<T> {
        let e = self.revertible(revision)?;
        let out = self.plan_of(&e, key_columns, exclude).and_then(|_| {
            f(&e.table, &format!("main.{}", ident(&e.before)), &format!("main.{}", ident(&e.after)), "SELECT id FROM temp._rf_revert_conflicts")
        });
        let _ = self.conn.execute_batch("DROP TABLE IF EXISTS temp._rf_revert_conflicts; DROP TABLE IF EXISTS temp._rf_revert_exclude;");
        out
    }

    fn revertible(&self, revision: u64) -> Result<Entry> {
        let e = entry(&self.conn, &format!("revision = {revision}"))?
            .ok_or_else(|| anyhow::anyhow!("revision {revision} cannot be undone: it is not a table change, it was too large, or it is no longer kept (the last {UNDO_KEEP} are)"))?;
        if let Some(by) = e.undone_by {
            bail!("revision {} was already taken back by revision {by}", e.revision);
        }
        Ok(e)
    }

    /// Fill `temp._rf_revert_conflicts` with every conflict of taking `e` back and sum them up.
    fn plan_of(&self, e: &Entry, key_columns: &[String], exclude: Option<&ExcludeKeys>) -> Result<RevertPlan> {
        let conn = &self.conn;
        let shape = shape(conn, e, &format!("revision {} cannot be undone", e.revision))?;
        let (t, b, a) = (ident(&e.table), ident(&e.before), ident(&e.after));
        let inserted = format!("a.{ID} NOT IN (SELECT {ID} FROM main.{b})");
        let deleted = format!("b.{ID} NOT IN (SELECT {ID} FROM main.{a})");
        let json = |x: &str| format!("CAST(to_json({x}) AS VARCHAR)");
        conn.execute_batch(
            "CREATE OR REPLACE TEMP TABLE _rf_revert_conflicts (id BIGINT NOT NULL, col VARCHAR, kind VARCHAR NOT NULL, before_v VARCHAR, wrote_v VARCHAR, now_v VARCHAR);",
        )?;
        let add = |sql: String| -> Result<()> {
            conn.execute_batch(&format!("INSERT INTO temp._rf_revert_conflicts {sql};"))?;
            Ok(())
        };
        // Rows it inserted: deleted since, or a cell changed since.
        add(format!("SELECT a.{ID}, NULL, 'deleted', NULL, NULL, NULL FROM main.{a} a LEFT JOIN main.{t} t ON t.{ID} = a.{ID} WHERE {inserted} AND t.{ID} IS NULL"))?;
        for name in shape.data() {
            let c = ident(name);
            add(format!(
                "SELECT a.{ID}, {col}, 'changed', NULL, {w}, {n} FROM main.{a} a JOIN main.{t} t ON t.{ID} = a.{ID} WHERE {inserted} AND t.{c} IS DISTINCT FROM a.{c}",
                col = lit(name),
                w = json(&format!("a.{c}")),
                n = json(&format!("t.{c}"))
            ))?;
        }
        // Such a row must still be empty in columns added since.
        for name in &shape.added {
            let c = ident(name);
            add(format!(
                "SELECT a.{ID}, {col}, 'changed', NULL, NULL, {n} FROM main.{a} a JOIN main.{t} t ON t.{ID} = a.{ID} WHERE {inserted} AND t.{c} IS NOT NULL",
                col = lit(name),
                n = json(&format!("t.{c}"))
            ))?;
        }
        // Cells it set: the row went since, or the cell holds another value now.
        add(format!(
            "SELECT DISTINCT a.{ID}, NULL, 'deleted', NULL, NULL, NULL FROM main.{a} a JOIN main.{b} b ON b.{ID} = a.{ID} LEFT JOIN main.{t} t ON t.{ID} = a.{ID} WHERE t.{ID} IS NULL"
        ))?;
        for (column, ids) in &e.cells {
            let only = match ids {
                Some(ids) if ids.is_empty() => continue,
                Some(ids) => format!(" AND a.{ID} IN ({})", id_list(ids)),
                None => String::new(),
            };
            let c = ident(column);
            add(format!(
                "SELECT a.{ID}, {col}, 'changed', {bv}, {w}, {n} FROM main.{a} a JOIN main.{b} b ON b.{ID} = a.{ID} JOIN main.{t} t ON t.{ID} = a.{ID} WHERE t.{c} IS DISTINCT FROM a.{c}{only}",
                col = lit(column),
                bv = json(&format!("b.{c}")),
                w = json(&format!("a.{c}")),
                n = json(&format!("t.{c}"))
            ))?;
        }
        // Rows it deleted: back, or their place in the order taken.
        add(format!("SELECT b.{ID}, NULL, 'back', NULL, NULL, NULL FROM main.{b} b JOIN main.{t} t ON t.{ID} = b.{ID} WHERE {deleted}"))?;
        add(format!("SELECT b.{ID}, NULL, 'place_taken', NULL, NULL, NULL FROM main.{b} b JOIN main.{t} t ON t.{ORD} = b.{ORD} WHERE {deleted} AND t.{ID} <> b.{ID}"))?;
        // Rows to leave as they are for another reason (they moved at the source).
        if let Some(x) = exclude.filter(|x| !x.keys.is_empty() && !x.columns.is_empty()) {
            let cols: Vec<String> = (0..x.columns.len()).map(|i| format!("k{i} VARCHAR")).collect();
            conn.execute_batch(&format!("CREATE OR REPLACE TEMP TABLE _rf_revert_exclude ({});", cols.join(", ")))?;
            let marks = vec!["?"; x.columns.len()].join(", ");
            let mut ins = conn.prepare(&format!("INSERT INTO temp._rf_revert_exclude VALUES ({marks})"))?;
            for k in x.keys {
                let vals: Vec<Option<String>> = (0..x.columns.len()).map(|i| k.get(i).cloned().flatten()).collect();
                ins.execute(duckdb::params_from_iter(vals.iter()))?;
            }
            let on: Vec<String> = x.columns.iter().enumerate().map(|(i, c)| format!("CAST(r.{} AS VARCHAR) IS NOT DISTINCT FROM x.k{i}", ident(c))).collect();
            let keys: Vec<String> = x.columns.iter().map(|c| ident(c)).collect();
            add(format!(
                "SELECT DISTINCT r.{ID}, NULL, 'at_source', NULL, NULL, NULL FROM (SELECT {ID}, {k} FROM main.{a} UNION ALL SELECT {ID}, {k} FROM main.{b}) r JOIN temp._rf_revert_exclude x ON {}",
                on.join(" AND "),
                k = keys.join(", ")
            ))?;
        }
        let rows = count(conn, &format!("SELECT count(*) FROM (SELECT {ID} FROM main.{a} UNION SELECT {ID} FROM main.{b})"))?;
        let conflicted = count(conn, "SELECT count(DISTINCT id) FROM temp._rf_revert_conflicts")?;
        let conflicts_total = count(conn, "SELECT count(*) FROM temp._rf_revert_conflicts")?;
        let digest: String = conn.query_row(
            &format!("SELECT sha256({} || ':' || coalesce((SELECT string_agg(CAST(id AS VARCHAR), ',' ORDER BY id) FROM (SELECT DISTINCT id FROM temp._rf_revert_conflicts)), ''))", lit(&e.revision.to_string())),
            [],
            |r| r.get(0),
        )?;
        // Keys as people read them, when the caller named the key columns.
        let label = if key_columns.is_empty() || key_columns.iter().any(|k| !shape.common.contains(k)) {
            // With its type: a plain NULL column has none that can be read.
            "CAST(NULL AS VARCHAR)".to_string()
        } else {
            let parts: Vec<String> = key_columns.iter().map(|k| format!("{} || '=' || coalesce(CAST(r.{} AS VARCHAR), 'NULL')", lit(k), ident(k))).collect();
            if parts.len() == 1 { parts[0].clone() } else { format!("'(' || {} || ')'", parts.join(" || ', ' || ")) }
        };
        let mut s = conn.prepare(&format!(
            "SELECT c.id, k.lbl, c.col, c.kind, c.before_v, c.wrote_v, c.now_v FROM temp._rf_revert_conflicts c
             LEFT JOIN (SELECT {ID} AS id, min(lbl) AS lbl FROM (SELECT r.{ID}, {label} AS lbl FROM (SELECT * FROM main.{a} UNION ALL SELECT * FROM main.{b}) r) GROUP BY {ID}) k ON k.id = c.id
             ORDER BY c.id, c.col NULLS FIRST, c.kind LIMIT {CONFLICTS_SHOWN}"
        ))?;
        let parse = |v: Option<String>| v.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).unwrap_or(serde_json::Value::Null);
        let conflicts = s
            .query_map([], |r| {
                Ok(CellConflict {
                    row: r.get(0)?,
                    key: r.get(1)?,
                    column: r.get(2)?,
                    kind: r.get(3)?,
                    before: parse(r.get(4)?),
                    wrote: parse(r.get(5)?),
                    now: parse(r.get(6)?),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(RevertPlan { table: e.table.clone(), revision: e.revision, rows, untouched: rows.saturating_sub(conflicted), conflicted, conflicts, conflicts_total, digest })
    }

    /// Take back the rows of revision `revision` that later work left untouched, inside the
    /// current transaction, exactly as in the plan with `digest` (else nothing, and a
    /// [`Conflict`]); the conflicts stay as they are. The revision counts as taken back: it
    /// cannot be undone again, and this partial revert has no redo. Also returns the keys (the
    /// `key_columns`' text) of the rows left as they are.
    #[allow(clippy::type_complexity)]
    pub(crate) fn undo_partial_in_txn(&mut self, revision: u64, key_columns: &[String], exclude: Option<&ExcludeKeys>, digest: &str) -> Result<(UndoOutcome, RevertPlan, Vec<Vec<Option<String>>>)> {
        let e = self.revertible(revision)?;
        let step = self.step_of_revision(revision)?;
        if !self.only_rows(step)? {
            bail!("revision {revision} changed more than rows of a table; it can only be undone as a whole");
        }
        let plan = self.plan_of(&e, key_columns, exclude)?;
        let cols = shape(&self.conn, &e, &format!("revision {revision} cannot be undone"))?.list();
        if plan.digest != digest {
            bail!(Conflict::moved(format!(
                "revision {revision}: the rows later work touched changed since the plan you saw ({} conflicting rows now); nothing was reverted. Look at the revert again",
                plan.conflicted
            )));
        }
        let (t, b, a) = (ident(&e.table), ident(&e.before), ident(&e.after));
        let keep = "(SELECT DISTINCT id FROM temp._rf_revert_conflicts)";
        let kept_keys: Vec<Vec<Option<String>>> = if key_columns.is_empty() {
            vec![]
        } else {
            let cols: Vec<String> = key_columns.iter().map(|k| format!("CAST(r.{} AS VARCHAR)", ident(k))).collect();
            let n = cols.len();
            let mut s = self.conn.prepare(&format!(
                "SELECT DISTINCT {} FROM (SELECT * FROM main.{a} UNION ALL SELECT * FROM main.{b}) r WHERE r.{ID} IN {keep}",
                cols.join(", ")
            ))?;
            let r = s.query_map([], |r| (0..n).map(|i| r.get::<_, Option<String>>(i)).collect::<duckdb::Result<Vec<_>>>())?;
            r.collect::<duckdb::Result<Vec<_>>>()?
        };
        let inserted = format!("a.{ID} NOT IN (SELECT {ID} FROM main.{b})");
        let deleted = format!("b.{ID} NOT IN (SELECT {ID} FROM main.{a})");
        // Period locks: the rows it changes or takes away, as they are now.
        self.refuse_locked(&e.table, &format!("SELECT * FROM main.{t} WHERE {ID} IN (SELECT {ID} FROM main.{a}) AND {ID} NOT IN {keep}"))?;
        let conn2 = &self.conn;
        let removed = conn2.execute(&format!("DELETE FROM main.{t} WHERE {ID} IN (SELECT {ID} FROM main.{a} a WHERE {inserted}) AND {ID} NOT IN {keep}"), [])? as u64;
        let restored = conn2.execute(&format!("INSERT INTO main.{t} BY NAME SELECT {cols} FROM main.{b} b WHERE {deleted} AND b.{ID} NOT IN {keep}"), [])? as u64;
        let mut changed = 0;
        for (column, ids) in &e.cells {
            let only = match ids {
                Some(ids) if ids.is_empty() => continue,
                Some(ids) => format!(" AND b.{ID} IN ({})", id_list(ids)),
                None => String::new(),
            };
            changed = changed.max(conn2.execute(
                &format!(
                    "UPDATE main.{t} SET {c} = b.{c} FROM main.{b} b WHERE {t}.{ID} = b.{ID} AND b.{ID} IN (SELECT {ID} FROM main.{a}) AND b.{ID} NOT IN {keep}{only}",
                    c = ident(column)
                ),
                [],
            )? as u64);
        }
        // And the rows it changed or brought back, as they are after it.
        self.refuse_locked(&e.table, &format!("SELECT * FROM main.{t} WHERE {ID} IN (SELECT {ID} FROM main.{b}) AND {ID} NOT IN {keep}"))?;
        storage::touch_table(conn2, &e.table)?;
        crate::provenance::forget_revision(conn2, &e.table, e.revision)?;
        if removed > 0 || restored > 0 {
            storage::update_table(conn2, &e.table, None, Some(false))?;
        }
        conn2.execute("UPDATE _rf_undo SET undone_by = ? WHERE revision = ?", duckdb::params![self.txn_revision as i64, e.revision as i64])?;
        conn2.execute_batch("DROP TABLE IF EXISTS temp._rf_revert_conflicts; DROP TABLE IF EXISTS temp._rf_revert_exclude;")?;
        self.close_partly(step)?;
        Ok((UndoOutcome { table: e.table.clone(), undone: e.revision, kind: UndoKind::Undo, rows: removed + restored + changed }, plan, kept_keys))
    }

    /// Bring the rows of `e` from its *after* copy back to its *before* copy, or refuse.
    fn take_back(&mut self, e: &Entry, what: &str) -> Result<u64> {
        let conn = &self.conn;
        let shape = shape(conn, e, what)?;
        let (t, b, a) = (ident(&e.table), ident(&e.before), ident(&e.after));
        // Period locks (locks.rs): the rows it changes or takes away, as they are now. The copies
        // may show a date the row had once.
        self.refuse_locked(&e.table, &format!("SELECT * FROM main.{t} WHERE {ID} IN (SELECT {ID} FROM main.{a})"))?;
        // The rows hold what the copy does, and nothing in columns added since.
        let mut differs: Vec<String> = shape.data().map(|c| format!("t.{c} IS DISTINCT FROM a.{c}", c = ident(c))).collect();
        differs.extend(shape.added.iter().map(|c| format!("t.{} IS NOT NULL", ident(c))));
        let differs = if differs.is_empty() { "false".to_string() } else { differs.join(" OR ") };
        let mut problems = Vec::new();
        // Rows it inserted must be as it left them.
        let inserted = format!("a.{ID} NOT IN (SELECT {ID} FROM main.{b})");
        let n = count(
            conn,
            &format!("SELECT count(*) FROM main.{a} a LEFT JOIN main.{t} t ON t.{ID} = a.{ID} WHERE {inserted} AND (t.{ID} IS NULL OR {differs})"),
        )?;
        if n > 0 {
            problems.push(format!("{} it added {} changed or deleted", crate::words::counted(n, "row"), crate::words::either(n, "was", "were")));
        }
        // Cells it set must still hold what it wrote.
        for (column, ids) in &e.cells {
            let only = match ids {
                Some(ids) if ids.is_empty() => continue,
                Some(ids) => format!(" AND a.{ID} IN ({})", id_list(ids)),
                None => String::new(),
            };
            let n = count(
                conn,
                &format!(
                    "SELECT count(*) FROM main.{a} a JOIN main.{b} b ON b.{ID} = a.{ID} LEFT JOIN main.{t} t ON t.{ID} = a.{ID}
                     WHERE (t.{ID} IS NULL OR t.{c} IS DISTINCT FROM a.{c}){only}",
                    c = ident(column)
                ),
            )?;
            if n > 0 {
                problems.push(format!("{} of {column:?} it set {} changed or deleted with the row", crate::words::counted(n, "cell"), crate::words::either(n, "was", "were")));
            }
        }
        // Rows it deleted must still be gone, and their places in the order free.
        let deleted = format!("b.{ID} NOT IN (SELECT {ID} FROM main.{a})");
        let back = count(conn, &format!("SELECT count(*) FROM main.{b} b JOIN main.{t} t ON t.{ID} = b.{ID} WHERE {deleted}"))?;
        if back > 0 {
            problems.push(format!("{} it deleted {} back", crate::words::counted(back, "row"), crate::words::either(back, "is", "are")));
        }
        let taken = count(conn, &format!("SELECT count(*) FROM main.{b} b JOIN main.{t} t ON t.{ORD} = b.{ORD} WHERE {deleted}"))?;
        if taken > 0 {
            problems.push(format!("rows were inserted where {} it deleted {}", crate::words::counted(taken, "row"), crate::words::either(taken, "was", "were")));
        }
        if !problems.is_empty() {
            bail!(Conflict::values(format!("{what}: since then {}; nothing was changed", problems.join(", "))));
        }
        // Take it back: remove what it added, bring back what it deleted, restore what it set.
        let removed = conn.execute(&format!("DELETE FROM main.{t} WHERE {ID} IN (SELECT {ID} FROM main.{a} a WHERE {inserted})"), [])? as u64;
        crate::faults::check("undo")?;
        let restored = conn.execute(&format!("INSERT INTO main.{t} BY NAME SELECT {} FROM main.{b} b WHERE {deleted}", shape.list()), [])? as u64;
        let mut changed = 0;
        for (column, ids) in &e.cells {
            let only = match ids {
                Some(ids) if ids.is_empty() => continue,
                Some(ids) => format!(" AND b.{ID} IN ({})", id_list(ids)),
                None => String::new(),
            };
            changed = changed.max(conn.execute(
                &format!(
                    "UPDATE main.{t} SET {c} = b.{c} FROM main.{b} b WHERE {t}.{ID} = b.{ID} AND b.{ID} IN (SELECT {ID} FROM main.{a}){only}",
                    c = ident(column)
                ),
                [],
            )? as u64);
        }
        // Period locks: the rows it changed or brought back, as they are after it. A refusal
        // takes the whole change back.
        self.refuse_locked(&e.table, &format!("SELECT * FROM main.{t} WHERE {ID} IN (SELECT {ID} FROM main.{b})"))?;
        storage::touch_table(conn, &e.table)?;
        // What the undone change wrote has no writer of record any more.
        crate::provenance::forget_revision(conn, &e.table, e.revision)?;
        if removed > 0 || restored > 0 {
            // Rows moved: views and the position index are rebuilt on next use.
            storage::update_table(conn, &e.table, None, Some(false))?;
        }
        Ok(removed + restored + changed)
    }
}
