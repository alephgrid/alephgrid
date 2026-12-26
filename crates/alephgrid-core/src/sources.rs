//! Linked source tables (docs/OPERATIONS.md).
//!
//! A linked table is an ordinary table whose rows come from a table or view of a database
//! outside the workbook (Postgres today). The engine never reaches that database: the server
//! reads the source into a Parquet file in the workbook's upload directory and hands it here.
//! This module keeps:
//!
//! * **The link** (`_rf_sources`, made by the first link like labels, so no storage format
//!   bump): the connection, the source table, its columns with their source types and primary
//!   key, the snapshot marker and row count of the last read, and when and by whom it was
//!   read. It travels with the workbook, follows renamed tables and columns, and goes when the
//!   table is dropped.
//! * **Refresh** ([`Workbook::refresh_source`]): a read is merged by primary key, so rows that
//!   did not change keep their ids and pending changesets on them stay valid. A full read also
//!   deletes the rows the source no longer has; an incremental read (rows changed since the
//!   last one) must leave the table with exactly the source's row count, or the merge is taken
//!   back ([`NeedsFullRefresh`]) and the server reads the whole table. A source without a key
//!   (a view) is replaced whole. Like refreshing a materialized table, a refresh records no
//!   undo copies.
//! * **Write-back capture**: while a changeset whose target writes back to its source is
//!   previewed or applied, the capture collects every changed row with its before- and
//!   after-image, by primary key, as text ([`WritebackRows`]). The server writes exactly those
//!   rows to the source inside the apply's transaction (see `changeset.rs`,
//!   [`Workbook::apply_changeset_writeback`]).

use anyhow::{anyhow, bail, Context, Result};
use duckdb::{params, Connection, OptionalExt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sql::ident;
use crate::storage::{self, ID, ORD, ORD_GAP};
use crate::workbook::Workbook;

const DDL: &str = "CREATE TABLE IF NOT EXISTS _rf_sources (
    id VARCHAR NOT NULL, table_name VARCHAR NOT NULL, connection VARCHAR NOT NULL, kind VARCHAR NOT NULL,
    source_schema VARCHAR NOT NULL, source_table VARCHAR NOT NULL, is_view BOOLEAN NOT NULL, columns VARCHAR NOT NULL,
    updated_column VARCHAR, snapshot VARCHAR, high_water VARCHAR, source_rows BIGINT NOT NULL,
    refreshed_at BIGINT NOT NULL, refreshed_by VARCHAR NOT NULL, refresh_mode VARCHAR NOT NULL,
    created_at BIGINT NOT NULL, created_by VARCHAR NOT NULL, source_query VARCHAR)";

const COLS: &str = "id, table_name, connection, kind, source_schema, source_table, is_view, columns, updated_column, snapshot, high_water, source_rows, refreshed_at, refreshed_by, refresh_mode, created_at, created_by";

/// Where an incoming read is staged inside a refresh.
const INCOMING: &str = "_rf_source_incoming";

/// One column of a linked table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SourceColumn {
    /// Its name in the workbook (follows renames).
    pub name: String,
    /// Its name in the source.
    pub source: String,
    /// Its type in the source, as the source names it (`numeric(12,2)`, `timestamp with time zone`).
    pub source_type: String,
    /// Part of the source's primary key.
    #[serde(default)]
    pub key: bool,
}

/// What the workbook knows about one linked table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SourceLink {
    pub id: String,
    /// The table in the workbook.
    pub table: String,
    /// The connection it is read with (`lake_connections` in the server's control database).
    pub connection: String,
    /// `postgres`.
    pub kind: String,
    pub schema: String,
    pub source_table: String,
    /// A view: read whole each time, never written back.
    pub view: bool,
    pub columns: Vec<SourceColumn>,
    /// A column the source sets when a row changes (`updated_at`): refreshes read only rows
    /// changed since the last read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_column: Option<String>,
    /// Where the source was when it was last read (a Postgres snapshot, `xmin:xmax:xip`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot: Option<String>,
    /// The largest `updated_column` value read so far (as text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub high_water: Option<String>,
    /// Rows the source had at the last read.
    #[ts(type = "number")]
    pub source_rows: u64,
    #[ts(type = "number")]
    pub refreshed_at: u64,
    pub refreshed_by: String,
    /// How the last read was done: `link`, `full` or `incremental`.
    pub refresh_mode: String,
    #[ts(type = "number")]
    pub created_at: u64,
    pub created_by: String,
    /// The query this table is the result of, over tables of `schema` (none: `source_table`
    /// itself). A refresh runs it again and replaces the rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub query: Option<String>,
}

impl SourceLink {
    /// Whether write-back can be turned on at all: never for a view, the result of a query,
    /// files, or a kind of connection the server only reads (`LakeConfig::is_read_only`).
    pub fn can_write_back(&self) -> bool {
        !self.view && self.query.is_none() && !matches!(self.kind.as_str(), "adbc" | "mysql" | "redshift" | "s3")
    }

    /// Whether the source has a primary key (needed for merging and for write-back).
    pub fn has_key(&self) -> bool {
        self.columns.iter().any(|c| c.key)
    }

    /// `schema.table`, as people read it; `schema (query)` for the result of a query.
    pub fn qualified(&self) -> String {
        source_name(&self.schema, &self.source_table, self.query.is_some())
    }

    /// The write-back spec of this link (`max_rows`: most rows one changeset may write).
    pub fn writeback_spec(&self, max_rows: u64) -> WritebackSpec {
        WritebackSpec {
            table: self.table.clone(),
            columns: self.columns.iter().map(|c| c.name.clone()).collect(),
            key: self.columns.iter().enumerate().filter(|(_, c)| c.key).map(|(i, _)| i).collect(),
            max_rows,
        }
    }
}

fn source_name(schema: &str, table: &str, query: bool) -> String {
    if query { format!("{schema} (query)") } else { format!("{schema}.{table}") }
}

/// A new link: what the server read and how.
pub struct NewLink<'a> {
    pub connection: &'a str,
    pub kind: &'a str,
    pub schema: &'a str,
    pub source_table: &'a str,
    pub view: bool,
    /// `(source name, source type, key)` in the order of the file's columns.
    pub columns: &'a [(String, String, bool)],
    pub updated_column: Option<&'a str>,
    pub snapshot: Option<&'a str>,
    pub high_water: Option<&'a str>,
    pub source_rows: u64,
    /// The query that was read, when it is not a table of the source.
    pub query: Option<&'a str>,
}

