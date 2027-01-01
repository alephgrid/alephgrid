//! A whole Table that comes or goes with an undo step: *Format as table* and *Convert to range*
//! (`rangetable.rs`).
//!
//! While the Table is away, its rows and what belongs to it (formulas, home, labels, saved
//! views) wait in hidden tables of the step (`_rf_undo_<step>_t...`), and earlier steps of the
//! Table wait with it. Taking it away is refused when the Table is no longer what the step
//! left, so nobody's later work is lost; bringing it back is refused when its name is taken.

use anyhow::{anyhow, bail, Result};
use duckdb::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::model::Conflict;
use crate::sql::{ident, lit};
use crate::storage;
use crate::undo::side_table;
use crate::workbook::{AfterCommit, Workbook};

/// The Table of a [`crate::steps::Part::Table`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TableKept {
    pub table: String,
    pub away: bool,
    /// The sheet it stands on, by stable id.
    pub sheet: u32,
    /// How it looks, while it is away.
    look: Option<String>,
    /// What it was when it last came. Empty: it has not come back yet.
    mark: String,
}

/// What belongs to a Table by its name: the ending of the side table, and where it is.
const BESIDE: [(&str, &str); 7] = [
    ("t_columns", "_rf_columns"),
    ("t_home", "_rf_sheet_tables"),
    ("t_views", "_rf_views"),
    ("t_info", "_rf_tables"),
    ("t_query", "_rf_materialized"),
    ("t_labels", "_rf_labels"),
    ("t_writers", "_rf_provenance"),
];

/// The names of the side tables that steps still need, as a query.
pub(crate) fn copies() -> String {
    let ends: Vec<String> = std::iter::once("t").chain(BESIDE.iter().map(|b| b.0)).map(|e| format!("('_{e}')")).collect();
    format!("SELECT '_rf_undo_' || step || v.e FROM _rf_steps, (VALUES {}) v(e) WHERE contains(parts, '\"part\":\"table\"')", ends.join(", "))
}

