//! Tables inside sheets: which sheet a table lives in, and how it is shown there.
//!
//! Every user table has exactly one home: a sheet and the column its first column sits in. The
//! header is always row 1 and record N of the current view is row N + 1. The rows stay in
//! DuckDB; the sheet engine holds only the ordinary cells beside the table.
//!
//! A home names its sheet by the sheet engine's stable id, not by its index, so moving,
//! renaming or deleting other sheets leaves it alone. The engine gives out the highest id in
//! use plus one, so an id can come back after its sheet is deleted. A sheet that holds a table
//! is therefore never deleted before the table's record is.
//!
//! The view (sort, filters, hidden columns) is one per table and the same for everyone: a cell
//! address inside a table must mean the same record to each person who reads it.

use anyhow::{anyhow, bail, Context, Result};
use duckdb::{params, Connection};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::steps::Part;
use crate::catalog::Materialized;
use crate::model::{Column, Filter, Kind, RowBlock, ViewSpec};
use crate::reads::{read_anew, Db};
use crate::sheets::{SheetInfo, SheetInput, Sheets, MAX_COLUMNS};
use crate::storage;
use crate::workbook::{Reader, Workbook};

/// The row a table's column names are in (zero-based).
pub const HEADER_ROW: u32 = 0;

/// Added in format 13. `sheet_id` is the sheet engine's stable id, `col` the table's first
/// column (zero-based). `column_order` is a JSON list of column names; columns it does not
/// name follow in the table's own order. `view` is a [`ViewSpec`] and `source` a
/// [`TableSource`], both as JSON. No primary key (see `storage::V2_SCHEMA`).
pub(crate) const V13_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS _rf_sheet_tables(
    table_name VARCHAR NOT NULL, sheet_id BIGINT NOT NULL, col BIGINT NOT NULL, column_order VARCHAR NOT NULL,
    view VARCHAR NOT NULL, view_rev BIGINT NOT NULL, source VARCHAR NOT NULL);
";

/// Where a table's rows came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TableSourceKind {
    /// Made inside this workbook (from a sheet or a view), or before sources were recorded.
    #[default]
    Workbook,
    File,
    Query,
    /// A linked database table (see `sources.rs`).
    Connected,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, TS)]
pub struct TableSource {
    pub kind: TableSourceKind,
    /// The file's name, or the linked table's name at its source; may be empty.
    #[serde(default)]
    pub label: String,
    /// The rows are the source's: people cannot change them here (`drafts.rs` enforces it).
    #[serde(default)]
    pub read_only: bool,
    /// What people type is kept and sent to the source when they say so (`drafts.rs`).
    #[serde(default)]
    pub write_back: bool,
    /// When the rows were last read from the source, in milliseconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub refreshed_at: Option<u64>,
}

impl TableSource {
    pub(crate) fn file(label: String) -> TableSource {
        TableSource { kind: TableSourceKind::File, label, read_only: false, write_back: false, refreshed_at: Some(storage::now_ms()) }
    }

    pub(crate) fn query() -> TableSource {
        TableSource { kind: TableSourceKind::Query, refreshed_at: Some(storage::now_ms()), ..Default::default() }
    }

    pub(crate) fn connected(label: String, refreshed_at: u64) -> TableSource {
        TableSource { kind: TableSourceKind::Connected, label, read_only: true, write_back: false, refreshed_at: Some(refreshed_at) }
    }
}

/// A table as it sits in its sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetTable {
    /// The table's name, in formulas and in SQL.
    pub table: String,
    /// The sheet's stable id.
    pub sheet_id: u32,
    /// The sheet's index now, as in [`crate::SheetInfo::index`].
    pub sheet: u32,
    /// First column (zero-based).
    pub column: u32,
    /// Always [`HEADER_ROW`].
    pub header_row: u32,
    /// Every column of the table in display order, hidden ones included.
    pub columns: Vec<String>,
    pub view: ViewSpec,
    /// Goes up each time the view changes.
    #[ts(type = "number")]
    pub view_rev: u64,
    pub source: TableSource,
}

impl SheetTable {
    /// The columns shown, in display order; the first sits in sheet column `self.column`.
    pub fn shown_columns(&self) -> Vec<&str> {
        self.columns.iter().filter(|c| !self.view.hidden.contains(c)).map(String::as_str).collect()
    }

    /// Whether the table owns `column` (zero-based) of its sheet.
    pub fn covers(&self, column: u32) -> bool {
        column >= self.column && ((column - self.column) as usize) < self.shown_columns().len()
    }
}

