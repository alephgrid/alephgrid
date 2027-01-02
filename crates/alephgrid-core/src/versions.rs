//! Going back to a version: the contents of the workbook as another file of it holds them.
//!
//! What goes back: the Tables with their records, columns and saved views, the sheets with what
//! is kept beside their cells, pivots, reports, and the results that queries keep. What stays as
//! it is now: comments, saved queries, published functions, descriptions, checks, the history,
//! and everything that protects: masks and locks. A mask the version had is added to those of
//! now, and a restore is refused when one of now would no longer cover its values
//! (`labelpast.rs`), so an old column never comes back unmasked.
//!
//! A restore is one step of the undo log. What it replaced is kept in tables of its own
//! (`_rf_was_*`), for the latest restore only; undoing puts that back and keeps what it
//! replaces in turn. Nothing may have changed since, or undoing would lose it.
//!
//! Refused while a lock stands: a restore writes everywhere, so it would get past any of them.

use std::path::Path;

use anyhow::{bail, Result};
use duckdb::Connection;

use crate::labels::ColumnLabel;
use crate::model::Conflict;
use crate::sheetlabels::SheetLabel;
use crate::sql::{ident, lit};
use crate::steps::Part;
use crate::storage;
use crate::workbook::{AfterCommit, Committed, Mutation, Workbook};

/// Replaced as a whole. `_rf_tables` is handled with the Tables themselves.
const SYSTEM: &[&str] = &["_rf_columns", "_rf_sheets", "_rf_tables", "_rf_links", "_rf_table_cells", "_rf_materialized", "_rf_sheet_tables", "_rf_views", "_rf_images"];
const LABELS: [&str; 2] = ["_rf_labels", "_rf_sheet_labels"];
/// The settings that are contents.
const SETTINGS: &str = "((starts_with(key, 'sheet_') AND NOT starts_with(key, 'sheet_locks:') AND key <> 'sheet_layouts') OR starts_with(key, 'pivot_') OR key IN ('presentations', 'analyses', 'dashboards', 'chart_templates', 'sort_lists', 'calculation', 'calculation_asked', 'waiting_cells', 'shown_rows', 'shown_rows_kept'))";
const WAS: &str = "_rf_was_";
const NOW: &str = "_rf_now_";

/// Where contents are read from: another database, or the copies in this one.
struct Source {
    before: String,
}

impl Source {
    fn at(&self, table: &str) -> String {
        match self.before.strip_suffix('.') {
            Some(db) => format!("{}.main.{}", ident(db), ident(table)),
            None => format!("main.{}", ident(&format!("{}{table}", self.before))),
        }
    }

    fn has(&self, conn: &Connection, table: &str) -> Result<bool> {
        let (db, name) = match self.before.strip_suffix('.') {
            Some(db) => (lit(db), table.to_string()),
            None => ("current_database()".into(), format!("{}{table}", self.before)),
        };
        has(conn, &db, &name)
    }
}

fn has(conn: &Connection, db: &str, table: &str) -> Result<bool> {
    Ok(conn.query_row(&format!("SELECT count(*) FROM duckdb_tables() WHERE database_name = {db} AND schema_name = 'main' AND table_name = ?"), [table], |r| r.get::<_, i64>(0))? > 0)
}

fn here(conn: &Connection, table: &str) -> Result<bool> {
    has(conn, "current_database()", table)
}

