//! Engine tests. Layers (see docs/TEST_STRATEGY.md):
//! `basic` smoke coverage, `integrity` table mutations, `sheets` IronCalc integration,
//! `precision` exact values, `formulas` dependency-aware schema changes, `sql` query
//! expansion, `props` property/state-machine tests against a reference model.

mod area;
mod basic;
mod calccolumn;
mod calculation;
mod capabilities;
mod formula_route;
mod charts;
mod gridfeatures;
mod refsfollow;
mod holdersfollow;
mod hiddensheets;
mod pagesetup;
mod pivots;
mod formulaprint;
mod formulas;
mod import;
mod integrity;
mod kepttotals;
mod links;
mod tablecells;
mod tablelook;
mod recalc;
mod recordplaces;
mod roworder;
mod results;
mod reports;
mod scoreboard;
mod tools;
mod compat;
mod precision;
mod props;
mod protection;
mod fuzz;
mod sheets;
mod sheettables;
mod steps;
mod sql;
mod sqlwork;
mod changesets;
mod drafts;
mod sources;
mod governed;
mod cleanup;
mod comments;
mod sheetformat;
mod cellformat;
mod security;
mod storage;
mod table_formulas;
mod insertthings;
mod labelfollow;
mod carried;
mod textcells;
mod elapsedtimes;
mod splitparts;
mod typed;
mod datetext;
mod datetotals;
mod carrylabels;
mod tablekeep;
mod everyday;
mod exportorder;
mod exportway;
mod views;
mod whatif;
mod xlsx;
mod xlsxparts;

use crate::*;
use serde_json::Value;

/// A file-backed workbook in its own temporary directory.
pub(crate) struct TempWb {
    pub dir: tempfile::TempDir,
    pub wb: Workbook,
}

impl TempWb {
    pub fn new() -> TempWb {
        let dir = tempfile::tempdir().unwrap();
        let wb = Workbook::open(&dir.path().join("wb.duckdb")).unwrap();
        TempWb { dir, wb }
    }

    pub fn path(&self) -> std::path::PathBuf {
        self.dir.path().join("wb.duckdb")
    }

    /// Close and reopen the database file, as a server restart would.
    pub fn reopen(&mut self) {
        let path = self.path();
        // Replace the workbook first so the old connection is dropped before reopening.
        self.wb = Workbook::open_in_memory().unwrap();
        self.wb = Workbook::open(&path).unwrap();
    }
}

pub(crate) fn spec(table: &str) -> ViewSpec {
    ViewSpec { table: table.into(), ..Default::default() }
}

pub(crate) fn edit(row: u64, column: &str, value: &str) -> CellEdit {
    CellEdit { row, column: column.into(), value: Some(value.into()), record: None, base: None }
}

/// All rows of a view as JSON values, read in fetch-sized windows.
pub(crate) fn all_rows(wb: &Workbook, view: u64) -> Vec<Vec<Value>> {
    let n = wb.view_info(view).unwrap().row_count;
    let mut out = Vec::new();
    let mut start = 0;
    while start < n {
        let block = wb.fetch(view, start, 5_000).unwrap();
        assert_eq!(block.row_start, start);
        assert!(!block.rows.is_empty(), "fetch returned no rows at {start} of {n}");
        start += block.rows.len() as u64;
        out.extend(block.rows);
    }
    out
}

/// Run a scalar query through the public preview API and return the single value.
pub(crate) fn scalar(wb: &Workbook, sql: &str) -> Value {
    let p = wb.preview_query(sql, 2).unwrap();
    assert_eq!(p.rows.len(), 1, "{sql} returned {} rows", p.rows.len());
    p.rows[0][0].clone()
}

/// Everything said before an export.
pub(crate) fn export_said(r: &crate::Reader, ods: bool) -> Vec<String> {
    r.export_notes(ods).unwrap().notes.into_iter().map(|n| n.text).collect()
}

pub(crate) fn sheet_input(row: u32, column: u32, value: &str) -> SheetInput {
    SheetInput { row, column, value: value.into(), base: None }
}

pub(crate) fn cell_text(wb: &Workbook, sheet: u32, row: u32, column: u32) -> Option<String> {
    wb.sheets().fetch(sheet, row, 1, column + 1).unwrap().rows[0].get(column as usize).cloned().flatten().map(|c| c.0)
}

/// Everything a refused or failed operation must leave unchanged: revision, history, every
/// table's contents (internal ones included), sheets and the settings user SQL could reach.
pub(crate) fn fingerprint(wb: &Workbook) -> String {
    let mut out = vec![format!("revision {}", wb.revision().unwrap())];
    let tables = wb.raw_query(
        "SELECT table_name FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' ORDER BY table_name",
    );
    for row in tables.unwrap() {
        let duckdb::types::Value::Text(name) = &row[0] else { panic!("{row:?}") };
        let q = crate::sql::ident(name);
        let digest = wb.raw_query(&format!("SELECT count(*), md5(coalesce(string_agg(CAST(x AS VARCHAR), '|' ORDER BY CAST(x AS VARCHAR)), '')) FROM {q} AS x")).unwrap();
        out.push(format!("{name}: {:?}", digest[0]));
    }
    for setting in ["enable_external_access", "allowed_directories", "autoload_known_extensions", "autoinstall_known_extensions", "memory_limit", "threads"] {
        out.push(format!("{setting} = {:?}", wb.raw_query(&format!("SELECT current_setting('{setting}')::VARCHAR")).unwrap()[0]));
    }
    let sheets: Vec<String> = wb.sheets().list().into_iter().map(|s| format!("{}:{}x{}", s.name, s.rows, s.columns)).collect();
    out.push(format!("sheets {sheets:?}"));
    out.join("\n")
}

mod functions;

mod analysis;

mod catalog;

mod hiddenguard;

mod hidden070;

mod hiddendoubt;

mod watch;

mod hiddenundo;

mod sheetcomesback;

mod keptformulas;

mod undo070;

mod renamedback;

mod whatiftables;