/// A table in its sheet as clients see it (in [`SheetInfo::tables`]).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SheetTableInfo {
    pub name: String,
    /// Sheet column of the first column shown (zero-based); the header is in row 0 and the
    /// record at view position `p` in row `p + 1`.
    pub column_start: u32,
    /// The columns shown, in display order: `columns[i]` is sheet column `column_start + i`.
    pub columns: Vec<Column>,
    /// The names of every column in display order, hidden ones included.
    pub column_order: Vec<String>,
    /// The table's shared view. `fetch`, `view_info`, `stats`, `find_in_view` and changes to
    /// rows take it like the id of an opened view, on the connection that was sent it. Changes
    /// that address rows by position also need `view_rev`.
    pub view_id: u64,
    /// The sort, filters and hidden columns everyone sees the table with.
    pub view: ViewSpec,
    /// Goes up each time the view changes; send it as `base_view_rev` with `table_view_set`.
    pub view_rev: u64,
    /// Records the filters keep (see `filter_failed`).
    pub row_count: u64,
    /// Records in the table.
    pub total_rows: u64,
    pub source: TableSource,
    /// The filters could not be applied; `row_count` is then every record, and reading the
    /// rows says why.
    #[serde(default)]
    pub filter_failed: bool,
}

/// Part of one table, read by its place in the sheet.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SheetTableBlock {
    pub table: String,
    /// The table's shared view, as [`SheetTableInfo::view_id`].
    pub view_id: u64,
    /// The view these records were read under.
    pub view_rev: u64,
    /// Sheet column of the first value of each row.
    pub column_start: u32,
    /// The names of the columns read, when the range includes the header row (row 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub header: Option<Vec<String>>,
    /// Sheet row of the first record: `records.row_start + 1`.
    pub row_start: u64,
    /// The records, by view position and by the view's shown columns. Empty past the last one.
    pub records: RowBlock,
    /// Records the filters keep: the last one is in sheet row `row_count`.
    pub row_count: u64,
}

/// A table whose first column moved with a sheet change (part of its undo step).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HomeMove {
    pub(crate) table: String,
    pub(crate) before: u32,
    pub(crate) after: u32,
}

/// A row of `_rf_sheet_tables`.
#[derive(Debug, Clone)]
pub(crate) struct Home {
    table: String,
    pub(crate) sheet_id: u32,
    pub(crate) column: u32,
    pub(crate) column_order: Vec<String>,
    pub(crate) view: ViewSpec,
    pub(crate) view_rev: u64,
    pub(crate) source: TableSource,
}

fn homes(conn: &Connection) -> Result<Vec<Home>> {
    let mut stmt = conn.prepare_cached("SELECT table_name, sheet_id, col, column_order, view, view_rev, source FROM _rf_sheet_tables ORDER BY sheet_id, col")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, i64>(5)?, r.get::<_, String>(6)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (table, sheet_id, column, order, view, view_rev, source) = row?;
        let unreadable = || format!("the sheet record of table {table:?} is unreadable");
        out.push(Home {
            sheet_id: sheet_id as u32,
            column: column as u32,
            column_order: serde_json::from_str(&order).with_context(unreadable)?,
            view: serde_json::from_str(&view).with_context(unreadable)?,
            view_rev: view_rev as u64,
            source: serde_json::from_str(&source).with_context(unreadable)?,
            table,
        });
    }
    Ok(out)
}

pub(crate) fn home_of(conn: &Connection, table: &str) -> Result<Option<Home>> {
    Ok(homes(conn)?.into_iter().find(|h| h.table == table))
}

/// Whether a sheet shows a Table.
pub(crate) fn has_tables(conn: &Connection, sheet_id: u32) -> Result<bool> {
    Ok(homes(conn)?.iter().any(|h| h.sheet_id == sheet_id))
}

fn add_home(conn: &Connection, table: &str, sheet_id: u32, source: &TableSource) -> Result<()> {
    let view = ViewSpec { table: table.to_string(), ..Default::default() };
    conn.execute(
        "INSERT INTO _rf_sheet_tables VALUES (?, ?, 0, '[]', ?, 0, ?)",
        params![table, sheet_id as i64, serde_json::to_string(&view)?, serde_json::to_string(source)?],
    )?;
    Ok(())
}

/// Change a table's stored column order or view (inside the caller's transaction); a changed
/// view gets the next `view_rev`.
pub(crate) fn edit_home(conn: &Connection, table: &str, change: impl FnOnce(&mut Vec<String>, &mut ViewSpec)) -> Result<()> {
    let Some(mut home) = home_of(conn, table)? else { return Ok(()) };
    let before = home.view.clone();
    change(&mut home.column_order, &mut home.view);
    if home.view != before {
        home.view_rev += 1;
    }
    conn.execute(
        "UPDATE _rf_sheet_tables SET column_order = ?, view = ?, view_rev = ? WHERE table_name = ?",
        params![serde_json::to_string(&home.column_order)?, serde_json::to_string(&home.view)?, home.view_rev as i64, table],
    )?;
    Ok(())
}

