//! Changes to a connected Table that wait to be sent to its source.
//!
//! A connected Table is a copy. While write-back is on for it, what a person types goes into
//! `_rf_source_drafts` and the copy stays as the source was last read: formulas, sorts, filters
//! and agents see the source's values until the changes are sent. People's windows show the
//! waiting values over the copy ([`SourceDrafts`]).
//!
//! * A cell keeps the value it had (`base`) and the new one. Typing the old value again drops it.
//! * A new row has a negative record id and shows after the last row.
//! * A refresh keeps the drafts. One whose cell changed at the source since is marked with both
//!   values ([`rebase`]) and is not sent until a person decides.
//! * Undo takes a draft back like any other step ([`DraftRow`] images in the step log).
//! * Sending is a changeset ([`crate::ChangeOp::SourceEdits`]) through the write-back that
//!   approved changes use; the drafts go in the transaction that brings the copy up to date.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{anyhow, bail, Result};
use duckdb::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::changeset::ChangeOp;
use crate::sources::SourceLink;
use crate::sql::{ident, lit};
use crate::storage::{self, ID, ORD, ORD_GAP};
use crate::workbook::{Reader, Workbook};
use crate::{Column, Conflict, NotAllowed};

/// Most cells that wait for one Table.
pub const MAX_DRAFTS: u64 = 50_000;
/// Most drafts one undo step keeps.
const UNDO_DRAFTS: usize = 20_000;

const DDL: &str = "CREATE TABLE IF NOT EXISTS _rf_source_drafts (
    link VARCHAR NOT NULL, kind VARCHAR NOT NULL, rid BIGINT NOT NULL, col VARCHAR NOT NULL, k VARCHAR NOT NULL,
    base VARCHAR, value VARCHAR, theirs VARCHAR, conflict VARCHAR, by_actor VARCHAR, at_ms BIGINT NOT NULL)";

const COLS: &str = "kind, rid, col, k, base, value, theirs, conflict, by_actor, at_ms";

/// A stored draft. `kind` is `cell`, `row` (a new row; `rid` below zero, no column), `new` (a
/// cell of a new row) or `delete` (a row to delete; `base` is its values as JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct DraftRow {
    pub kind: String,
    pub rid: i64,
    pub col: String,
    pub k: String,
    pub base: Option<String>,
    pub value: Option<String>,
    pub theirs: Option<String>,
    pub conflict: Option<String>,
    pub by: Option<String>,
    pub at_ms: i64,
}

/// A cell that waits to be sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DraftCell {
    /// The record, as fetches name it; below zero for a new row.
    #[ts(type = "number")]
    pub record: i64,
    pub column: String,
    /// The new value as the grid shows it.
    #[ts(type = "CellValue")]
    pub value: Value,
    /// The row's key, as people read it (`id=17`); empty for a new row.
    pub key: String,
    /// The value in the copy when it was typed, and the new one, as text (none: empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub after: Option<String>,
    /// Why it cannot be sent as it is: the source changed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conflict: Option<String>,
    /// What the source holds now, for a cell in conflict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub theirs: Option<String>,
    /// Who typed it, when that is not the person who asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub by: Option<String>,
}

/// A row to delete at the source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DraftDelete {
    #[ts(type = "number")]
    pub record: i64,
    pub key: String,
    /// All of the row as the source has it, column by column: what would be gone. Left out
    /// after the first [`DELETES_SHOWN`] rows.
    #[serde(default)]
    pub values: Vec<SourceValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conflict: Option<String>,
    /// Who typed it, when that is not the person who asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub by: Option<String>,
}

/// A row to add at the source. Its values are among [`SourceDrafts::cells`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DraftInsert {
    #[ts(type = "number")]
    pub record: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conflict: Option<String>,
    /// Who typed it, when that is not the person who asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub by: Option<String>,
}

/// What waits to be sent to a Table's source.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct SourceDrafts {
    pub table: String,
    /// The link, as `/sources` names it.
    pub link: String,
    /// Changed cells and the cells of new rows; conflicts first.
    pub cells: Vec<DraftCell>,
    /// New rows in the order they show after the last row.
    pub inserts: Vec<DraftInsert>,
    pub deletes: Vec<DraftDelete>,
    /// Rows changed, added and deleted: what the chip counts.
    #[ts(type = "number")]
    pub rows: u64,
    #[ts(type = "number")]
    pub conflicts: u64,
    /// Names exactly these changes and who typed them. A send gives it back, so that it sends
    /// what the person looked at and nothing typed since.
    pub digest: String,
}

/// A draft a person names: a cell, or a whole new or deleted row without `column`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DraftAt {
    #[ts(type = "number")]
    pub record: i64,
    #[serde(default)]
    #[ts(optional)]
    pub column: Option<String>,
}

/// A new value of a cell in [`ChangeOp::SourceEdits`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SourceCellEdit {
    #[ts(type = "number")]
    pub record: i64,
    pub column: String,
    pub value: Option<String>,
}

/// A value of a new row in [`ChangeOp::SourceEdits`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SourceValue {
    pub column: String,
    pub value: Option<String>,
}