fn tables_of(conn: &Connection, registry: &str) -> Result<Vec<String>> {
    Ok(conn.prepare(&format!("SELECT table_name FROM {registry} ORDER BY table_name"))?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

fn forget(conn: &Connection, prefix: &str) -> Result<()> {
    let names: Vec<String> = conn
        .prepare("SELECT table_name FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND starts_with(table_name, ?)")?
        .query_map([prefix], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for n in names {
        conn.execute_batch(&format!("DROP TABLE main.{};", ident(&n)))?;
    }
    Ok(())
}

/// Copy the contents of now under `prefix`.
fn keep(conn: &Connection, prefix: &str) -> Result<()> {
    forget(conn, prefix)?;
    let mut names = tables_of(conn, "main._rf_tables")?;
    for t in SYSTEM.iter().chain(&LABELS) {
        if here(conn, t)? {
            names.push(t.to_string());
        }
    }
    for n in names {
        conn.execute_batch(&format!("CREATE TABLE main.{} AS SELECT * FROM main.{};", ident(&format!("{prefix}{n}")), ident(&n)))?;
    }
    conn.execute_batch(&format!("CREATE TABLE main.{} AS SELECT * FROM main._rf_meta WHERE {SETTINGS};", ident(&format!("{prefix}_rf_meta"))))?;
    Ok(())
}

/// Put the contents of `from` in place of those of now.
fn put(conn: &Connection, from: &Source) -> Result<()> {
    let generation: i64 = conn.query_row(
        &format!("SELECT greatest((SELECT coalesce(max(gen), 0) FROM main._rf_tables), (SELECT coalesce(max(gen), 0) FROM {})) + 1", from.at("_rf_tables")),
        [],
        |r| r.get(0),
    )?;
    let coming = tables_of(conn, &from.at("_rf_tables"))?;
    for t in tables_of(conn, "main._rf_tables")? {
        conn.execute_batch(&format!("DROP TABLE main.{};", ident(&t)))?;
    }
    for t in &coming {
        conn.execute_batch(&format!("CREATE TABLE main.{} AS SELECT * FROM {};", ident(t), from.at(t)))?;
    }
    for t in SYSTEM {
        let there = from.has(conn, t)?;
        if !here(conn, t)? {
            if !there {
                continue;
            }
            conn.execute_batch(&format!("CREATE TABLE main.{t} AS SELECT * FROM {} LIMIT 0;", from.at(t)))?;
        }
        let source = from.at(t);
        match *t {
            // Tables with a key: a row deleted and inserted again in one transaction is refused.
            "_rf_images" if there => conn.execute_batch(&format!("INSERT INTO main.{t} BY NAME SELECT * FROM {source} s WHERE s.file NOT IN (SELECT file FROM main.{t});"))?,
            "_rf_images" => {}
            "_rf_views" if there => conn.execute_batch(&format!(
                "DELETE FROM main.{t} WHERE id NOT IN (SELECT id FROM {source});
                 UPDATE main.{t} AS v SET name = s.name, table_name = s.table_name, spec = s.spec, widths = s.widths, updated_at = s.updated_at FROM {source} AS s WHERE s.id = v.id;
                 INSERT INTO main.{t} BY NAME SELECT * FROM {source} s WHERE s.id NOT IN (SELECT id FROM main.{t});"
            ))?,
            _ => {
                conn.execute_batch(&format!("DELETE FROM main.{t};"))?;
                if there {
                    conn.execute_batch(&format!("INSERT INTO main.{t} BY NAME SELECT * FROM {source};"))?;
                }
            }
        }
    }
    conn.execute_batch(&format!(
        "DELETE FROM main._rf_meta WHERE {SETTINGS}; INSERT INTO main._rf_meta BY NAME SELECT * FROM {} WHERE {SETTINGS};
         UPDATE main._rf_tables SET gen = {generation}, data_rev = -1;",
        from.at("_rf_meta")
    ))?;
    Ok(())
}

/// The labels the contents of `from` had.
fn labels_of(conn: &Connection, from: &Source) -> Result<(Vec<ColumnLabel>, Vec<SheetLabel>)> {
    let [columns, cells] = LABELS;
    Ok((
        if from.has(conn, columns)? { crate::labels::rows_at(conn, &from.at(columns))? } else { Vec::new() },
        if from.has(conn, cells)? { crate::sheetlabels::rows_at(conn, &from.at(cells))? } else { Vec::new() },
    ))
}

fn rows(conn: &Connection, from: &str) -> Result<bool> {
    Ok(conn.query_row(&format!("SELECT count(*) FROM {from}"), [], |r| r.get::<_, i64>(0))? > 0)
}

impl Workbook {
    /// Put the contents of `file`, another file of this workbook in the format of now, in place
    /// of what there is, as one step. `file` must be where the engine may read.
    pub fn restore_version(&mut self, file: &Path, m: Mutation) -> Result<Committed> {
        const AT: &str = "rf_version";
        self.conn.execute_batch(&format!("ATTACH {} AS {AT} (READ_ONLY);", lit(&file.to_string_lossy())))?;
        let from = Source { before: format!("{AT}.") };
        let done = self.mutate(m, None, |wb| {
            wb.expect_restorable()?;
            for (db, at) in [("current_database()", "main._rf_sources".to_string()), ("'rf_version'", from.at("_rf_sources"))] {
                if has(&wb.conn, db, "_rf_sources")? && rows(&wb.conn, &at)? {
                    bail!("a version with Tables connected to a source cannot be restored: disconnect them, or open the version and copy what you need");
                }
            }
            let (columns, cells) = labels_of(&wb.conn, &from)?;
            let revision: String = wb.conn.query_row(&format!("SELECT value FROM {} WHERE key = 'revision'", from.at("_rf_meta")), [], |r| r.get(0))?;
            let today = wb.labels_today()?;
            keep(&wb.conn, WAS)?;
            put(&wb.conn, &from)?;
            wb.conn.execute_batch("UPDATE _rf_steps SET blocked = coalesce(blocked, 'a version of the workbook was restored since'), parts = '[]', sheets = NULL, cells = NULL, marks = NULL, cells_kept = 0;")?;
            let revision = revision.parse()?;
            wb.contents_changed(revision, revision)?;
            wb.labels_restored(today, columns, cells, revision)?;
            wb.name_step("version restore");
            wb.note_part(Part::Contents {});
            Ok(serde_json::Value::Null)
        });
        let detached = self.conn.execute_batch(&format!("DETACH {AT};"));
        let done = done?;
        detached?;
        Ok(done)
    }

    /// Undo or redo the latest restore: what it replaced changes places with what there is.
    pub(crate) fn flip_contents(&mut self, step: u64, undo: bool, what: &str) -> Result<()> {
        let later: i64 = self.conn.query_row("SELECT count(*) FROM _rf_steps WHERE last > (SELECT last FROM _rf_steps WHERE step = ?)", [step as i64], |r| r.get(0))?;
        if later > 0 || !here(&self.conn, &format!("{WAS}_rf_tables"))? {
            bail!(Conflict::values(format!("{what}: the workbook changed since")));
        }
        self.expect_restorable().map_err(|e| e.context(what.to_string()))?;
        keep(&self.conn, NOW)?;
        let was = Source { before: WAS.into() };
        let (columns, cells) = labels_of(&self.conn, &was)?;
        let (today, revision) = (self.labels_today()?, crate::labelpast::before_restore(&self.conn)?);
        put(&self.conn, &was)?;
        forget(&self.conn, WAS)?;
        let kept: Vec<String> = self.conn
            .prepare("SELECT table_name FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND starts_with(table_name, ?)")?
            .query_map([NOW], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for n in kept {
            self.conn.execute_batch(&format!("ALTER TABLE main.{} RENAME TO {};", ident(&n), ident(&format!("{WAS}{}", &n[NOW.len()..]))))?;
        }
        let until = crate::labelpast::last_restore(&self.conn)?.map_or(0, |(at, of)| if undo { at.saturating_sub(1) } else { of });
        // What comes back was set aside by the latest change of this step, just before it was made.
        let kept: i64 = self.conn.query_row("SELECT last - 1 FROM _rf_steps WHERE step = ?", [step as i64], |r| r.get(0))?;
        self.contents_changed(until, kept as u64)?;
        self.labels_restored(today, columns, cells, revision).map_err(|e| e.context(what.to_string()))
    }

    fn expect_restorable(&self) -> Result<()> {
        if self.has_locks()? || self.structure_locked()? {
            bail!("the workbook has locked cells or protected sheets, and a restore would get past them: an owner takes the locks off first");
        }
        if here(&self.conn, "_rf_period_locks")? && rows(&self.conn, "main._rf_period_locks")? {
            bail!("the workbook has a locked period, and a restore would get past it: take the period lock off first");
        }
        Ok(())
    }

    /// Everything kept in memory about the contents starts over. They are as they were at `revision`,
    /// were last written at `kept`, and are checked as those of a file that is opened.
    fn contents_changed(&mut self, revision: u64, kept: u64) -> Result<()> {
        let mut tables = tables_of(&self.conn, "main._rf_tables")?;
        if here(&self.conn, &format!("{WAS}_rf_tables"))? {
            tables.extend(tables_of(&self.conn, &format!("main.{WAS}_rf_tables"))?);
        }
        tables.sort();
        tables.dedup();
        for table in tables {
            self.once_committed(AfterCommit::ForgetTable(table));
        }
        self.replace_sheets()?;
        self.load_waiting();
        // The grids go too, with the rows that were still shown.
        self.shown_rows = None;
        let noted = crate::recalc::shown_rows_at(&self.conn, kept);
        let old = noted.is_none();
        self.doubted.extend(match noted {
            Some(tables) => tables,
            None => self.sorted_or_filtered()?,
        });
        self.mend_contents(old, revision)?;
        // A check that failed was of other contents.
        self.unmended = None;
        Ok(())
    }
}

/// The settings of a version file that a client shows before it is restored.
pub fn revision_of(file: &Path, lock: &storage::Lockdown) -> Result<u64> {
    // Opening brings an older file to the format of now, which a restore needs.
    let wb = Workbook::open_locked(file, lock)?;
    let revision = wb.revision()?;
    wb.checkpoint()?;
    Ok(revision)
}