pub(crate) fn rename_table(conn: &Connection, from: &str, to: &str) -> Result<()> {
    let Some(mut home) = home_of(conn, from)? else { return Ok(()) };
    home.view.table = to.to_string();
    conn.execute("UPDATE _rf_sheet_tables SET table_name = ?, view = ? WHERE table_name = ?", params![to, serde_json::to_string(&home.view)?, from])?;
    Ok(())
}

pub(crate) fn rename_column(conn: &Connection, table: &str, from: &str, to: &str) -> Result<()> {
    edit_home(conn, table, |order, view| {
        for c in order.iter_mut().filter(|c| *c == from) {
            *c = to.to_string();
        }
        view.rename_column(from, to);
    })
}

/// A deleted column leaves the order, and the sort and filters that used it go too.
pub(crate) fn forget_column(conn: &Connection, table: &str, column: &str) -> Result<()> {
    edit_home(conn, table, |order, view| {
        order.retain(|c| c != column);
        view.sort.retain(|k| k.column != column);
        view.filters.retain(|f| f.column != column);
        view.hidden.retain(|h| h != column);
    })
}

pub(crate) fn forget_table(conn: &Connection, table: &str) -> Result<()> {
    conn.execute("DELETE FROM _rf_sheet_tables WHERE table_name = ?", [table])?;
    Ok(())
}

pub(crate) fn set_source(conn: &Connection, table: &str, source: &TableSource) -> Result<()> {
    conn.execute("UPDATE _rf_sheet_tables SET source = ? WHERE table_name = ?", params![serde_json::to_string(source)?, table])?;
    Ok(())
}

/// The table's rows were read from its source again just now.
pub(crate) fn mark_refreshed(conn: &Connection, table: &str) -> Result<()> {
    let Some(home) = home_of(conn, table)? else { return Ok(()) };
    set_source(conn, table, &TableSource { refreshed_at: Some(storage::now_ms()), ..home.source })
}

/// Format 12 to 13, inside the migration's transaction: every table without a home gets a new
/// sheet after the existing ones, named after it. Existing sheets keep their names and places;
/// on a clash the new sheet is called `orders (2)` and the table keeps its name. Tables that
/// already have a home are left alone, so running it again changes nothing.
pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(V13_SCHEMA)?;
    let placed: Vec<String> = homes(conn)?.into_iter().map(|h| h.table).collect();
    let homeless: Vec<String> = storage::user_tables(conn)?.into_iter().filter(|t| !placed.contains(t)).collect();
    if homeless.is_empty() {
        return Ok(());
    }
    let revision = storage::revision(conn)?;
    let mut sheets = crate::workbook::stored_sheets(conn)?;
    sheets.begin(revision);
    for table in &homeless {
        let sheet_id = sheets.add_table_sheet(table)?;
        add_home(conn, table, sheet_id, &recorded_source(conn, table)?)?;
    }
    sheets.finish();
    crate::workbook::store_sheets(conn, &sheets)
}

/// What an older workbook recorded about where a table came from.
fn recorded_source(conn: &Connection, table: &str) -> Result<TableSource> {
    if let Some(link) = crate::sources::links(conn)?.into_iter().find(|l| l.table.eq_ignore_ascii_case(table)) {
        return Ok(TableSource::connected(link.qualified(), link.refreshed_at));
    }
    let refreshed: Option<i64> = conn.query_row("SELECT max(refreshed_at) FROM _rf_materialized WHERE table_name = ?", [table], |r| r.get(0))?;
    Ok(match refreshed {
        Some(at) => TableSource { refreshed_at: Some(at as u64), ..TableSource::query() },
        None => TableSource::default(),
    })
}

/// Homes as callers see them; `sheet_ids` are the sheets' stable ids by index.
fn sheet_tables(db: &Db, sheet_ids: &[u32], keep: impl Fn(&Home, u32) -> bool) -> Result<Vec<SheetTable>> {
    let mut out = Vec::new();
    for home in homes(db.conn)? {
        // A reader may see a sheet and its table's record from two neighbouring revisions.
        let Some(sheet) = sheet_ids.iter().position(|id| *id == home.sheet_id).map(|i| i as u32) else { continue };
        if !keep(&home, sheet) {
            continue;
        }
        let present: Vec<String> = db.columns(&home.table)?.into_iter().map(|c| c.name).collect();
        let mut columns: Vec<String> = home.column_order.iter().filter(|c| present.contains(c)).cloned().collect();
        let rest: Vec<String> = present.into_iter().filter(|c| !columns.contains(c)).collect();
        columns.extend(rest);
        out.push(SheetTable {
            table: home.table,
            sheet_id: home.sheet_id,
            sheet,
            column: home.column,
            header_row: HEADER_ROW,
            columns,
            view: home.view,
            view_rev: home.view_rev,
            source: home.source,
        });
    }
    out.sort_by_key(|t| (t.sheet, t.column));
    Ok(out)
}