fn exists(conn: &Connection, table: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND NOT temporary AND table_name = ?",
        [table],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The calculated columns of the Table that waits for step `step`, with their formulas in the language
/// of the sheets.
pub(crate) fn formulas_kept(conn: &Connection, step: u64) -> Result<Vec<(String, String)>> {
    let columns = side_table(step, "t_columns");
    if !exists(conn, &columns)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(&format!("SELECT name, formula FROM main.{} WHERE language = 'sheet' AND formula IS NOT NULL", ident(&columns)))?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<duckdb::Result<_>>()?;
    Ok(rows)
}

fn waits(table: &str, step: u64) -> String {
    format!("its table {table:?} is ordinary cells since change {step}")
}

impl TableKept {
    /// A Table that this change made; `None` for the mark until it is all done.
    pub(crate) fn made(wb: &Workbook, table: &str) -> Result<TableKept> {
        let sheet = crate::sheettables::home_of(&wb.conn, table)?.ok_or_else(|| anyhow!("internal: a new table has no sheet"))?.sheet_id;
        crate::labelpast::renamed(&wb.conn, &[table])?;
        Ok(TableKept { table: table.to_string(), away: false, sheet, look: None, mark: wb.table_mark(table)? })
    }
}

impl Workbook {
    /// Tells a Table, as it is, from any other: its rows, columns, formulas, view and look.
    fn table_mark(&self, table: &str) -> Result<String> {
        let rows: String = {
            let columns: Vec<String> = self.conn.prepare("SELECT column_name FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? ORDER BY column_index")?
                .query_map([table], |r| r.get::<_, String>(0))?
                .collect::<duckdb::Result<_>>()?;
            let list = columns.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ");
            let count: String = self.conn.query_row(&format!("SELECT concat(count(*), '/', sum(hash({list}))) FROM main.{}", ident(table)), [], |r| r.get(0))?;
            format!("{count} {}", columns.join("\u{1f}"))
        };
        let about: String = self.conn.query_row(
            "SELECT concat(
                (SELECT coalesce(string_agg(concat_ws(chr(31), name, formula, language), chr(30) ORDER BY position, name), '') FROM _rf_columns WHERE table_name = $1), chr(29),
                (SELECT view FROM _rf_sheet_tables WHERE table_name = $1))",
            [table],
            |r| r.get(0),
        )?;
        // The order as it is: a stored one may say no more than none does.
        let order = self.sheet_table(table)?.map(|t| t.columns.join("\u{1f}")).unwrap_or_default();
        let text = format!("{table}\u{1d}{rows}\u{1d}{about}\u{1d}{order}\u{1d}{}", crate::tablelook::kept(&self.conn, table)?.unwrap_or_default());
        Ok(self.conn.query_row("SELECT sha256(?)", [text], |r| r.get(0))?)
    }

    /// Take a Table away as part of step `step`, so that it can come back.
    pub(crate) fn take_table(&mut self, step: u64, table: &str) -> Result<TableKept> {
        let Some(home) = crate::sheettables::home_of(&self.conn, table)? else { bail!("unknown table {table:?}") };
        self.refuse_table_in_use(table)?;
        self.expect_table_unlocked(table)?;
        self.refuse_schema_change(table, "dropped with the table")?;
        for (end, from) in BESIDE {
            if exists(&self.conn, from)? {
                self.conn.execute_batch(&format!(
                    "CREATE OR REPLACE TABLE main.{} AS SELECT * FROM main.{from} WHERE table_name = {name}; DELETE FROM main.{from} WHERE table_name = {name};",
                    ident(&side_table(step, end)),
                    name = lit(table)
                ))?;
            }
        }
        let away = side_table(step, "t");
        let rows: i64 = self.conn.query_row(&format!("SELECT count(*) FROM main.{}", ident(table)), [], |r| r.get(0))?;
        self.conn.execute_batch(&format!("DROP TABLE IF EXISTS main.{0}; ALTER TABLE main.{1} RENAME TO {0};", ident(&away), ident(table)))?;
        self.note_kept(rows as u64);
        let look = crate::tablelook::kept(&self.conn, table)?;
        crate::tablelook::forget_table(&self.conn, table)?;
        // Another Table may take the name: the earlier steps wait under the hidden one.
        self.conn.execute("UPDATE _rf_undo SET table_name = ? WHERE table_name = ?", params![away, table])?;
        crate::steps::table_waits(&self.conn, table, &away, step, Some(&waits(table, step)))?;
        self.after_commit.push(AfterCommit::ForgetTable(table.to_string()));
        self.derived_sheets = true;
        crate::labelpast::renamed(&self.conn, &[table])?;
        crate::labelpast::arrived(&self.conn, home.sheet_id)?;
        Ok(TableKept { table: table.to_string(), away: true, sheet: home.sheet_id, look, mark: String::new() })
    }

    /// Bring a Table back that step `step` took away.
    fn bring_table(&mut self, step: u64, kept: &TableKept, what: &str) -> Result<()> {
        let table = kept.table.as_str();
        if storage::user_tables(&self.conn)?.iter().any(|t| t.eq_ignore_ascii_case(table)) {
            bail!(Conflict::values(format!("{what}: another table is called {table:?} now; nothing was changed")));
        }
        if !self.sheets().sheet_ids().contains(&kept.sheet) {
            bail!(Conflict::moved(format!("{what}: the sheet of its table {table:?} was deleted since; nothing was changed")));
        }
        self.expect_unlocked_by_id(kept.sheet).map_err(|e| e.context(what.to_string()))?;
        let away = side_table(step, "t");
        if !exists(&self.conn, &away)? {
            bail!("{what}: its table was not kept");
        }
        self.conn.execute_batch(&format!("ALTER TABLE main.{} RENAME TO {};", ident(&away), ident(table)))?;
        for (end, to) in BESIDE {
            let copy = side_table(step, end);
            if exists(&self.conn, &copy)? {
                self.conn.execute_batch(&format!("INSERT INTO main.{to} BY NAME SELECT * FROM main.{0}; DROP TABLE main.{0};", ident(&copy)))?;
            }
        }
        crate::tablelook::bring(&self.conn, table, kept.look.as_deref())?;
        self.conn.execute("UPDATE _rf_undo SET table_name = ? WHERE table_name = ?", params![table, away])?;
        crate::steps::table_waits(&self.conn, &away, table, step, None)?;
        storage::update_table(&self.conn, table, None, None)?;
        self.check_table_room(table)?;
        crate::labelpast::renamed(&self.conn, &[table])?;
        self.after_commit.push(AfterCommit::ForgetTable(table.to_string()));
        self.derived_sheets = true;
        Ok(())
    }

    /// Undo or redo of a Table that came or went.
    pub(crate) fn flip_table(&mut self, step: u64, kept: &mut TableKept, what: &str) -> Result<()> {
        if kept.away {
            self.bring_table(step, kept, what)?;
            kept.away = false;
            kept.look = None;
            kept.mark = self.table_mark(&kept.table)?;
            return Ok(());
        }
        if !self.table_exists(&kept.table)? {
            bail!(Conflict::moved(format!("{what}: its table {:?} no longer exists", kept.table)));
        }
        if self.table_mark(&kept.table)? != kept.mark {
            bail!(Conflict::values(format!("{what}: the table {:?} was changed since; nothing was changed", kept.table)));
        }
        *kept = self.take_table(step, &kept.table.clone()).map_err(|e| e.context(what.to_string()))?;
        Ok(())
    }
}