/// What a read brought, for the link record.
pub struct RefreshFacts<'a> {
    /// `full` or `incremental`.
    pub mode: &'a str,
    pub snapshot: Option<&'a str>,
    pub high_water: Option<&'a str>,
    pub source_rows: u64,
    /// A schedule asked for it, not a person: their undo passes over it.
    pub scheduled: bool,
}

/// What a refresh did to the table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct RefreshOutcome {
    pub table: String,
    pub mode: String,
    #[ts(type = "number")]
    pub inserted: u64,
    #[ts(type = "number")]
    pub updated: u64,
    #[ts(type = "number")]
    pub deleted: u64,
    /// Rows in the table after it.
    #[ts(type = "number")]
    pub rows: u64,
    /// Rows that changed at the source since the last read without a write-back of the ledger
    /// (drift); `None` when there was nothing to compare with (the first read with a baseline,
    /// or a source without a key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub drift: Option<Drift>,
}

/// Rows that changed at the source since the last read, by a writer other than the ledger:
/// who and when are unknown, which rows are known (by key).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct Drift {
    /// Rows whose values changed at the source.
    #[ts(type = "number")]
    pub updated: u64,
    /// Rows that appeared at the source.
    #[ts(type = "number")]
    pub inserted: u64,
    /// Rows that went at the source (seen by whole reads only).
    #[ts(type = "number")]
    pub deleted: u64,
    /// Up to [`DRIFT_KEYS_SHOWN`] of them, as people read a key (`id=17`, `(region=EU, id=17)`),
    /// each with how it changed (`updated`, `inserted`, `deleted`).
    pub keys: Vec<DriftKey>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DriftKey {
    pub key: String,
    pub kind: String,
}

impl Drift {
    pub fn total(&self) -> u64 {
        self.updated + self.inserted + self.deleted
    }
}

/// Drifted keys a refresh names.
pub const DRIFT_KEYS_SHOWN: usize = 100;

/// How far back write-backs of the ledger count as explaining a change at the source: a
/// refresh's read may have started before a write-back it did not see committed.
const LEDGER_WINDOW_MS: u64 = 24 * 3600 * 1000;

/// An incremental merge left the table with another row count than the source has (rows were
/// deleted at the source, which reading changed rows cannot see). Nothing was kept; read the
/// whole table.
#[derive(Debug)]
pub struct NeedsFullRefresh(pub String);

impl std::fmt::Display for NeedsFullRefresh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NeedsFullRefresh {}

// ------------------------------------------------------------------ write-back capture

/// Which rows of which table a capture collects for write-back.
#[derive(Debug, Clone, PartialEq)]
pub struct WritebackSpec {
    pub table: String,
    /// Workbook column names, in the order of the source's columns.
    pub columns: Vec<String>,
    /// Positions in `columns` of the key.
    pub key: Vec<usize>,
    /// Most rows one changeset may write.
    pub max_rows: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    Insert,
    Update,
    Delete,
}

/// One changed row, every value as text (`None` is NULL). `before` is empty for an insert,
/// `after` for a delete.
#[derive(Debug, Clone, PartialEq)]
pub struct RowChange {
    pub kind: RowKind,
    pub before: Vec<Option<String>>,
    pub after: Vec<Option<String>>,
}

impl RowChange {
    /// The key values of the row (from the before-image, or the after-image of an insert).
    pub fn key<'a>(&'a self, key: &'a [usize]) -> impl Iterator<Item = Option<&'a str>> + 'a {
        let image = if self.kind == RowKind::Insert { &self.after } else { &self.before };
        key.iter().map(move |&i| image.get(i).and_then(|v| v.as_deref()))
    }
}

/// Every row a change writes to its source.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WritebackRows {
    pub table: String,
    pub columns: Vec<String>,
    pub key: Vec<usize>,
    pub rows: Vec<RowChange>,
}

impl WritebackRows {
    /// `(inserted, updated, deleted)`.
    pub fn counts(&self) -> (u64, u64, u64) {
        let n = |k: RowKind| self.rows.iter().filter(|r| r.kind == k).count() as u64;
        (n(RowKind::Insert), n(RowKind::Update), n(RowKind::Delete))
    }

    /// As stored (`_rf_writebacks.rows`): table, columns, key and every row's kind and images.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "table": self.table, "columns": self.columns, "key": self.key,
            "rows": self.rows.iter().map(|r| serde_json::json!({ "kind": r.kind, "before": r.before, "after": r.after })).collect::<Vec<_>>(),
        })
    }

    /// The rows [`Self::to_json`] stored, or `None` when `v` is not such a document.
    pub fn from_json(v: &serde_json::Value) -> Option<WritebackRows> {
        let image = |x: &serde_json::Value| -> Vec<Option<String>> { x.as_array().map(|a| a.iter().map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default() };
        let rows = v["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                let kind: RowKind = serde_json::from_value(r["kind"].clone()).ok()?;
                Some(RowChange { kind, before: image(&r["before"]), after: image(&r["after"]) })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(WritebackRows {
            table: v["table"].as_str().unwrap_or("").to_string(),
            columns: v["columns"].as_array()?.iter().filter_map(|c| c.as_str().map(str::to_string)).collect(),
            key: v["key"].as_array()?.iter().filter_map(|k| k.as_u64().map(|k| k as usize)).collect(),
            rows,
        })
    }
}

/// What a commit at the source hands back to the workbook's transaction: the record that
/// receipts and the review page show (the source's transaction id, counts, evidence), and the
/// rows as the source holds them after the change. Both are kept in the workbook
/// (`_rf_writebacks`) in the same transaction as the change, so they go wherever the workbook
/// goes (backups, a move to another realm) and a revert can find them.
#[derive(Debug, Clone, Default)]
pub struct SourceWrite {
    pub record: serde_json::Value,
    pub images: Option<WritebackRows>,
}

/// Made by the first write-back, like `_rf_sources` (no storage format change). An earlier
/// version named the time column `at`, which DuckDB reserves, so that table was never made and
/// no workbook needs a migration.
const WRITEBACKS_DDL: &str = "CREATE TABLE IF NOT EXISTS _rf_writebacks (
    changeset VARCHAR NOT NULL, kind VARCHAR NOT NULL, at_ms BIGINT NOT NULL, record VARCHAR NOT NULL, rows VARCHAR)";