/// A Table's place, for formulas that point into it.
pub(crate) struct PlacedTable {
    pub table: String,
    /// The name of its sheet.
    pub sheet: String,
    /// Its first column, from 1.
    pub column: u32,
    /// Columns shown, in display order.
    pub shown: Vec<String>,
    /// Every column in the table's own order, which structured references go by.
    pub columns: Vec<String>,
    pub view: ViewSpec,
    /// Which of its filters are read day first (`reads::days_first`).
    pub days_first: Vec<bool>,
    /// Whether the date of one of them is read otherwise than up to 0.6.0 (`reads::read_anew`).
    pub read_anew: bool,
    /// What its row of totals says, by column.
    pub totals: std::collections::BTreeMap<String, crate::TotalKind>,
    /// Changes when an address inside the Table can mean another cell.
    pub state: u64,
}

impl PlacedTable {
    pub(crate) fn last_column(&self) -> u32 {
        self.column + self.shown.len() as u32 - 1
    }

    pub(crate) fn on(&self, sheet: &str) -> bool {
        self.sheet.to_lowercase() == sheet.to_lowercase()
    }
}

fn reads_anew(columns: &[Column], filters: &[Filter], days_first: &[bool]) -> bool {
    filters.iter().zip(days_first).any(|(f, d)| columns.iter().any(|c| c.name == f.column && read_anew(c.kind, f, *d)))
}

/// The Tables with a filter whose date is read otherwise than up to 0.6.0. The columns are looked
/// up only for those whose filters have such text.
pub(crate) fn tables_read_anew(db: &Db) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for home in homes(db.conn)? {
        let filters = &home.view.filters;
        if filters.iter().any(|f| [Kind::Date, Kind::Datetime].iter().any(|k| read_anew(*k, f, false) || read_anew(*k, f, true)))
            && reads_anew(&db.columns(&home.table)?, filters, &crate::reads::days_first(db.conn, &home.table, filters)?)
        {
            out.push(home.table);
        }
    }
    Ok(out)
}

/// Every Table on a sheet; `sheets` are all sheets' stable ids and names: one that is hidden is still read.
pub(crate) fn placed_tables(db: &Db, sheets: &[(u32, String)]) -> Result<Vec<PlacedTable>> {
    use std::hash::{Hash, Hasher};
    let mut out = Vec::new();
    let mut totals = crate::tablelook::totals(db.conn)?;
    for home in homes(db.conn)? {
        let Some((_, sheet)) = sheets.iter().find(|(id, _)| *id == home.sheet_id) else { continue };
        let all = db.columns(&home.table)?;
        let columns: Vec<String> = all.iter().map(|c| c.name.clone()).collect();
        let mut shown: Vec<String> = home.column_order.iter().filter(|c| columns.contains(c)).cloned().collect();
        shown.extend(columns.iter().filter(|c| !home.column_order.contains(c)).cloned());
        shown.retain(|c| !home.view.hidden.contains(c));
        let mut state = std::collections::hash_map::DefaultHasher::new();
        let totals = totals.remove(&home.table).unwrap_or_default();
        let days_first = crate::reads::days_first(db.conn, &home.table, &home.view.filters)?;
        let read_anew = reads_anew(&all, &home.view.filters, &days_first);
        (&home.table, sheet, home.column, &shown, serde_json::to_string(&home.view)?, &days_first, serde_json::to_string(&totals)?).hash(&mut state);
        out.push(PlacedTable { table: home.table, sheet: sheet.clone(), column: home.column + 1, shown, columns, view: home.view, days_first, read_anew, totals, state: state.finish() });
    }
    Ok(out)
}

fn table_info(db: &Db, t: SheetTable) -> Result<SheetTableInfo> {
    let present = db.columns(&t.table)?;
    let total_rows = db.count_rows(&t.table)?;
    let view_id = db.shared.table_view(&t.table).id;
    // One table whose filter fails must not hide the workbook's other sheets.
    let kept = if t.view.filters.is_empty() { Some(total_rows) } else { db.with_view(view_id, |m| Ok(m.row_count)).ok() };
    Ok(SheetTableInfo {
        column_start: t.column,
        columns: crate::reads::ordered(present.into_iter().filter(|c| !t.view.hidden.contains(&c.name)).collect(), &t.columns),
        column_order: t.columns,
        view_id,
        view: t.view,
        view_rev: t.view_rev,
        row_count: kept.unwrap_or(total_rows),
        total_rows,
        source: t.source,
        filter_failed: kept.is_none(),
        name: t.table,
    })
}

