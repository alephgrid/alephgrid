//! Who wrote each cell, and what happened to what they wrote (docs/GOVERNED_SCALE_PLAN.md G2,
//! storage format 12).
//!
//! * `_rf_provenance` keeps the last writer of each cell a table change set: one row per
//!   `(table, row id, column)`, or `(table, row id, '*')` for every cell of a row the writer
//!   added. The writer is the change's actor, except for an applied changeset, whose writer is
//!   the agent that proposed it (with the changeset id).
//! * `_rf_outcomes` is an append-only log the server reads into its trust counters: `written`
//!   (a writer set cells of a column) and `overwritten` (a person set cells another writer had
//!   set; the earlier write's revision and time say how long the value lasted).
//!
//! Both are kept where every table change already records its undo copies (`undo.rs`), so one
//! place covers people's edits, SQL changes, added rows and applied changesets. The work is
//! set-based and costs what the change touches: one pass over the cells it set. A change of more
//! than [`MAX_TRACKED_CELLS`] cells is not tracked; the table's provenance is then forgotten,
//! so no stale writer is reported. Undoing a change forgets the provenance it wrote.

use std::collections::BTreeMap;

use anyhow::Result;
use duckdb::{params, Connection};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sql::{id_list, ident, lit};
use crate::storage::ID;
use crate::workbook::Workbook;

/// Most cells one change may set and still be tracked.
pub const MAX_TRACKED_CELLS: u64 = 1_000_000;

/// Values written by someone else that a change overwrites, per column and earlier writer
/// (what the overwrite guard compares, docs/GOVERNED_SCALE_PLAN.md G2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Overwritten {
    pub table: String,
    pub column: String,
    /// `agent:<connection>`, `user:<id>`, `local` or another actor.
    pub writer: String,
    #[ts(type = "number")]
    pub cells: u64,
}

/// One outcome row as the server reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub revision: u64,
    pub at_ms: u64,
    pub writer: String,
    pub changeset: Option<String>,
    pub table: String,
    pub column: String,
    /// `written` or `overwritten`.
    pub outcome: String,
    pub cells: u64,
    /// For `overwritten`: the earlier write.
    pub prev_revision: Option<u64>,
    pub prev_at_ms: Option<u64>,
}

/// A person, as actors are written: `user:<id>` or `local`.
pub fn is_person(actor: &str) -> bool {
    actor.starts_with("user:") || actor == "local"
}

/// The provenance of a renamed table follows it (inside the rename's transaction).
pub(crate) fn rename_table(conn: &Connection, from: &str, to: &str) -> Result<()> {
    conn.execute("UPDATE _rf_provenance SET table_name = ? WHERE table_name = ?", params![to, from])?;
    Ok(())
}

/// The provenance of a renamed column follows it.
pub(crate) fn rename_column(conn: &Connection, table: &str, from: &str, to: &str) -> Result<()> {
    conn.execute("UPDATE _rf_provenance SET column_name = ? WHERE table_name = ? AND column_name = ?", params![to, table, from])?;
    Ok(())
}

/// Forget what is known about who wrote `table`'s cells.
pub(crate) fn forget(conn: &Connection, table: &str) -> Result<()> {
    conn.execute("DELETE FROM _rf_provenance WHERE table_name = ?", params![table])?;
    Ok(())
}

/// Forget the provenance revision `revision` wrote in `table` (it was undone).
pub(crate) fn forget_revision(conn: &Connection, table: &str, revision: u64) -> Result<()> {
    conn.execute("DELETE FROM _rf_provenance WHERE table_name = ? AND revision = ?", params![table, revision as i64])?;
    Ok(())
}

impl Workbook {
    /// Who writes the change in progress: the agent of an applied changeset, else its actor.
    fn writer(&self) -> Option<(String, Option<String>)> {
        self.txn_writer.clone().or_else(|| self.txn_actor.clone().map(|a| (a, None)))
    }

    /// Record who set the cells a change set in `table`: `cells` are its columns with their
    /// rows (`None`: every row matching `condition`); rows matching `condition` that no column
    /// lists were added, and get a `*` row. Called inside the change's transaction, after it
    /// ran (`undo.rs`).
    pub(crate) fn record_provenance(&mut self, table: &str, condition: &str, cells: &BTreeMap<String, Option<Vec<i64>>>) -> Result<()> {
        let Some((writer, changeset)) = self.writer() else { return Ok(()) };
        let t = ident(table);
        let mut parts = Vec::new();
        let mut all = false;
        let mut listed: Vec<i64> = Vec::new();
        for (column, ids) in cells {
            match ids {
                None => {
                    all = true;
                    parts.push(format!("SELECT {ID} AS row_id, {} AS column_name FROM main.{t} WHERE {condition}", lit(column)));
                }
                Some(ids) if ids.is_empty() => {}
                Some(ids) => {
                    listed.extend(ids.iter().copied());
                    parts.push(format!("SELECT {ID} AS row_id, {} AS column_name FROM main.{t} WHERE {ID} IN ({})", lit(column), id_list(ids)));
                }
            }
        }
        if !all {
            listed.sort_unstable();
            listed.dedup();
            let not_listed = if listed.is_empty() { String::new() } else { format!(" AND {ID} NOT IN ({})", id_list(&listed)) };
            parts.push(format!("SELECT {ID} AS row_id, '*' AS column_name FROM main.{t} WHERE ({condition}){not_listed}"));
        }
        let work = format!("_rf_prov_{}", self.txn_revision);
        let w = ident(&work);
        self.conn.execute_batch(&format!("DROP TABLE IF EXISTS main.{w}; CREATE TABLE main.{w} AS {};", parts.join(" UNION ALL ")))?;
        let out = self.record_set(table, &w, &writer, changeset.as_deref());
        let _ = self.conn.execute_batch(&format!("DROP TABLE IF EXISTS main.{w};"));
        out
    }