fn exists(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_source_drafts'",
        [],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

fn row_of(r: &duckdb::Row) -> duckdb::Result<DraftRow> {
    Ok(DraftRow { kind: r.get(0)?, rid: r.get(1)?, col: r.get(2)?, k: r.get(3)?, base: r.get(4)?, value: r.get(5)?, theirs: r.get(6)?, conflict: r.get(7)?, by: r.get(8)?, at_ms: r.get(9)? })
}

fn rows_where(conn: &Connection, link: &str, cond: &str) -> Result<Vec<DraftRow>> {
    if !exists(conn)? {
        return Ok(vec![]);
    }
    let mut s = conn.prepare(&format!("SELECT {COLS} FROM _rf_source_drafts WHERE link = ? AND {cond} ORDER BY conflict IS NULL, rid, col"))?;
    let r = s.query_map(params![link], row_of)?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

fn insert(conn: &Connection, link: &str, rows: &[DraftRow]) -> Result<()> {
    let mut s = conn.prepare("INSERT INTO _rf_source_drafts VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")?;
    for d in rows {
        s.execute(params![link, d.kind, d.rid, d.col, d.k, d.base, d.value, d.theirs, d.conflict, d.by, d.at_ms])?;
    }
    Ok(())
}

fn ids(list: impl IntoIterator<Item = i64>) -> String {
    let mut out: Vec<String> = list.into_iter().map(|i| i.to_string()).collect();
    if out.is_empty() {
        out.push("NULL".into());
    }
    out.join(", ")
}

/// Forget what waits for a link (it is unlinked, or its table is deleted).
pub(crate) fn forget(conn: &Connection, link: &str) -> Result<()> {
    if exists(conn)? {
        conn.execute("DELETE FROM _rf_source_drafts WHERE link = ?", params![link])?;
    }
    Ok(())
}

pub(crate) fn rename_column(conn: &Connection, link: &str, from: &str, to: &str) -> Result<()> {
    if exists(conn)? {
        conn.execute("UPDATE _rf_source_drafts SET col = ? WHERE link = ? AND lower(col) = lower(?)", params![to, link, from])?;
    }
    Ok(())
}

fn key_columns(link: &SourceLink) -> Vec<&str> {
    link.columns.iter().filter(|c| c.key).map(|c| c.name.as_str()).collect()
}

/// A row's linked values as one JSON text, to tell whether it changed.
fn image_expr(link: &SourceLink, alias: &str) -> String {
    let texts: Vec<String> = link.columns.iter().map(|c| format!("CAST({alias}.{} AS VARCHAR)", ident(&c.name))).collect();
    format!("CAST(to_json([{}]) AS VARCHAR)", texts.join(", "))
}

/// Deleted rows that are told with all their values.
const DELETES_SHOWN: usize = 500;

const GONE: &str = "The row was deleted at the source.";

/// Hold what waits for `link` against the copy as it is now, after a refresh or an undo: a cell
/// the source already holds as typed needs no sending; one whose value moved is a conflict.
pub(crate) fn rebase(conn: &Connection, link: &SourceLink) -> Result<()> {
    if !exists(conn)? {
        return Ok(());
    }
    let present: BTreeSet<String> = link.columns.iter().map(|c| c.name.clone()).collect();
    let used: Vec<String> = {
        let mut s = conn.prepare("SELECT DISTINCT col FROM _rf_source_drafts WHERE link = ? AND kind = 'cell'")?;
        let r = s.query_map(params![link.id], |r| r.get(0))?;
        r.collect::<duckdb::Result<_>>()?
    };
    let t = format!("main.{}", ident(&link.table));
    for col in used {
        if !present.contains(&col) {
            conn.execute("DELETE FROM _rf_source_drafts WHERE link = ? AND kind = 'cell' AND col = ?", params![link.id, col])?;
            continue;
        }
        let (c, l) = (ident(&col), lit(&col));
        let link_id = lit(&link.id);
        conn.execute_batch(&format!(
            "CREATE OR REPLACE TEMP TABLE _rf_draft_now AS SELECT d.rid, CAST(t.{c} AS VARCHAR) AS cur, t.{ID} IS NULL AS gone
                 FROM _rf_source_drafts d LEFT JOIN {t} t ON t.{ID} = d.rid WHERE d.link = {link_id} AND d.kind = 'cell' AND d.col = {l};
             DELETE FROM _rf_source_drafts WHERE link = {link_id} AND kind = 'cell' AND col = {l}
                 AND EXISTS (SELECT 1 FROM temp._rf_draft_now n WHERE n.rid = _rf_source_drafts.rid AND NOT n.gone AND n.cur IS NOT DISTINCT FROM _rf_source_drafts.value);
             UPDATE _rf_source_drafts SET theirs = n.cur,
                 conflict = CASE WHEN n.gone THEN {gone} WHEN n.cur IS DISTINCT FROM base THEN 'The source has another value now.' END
                 FROM temp._rf_draft_now n WHERE n.rid = _rf_source_drafts.rid AND link = {link_id} AND kind = 'cell' AND col = {l};
             UPDATE _rf_source_drafts SET theirs = NULL WHERE link = {link_id} AND kind = 'cell' AND col = {l} AND conflict IS NULL;
             DROP TABLE temp._rf_draft_now;",
            gone = lit(GONE)
        ))?;
    }
    let link_id = lit(&link.id);
    conn.execute_batch(&format!(
        "DELETE FROM _rf_source_drafts WHERE link = {link_id} AND kind = 'delete' AND NOT EXISTS (SELECT 1 FROM {t} t WHERE t.{ID} = _rf_source_drafts.rid);
         UPDATE _rf_source_drafts SET conflict = CASE WHEN n.now IS DISTINCT FROM base THEN 'The row changed at the source.' END
             FROM (SELECT t.{ID} AS rid, {image} AS now FROM {t} t WHERE t.{ID} IN (SELECT rid FROM _rf_source_drafts WHERE link = {link_id} AND kind = 'delete')) n
             WHERE n.rid = _rf_source_drafts.rid AND link = {link_id} AND kind = 'delete';",
        image = image_expr(link, "t")
    ))?;
    // A new row whose key the source has by now.
    let key = key_columns(link);
    let news = rows_where(conn, &link.id, "kind IN ('row', 'new')")?;
    let mut cells: HashMap<i64, HashMap<&str, &str>> = HashMap::new();
    for d in news.iter().filter(|d| d.kind == "new") {
        if let Some(v) = &d.value {
            cells.entry(d.rid).or_default().insert(&d.col, v);
        }
    }
    for d in news.iter().filter(|d| d.kind == "row") {
        let of = cells.get(&d.rid);
        let same: Option<Vec<String>> = key.iter().map(|k| Some(format!("CAST(t.{} AS VARCHAR) = {}", ident(k), lit(of?.get(k)?)))).collect();
        let taken = match &same {
            Some(s) if !s.is_empty() => conn.query_row(&format!("SELECT count(*) > 0 FROM {t} t WHERE {}", s.join(" AND ")), [], |r| r.get::<_, bool>(0))?,
            _ => false,
        };
        // It arrived there as typed (a send whose answer was lost, say): nothing is left to do.
        if let (true, Some(of), Some(key)) = (taken, of, &same) {
            let all: Vec<String> = of.iter().filter(|(c, _)| present.contains(**c)).map(|(c, v)| format!("CAST(t.{} AS VARCHAR) = {}", ident(c), lit(v))).collect();
            if conn.query_row(&format!("SELECT count(*) > 0 FROM {t} t WHERE {} AND {}", key.join(" AND "), all.join(" AND ")), [], |r| r.get::<_, bool>(0))? {
                conn.execute("DELETE FROM _rf_source_drafts WHERE link = ? AND rid = ?", params![link.id, d.rid])?;
                continue;
            }
        }
        let why = taken.then_some("The source has a row with this key already.");
        conn.execute("UPDATE _rf_source_drafts SET conflict = ? WHERE link = ? AND kind = 'row' AND rid = ?", params![why, link.id, d.rid])?;
    }
    Ok(())
}

/// The digest of what waits: every value, what it replaces, whether it is in conflict, and who
/// typed it.
fn digest(conn: &Connection, link: &SourceLink, rows: &[DraftRow]) -> Result<String> {
    let mut each: Vec<String> = rows
        .iter()
        .map(|d| serde_json::to_string(&(&d.kind, d.rid, &d.col, &d.base, &d.value, &d.theirs, &d.conflict, &d.by)))
        .collect::<std::result::Result<_, _>>()?;
    each.sort();
    Ok(conn.query_row("SELECT sha256(?)", params![format!("{}\n{}", link.id, each.join("\n"))], |r| r.get(0))?)
}

/// What waits for a link, as people see it. `by` names actors; the server turns them into names.
fn drafts_of(conn: &Connection, link: &SourceLink, columns: &[Column]) -> Result<SourceDrafts> {
    let rows = rows_where(conn, &link.id, "true")?;
    let mut out = SourceDrafts { table: link.table.clone(), link: link.id.clone(), digest: digest(conn, link, &rows)?, ..Default::default() };
    let mut shown: HashMap<(i64, String), Value> = HashMap::new();
    let used: BTreeSet<&str> = rows.iter().filter(|d| !d.col.is_empty()).map(|d| d.col.as_str()).collect();
    for c in columns.iter().filter(|c| used.contains(c.name.as_str())) {
        let codec = crate::wire::codec(&c.sql_type);
        let mut s = conn.prepare(&format!(
            "SELECT rid, {} FROM (SELECT rid, TRY_CAST(value AS {}) AS v FROM _rf_source_drafts WHERE link = ? AND col = ?)",
            crate::wire::projection(c, "v"),
            c.sql_type
        ))?;
        let mut r = s.query(params![link.id, c.name])?;
        while let Some(row) = r.next()? {
            shown.insert((row.get(0)?, c.name.clone()), crate::wire::decode(codec, row.get_ref(1)?));
        }
    }
    let mut changed: BTreeSet<i64> = BTreeSet::new();
    let mut stuck: BTreeSet<i64> = BTreeSet::new();
    for d in rows {
        if d.conflict.is_some() {
            stuck.insert(d.rid);
        }
        let key = if d.rid < 0 { String::new() } else { crate::sources::key_label(link, &d.k) };
        match d.kind.as_str() {
            "row" => out.inserts.push(DraftInsert { record: d.rid, conflict: d.conflict, by: d.by }),
            "delete" => out.deletes.push(DraftDelete { record: d.rid, key, values: Vec::new(), conflict: d.conflict, by: d.by }),
            _ => {
                if d.rid >= 0 {
                    changed.insert(d.rid);
                }
                let value = shown.remove(&(d.rid, d.col.clone())).unwrap_or(Value::Null);
                out.cells.push(DraftCell { record: d.rid, column: d.col, value, key, before: d.base, after: d.value, conflict: d.conflict, theirs: d.theirs, by: d.by });
            }
        }
    }
    if !out.deletes.is_empty() {
        let list = ids(out.deletes.iter().take(DELETES_SHOWN).map(|d| d.record));
        let mut s = conn.prepare(&format!("SELECT t.{ID}, {} FROM main.{} t WHERE t.{ID} IN ({list})", image_expr(link, "t"), ident(&link.table)))?;
        let mut images: HashMap<i64, String> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<duckdb::Result<_>>()?;
        for d in &mut out.deletes {
            let Some(image) = images.remove(&d.record) else { continue };
            let values: Vec<Option<String>> = serde_json::from_str(&image)?;
            d.values = link.columns.iter().zip(values).map(|(c, value)| SourceValue { column: c.name.clone(), value }).collect();
        }
    }
    out.inserts.sort_by_key(|i| std::cmp::Reverse(i.record));
    out.rows = (changed.len() + out.inserts.len() + out.deletes.len()) as u64;
    out.conflicts = stuck.len() as u64;
    Ok(out)
}

impl Reader {
    /// What waits to be sent to `table`'s source.
    pub fn source_drafts(&self, table: &str) -> Result<SourceDrafts> {
        let db = self.db();
        let link = crate::sources::links(db.conn)?.into_iter().find(|l| l.table.eq_ignore_ascii_case(table)).ok_or_else(|| anyhow!("{table:?} is not connected to a source"))?;
        drafts_of(db.conn, &link, &db.columns(&link.table)?)
    }
}

/// Where a typed cell goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DraftTarget {
    Record(i64),
    /// The n-th row after the last one: a new row, or one to add.
    Below(u64),
}

impl Workbook {
    /// Hold the changes `f` makes to the rule for connected Tables: a read-only one refuses
    /// them, one with write-back keeps them until they are sent. For changes a person makes;
    /// refreshes and approved changes are not held to it.
    pub fn guarding_sources<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = std::mem::replace(&mut self.guard_sources, true);
        let out = f(self);
        self.guard_sources = before;
        out
    }

    /// The link that keeps changes to `table`, when they are to be kept; an error when the
    /// table takes none; `None` when nothing stands in the way.
    pub(crate) fn drafting(&self, table: &str) -> Result<Option<SourceLink>> {
        if !self.guard_sources {
            return Ok(None);
        }
        let Some(source) = crate::sheettables::home_of(&self.conn, table)?.map(|h| h.source).filter(|s| s.read_only) else { return Ok(None) };
        let link = crate::sources::links(&self.conn)?.into_iter().find(|l| l.table == table);
        let never = link.as_ref().is_some_and(|l| !l.can_write_back());
        if source.write_back && link.is_some() {
            return Ok(link);
        }
        let label = if source.label.is_empty() { "its source" } else { &source.label };
        bail!(NotAllowed(if never {
            format!("This Table is connected to {label}, and nothing is written back to this source. Make an editable copy.")
        } else {
            format!("This Table is connected to {label}. Make an editable copy, or turn on write-back.")
        }))
    }

    /// Refuse a change of rows that cannot be kept until it is sent (`undo.rs` calls this
    /// before any change of a table's rows).
    pub(crate) fn refuse_connected(&self, table: &str) -> Result<()> {
        match self.drafting(table)? {
            None => Ok(()),
            Some(link) => bail!(NotAllowed(format!("Changes to this Table wait until you send them to {}. Type in its cells, or add and delete rows; other changes cannot wait.", link.qualified()))),
        }
    }

    /// Say whether what people type in a connected Table is kept to be sent to its source.
    pub fn set_source_writeback(&mut self, id: &str, on: bool, by: &str) -> Result<()> {
        let link = self.source_link(id)?.ok_or_else(|| anyhow!("no such linked table"))?;
        if on && (!link.has_key() || link.view || link.query.is_some()) {
            bail!("{} has no primary key; changes are sent only to tables with one", link.qualified());
        }
        if !on && !rows_where(&self.conn, id, "true")?.is_empty() {
            bail!(Conflict::values("Changes wait to be sent. Send or discard them first."));
        }
        let Some(home) = crate::sheettables::home_of(&self.conn, &link.table)? else { return Ok(()) };
        if home.source.write_back == on {
            return Ok(());
        }
        self.acting_as(by, |wb| {
            wb.mutating("source_writeback", None, |wb| crate::sheettables::set_source(&wb.conn, &link.table, &crate::TableSource { write_back: on, ..home.source }))
        })
    }

    pub fn source_drafts(&self, table: &str) -> Result<SourceDrafts> {
        let link = self.source_link_for_table(table)?.ok_or_else(|| anyhow!("{table:?} is not connected to a source"))?;
        drafts_of(&self.conn, &link, &self.columns(&link.table)?)
    }

    /// Change the drafts of `records` with `f`, as part of the step. A lock is asked here, not
    /// only when the step ends: a change too large to undo leaves no part to find the Table by.
    fn change_drafts(&mut self, link: &SourceLink, cond: &str, f: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        self.expect_table_unlocked(&link.table)?;
        self.conn.execute_batch(DDL)?;
        let before = rows_where(&self.conn, &link.id, cond)?;
        f(self)?;
        let after = rows_where(&self.conn, &link.id, cond)?;
        let waiting: u64 = self.conn.query_row("SELECT count(*) FROM _rf_source_drafts WHERE link = ?", params![link.id], |r| r.get::<_, i64>(0))? as u64;
        if waiting > MAX_DRAFTS {
            bail!(crate::limits::TooLarge(format!("At most {MAX_DRAFTS} cells can wait to be sent. Send some first.")));
        }
        if before.len() + after.len() > UNDO_DRAFTS {
            self.block_step("it changed too many waiting cells to keep");
        } else {
            self.note_part(crate::steps::Part::Drafts { table: link.table.clone(), link: link.id.clone(), before, after });
        }
        Ok(())
    }

    /// Keep typed cells. The values were checked; `bases` is what each cell showed.
    pub(crate) fn draft_cells(&mut self, link: &SourceLink, by_name: &HashMap<String, Column>, cells: &[(DraftTarget, &str, Option<&str>)], bases: &[(DraftTarget, &str, &Value)]) -> Result<(usize, Option<i64>, u64)> {
        for (t, column, _) in cells {
            let Some(c) = link.columns.iter().find(|c| c.name == *column) else {
                bail!(NotAllowed(format!("{column:?} is not a column of {}, so what you type in it cannot be sent.", link.qualified())));
            };
            if c.key && matches!(t, DraftTarget::Record(r) if *r >= 0) {
                bail!(NotAllowed(format!("{column:?} is the key of {}. To change it, delete the row and add a new one.", link.qualified())));
            }
        }
        self.conn.execute_batch(DDL)?;
        // New rows: those that wait already, in order, then as many more as are typed into.
        let mut news: Vec<i64> = rows_where(&self.conn, &link.id, "kind = 'row'")?.into_iter().map(|d| d.rid).collect();
        news.sort_by_key(|r| std::cmp::Reverse(*r));
        let had = news.len();
        if let Some(last) = cells.iter().filter_map(|c| if let DraftTarget::Below(n) = c.0 { Some(n) } else { None }).max() {
            if last + 1 > (had as u64) + crate::limits::MAX_INSERT_ROWS {
                bail!(crate::limits::TooLarge(format!("that edit would add too many rows; the limit is {}", crate::limits::MAX_INSERT_ROWS)));
            }
            let mut next = news.last().copied().unwrap_or(0) - 1;
            while (news.len() as u64) <= last {
                news.push(next);
                next -= 1;
            }
        }
        let rid = |t: &DraftTarget| match t {
            DraftTarget::Record(r) => *r,
            DraftTarget::Below(n) => news[*n as usize],
        };
        let touched: BTreeSet<i64> = cells.iter().map(|(t, ..)| rid(t)).chain(news[had..].iter().copied()).collect();
        if let Some(r) = touched.iter().find(|r| **r < 0 && !news.contains(r)) {
            bail!(Conflict::moved(format!("the new row {r} was sent or discarded; nothing was changed")));
        }
        let list = ids(touched.iter().copied());
        if !rows_where(&self.conn, &link.id, &format!("kind = 'delete' AND rid IN ({list})"))?.is_empty() {
            bail!(Conflict::values("That row is marked to be deleted. Undo that first."));
        }
        // What each cell shows now: its draft, else the copy.
        let waiting: HashMap<(i64, String), Option<String>> =
            rows_where(&self.conn, &link.id, &format!("kind IN ('cell', 'new') AND rid IN ({list})"))?.into_iter().map(|d| ((d.rid, d.col), d.value)).collect();
        let t = format!("main.{}", ident(&link.table));
        for (at, column, base) in bases {
            let r = rid(at);
            let c = &by_name[*column];
            let shown = match waiting.get(&(r, column.to_string())) {
                Some(v) => v.clone(),
                None if r < 0 => None,
                None => self.conn.query_row(&format!("SELECT CAST({} AS VARCHAR) FROM {t} WHERE {ID} = {r}", ident(column)), [], |x| x.get(0))?,
            };
            let same: bool = self.conn.query_row(
                &format!("SELECT TRY_CAST(? AS {ty}) IS NOT DISTINCT FROM TRY_CAST({} AS {ty})", crate::workbook::base_literal(base), ty = c.sql_type),
                params![shown],
                |x| x.get(0),
            )?;
            if !same {
                bail!(Conflict::values(format!("someone else changed {column:?} since you started editing; nothing was changed")));
            }
        }
        let (now, actor) = (storage::now_ms() as i64, self.txn_actor.clone());
        let mut by_column: BTreeMap<&str, Vec<(i64, Option<&str>)>> = BTreeMap::new();
        for (at, column, value) in cells {
            by_column.entry(column).or_default().push((rid(at), *value));
        }
        let key: Vec<String> = key_columns(link).into_iter().map(str::to_string).collect();
        let l = link.clone();
        self.change_drafts(link, &format!("rid IN ({list})"), |wb| {
            let fresh: Vec<DraftRow> = news[had..].iter().map(|r| DraftRow { kind: "row".into(), rid: *r, col: String::new(), k: String::new(), base: None, value: None, theirs: None, conflict: None, by: actor.clone(), at_ms: now }).collect();
            insert(&wb.conn, &l.id, &fresh)?;
            for (column, values) in &by_column {
                let (c, ty) = (ident(column), &by_name[*column].sql_type);
                let texts: Vec<String> = values.iter().map(|(r, v)| format!("({r}::BIGINT, {}::VARCHAR)", v.map_or("NULL".to_string(), lit))).collect();
                let refs: Vec<&str> = key.iter().map(String::as_str).collect();
                #[allow(clippy::type_complexity)]
                let found: Vec<(i64, Option<String>, Option<String>, bool, Option<String>)> = {
                    let mut s = wb.conn.prepare(&format!(
                        "SELECT v.rid, CAST(t.{c} AS VARCHAR), CAST(TRY_CAST(v.val AS {ty}) AS VARCHAR), t.{c} IS NOT DISTINCT FROM TRY_CAST(v.val AS {ty}), CASE WHEN t.{ID} IS NULL THEN NULL ELSE {} END
                         FROM (VALUES {}) v(rid, val) LEFT JOIN {t} t ON t.{ID} = v.rid",
                        crate::sources::key_expr("t", &refs),
                        texts.join(", ")
                    ))?;
                    let r = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
                    r.collect::<duckdb::Result<_>>()?
                };
                wb.conn.execute(&format!("DELETE FROM _rf_source_drafts WHERE link = ? AND col = ? AND rid IN ({})", ids(values.iter().map(|v| v.0))), params![l.id, column])?;
                let rows: Vec<DraftRow> = found
                    .into_iter()
                    .filter(|(r, _, new, same, _)| if *r < 0 { new.is_some() } else { !same })
                    .map(|(r, cur, new, _, k)| DraftRow {
                        kind: if r < 0 { "new" } else { "cell" }.into(),
                        rid: r,
                        col: column.to_string(),
                        k: k.unwrap_or_default(),
                        base: cur,
                        value: new,
                        theirs: None,
                        conflict: None,
                        by: actor.clone(),
                        at_ms: now,
                    })
                    .collect();
                insert(&wb.conn, &l.id, &rows)?;
            }
            Ok(())
        })?;
        Ok((cells.len(), news.get(had).copied(), (news.len() - had) as u64))
    }

    /// Keep `count` new rows, empty until they are typed into.
    pub(crate) fn draft_new_rows(&mut self, link: &SourceLink, count: u64) -> Result<()> {
        self.conn.execute_batch(DDL)?;
        let lowest: i64 = self.conn.query_row("SELECT coalesce(min(rid), 0) FROM _rf_source_drafts WHERE link = ? AND rid < 0", params![link.id], |r| r.get(0))?;
        let (now, actor, id) = (storage::now_ms() as i64, self.txn_actor.clone(), link.id.clone());
        self.change_drafts(link, &format!("rid < {}", lowest.min(0)), |wb| {
            let rows: Vec<DraftRow> = (1..=count as i64).map(|i| DraftRow { kind: "row".into(), rid: lowest - i, col: String::new(), k: String::new(), base: None, value: None, theirs: None, conflict: None, by: actor.clone(), at_ms: now }).collect();
            insert(&wb.conn, &id, &rows)
        })
    }

    /// Mark rows to be deleted at the source; new rows (below zero) are dropped.
    pub(crate) fn draft_deletes(&mut self, link: &SourceLink, records: &[i64]) -> Result<()> {
        let list = ids(records.iter().copied());
        let there: i64 = self.conn.query_row(&format!("SELECT count(*) FROM main.{} WHERE {ID} IN ({list})", ident(&link.table)), [], |r| r.get(0))?;
        if there as usize != records.iter().filter(|r| **r >= 0).collect::<BTreeSet<_>>().len() {
            bail!(Conflict::moved("a row being deleted was already deleted by someone else; nothing was changed"));
        }
        let (now, actor, l) = (storage::now_ms() as i64, self.txn_actor.clone(), link.clone());
        self.change_drafts(link, &format!("rid IN ({list})"), |wb| {
            wb.conn.execute(&format!("DELETE FROM _rf_source_drafts WHERE link = ? AND rid IN ({list})"), params![l.id])?;
            wb.conn.execute(
                &format!(
                    "INSERT INTO _rf_source_drafts SELECT ?, 'delete', t.{ID}, '', {}, {}, NULL, NULL, NULL, ?, ? FROM main.{} t WHERE t.{ID} IN ({list})",
                    crate::sources::key_expr("t", &key_columns(&l)),
                    image_expr(&l, "t"),
                    ident(&l.table)
                ),
                params![l.id, actor, now],
            )?;
            Ok(())
        })
    }

    /// Decide about what waits for `table`: drop it, or (`keep_mine`) send it over the value
    /// the source has now. `items`: only these; without them everything.
    pub fn resolve_drafts(&mut self, table: &str, items: Option<&[DraftAt]>, keep_mine: bool) -> Result<SourceDrafts> {
        self.mutating("source_drafts", None, |wb| {
            let link = wb.source_link_for_table(table)?.ok_or_else(|| anyhow!("{table:?} is not connected to a source"))?;
            let cond = match items {
                None => "true".to_string(),
                Some([]) => "false".to_string(),
                Some(items) => {
                    let each: Vec<String> = items
                        .iter()
                        .map(|i| match &i.column {
                            Some(c) => format!("(rid = {} AND col = {})", i.record, lit(c)),
                            None => format!("rid = {}", i.record),
                        })
                        .collect();
                    format!("({})", each.join(" OR "))
                }
            };
            let l = link.clone();
            wb.change_drafts(&link, &cond, |wb| {
                if keep_mine {
                    if !rows_where(&wb.conn, &l.id, &format!("{cond} AND kind = 'cell' AND conflict = {}", lit(GONE)))?.is_empty() {
                        bail!(Conflict::values("The row is no longer at the source, so this change cannot be sent. Discard it."));
                    }
                    wb.conn.execute(&format!("UPDATE _rf_source_drafts SET base = theirs, theirs = NULL, conflict = NULL WHERE link = ? AND kind = 'cell' AND conflict IS NOT NULL AND {cond}"), params![l.id])?;
                    wb.conn.execute(
                        &format!(
                            "UPDATE _rf_source_drafts SET base = n.now, conflict = NULL FROM (SELECT t.{ID} AS id, {} AS now FROM main.{} t) n
                             WHERE n.id = rid AND link = ? AND kind = 'delete' AND conflict IS NOT NULL AND {cond}",
                            image_expr(&l, "t"),
                            ident(&l.table)
                        ),
                        params![l.id],
                    )?;
                } else {
                    wb.conn.execute(&format!("DELETE FROM _rf_source_drafts WHERE link = ? AND {cond}"), params![l.id])?;
                }
                Ok(())
            })?;
            wb.name_step(if keep_mine { "keep my values" } else { "discard pending changes" });
            wb.source_drafts(table)
        })
    }

    /// Take a step's drafts back, or put them back.
    pub(crate) fn flip_drafts(&mut self, link: &str, from: &[DraftRow], to: &[DraftRow], what: &str) -> Result<()> {
        let Some(found) = self.source_link(link)? else { bail!(Conflict::moved(format!("{what}: the Table is no longer connected"))) };
        self.conn.execute_batch(DDL)?;
        let list = ids(from.iter().chain(to).map(|d| d.rid).collect::<BTreeSet<_>>());
        let now: HashMap<(i64, String), (String, Option<String>)> = rows_where(&self.conn, link, &format!("rid IN ({list})"))?.into_iter().map(|d| ((d.rid, d.col), (d.kind, d.value))).collect();
        // One that is gone was sent, or the source holds the value by now: nothing to take back.
        if from.iter().any(|d| now.get(&(d.rid, d.col.clone())).is_some_and(|n| n.0 != d.kind || n.1 != d.value)) {
            bail!(Conflict::values(format!("{what}: these cells were typed into since; nothing was changed")));
        }
        for d in from.iter().chain(to) {
            self.conn.execute("DELETE FROM _rf_source_drafts WHERE link = ? AND rid = ? AND col = ?", params![link, d.rid, d.col])?;
        }
        insert(&self.conn, link, to)?;
        rebase(&self.conn, &found)
    }

    /// Everything that waits for `table`, as the change that sends it. Refused while a conflict
    /// is undecided.
    pub fn source_edits(&self, table: &str) -> Result<ChangeOp> {
        let link = self.source_link_for_table(table)?.ok_or_else(|| anyhow!("{table:?} is not connected to a source"))?;
        let rows = rows_where(&self.conn, &link.id, "true")?;
        if rows.is_empty() {
            bail!(Conflict::values("Nothing waits to be sent."));
        }
        if rows.iter().any(|d| d.conflict.is_some()) {
            bail!(Conflict::values("The source changed some of these rows since. Decide about the conflicts first."));
        }
        let authors: BTreeSet<String> = rows.iter().filter_map(|d| d.by.clone()).collect();
        let (mut updates, mut deletes, mut news) = (Vec::new(), Vec::new(), BTreeMap::<std::cmp::Reverse<i64>, Vec<SourceValue>>::new());
        for d in rows {
            match d.kind.as_str() {
                "cell" => updates.push(SourceCellEdit { record: d.rid, column: d.col, value: d.value }),
                "delete" => deletes.push(d.rid),
                "row" => {
                    news.entry(std::cmp::Reverse(d.rid)).or_default();
                }
                _ => news.entry(std::cmp::Reverse(d.rid)).or_default().push(SourceValue { column: d.col, value: d.value }),
            }
        }
        Ok(ChangeOp::SourceEdits { table: link.table, updates, inserts: news.into_values().collect(), deletes, authors: authors.into_iter().collect() })
    }

    /// Make the changes of [`ChangeOp::SourceEdits`] to the copy, as one change of rows.
    pub(crate) fn run_source_edits(&mut self, table: &str, updates: &[SourceCellEdit], inserts: &[Vec<SourceValue>], deletes: &[i64]) -> Result<Value> {
        let columns: HashMap<String, String> = self.columns(table)?.into_iter().filter(|c| !c.is_computed()).map(|c| (c.name, c.sql_type)).collect();
        let type_of = |c: &str| columns.get(c).ok_or_else(|| anyhow!("{table:?} has no column {c:?} any more"));
        let changed: BTreeSet<i64> = updates.iter().map(|u| u.record).collect();
        let gone: BTreeSet<i64> = deletes.iter().copied().collect();
        if !changed.is_disjoint(&gone) {
            bail!("a row is both changed and deleted");
        }
        let t = format!("main.{}", ident(table));
        let touched = format!("{ID} IN ({})", ids(changed.iter().chain(&gone).copied()));
        let there: i64 = self.conn.query_row(&format!("SELECT count(*) FROM {t} WHERE {touched}"), [], |r| r.get(0))?;
        if there as usize != changed.len() + gone.len() {
            bail!(Conflict::moved("a row of this change is no longer in the table"));
        }
        self.scope_rows(table, &touched)?;
        let capture = self.undo_begin(table, &touched)?;
        let mut cells: crate::undo::Cells = Default::default();
        let mut by_column: BTreeMap<&str, Vec<&SourceCellEdit>> = BTreeMap::new();
        for u in updates {
            by_column.entry(&u.column).or_default().push(u);
        }
        for (column, edits) in by_column {
            let ty = type_of(column)?;
            for part in edits.chunks(5_000) {
                let values: Vec<String> = part.iter().map(|u| format!("({}::BIGINT, {}::VARCHAR)", u.record, u.value.as_deref().map_or("NULL".to_string(), lit))).collect();
                self.conn.execute(&format!("UPDATE {t} SET {} = CAST(v.val AS {ty}) FROM (VALUES {}) v(id, val) WHERE {t}.{ID} = v.id", ident(column), values.join(", ")), [])?;
            }
            cells.insert(column.to_string(), Some(edits.iter().map(|u| u.record).collect()));
        }
        if !gone.is_empty() {
            self.conn.execute(&format!("DELETE FROM {t} WHERE {ID} IN ({})", ids(gone.iter().copied())), [])?;
        }
        let next = storage::table_meta(&self.conn, table)?.next_id;
        let base: i64 = self.conn.query_row(&format!("SELECT coalesce(max({ORD}) + {ORD_GAP}, 0) FROM {t}"), [], |r| r.get(0))?;
        for (i, row) in inserts.iter().enumerate() {
            let (mut names, mut values) = (vec![ID.to_string(), ORD.to_string()], vec![(next + i as i64).to_string(), (base + i as i64 * ORD_GAP).to_string()]);
            for v in row {
                names.push(ident(&v.column));
                values.push(format!("CAST({} AS {})", v.value.as_deref().map_or("NULL".to_string(), lit), type_of(&v.column)?));
            }
            self.conn.execute(&format!("INSERT INTO {t} ({}) VALUES ({})", names.join(", "), values.join(", ")), [])?;
        }
        let last = next + inserts.len() as i64;
        self.undo_finish(table, capture, &format!("({ID} IN ({}) OR ({ID} >= {next} AND {ID} < {last}))", ids(changed.iter().copied())), cells)?;
        storage::update_table(&self.conn, table, Some(last), if gone.is_empty() { None } else { Some(false) })?;
        Ok(serde_json::json!({ "updated": changed.len(), "inserted": inserts.len(), "deleted": gone.len() }))
    }

    /// The change was written to the source: nothing of it waits any more, and the steps that
    /// typed it are done with.
    pub(crate) fn drafts_sent(&mut self, table: &str) -> Result<()> {
        if let Some(link) = self.source_link_for_table(table)? {
            forget(&self.conn, &link.id)?;
        }
        crate::steps::block_drafts(&self.conn, table, "these changes were sent to the source")
    }
}