/// The part of a table inside a range of its sheet (columns up to `column_end`), or `None` when
/// the range has none of its columns. One page of records at most.
#[allow(clippy::too_many_arguments)]
pub(crate) fn table_part(db: &Db, m: &Materialized, home: &Home, view_id: u64, row_start: u64, row_count: u64, column_start: u32, column_end: u32) -> Result<Option<SheetTableBlock>> {
    let first = column_start.max(home.column);
    let last = column_end.min(home.column.saturating_add(m.columns.len() as u32));
    if first >= last {
        return Ok(None);
    }
    let shown = (first - home.column) as usize..(last - home.column) as usize;
    let with_header = row_start <= HEADER_ROW as u64 && row_count > 0;
    let position = row_start.saturating_sub(1);
    let records = db.fetch_page(m, position, row_count - with_header as u64, shown.start as u32, Some(shown.len() as u32))?;
    Ok(Some(SheetTableBlock {
        table: home.table.clone(),
        view_id,
        view_rev: home.view_rev,
        column_start: first,
        header: with_header.then(|| m.columns[shown].iter().map(|c| c.name.clone()).collect()),
        row_start: position + 1,
        records,
        row_count: m.row_count,
    }))
}

impl Reader {
    /// The tables of a sheet, left to right, or of every sheet.
    pub fn sheet_tables(&self, sheet: Option<u32>) -> Result<Vec<SheetTable>> {
        let ids = self.sheets().sheet_ids();
        sheet_tables(&self.db(), &ids, |_, s| sheet.is_none_or(|wanted| wanted == s))
    }

    /// Where `table` lives and how it is shown.
    pub fn sheet_table(&self, table: &str) -> Result<Option<SheetTable>> {
        let ids = self.sheets().sheet_ids();
        Ok(sheet_tables(&self.db(), &ids, |h, _| h.table == table)?.pop())
    }

    /// The visible sheets with the tables in them. A filtered table's rows are counted by
    /// building its shared view, which the first read of its rows needs anyway.
    pub fn sheets_with_tables(&self) -> Result<Vec<SheetInfo>> {
        let mut infos = self.sheets().list();
        let db = self.db();
        for t in self.sheet_tables(None)? {
            // Matched by stable id: a sheet may have moved between the two reads.
            let Some(info) = infos.iter_mut().find(|i| i.id == t.sheet_id) else { continue };
            info.tables.get_or_insert_default().push(table_info(&db, t)?);
        }
        for info in &mut infos {
            info.tables.get_or_insert_default();
        }
        Ok(infos)
    }

    /// The parts of a sheet's tables inside a range (zero-based), left to right: the header
    /// for row 0, and for row `r` the record at position `r - 1` of the table's shared view.
    /// Rows are limited as in [`Reader::fetch`]; each table's part comes from one snapshot.
    pub fn fetch_sheet_tables(&self, sheet: u32, row_start: u64, row_count: u64, column_start: u32, column_count: Option<u32>) -> Result<Vec<SheetTableBlock>> {
        self.sheets().info(sheet)?;
        let db = self.db();
        let end = column_start.saturating_add(column_count.unwrap_or(crate::sheets::MAX_COLUMNS));
        let mut out = Vec::new();
        for t in self.sheet_tables(Some(sheet))? {
            let view_id = db.shared.table_view(&t.table).id;
            let block = db.with_view(view_id, |m| {
                let home = home_of(db.conn, &m.spec.table)?.ok_or_else(|| anyhow!("unknown table {:?}", m.spec.table))?;
                table_part(&db, m, &home, view_id, row_start, row_count, column_start, end)
            })?;
            out.extend(block);
        }
        Ok(out)
    }

    /// The table that owns a column (zero-based) of a sheet.
    pub fn sheet_table_at(&self, sheet: u32, column: u32) -> Result<Option<SheetTable>> {
        Ok(self.sheet_tables(Some(sheet))?.into_iter().find(|t| t.covers(column)))
    }
}

impl Workbook {
    /// See [`Reader::sheet_tables`].
    pub fn sheet_tables(&self, sheet: Option<u32>) -> Result<Vec<SheetTable>> {
        let ids = self.sheets().sheet_ids();
        sheet_tables(&self.db(), &ids, |_, s| sheet.is_none_or(|wanted| wanted == s))
    }

    /// See [`Reader::sheet_table`].
    pub fn sheet_table(&self, table: &str) -> Result<Option<SheetTable>> {
        let ids = self.sheets().sheet_ids();
        Ok(sheet_tables(&self.db(), &ids, |h, _| h.table == table)?.pop())
    }