fn writebacks_exist(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_writebacks'",
        [],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

/// While a capture runs for a write-back: what to collect, and what was collected.
pub(crate) struct WritebackHook {
    pub(crate) spec: WritebackSpec,
    pub(crate) rows: Option<WritebackRows>,
}

/// A change the source cannot take as it is (a key changed or left empty, too many rows).
#[derive(Debug)]
pub struct WritebackRefused(pub String);

impl std::fmt::Display for WritebackRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WritebackRefused {}

/// The source moved since the change was reviewed: some rows it writes are no longer as they
/// were. Raised by the server's source commit; the changeset goes `stale` and nothing is
/// written anywhere.
#[derive(Debug)]
pub struct SourceMoved(pub String);

impl std::fmt::Display for SourceMoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SourceMoved {}

/// The source cannot be reached or used right now (a refused connection, a row lock another
/// transaction holds). An apply that meets it writes nothing and leaves the changeset
/// pending, so a person can try again.
#[derive(Debug)]
pub struct SourceUnavailable(pub String);

impl std::fmt::Display for SourceUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SourceUnavailable {}

/// The source committed but the workbook did not: the change is at the source and not in the
/// workbook. The changeset is marked `failed` with a reason that says so; the server records
/// it loudly and the next refresh brings the source's rows in.
#[derive(Debug)]
pub struct SourceCommitted {
    /// What the source commit returned (its transaction id, rows written).
    pub source: serde_json::Value,
    pub error: String,
}

impl std::fmt::Display for SourceCommitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the source committed the change but the workbook did not: {}", self.error)
    }
}

impl std::error::Error for SourceCommitted {}

// ------------------------------------------------------------------ storage