    fn record_set(&mut self, table: &str, w: &str, writer: &str, changeset: Option<&str>) -> Result<()> {
        let n: i64 = self.conn.query_row(&format!("SELECT count(*) FROM main.{w}"), [], |r| r.get(0))?;
        if n == 0 {
            return Ok(());
        }
        if n as u64 > MAX_TRACKED_CELLS {
            return forget(&self.conn, table);
        }
        let (rev, now) = (self.txn_revision as i64, crate::storage::now_ms() as i64);
        // The earlier writer of each cell: its own row, else the `*` row of an added row.
        let earlier = format!(
            "SELECT s.column_name AS col,
                    CASE WHEN p1.row_id IS NOT NULL THEN p1.writer ELSE p2.writer END AS writer,
                    CASE WHEN p1.row_id IS NOT NULL THEN p1.changeset ELSE p2.changeset END AS changeset,
                    CASE WHEN p1.row_id IS NOT NULL THEN p1.revision ELSE p2.revision END AS revision,
                    CASE WHEN p1.row_id IS NOT NULL THEN p1.at_ms ELSE p2.at_ms END AS at_ms
             FROM main.{w} s
             LEFT JOIN _rf_provenance p1 ON p1.table_name = {t} AND p1.row_id = s.row_id AND p1.column_name = s.column_name
             LEFT JOIN _rf_provenance p2 ON p2.table_name = {t} AND p2.row_id = s.row_id AND p2.column_name = '*'",
            t = lit(table)
        );
        let others = format!("SELECT * FROM ({earlier}) WHERE writer IS NOT NULL AND writer <> {}", lit(writer));
        if is_person(writer) {
            // A person replaced what another writer set: an outcome for that writer.
            self.conn.execute(
                &format!(
                    "INSERT INTO _rf_outcomes SELECT ?, ?, writer, changeset, ?, col, 'overwritten', count(*), revision, max(at_ms)
                     FROM ({others}) GROUP BY writer, changeset, col, revision"
                ),
                params![rev, now, table],
            )?;
        }
        if let Some(found) = self.overwrites.as_mut() {
            // Inside a capture: what this change overwrites, for the overwrite guard.
            let mut s = self.conn.prepare(&format!("SELECT col, writer, count(*) FROM ({others}) GROUP BY col, writer ORDER BY col, writer"))?;
            let rows = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
            for row in rows {
                let (column, who, cells) = row?;
                found.push(Overwritten { table: table.to_string(), column, writer: who, cells: cells as u64 });
            }
        }
        self.conn.execute(
            &format!("INSERT INTO _rf_outcomes SELECT ?, ?, ?, ?, ?, column_name, 'written', count(*), NULL, NULL FROM main.{w} GROUP BY column_name"),
            params![rev, now, writer, changeset, table],
        )?;
        self.conn.execute(
            &format!("DELETE FROM _rf_provenance USING main.{w} s WHERE _rf_provenance.table_name = ? AND _rf_provenance.row_id = s.row_id AND _rf_provenance.column_name = s.column_name"),
            params![table],
        )?;
        self.conn.execute(&format!("INSERT INTO _rf_provenance SELECT ?, row_id, column_name, ?, ?, ?, ? FROM main.{w}"), params![table, writer, changeset, now, rev])?;
        Ok(())
    }

    /// Outcomes recorded after `revision`, oldest first, at most `limit`.
    pub fn outcomes_since(&self, revision: u64, limit: usize) -> Result<Vec<Outcome>> {
        let mut s = self.conn.prepare(
            "SELECT revision, at_ms, writer, changeset, table_name, column_name, outcome, cells, prev_revision, prev_at_ms
             FROM _rf_outcomes WHERE revision > ? ORDER BY revision, outcome, writer, column_name LIMIT ?",
        )?;
        let rows = s.query_map(params![revision as i64, limit as i64], |r| {
            Ok(Outcome {
                revision: r.get::<_, i64>(0)? as u64,
                at_ms: r.get::<_, i64>(1)? as u64,
                writer: r.get(2)?,
                changeset: r.get(3)?,
                table: r.get(4)?,
                column: r.get(5)?,
                outcome: r.get(6)?,
                cells: r.get::<_, i64>(7)? as u64,
                prev_revision: r.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                prev_at_ms: r.get::<_, Option<i64>>(9)?.map(|v| v as u64),
            })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    }

    /// The last writer of each column of row `id` of `table` (`*`: the row's adder).
    #[allow(clippy::type_complexity)]
    pub fn provenance_of(&self, table: &str, id: i64) -> Result<Vec<(String, String, Option<String>, u64)>> {
        let mut s = self.conn.prepare("SELECT column_name, writer, changeset, at_ms FROM _rf_provenance WHERE table_name = ? AND row_id = ? ORDER BY column_name")?;
        let rows = s.query_map(params![table, id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? as u64)))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    }
}