    pub(crate) fn placed(&self, table: &str) -> Result<SheetTable> {
        self.sheet_table(table)?.ok_or_else(|| anyhow!("unknown table {table:?}"))
    }

    /// Set the sort, filters and hidden columns everyone sees a table with. One revision; a
    /// view equal to the current one changes nothing.
    pub fn set_table_view(&mut self, table: &str, view: ViewSpec) -> Result<SheetTable> {
        let current = self.placed(table)?;
        if view.table != table {
            bail!("the view is of table {:?}, not {table:?}", view.table);
        }
        self.db().validate_spec(&view)?;
        if view == current.view {
            return Ok(current);
        }
        self.db().expect_dates(&view, &current.view.filters)?;
        self.expect_view_open(table, &current.view, &view)?;
        self.mutating("table_view_set", None, |wb| {
            let (before, after) = (current.view.clone(), view.clone());
            wb.name_step(match () {
                _ if before.filters == after.filters && before.hidden == after.hidden => "sort",
                _ if before.sort == after.sort && before.hidden == after.hidden => "filter",
                _ if before.sort == after.sort && before.filters == after.filters => "hide or show columns",
                _ => "view change",
            });
            wb.note_part(Part::View { table: table.to_string(), before, after });
            edit_home(&wb.conn, table, |_, stored| *stored = view)?;
            // Addresses inside the table now name other records.
            wb.derived_sheets = true;
            wb.check_table_room(table)?;
            wb.placed(table)
        })
    }

    /// Set the order a table's columns are shown in. Columns not named follow in the order
    /// they have now. The stored table does not change.
    pub fn set_table_column_order(&mut self, table: &str, order: &[String]) -> Result<SheetTable> {
        let current = self.placed(table)?;
        for (i, c) in order.iter().enumerate() {
            if !current.columns.contains(c) {
                bail!("unknown column {c:?}");
            }
            if order[..i].contains(c) {
                bail!("column {c:?} is named twice");
            }
        }
        let columns: Vec<String> = order.iter().chain(current.columns.iter().filter(|c| !order.contains(c))).cloned().collect();
        if columns == current.columns {
            return Ok(current);
        }
        self.mutating("table_columns_order", None, |wb| {
            wb.note_part(Part::Order { table: table.to_string(), before: current.columns.clone(), after: columns.clone() });
            edit_home(&wb.conn, table, |stored, _| *stored = columns)?;
            wb.derived_sheets = true;
            wb.placed(table)
        })
    }

    /// Give a table made by the change in progress its sheet.
    pub(crate) fn place_new_table(&mut self, table: &str, source: &TableSource) -> Result<()> {
        // First: in a workbook without sheets, making one gives a reason that helps less.
        self.block_step("it made a table; delete the table instead");
        self.place_table_on_new_sheet(table, source)
    }

    /// The same for a step that can take the table back (`tablekeep.rs`).
    pub(crate) fn place_table_on_new_sheet(&mut self, table: &str, source: &TableSource) -> Result<()> {
        let sheet_id = self.with_sheets(|s| s.add_table_sheet(table))?;
        add_home(&self.conn, table, sheet_id, source)?;
        self.derived_sheets = true;
        Ok(())
    }

    /// Give a table made by the change in progress a place on a sheet that is there, where its
    /// columns are free.
    pub(crate) fn place_table_at(&mut self, table: &str, sheet: u32, column: u32) -> Result<()> {
        let sheet_id = self.sheets().sheet_id(sheet)?;
        add_home(&self.conn, table, sheet_id, &TableSource::default())?;
        self.conn.execute("UPDATE _rf_sheet_tables SET col = ? WHERE table_name = ?", params![column as i64, table])?;
        self.derived_sheets = true;
        self.check_table_room(table)
    }

    /// Forget the home of a table that was just dropped, and delete its sheet when nothing
    /// else is on it or reads it. The home goes first: the links are brought up to date from
    /// the homes there are, and one without its table has no columns to read. What reads the
    /// sheet is asked of the links after that.
    pub(crate) fn remove_table_home(&mut self, table: &str) -> Result<()> {
        let home = home_of(&self.conn, table)?;
        forget_table(&self.conn, table)?;
        self.sync_links()?;
        let Some(home) = home else { return Ok(()) };
        if homes(&self.conn)?.iter().any(|h| h.sheet_id == home.sheet_id) {
            return Ok(());
        }
        let sheet = {
            let sheets = self.sheets();
            let visible = sheets.list();
            let Some(sheet) = visible.iter().find(|s| sheets.sheet_id(s.index).is_ok_and(|id| id == home.sheet_id)).cloned() else { return Ok(()) };
            // Deleting the last visible sheet drops hidden sheets and names with it.
            if sheet.rows > 0 || (visible.len() == 1 && (!sheets.hidden_sheets().is_empty() || !sheets.names().is_empty())) {
                return Ok(());
            }
            sheet
        };
        let rules = self.sheet_rules(sheet.index)?;
        let in_use = !self.sheet_charts(sheet.index)?.is_empty()
            || !self.comments(sheet.index)?.is_empty()
            || !rules.colors.is_empty()
            || !rules.validations.is_empty()
            || !self.sheet_readers(&sheet.name)?.is_empty()
            // The last sheet shown cannot go while others are hidden.
            || (self.sheets().list().len() == 1 && !self.sheets().hidden_sheets().is_empty());
        if in_use {
            return Ok(());
        }
        self.with_sheets(|s| s.delete(sheet.index))?;
        self.derived_sheets = true;
        Ok(())
    }