fn exists(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_sources'",
        [],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

fn has_query_column(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT count(*) FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_sources' AND column_name = 'source_query'",
        [],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

fn link_row(r: &duckdb::Row) -> duckdb::Result<SourceLink> {
    let columns: String = r.get(7)?;
    Ok(SourceLink {
        id: r.get(0)?,
        table: r.get(1)?,
        connection: r.get(2)?,
        kind: r.get(3)?,
        schema: r.get(4)?,
        source_table: r.get(5)?,
        view: r.get(6)?,
        columns: serde_json::from_str(&columns).map_err(|e| duckdb::Error::FromSqlConversionFailure(7, duckdb::types::Type::Text, Box::new(e)))?,
        updated_column: r.get(8)?,
        snapshot: r.get(9)?,
        high_water: r.get(10)?,
        source_rows: r.get::<_, i64>(11)?.max(0) as u64,
        refreshed_at: r.get::<_, i64>(12)?.max(0) as u64,
        refreshed_by: r.get(13)?,
        refresh_mode: r.get(14)?,
        created_at: r.get::<_, i64>(15)?.max(0) as u64,
        created_by: r.get(16)?,
        query: r.get(17)?,
    })
}

pub(crate) fn links(conn: &Connection) -> Result<Vec<SourceLink>> {
    if !exists(conn)? {
        return Ok(vec![]);
    }
    // Workbooks linked before queries could be read have no such column until the next link.
    let query = if has_query_column(conn)? { "source_query" } else { "CAST(NULL AS VARCHAR)" };
    let mut s = conn.prepare(&format!("SELECT {COLS}, {query} FROM _rf_sources ORDER BY lower(table_name), id"))?;
    let r = s.query_map([], link_row)?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

fn save_columns(conn: &Connection, id: &str, columns: &[SourceColumn]) -> Result<()> {
    conn.execute("UPDATE _rf_sources SET columns = ? WHERE id = ?", params![serde_json::to_string(columns)?, id])?;
    Ok(())
}

/// The link of a renamed table follows it (inside the rename's transaction).
pub(crate) fn rename_table(conn: &Connection, from: &str, to: &str) -> Result<()> {
    if exists(conn)? {
        conn.execute("UPDATE _rf_sources SET table_name = ? WHERE lower(table_name) = lower(?)", params![to, from])?;
    }
    Ok(())
}

/// A renamed column keeps its place in the link (inside the rename's transaction).
pub(crate) fn rename_column(conn: &Connection, table: &str, from: &str, to: &str) -> Result<()> {
    for mut link in links(conn)?.into_iter().filter(|l| l.table.eq_ignore_ascii_case(table)) {
        let mut moved = false;
        for c in link.columns.iter_mut().filter(|c| c.name.eq_ignore_ascii_case(from)) {
            c.name = to.to_string();
            moved = true;
        }
        if moved {
            save_columns(conn, &link.id, &link.columns)?;
            crate::drafts::rename_column(conn, &link.id, from, to)?;
        }
    }
    Ok(())
}

/// A dropped table takes its link with it.
pub(crate) fn forget_table(conn: &Connection, table: &str) -> Result<()> {
    if exists(conn)? {
        for l in links(conn)?.into_iter().filter(|l| l.table.eq_ignore_ascii_case(table)) {
            if baseline_exists(conn, &l.id)? {
                conn.execute("DELETE FROM _rf_source_rows WHERE link = ?", params![l.id])?;
            }
            crate::drafts::forget(conn, &l.id)?;
        }
        conn.execute("DELETE FROM _rf_sources WHERE lower(table_name) = lower(?)", params![table])?;
    }
    Ok(())
}

// ------------------------------------------------------------------ drift

/// The source's rows as the last read saw them: one hash per key and link (made by the first
/// read, no storage format change). `k` is the key's values as text, joined by U+001F; `h` an
/// MD5 over every linked column's text (NULL told apart from any text). A refresh compares what
/// it reads with this, not with the copy, so people's own edits to the copy are never taken for
/// changes at the source.
const BASELINE_DDL: &str = "CREATE TABLE IF NOT EXISTS _rf_source_rows (link VARCHAR NOT NULL, k VARCHAR NOT NULL, h VARCHAR NOT NULL)";

const SEP: char = '\u{1f}';

pub(crate) fn key_expr(alias: &str, key: &[&str]) -> String {
    format!("concat_ws(chr(31), {})", key.iter().map(|k| format!("CAST({alias}.{} AS VARCHAR)", ident(k))).collect::<Vec<_>>().join(", "))
}

fn hash_expr(alias: &str, columns: &[String]) -> String {
    format!("md5(concat_ws(chr(31), {}))", columns.iter().map(|c| format!("coalesce('v' || CAST({alias}.{} AS VARCHAR), 'n')", ident(c))).collect::<Vec<_>>().join(", "))
}

fn baseline_exists(conn: &Connection, link: &str) -> Result<bool> {
    let exists = conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_source_rows'",
        [],
        |r| r.get::<_, i64>(0),
    )? > 0;
    Ok(exists && conn.query_row("SELECT count(*) > 0 FROM (SELECT 1 FROM _rf_source_rows WHERE link = ? LIMIT 1)", params![link], |r| r.get::<_, bool>(0))?)
}

/// Replace the link's baseline with the rows of `relation` (columns named as the table's).
fn rebuild_baseline(conn: &Connection, link: &SourceLink, relation: &str) -> Result<()> {
    let key: Vec<&str> = link.columns.iter().filter(|c| c.key).map(|c| c.name.as_str()).collect();
    if key.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = link.columns.iter().map(|c| c.name.clone()).collect();
    conn.execute_batch(BASELINE_DDL)?;
    conn.execute("DELETE FROM _rf_source_rows WHERE link = ?", params![link.id])?;
    conn.execute(&format!("INSERT INTO _rf_source_rows SELECT ?, {}, {} FROM {relation} x", key_expr("x", &key), hash_expr("x", &names)), params![link.id])?;
    Ok(())
}

/// One key as people read it, from its baseline text: `id=17` or `(region=EU, id=17)`.
pub(crate) fn key_label(link: &SourceLink, k: &str) -> String {
    let names: Vec<&str> = link.columns.iter().filter(|c| c.key).map(|c| c.source.as_str()).collect();
    let parts: Vec<String> = names.iter().zip(k.split(SEP)).map(|(n, v)| format!("{n}={v}")).collect();
    if parts.len() == 1 { parts[0].clone() } else { format!("({})", parts.join(", ")) }
}

/// The rows the ledger's own write-backs left at the source for `link` lately (from
/// `_rf_writebacks`): their images as the source returned them, and the keys they deleted.
#[allow(clippy::type_complexity)]
fn ledger_images(conn: &Connection, link: &SourceLink, since: u64) -> Result<(Vec<Vec<Option<String>>>, Vec<Vec<Option<String>>>)> {
    let (mut kept, mut gone) = (Vec::new(), Vec::new());
    if !writebacks_exist(conn)? {
        return Ok((kept, gone));
    }
    let mut s = conn.prepare("SELECT rows FROM _rf_writebacks WHERE at_ms >= ? AND rows IS NOT NULL")?;
    let docs: Vec<String> = s.query_map(params![since as i64], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<Vec<_>>>()?;
    for d in docs {
        let Some(rows) = serde_json::from_str::<serde_json::Value>(&d).ok().and_then(|v| WritebackRows::from_json(&v)) else { continue };
        if !rows.table.eq_ignore_ascii_case(&link.table) || rows.columns.len() != link.columns.len() {
            continue;
        }
        for r in rows.rows {
            match r.kind {
                RowKind::Delete => gone.push(r.before),
                _ => kept.push(r.after),
            }
        }
    }
    Ok((kept, gone))
}

/// What changed at the source since the baseline without a write-back of the ledger, comparing
/// the incoming read (`incoming`, typed as the table) with the baseline. `full`: the read has
/// every row, so missing keys went at the source. `None` without a key or a baseline.
fn drift_of(conn: &Connection, link: &SourceLink, incoming: &str, types: &[String], full: bool) -> Result<Option<Drift>> {
    let key: Vec<&str> = link.columns.iter().filter(|c| c.key).map(|c| c.name.as_str()).collect();
    if key.is_empty() || !baseline_exists(conn, &link.id)? {
        return Ok(None);
    }
    let names: Vec<String> = link.columns.iter().map(|c| c.name.clone()).collect();
    conn.execute_batch(&format!(
        "CREATE OR REPLACE TEMP TABLE _rf_drift_in AS SELECT {} AS k, {} AS h FROM {incoming} x;",
        key_expr("x", &key),
        hash_expr("x", &names)
    ))?;
    // What the ledger itself left at the source: those rows are expected, not drift.
    let (kept, gone) = ledger_images(conn, link, link.refreshed_at.saturating_sub(LEDGER_WINDOW_MS))?;
    let cols: Vec<String> = (0..names.len()).map(|i| format!("c{i} VARCHAR")).collect();
    conn.execute_batch(&format!(
        "CREATE OR REPLACE TEMP TABLE _rf_drift_kept ({c}); CREATE OR REPLACE TEMP TABLE _rf_drift_gone ({c});",
        c = cols.join(", ")
    ))?;
    for (table, rows) in [("_rf_drift_kept", &kept), ("_rf_drift_gone", &gone)] {
        if rows.is_empty() {
            continue;
        }
        let marks = vec!["?"; names.len()].join(", ");
        let mut ins = conn.prepare(&format!("INSERT INTO temp.{table} VALUES ({marks})"))?;
        for r in rows {
            let vals: Vec<Option<String>> = (0..names.len()).map(|i| r.get(i).cloned().flatten()).collect();
            ins.execute(duckdb::params_from_iter(vals.iter()))?;
        }
    }
    // The ledger's images are the source's text: cast them as the read was.
    let typed = |t: &str| -> String {
        let casts: Vec<String> = names.iter().enumerate().map(|(i, n)| format!("TRY_CAST(c{i} AS {}) AS {}", types.get(i).map(String::as_str).unwrap_or("VARCHAR"), ident(n))).collect();
        format!("(SELECT {} FROM temp.{t})", casts.join(", "))
    };
    conn.execute_batch(&format!(
        "CREATE OR REPLACE TEMP TABLE _rf_drift_expected AS SELECT {} AS k, {} AS h FROM {} x;
         CREATE OR REPLACE TEMP TABLE _rf_drift_deleted AS SELECT {} AS k FROM {} x;",
        key_expr("x", &key),
        hash_expr("x", &names),
        typed("_rf_drift_kept"),
        key_expr("x", &key),
        typed("_rf_drift_gone"),
    ))?;
    let expected = "NOT EXISTS (SELECT 1 FROM temp._rf_drift_expected e WHERE e.k = n.k AND e.h = n.h)";
    let updated = format!("SELECT n.k FROM temp._rf_drift_in n JOIN _rf_source_rows b ON b.link = ? AND b.k = n.k WHERE b.h <> n.h AND {expected}");
    let inserted = format!("SELECT n.k FROM temp._rf_drift_in n WHERE NOT EXISTS (SELECT 1 FROM _rf_source_rows b WHERE b.link = ? AND b.k = n.k) AND {expected}");
    let deleted = "SELECT b.k FROM _rf_source_rows b WHERE b.link = ? AND NOT EXISTS (SELECT 1 FROM temp._rf_drift_in n WHERE n.k = b.k)
                   AND NOT EXISTS (SELECT 1 FROM temp._rf_drift_deleted d WHERE d.k = b.k)";
    let count = |q: &str| -> Result<u64> { Ok(conn.query_row(&format!("SELECT count(*) FROM ({q})"), params![link.id], |r| r.get::<_, i64>(0))? as u64) };
    let sample = |q: &str, n: usize| -> Result<Vec<String>> {
        let mut s = conn.prepare(&format!("SELECT k FROM ({q}) ORDER BY k LIMIT {n}"))?;
        let r = s.query_map(params![link.id], |r| r.get::<_, String>(0))?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    };
    let mut d = Drift { updated: count(&updated)?, inserted: count(&inserted)?, deleted: if full { count(deleted)? } else { 0 }, keys: vec![] };
    for (q, kind, on) in [(updated.as_str(), "updated", true), (inserted.as_str(), "inserted", true), (deleted, "deleted", full)] {
        let room = DRIFT_KEYS_SHOWN.saturating_sub(d.keys.len());
        if !on || room == 0 {
            continue;
        }
        d.keys.extend(sample(q, room)?.into_iter().map(|k| DriftKey { key: key_label(link, &k), kind: kind.into() }));
    }
    conn.execute_batch(
        "DROP TABLE IF EXISTS temp._rf_drift_in; DROP TABLE IF EXISTS temp._rf_drift_kept; DROP TABLE IF EXISTS temp._rf_drift_gone;
         DROP TABLE IF EXISTS temp._rf_drift_expected; DROP TABLE IF EXISTS temp._rf_drift_deleted;",
    )?;
    Ok(Some(d))
}

/// Bring the baseline up to the read just merged: a whole read replaces it, a read of changed
/// rows replaces their keys.
fn update_baseline(conn: &Connection, link: &SourceLink, incoming: &str, full: bool) -> Result<()> {
    let key: Vec<&str> = link.columns.iter().filter(|c| c.key).map(|c| c.name.as_str()).collect();
    if key.is_empty() {
        return Ok(());
    }
    if full {
        return rebuild_baseline(conn, link, incoming);
    }
    if !baseline_exists(conn, &link.id)? {
        // A read of changed rows cannot make a first baseline, and the copy may hold people's
        // own edits: drift detection starts with the next whole read.
        return Ok(());
    }
    let names: Vec<String> = link.columns.iter().map(|c| c.name.clone()).collect();
    conn.execute(&format!("DELETE FROM _rf_source_rows WHERE link = ? AND k IN (SELECT {} FROM {incoming} x)", key_expr("x", &key)), params![link.id])?;
    conn.execute(&format!("INSERT INTO _rf_source_rows SELECT ?, {}, {} FROM {incoming} x", key_expr("x", &key), hash_expr("x", &names)), params![link.id])?;
    Ok(())
}

/// `CAST(<alias>.<col> AS VARCHAR)` for each column.
fn as_text(alias: &str, columns: &[String]) -> Vec<String> {
    columns.iter().map(|c| format!("CAST({alias}.{} AS VARCHAR)", ident(c))).collect()
}

/// The key condition joining `a` and `b` on `key` columns (keys are never NULL in a source
/// with a primary key; `IS NOT DISTINCT FROM` keeps it total anyway).
fn key_match(a: &str, b: &str, key: &[&str]) -> String {
    key.iter().map(|k| format!("{a}.{c} IS NOT DISTINCT FROM {b}.{c}", c = ident(k))).collect::<Vec<_>>().join(" AND ")
}

impl Workbook {
    /// Every linked table of the workbook.
    pub fn source_links(&self) -> Result<Vec<SourceLink>> {
        links(&self.conn)
    }

    pub fn source_link(&self, id: &str) -> Result<Option<SourceLink>> {
        Ok(self.source_links()?.into_iter().find(|l| l.id == id))
    }

    /// The link of `table`, if it is a linked table.
    pub fn source_link_for_table(&self, table: &str) -> Result<Option<SourceLink>> {
        Ok(self.source_links()?.into_iter().find(|l| l.table.eq_ignore_ascii_case(table)))
    }

    /// Bring a source read (a Parquet file in the workbook's upload directory) in as a new
    /// table named after `name` (made unique), and record the link, as one change.
    pub fn link_source(&mut self, path: &std::path::Path, name: &str, link: NewLink, by: &str) -> Result<(crate::TableInfo, SourceLink)> {
        if link.columns.is_empty() {
            bail!("the source has no columns to read");
        }
        let table = self.unique_table_name(name)?;
        let id = self.conn.query_row("SELECT substr(replace(CAST(gen_random_uuid() AS VARCHAR), '-', ''), 1, 16)", [], |r| r.get::<_, String>(0))?;
        self.acting_as(by, |wb| {
            wb.mutating("link_source", None, |wb| {
                let info = wb.import_file(path, Some(&table)).with_context(|| format!("bringing the read of {} in", source_name(link.schema, link.source_table, link.query.is_some())))?;
                let local: Vec<String> = wb.columns(&info.name)?.into_iter().filter(|c| !c.is_computed()).map(|c| c.name).collect();
                if local.len() != link.columns.len() {
                    bail!("the read has {} columns but the table got {}", link.columns.len(), local.len());
                }
                let columns: Vec<SourceColumn> = link
                    .columns
                    .iter()
                    .zip(local)
                    .map(|((source, source_type, key), name)| SourceColumn { name, source: source.clone(), source_type: source_type.clone(), key: *key })
                    .collect();
                wb.conn.execute_batch(DDL)?;
                if !has_query_column(&wb.conn)? {
                    wb.conn.execute_batch("ALTER TABLE _rf_sources ADD COLUMN source_query VARCHAR")?;
                }
                let now = storage::now_ms() as i64;
                wb.conn.execute(
                    &format!("INSERT INTO _rf_sources ({COLS}, source_query) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'link', ?, ?, ?)"),
                    params![
                        id,
                        info.name,
                        link.connection,
                        link.kind,
                        link.schema,
                        link.source_table,
                        link.view,
                        serde_json::to_string(&columns)?,
                        link.updated_column,
                        link.snapshot,
                        link.high_water,
                        link.source_rows as i64,
                        now,
                        by,
                        now,
                        by,
                        link.query
                    ],
                )?;
                crate::sheettables::set_source(&wb.conn, &info.name, &crate::TableSource::connected(source_name(link.schema, link.source_table, link.query.is_some()), now as u64))?;
                let info = wb.table_info(&info.name)?;
                let saved = links(&wb.conn)?.into_iter().find(|l| l.id == id).ok_or_else(|| anyhow!("the link vanished"))?;
                // The source as this read saw it: what later refreshes compare with (drift).
                rebuild_baseline(&wb.conn, &saved, &format!("main.{}", ident(&info.name)))?;
                Ok((info, saved))
            })
        })
    }

    /// Forget a link; the table stays as it is.
    pub fn unlink_source(&mut self, id: &str, by: &str) -> Result<bool> {
        let Some(link) = self.source_link(id)? else { return Ok(false) };
        self.acting_as(by, |wb| {
            wb.mutating("unlink_source", None, |wb| {
                wb.conn.execute("DELETE FROM _rf_sources WHERE id = ?", params![id])?;
                crate::sheettables::set_source(&wb.conn, &link.table, &crate::TableSource::default())?;
                if baseline_exists(&wb.conn, id)? {
                    wb.conn.execute("DELETE FROM _rf_source_rows WHERE link = ?", params![id])?;
                }
                crate::drafts::forget(&wb.conn, id)?;
                Ok(true)
            })
        })
    }

    /// Set (or clear) the column whose value tells which rows changed since the last read.
    pub fn set_source_updated_column(&mut self, id: &str, column: Option<&str>, by: &str) -> Result<SourceLink> {
        let link = self.source_link(id)?.ok_or_else(|| anyhow!("no such linked table"))?;
        if let Some(c) = column {
            if !link.columns.iter().any(|x| x.source == c) {
                bail!("{} has no column {c:?}", link.qualified());
            }
        }
        self.acting_as(by, |wb| {
            wb.mutating("link_source_settings", None, |wb| {
                wb.conn.execute("UPDATE _rf_sources SET updated_column = ?, high_water = NULL WHERE id = ?", params![column, id])?;
                Ok(())
            })
        })?;
        self.source_link(id)?.ok_or_else(|| anyhow!("the link vanished"))
    }

    /// Bring a new read of a linked table in (a Parquet file in the workbook's upload
    /// directory with the link's source columns, in order). With a key: rows are merged by
    /// key; `full` also deletes rows the read does not have, `incremental` must leave the
    /// table with `facts.source_rows` rows ([`NeedsFullRefresh`] otherwise, nothing kept).
    /// Without a key, the rows are replaced whole.
    pub fn refresh_source(&mut self, id: &str, path: &std::path::Path, facts: RefreshFacts, by: &str) -> Result<RefreshOutcome> {
        let link = self.source_link(id)?.ok_or_else(|| anyhow!("no such linked table"))?;
        let table = link.table.clone();
        if !storage::user_tables(&self.conn)?.iter().any(|t| t == &table) {
            bail!("the linked table {table:?} is gone");
        }
        let present: Vec<String> = self.columns(&table)?.into_iter().filter(|c| !c.is_computed()).map(|c| c.name).collect();
        let typed: Vec<(String, String)> = self.columns(&table)?.into_iter().filter(|c| !c.is_computed()).map(|c| (c.name, c.sql_type)).collect();
        for c in &link.columns {
            if !present.iter().any(|p| p == &c.name) {
                bail!("the linked table {table:?} has no column {:?} any more (it holds the source's {:?}); link the table again", c.name, c.source);
            }
        }
        let incremental = facts.mode == "incremental";
        if incremental && !link.has_key() {
            bail!("only a source with a primary key can be read incrementally");
        }
        let select = crate::import::reader_select(path, &[])?;
        let names: Vec<String> = link.columns.iter().map(|c| c.name.clone()).collect();
        let type_of = |n: &str| typed.iter().find(|(c, _)| c == n).map(|(_, t)| t.clone()).unwrap_or_else(|| "VARCHAR".into());
        let key: Vec<&str> = link.columns.iter().filter(|c| c.key).map(|c| c.name.as_str()).collect();
        let rest: Vec<&str> = link.columns.iter().filter(|c| !c.key).map(|c| c.name.as_str()).collect();
        let (snapshot, high_water, mode) = (facts.snapshot.map(str::to_string), facts.high_water.map(str::to_string), facts.mode.to_string());
        let expect = facts.source_rows;
        self.acting_as(by, |wb| {
            wb.mutating("refresh_source", None, |wb| {
                let t = format!("main.{}", ident(&table));
                // The file's columns are the source's, in the link's order: rename them to the
                // table's names and cast to the table's types.
                let file_cols: Vec<String> = wb.db().describe(&select)?.into_iter().map(|c| c.name).collect();
                if file_cols.len() != names.len() {
                    bail!("the read has {} columns but {} has {}; link the table again", file_cols.len(), link.qualified(), names.len());
                }
                let casts: Vec<String> = file_cols.iter().zip(&names).map(|(f, n)| format!("CAST({} AS {}) AS {}", ident(f), type_of(n), ident(n))).collect();
                wb.conn.execute_batch(&format!("CREATE OR REPLACE TEMP TABLE {INCOMING} AS SELECT {} FROM ({select});", casts.join(", ")))?;
                let inc = format!("temp.{INCOMING}");
                // Drift: what changed at the source since the last read without a write-back of
                // the ledger, against the baseline (before the copy is merged).
                let types: Vec<String> = names.iter().map(|n| type_of(n)).collect();
                let drift = drift_of(&wb.conn, &link, &inc, &types, !incremental)?;
                let meta = storage::table_meta(&wb.conn, &table)?;
                // Period locks: a refresh may not change the locked rows' values (locks.rs).
                let locked_before = wb.lock_state(&table)?;
                let (mut updated, mut deleted) = (0u64, 0u64);
                if key.is_empty() {
                    deleted = wb.conn.execute(&format!("DELETE FROM {t}"), [])? as u64;
                } else {
                    if !rest.is_empty() {
                        let sets: Vec<String> = rest.iter().map(|c| format!("{c} = i.{c}", c = ident(c))).collect();
                        let differs: Vec<String> = rest.iter().map(|c| format!("{t}.{c} IS DISTINCT FROM i.{c}", c = ident(c))).collect();
                        updated = wb.conn.execute(
                            &format!("UPDATE {t} SET {} FROM {inc} i WHERE {} AND ({})", sets.join(", "), key_match(&t, "i", &key), differs.join(" OR ")),
                            [],
                        )? as u64;
                    }
                    if !incremental {
                        deleted = wb.conn.execute(&format!("DELETE FROM {t} WHERE NOT EXISTS (SELECT 1 FROM {inc} i WHERE {})", key_match(&t, "i", &key)), [])? as u64;
                    }
                }
                // New rows go after the last row, with new ids.
                let base: i64 = wb.conn.query_row(&format!("SELECT coalesce(max({ORD}) + {ORD_GAP}, 0) FROM {t}"), [], |r| r.get(0))?;
                let cols: Vec<String> = names.iter().map(|n| ident(n)).collect();
                let picked: Vec<String> = names.iter().map(|n| format!("i.{}", ident(n))).collect();
                let fresh = if key.is_empty() { String::new() } else { format!("WHERE NOT EXISTS (SELECT 1 FROM {t} WHERE {})", key_match(&t, "i", &key)) };
                let inserted = wb.conn.execute(
                    &format!(
                        "INSERT INTO {t} ({ID}, {ORD}, {cols}) SELECT {next} + _rf_n, {base} + _rf_n * {ORD_GAP}, {vals}
                         FROM (SELECT (row_number() OVER ())::BIGINT - 1 AS _rf_n, * FROM (SELECT {picked} FROM {inc} i {fresh}))",
                        cols = cols.join(", "),
                        next = meta.next_id,
                        vals = names.iter().map(|n| ident(n)).collect::<Vec<_>>().join(", "),
                        picked = picked.join(", "),
                    ),
                    [],
                )? as u64;
                update_baseline(&wb.conn, &link, &inc, !incremental)?;
                wb.conn.execute_batch(&format!("DROP TABLE {inc};"))?;
                wb.refuse_locked_values_changed(&table, &locked_before, "this refresh")?;
                let rows: u64 = wb.conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get::<_, i64>(0))? as u64;
                if incremental && rows != expect {
                    bail!(NeedsFullRefresh(format!(
                        "after reading the changed rows, {table:?} has {rows} rows but {} has {expect}: rows were deleted at the source",
                        link.qualified()
                    )));
                }
                if inserted + updated + deleted > 0 {
                    let dense = if deleted > 0 { Some(false) } else { None };
                    storage::update_table(&wb.conn, &table, Some(meta.next_id + inserted as i64), dense)?;
                    wb.block_step(if facts.scheduled { crate::steps::REFRESHED_ON_SCHEDULE } else { "it read the table's rows from their source again" });
                }
                let keep_high = if incremental || high_water.is_some() { high_water.clone().or(link.high_water.clone()) } else { None };
                wb.conn.execute(
                    "UPDATE _rf_sources SET snapshot = ?, high_water = ?, source_rows = ?, refreshed_at = ?, refreshed_by = ?, refresh_mode = ? WHERE id = ?",
                    params![snapshot, keep_high, expect as i64, storage::now_ms() as i64, by, mode, id],
                )?;
                crate::sheettables::mark_refreshed(&wb.conn, &table)?;
                // What waits to be sent stays, held against the new values.
                crate::drafts::rebase(&wb.conn, &link)?;
                // The history says what came in, not only that something ran.
                wb.txn_summary = Some(match (inserted, updated, deleted) {
                    (0, 0, 0) => format!("Refreshed from {}: no changes", link.qualified()),
                    (i, u, d) => format!("Refreshed from {}: {i} added, {u} changed, {d} removed", link.qualified()),
                });
                Ok(RefreshOutcome { table: table.clone(), mode: mode.clone(), inserted, updated, deleted, rows, drift })
            })
        })
    }

    /// Collect the rows a change writes back (see [`WritebackHook`]); called by the capture
    /// with the queries of one target's diff.
    pub(crate) fn collect_writeback(&mut self, table: &str, ins_id: &str, upd_after: &str, upd_before: &str, del: &str) -> Result<()> {
        let Some(hook) = self.writeback_hook.as_ref() else { return Ok(()) };
        if !hook.spec.table.eq_ignore_ascii_case(table) {
            return Ok(());
        }
        let spec = hook.spec.clone();
        let present: Vec<String> = self.columns(table)?.into_iter().map(|c| c.name).collect();
        for c in &spec.columns {
            if !present.iter().any(|p| p == c) {
                bail!(WritebackRefused(format!("the linked table {table:?} has no column {c:?} any more; link the table again before writing back")));
            }
        }
        let n = spec.columns.len();
        let count = |q: &str| -> Result<u64> { Ok(self.conn.query_row(&format!("SELECT count(*) FROM ({q})"), [], |r| r.get::<_, i64>(0))? as u64) };
        let total = count(ins_id)? + count(upd_after)? + count(del)?;
        if total > spec.max_rows {
            bail!(WritebackRefused(format!(
                "this change writes {total} rows back to the source; one changeset writes at most {} rows back. Split it",
                spec.max_rows
            )));
        }
        let read = |sql: &str, width: usize| -> Result<Vec<Vec<Option<String>>>> {
            let mut s = self.conn.prepare(sql)?;
            let r = s.query_map([], |r| (0..width).map(|i| r.get::<_, Option<String>>(i)).collect::<duckdb::Result<Vec<_>>>())?;
            Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
        };
        let mut rows = Vec::new();
        let b = as_text("b", &spec.columns);
        let a = as_text("a", &spec.columns);
        for r in read(&format!("SELECT {}, {} FROM ({upd_before}) b JOIN ({upd_after}) a ON a.{ID} = b.{ID} ORDER BY b.{ID}", b.join(", "), a.join(", ")), 2 * n)? {
            let (before, after) = (r[..n].to_vec(), r[n..].to_vec());
            if before == after {
                // Only columns the source does not have changed: nothing to write there.
                continue;
            }
            rows.push(RowChange { kind: RowKind::Update, before, after });
        }
        for r in read(&format!("SELECT {} FROM ({del}) b ORDER BY b.{ID}", b.join(", ")), n)? {
            rows.push(RowChange { kind: RowKind::Delete, before: r, after: vec![] });
        }
        for r in read(&format!("SELECT {} FROM ({ins_id}) a ORDER BY a.{ID}", a.join(", ")), n)? {
            rows.push(RowChange { kind: RowKind::Insert, before: vec![], after: r });
        }
        let out = WritebackRows { table: table.to_string(), columns: spec.columns.clone(), key: spec.key.clone(), rows };
        check_writeback(&out)?;
        if let Some(h) = self.writeback_hook.as_mut() {
            h.rows = Some(out);
        }
        Ok(())
    }

    /// Every row of a linked table, each of the link's columns as text (`CAST … AS VARCHAR`,
    /// the form write-back before-images take), in the link's column order and key order.
    /// `None` when the table has more than `max` rows.
    pub fn source_rows_text(&self, link: &SourceLink, max: u64) -> Result<Option<Vec<Vec<Option<String>>>>> {
        let t = format!("main.{}", ident(&link.table));
        let n: u64 = self.conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get::<_, i64>(0))? as u64;
        if n > max {
            return Ok(None);
        }
        let names: Vec<String> = link.columns.iter().map(|c| c.name.clone()).collect();
        let order: Vec<String> = link.columns.iter().filter(|c| c.key).map(|c| ident(&c.name)).collect();
        let order = if order.is_empty() { ID.to_string() } else { order.join(", ") };
        let width = names.len();
        let mut s = self.conn.prepare(&format!("SELECT {} FROM {t} x ORDER BY {order}", as_text("x", &names).join(", ")))?;
        let r = s.query_map([], |r| (0..width).map(|i| r.get::<_, Option<String>>(i)).collect::<duckdb::Result<Vec<_>>>())?;
        Ok(Some(r.collect::<duckdb::Result<Vec<_>>>()?))
    }

    /// Keep what a source commit returned (inside the transaction of the change it belongs to):
    /// `kind` `apply` or `revert`.
    pub(crate) fn keep_writeback(&self, changeset: &str, kind: &str, write: &SourceWrite) -> Result<()> {
        self.conn.execute_batch(WRITEBACKS_DDL)?;
        self.conn.execute("DELETE FROM _rf_writebacks WHERE changeset = ? AND kind = ?", params![changeset, kind])?;
        let rows = write.images.as_ref().map(|r| r.to_json().to_string());
        self.conn.execute(
            "INSERT INTO _rf_writebacks (changeset, kind, at_ms, record, rows) VALUES (?, ?, ?, ?, ?)",
            params![changeset, kind, storage::now_ms() as i64, write.record.to_string(), rows],
        )?;
        Ok(())
    }

    /// What the source returned for a changeset's write (`kind` `apply` or `revert`): the
    /// record and the rows as the source held them after it, if they were kept.
    pub fn writeback_kept(&self, changeset: &str, kind: &str) -> Result<Option<(serde_json::Value, Option<WritebackRows>)>> {
        if !writebacks_exist(&self.conn)? {
            return Ok(None);
        }
        let found: Option<(String, Option<String>)> = self
            .conn
            .query_row("SELECT record, rows FROM _rf_writebacks WHERE changeset = ? AND kind = ? ORDER BY at_ms DESC LIMIT 1", params![changeset, kind], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(found.map(|(record, rows)| {
            let record = serde_json::from_str(&record).unwrap_or(serde_json::Value::Null);
            let rows = rows.and_then(|r| serde_json::from_str::<serde_json::Value>(&r).ok()).and_then(|v| WritebackRows::from_json(&v));
            (record, rows)
        }))
    }

    /// Collect write-back rows during the next captures (a proposal's preview); `None` stops.
    pub fn set_writeback_capture(&mut self, spec: Option<WritebackSpec>) {
        self.writeback_hook = spec.map(|spec| WritebackHook { spec, rows: None });
    }

    /// The rows the last capture collected for write-back.
    pub fn take_writeback_rows(&mut self) -> Option<WritebackRows> {
        self.writeback_hook.as_mut().and_then(|h| h.rows.take())
    }
}

/// The rules the source holds a change to: a key is never changed (a row is identified by it
/// at the source) and never left empty in a new row.
pub fn check_writeback(rows: &WritebackRows) -> Result<()> {
    if rows.key.is_empty() {
        bail!(WritebackRefused("the source has no primary key, so changes cannot be written back to it".into()));
    }
    for r in &rows.rows {
        match r.kind {
            RowKind::Update => {
                if let Some(&k) = rows.key.iter().find(|&&k| r.before.get(k) != r.after.get(k)) {
                    bail!(WritebackRefused(format!(
                        "this change sets the key column {:?}, which identifies rows at the source; propose deleting the row and adding it with the new key instead",
                        rows.columns[k]
                    )));
                }
            }
            RowKind::Insert => {
                if let Some(&k) = rows.key.iter().find(|&&k| r.after.get(k).is_none_or(|v| v.is_none())) {
                    bail!(WritebackRefused(format!("a new row needs a value in the key column {:?} to be written to the source", rows.columns[k])));
                }
            }
            RowKind::Delete => {}
        }
    }
    Ok(())
}