    /// Refuse to delete a sheet while a table lives on it, or while deleting it would drop
    /// hidden sheets that hold tables.
    pub(crate) fn refuse_deleting_table_sheet(&self, index: u32) -> Result<()> {
        let homes = homes(&self.conn)?;
        let sheets = self.sheets();
        let id = sheets.sheet_id(index)?;
        let here: Vec<String> = homes.iter().filter(|h| h.sheet_id == id).map(|h| format!("{:?}", h.table)).collect();
        if !here.is_empty() {
            bail!("this sheet holds the table{} {}; delete the table first", if here.len() == 1 { "" } else { "s" }, here.join(", "));
        }
        if sheets.list().len() == 1 && !homes.is_empty() {
            bail!("this is the last sheet shown, and hidden sheets hold tables; show one of them first");
        }
        Ok(())
    }

    /// Every table's sheet must still be there after a sheet change.
    pub(crate) fn check_table_sheets(&self, sheets: &Sheets) -> Result<()> {
        let ids = sheets.sheet_ids();
        match homes(&self.conn)?.into_iter().find(|h| !ids.contains(&h.sheet_id)) {
            Some(h) => bail!("this change would remove the sheet of table {:?}; nothing was changed", h.table),
            None => self.check_nothing_under_tables(sheets),
        }
    }

    /// No ordinary cell may be left in the columns a table owns, however it got there: typed,
    /// pasted, filled, sorted, moved, spilled by a formula or brought back by undo.
    fn check_nothing_under_tables(&self, sheets: &Sheets) -> Result<()> {
        let ids = sheets.sheet_ids();
        for home in homes(&self.conn)? {
            let Some(sheet) = ids.iter().position(|id| *id == home.sheet_id) else { continue };
            if !sheets.has_cells(sheet as u32) {
                continue;
            }
            let columns = self.shown_width(&home)?;
            if let Some((row, column)) = sheets.first_filled_between(sheet as u32, home.column, home.column.saturating_add(columns))? {
                bail!("this would put a cell at {}{}, in the columns of table {:?}; nothing was changed", crate::sheets::column_name(column), row + 1, home.table);
            }
        }
        Ok(())
    }

    /// How many columns a table shows, without planning its formulas.
    fn shown_width(&self, home: &Home) -> Result<u32> {
        let db = self.db();
        let stored = db.describe(&format!("SELECT * FROM main.{}", crate::sql::ident(&home.table)))?;
        let stored = stored.iter().filter(|c| c.name != storage::ID && c.name != storage::ORD).count();
        Ok((stored + db.formulas(&home.table)?.len()).saturating_sub(home.view.hidden.len()) as u32)
    }

    /// A table that shows more columns than before must not cover what is beside it.
    pub(crate) fn check_table_room(&self, table: &str) -> Result<()> {
        if self.cells_follow() {
            return Ok(());
        }
        let Some(home) = home_of(&self.conn, table)? else { return Ok(()) };
        let end = home.column.saturating_add(self.shown_width(&home)?);
        if end > MAX_COLUMNS {
            bail!("the table would reach past the last column of the sheet");
        }
        if let Some(next) = homes(&self.conn)?.iter().find(|h| h.sheet_id == home.sheet_id && h.column > home.column && h.column < end) {
            bail!("the table would reach into table {:?}; insert columns between them first", next.table);
        }
        let sheets = self.sheets();
        let Some(sheet) = sheets.sheet_ids().iter().position(|id| *id == home.sheet_id) else { return Ok(()) };
        if !sheets.has_cells(sheet as u32) {
            return Ok(());
        }
        if let Some((row, column)) = sheets.first_filled_between(sheet as u32, home.column, end)? {
            bail!(
                "the table would cover the cell {}{}; insert a column to the right of the table first, or move the cells beside it",
                crate::sheets::column_name(column),
                row + 1
            );
        }
        Ok(())
    }

    /// Room for one more column of `table`: when the next column of its sheet holds cells or
    /// another table, they move one column to the right first, as part of the same change.
    pub(crate) fn make_table_room(&mut self, table: &str) -> Result<()> {
        if self.is_flipping().is_some() {
            return Ok(());
        }
        let Some(home) = self.sheet_table(table)? else { return Ok(()) };
        let end = home.column + home.shown_columns().len() as u32;
        let taken = self.sheet_tables(Some(home.sheet))?.iter().any(|t| t.column == end)
            || self.sheets().first_filled_between(home.sheet, end, end + 1)?.is_some();
        if taken {
            // What people said about the cells goes along with them.
            let before = self.comments(home.sheet)?;
            self.change_sheet_columns(home.sheet, end, 1)?;
            if !before.is_empty() {
                self.shift_comments(home.sheet, crate::comments::Axis::Columns, end, 1)?;
                self.note_comment_step(vec![(home.sheet, before)])?;
            }
        }
        Ok(())
    }

    /// Refuse a change to an area of ordinary cells that reaches into a table's columns:
    /// `what` names it ("sorting", "a border").
    pub fn refuse_area_over_tables(&self, sheet: u32, column: u32, columns: u32, what: &str) -> Result<()> {
        let end = column.saturating_add(columns);
        for t in self.sheet_tables(Some(sheet))? {
            if column < t.column.saturating_add(t.shown_columns().len() as u32) && t.column < end {
                bail!("{what} works on ordinary cells; the selection reaches into table {:?}", t.table);
            }
        }
        Ok(())
    }

    /// The columns (first, end) each table of a sheet owns, by its stored record.
    pub(crate) fn table_spans(&self, sheet: u32) -> Result<Vec<(String, u32, u32)>> {
        Ok(self.sheet_tables(Some(sheet))?.into_iter().map(|t| {
            let end = t.column + t.shown_columns().len() as u32;
            (t.table, t.column, end)
        }).collect())
    }

    /// Insert (`count > 0`) or delete ordinary columns of a sheet at `at`. Tables to the right
    /// move with the cells. Refused inside a table, whose columns are changed as such.
    pub fn change_sheet_columns(&mut self, sheet: u32, at: u32, count: i64) -> Result<()> {
        let n = u32::try_from(count.unsigned_abs()).unwrap_or(u32::MAX);
        let mut moves = Vec::new();
        for (table, first, end) in self.table_spans(sheet)? {
            if count > 0 {
                if at > first && at < end {
                    bail!("columns cannot be inserted inside table {table:?} this way; add a column to the table instead");
                }
                if at <= first {
                    if end as u64 + n as u64 > MAX_COLUMNS as u64 {
                        bail!("table {table:?} would be pushed past the last column of the sheet");
                    }
                    moves.push(HomeMove { table, before: first, after: first + n });
                }
            } else {
                let last = at.saturating_add(n);
                if at < end && last > first {
                    bail!("these columns belong to table {table:?}; delete them from the table instead");
                }
                if first >= last {
                    moves.push(HomeMove { table, before: first, after: first - n });
                }
            }
        }
        self.mutating(if count > 0 { "sheet_insert_columns" } else { "sheet_delete_columns" }, None, |wb| {
            // The records first: the sheet change below checks that nothing lies under a table.
            wb.move_homes(&moves, false)?;
            wb.with_sheets(|s| if count > 0 { s.insert_columns(sheet, at, n) } else { s.delete_columns(sheet, at, n) })?;
            if !moves.is_empty() {
                wb.note_part(Part::Homes { moves });
            }
            Ok(())
        })
    }

    /// Put tables at the columns they moved to, or (`back`) came from.
    pub(crate) fn move_homes(&mut self, moves: &[HomeMove], back: bool) -> Result<()> {
        for m in moves {
            let to = if back { m.before } else { m.after };
            self.conn.execute("UPDATE _rf_sheet_tables SET col = ? WHERE table_name = ?", params![to as i64, m.table])?;
        }
        if !moves.is_empty() {
            self.derived_sheets = true;
        }
        Ok(())
    }

    /// Refuse typed cells in the columns a table owns: they would sit unseen under its rows.
    pub(crate) fn refuse_cells_under_tables(&self, sheet: u32, inputs: &[SheetInput]) -> Result<()> {
        let tables = self.sheet_tables(Some(sheet))?;
        for i in inputs.iter().filter(|i| !i.value.is_empty()) {
            if let Some(t) = tables.iter().find(|t| t.covers(i.column)) {
                bail!("{}{} is in the columns of table {:?}; change the table's rows, or use a column beside it", crate::sheets::column_name(i.column), i.row + 1, t.table);
            }
        }
        Ok(())
    }
}
