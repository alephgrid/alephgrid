//! Key figures and exposure valuations (docs/MCP.md).
//!
//! **Key figures.** People who decide pin the numbers that matter in a workbook: a sheet cell
//! or a saved SQL query that returns one number (an allowance, this quarter's commit). They
//! live in the workbook (`_rf_key_figures`, made by the first pin, like labels), so they
//! travel with its backups and history. A changeset's preview computes each figure before the
//! change (on the writer's connection, outside the transaction, with a time limit; a figure
//! that runs out of time is reported as too expensive and left out) and after it (inside the
//! preview's transaction, after the checks), and stores both with the effect, outside its
//! digest ([`FigureImpact`]).
//!
//! **Scratch reverts.** "Explain the move" and the "AI-off view" recompute figures with some
//! table changes taken back ([`Workbook::figures_without`]): each group of revisions is taken
//! back through the undo rules inside a transaction that always rolls back, the figures are
//! computed there, and nothing is ever written. Only changes the undo store still keeps can be
//! taken back (the last [`crate::undo::UNDO_KEEP`] table changes); others are named.
//!
//! **Valuations.** An exposure budget values a change with an expression over its diff, for
//! example `sum((coalesce(new.qty, 0) - coalesce(old.qty, 0)) * coalesce(new.unit_cost,
//! old.unit_cost))`: `old` is a changed or deleted row before the change, `new` a changed or
//! inserted row after it, joined by row id (stored columns only). It runs inside the preview's
//! transaction on exactly the rows the effect digest covers, so the applied change has the
//! same value. A per-key valuation sums a row expression per key (top [`MAX_KEYS`] keys by
//! size). Expressions are checked like people's queries before they are saved
//! ([`Reader::check_valuation`]).

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use duckdb::{params, Connection, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::premises::with_time_limit;
use crate::reads::Db;
use crate::sql::ident;
use crate::sqlpolicy::NotAllowed;
use crate::storage;
use crate::table_formula::{CellRef, CellValue};
use crate::workbook::{Mutation, Reader, Workbook};

/// Key figures one workbook may pin.
pub const MAX_FIGURES: usize = 10;
/// How long computing one figure may take.
pub const FIGURE_TIME: Duration = Duration::from_secs(5);
/// How long one "explain the move" or "AI-off view" may spend in scratch transactions.
pub const SCRATCH_TIME: Duration = Duration::from_secs(30);
/// Keys a per-key valuation keeps per change (the largest moves).
pub const MAX_KEYS: usize = 1_000;
/// How long one valuation may take inside a preview.
pub const VALUATION_TIME: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FigureSource {
    /// A saved query of the workbook: the first column of its first row.
    Query,
    /// A sheet cell (`Sheet1!B4`).
    Cell,
}

/// A pinned key figure as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct KeyFigure {
    pub id: String,
    pub name: String,
    pub source: FigureSource,
    /// The saved query's id (`query` figures).
    #[serde(default)]
    pub query: String,
    /// The cell, `Sheet!A1` (`cell` figures).
    #[serde(default)]
    pub cell: String,
    /// How to show it: a symbol such as `$` goes before the number, a word such as `units`
    /// after it.
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub note: String,
    pub author: String,
    #[ts(type = "number")]
    pub updated_at: u64,
}

/// A figure before and after a change (stored with the effect, outside its digest).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FigureImpact {
    pub figure: String,
    pub name: String,
    #[serde(default)]
    pub unit: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<f64>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<f64>,
    /// Why it has no value (an error, or too expensive to compute).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl FigureImpact {
    /// After minus before, when both are known.
    pub fn delta(&self) -> Option<f64> {
        Some(self.after? - self.before?)
    }
}

/// A figure's value now (or in a scratch transaction).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FigureValue {
    pub figure: String,
    pub name: String,
    #[serde(default)]
    pub unit: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// An expression that values a change to one table (an exposure budget's measure).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Valuation {
    /// The budget it belongs to.
    pub id: String,
    pub table: String,
    /// Over `old` and `new` rows: an aggregate (`sum(…)`) without `key`, a row expression with it.
    pub expr: String,
    /// A stored column: the expression is summed per value of it.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// One key's share of a per-key valuation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct KeyAmount {
    pub key: String,
    pub amount: f64,
}

/// What a valuation gave for one change (stored with the effect, outside its digest).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ValuationResult {
    pub id: String,
    /// The aggregate; for a per-key valuation, the largest key's amount by size.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    /// Per key, largest first (at most [`MAX_KEYS`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<KeyAmount>,
    /// Keys the change touched in all.
    #[ts(type = "number")]
    #[serde(default)]
    pub keys_total: u64,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One table's diff inside a capture: SQL for the rows before (`old`) and after (`new`), both
/// with `_rf_id`.
pub(crate) struct DiffSource {
    pub table: String,
    pub old: String,
    pub new: String,
}

/// What a preview measures besides the effect.
pub(crate) struct Measures {
    pub figures: Vec<(KeyFigure, std::result::Result<f64, String>)>,
    pub valuations: Vec<Valuation>,
}

/// Revisions to take back together in one scratch transaction (newest first).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct RevertGroup {
    pub label: String,
    #[ts(type = "number[]")]
    pub revisions: Vec<u64>,
}

/// A revision a scratch transaction could not take back, and why.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct RevertRefusal {
    #[ts(type = "number")]
    pub revision: u64,
    pub reason: String,
}

/// The figures with one group of revisions taken back.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct GroupValues {
    pub label: String,
    pub values: Vec<FigureValue>,
    #[ts(type = "number[]")]
    pub reverted: Vec<u64>,
    pub refused: Vec<RevertRefusal>,
    /// Not computed (the time for this view ran out).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
}

/// One committed change in a period, newest first ([`Reader::changes_since`]).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct PeriodChange {
    #[ts(type = "number")]
    pub revision: u64,
    pub op: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// The table it changed, when it keeps undo copies.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    /// It can be taken back in a scratch transaction (its undo copies are kept).
    pub reversible: bool,
    /// It was taken back later in the period, or it took back a change of the period: its
    /// effect is gone and it counts for nobody.
    pub cancelled: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changeset: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changeset_state: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposer: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

fn refuse(msg: impl Into<String>) -> anyhow::Error {
    anyhow!(NotAllowed(msg.into()))
}

/// Raised inside a scratch transaction so it always rolls back.
#[derive(Debug)]
struct Scratch;

impl std::fmt::Display for Scratch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("scratch transaction, rolled back")
    }
}

impl std::error::Error for Scratch {}

const DDL: &str = "CREATE TABLE IF NOT EXISTS _rf_key_figures (
    id VARCHAR NOT NULL, name VARCHAR NOT NULL, source VARCHAR NOT NULL, query VARCHAR NOT NULL DEFAULT '', cell VARCHAR NOT NULL DEFAULT '',
    unit VARCHAR NOT NULL DEFAULT '', note VARCHAR NOT NULL DEFAULT '', author VARCHAR NOT NULL, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL)";

fn exists(conn: &Connection) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_key_figures'",
        [],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

fn figures(conn: &Connection) -> Result<Vec<KeyFigure>> {
    if !exists(conn)? {
        return Ok(Vec::new());
    }
    let mut s = conn.prepare("SELECT id, name, source, query, cell, unit, note, author, updated_at FROM _rf_key_figures ORDER BY lower(name), id")?;
    let r = s.query_map([], |r| {
        let source: String = r.get(2)?;
        Ok(KeyFigure {
            id: r.get(0)?,
            name: r.get(1)?,
            source: if source == "cell" { FigureSource::Cell } else { FigureSource::Query },
            query: r.get(3)?,
            cell: r.get(4)?,
            unit: r.get(5)?,
            note: r.get(6)?,
            author: r.get(7)?,
            updated_at: r.get::<_, i64>(8)? as u64,
        })
    })?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

/// `Sheet1!B4` or `'My sheet'!B4` as a cell reference (1-based).
pub fn parse_cell(text: &str) -> Option<CellRef> {
    let text = text.trim();
    let (sheet, a1) = text.rsplit_once('!')?;
    let sheet = sheet.trim();
    let sheet = if sheet.len() >= 2 && sheet.starts_with('\'') && sheet.ends_with('\'') { sheet[1..sheet.len() - 1].replace("''", "'") } else { sheet.to_string() };
    let a1 = a1.trim().replace('$', "");
    let split = a1.find(|c: char| c.is_ascii_digit())?;
    let (letters, digits) = a1.split_at(split);
    if sheet.is_empty() || letters.is_empty() || letters.len() > 3 || !letters.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let column = letters.to_ascii_uppercase().bytes().fold(0u32, |n, b| n * 26 + (b - b'A' + 1) as u32);
    let row: u32 = digits.parse().ok()?;
    ((1..=crate::sheets::MAX_ROWS).contains(&row) && column <= crate::sheets::MAX_COLUMNS).then_some(CellRef { sheet, row, column })
}

/// A query result value as a number.
fn number_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// The value of `f` now, read through `db`; `cell` reads a sheet cell's computed value.
fn figure_number(db: &Db, cell: &dyn Fn(&CellRef) -> Option<CellValue>, f: &KeyFigure) -> Result<f64> {
    match f.source {
        FigureSource::Query => {
            let q = crate::queries::saved_queries(db)?
                .into_iter()
                .find(|q| q.id == f.query)
                .ok_or_else(|| anyhow!("its saved query is gone; pin the figure again"))?;
            if !q.params.is_empty() {
                bail!("its saved query takes parameters; a key figure's query takes none");
            }
            let r = db.run_query(&q.sql, &[], 2)?;
            let first = r.rows.first().and_then(|row| row.first()).ok_or_else(|| anyhow!("its query returned no rows"))?;
            number_of(first).ok_or_else(|| anyhow!("its query's first value is not a number"))
        }
        FigureSource::Cell => {
            let at = parse_cell(&f.cell).ok_or_else(|| anyhow!("{:?} is not a cell such as Sheet1!B4", f.cell))?;
            match cell(&at) {
                None => bail!("there is no sheet named {:?}", at.sheet),
                Some(CellValue::Number(n)) => Ok(n),
                Some(CellValue::Bool(b)) => Ok(if b { 1.0 } else { 0.0 }),
                Some(CellValue::Blank) => Ok(0.0),
                Some(CellValue::Text(t)) => t.trim().parse::<f64>().map_err(|_| anyhow!("the cell holds text, not a number")),
                Some(CellValue::Error(e)) => bail!("the cell shows {e}"),
                Some(CellValue::Refused(why)) => bail!("the cell has no value: {why}"),
                Some(CellValue::Array(_) | CellValue::Formula { .. }) => bail!("the cell holds a spilled table, not a number"),
            }
        }
    }
}

/// Run `f` against `handle`'s connection for at most [`FIGURE_TIME`]; a value or why not.
fn timed(handle: std::sync::Arc<duckdb::InterruptHandle>, f: impl FnOnce() -> Result<f64>) -> std::result::Result<f64, String> {
    let (out, fired) = with_time_limit(handle, FIGURE_TIME, f);
    match out {
        Ok(v) if v.is_finite() => Ok(v),
        Ok(_) => Err("it is not a finite number".into()),
        Err(_) if fired => Err(format!("too expensive: stopped after {} seconds", FIGURE_TIME.as_secs())),
        Err(e) => Err(format!("{e:#}")),
    }
}

/// A short random id from the engine.
fn short_id(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("SELECT substr(replace(CAST(gen_random_uuid() AS VARCHAR), '-', ''), 1, 12)", [], |r| r.get(0))?)
}

/// Refuse an expression that could leave the parentheses it is put in: a `;`, a comment,
/// or a `)` without its `(`.
fn plain_expression(expr: &str) -> Result<()> {
    if expr.trim().is_empty() {
        bail!(refuse("write an expression"));
    }
    if expr.len() > 4_000 {
        bail!(refuse("keep the expression under 4,000 characters"));
    }
    let toks = crate::sqllex::tokens(expr);
    // Everything that is not whitespace is inside a token: no comments.
    let mut covered = vec![false; expr.len()];
    for t in &toks {
        for c in covered.iter_mut().take(t.span.end.min(expr.len())).skip(t.span.start) {
            *c = true;
        }
    }
    if expr.bytes().zip(covered).any(|(b, c)| !c && !b.is_ascii_whitespace()) {
        bail!(refuse("leave comments out of the expression"));
    }
    let mut depth: i64 = 0;
    for t in &toks {
        match t.kind {
            crate::sqllex::Tok::Punct(';') => bail!(refuse("an expression has no ;")),
            crate::sqllex::Tok::Punct('(') => depth += 1,
            crate::sqllex::Tok::Punct(')') => {
                depth -= 1;
                if depth < 0 {
                    bail!(refuse("the expression closes a parenthesis it did not open"));
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        bail!(refuse("the expression leaves a parenthesis open"));
    }
    Ok(())
}

/// The SQL of a valuation over a diff (`old`, `new`: relations with `_rf_id`). Per key, a row
/// whose key the change set to another value counts against both keys: a move between keys uses
/// the budget of the key it leaves as well as that of the key it reaches.
fn valuation_sql(v: &Valuation, old: &str, new: &str) -> String {
    let from = format!("FROM ({old}) AS \"old\" FULL OUTER JOIN ({new}) AS \"new\" ON \"old\".\"_rf_id\" = \"new\".\"_rf_id\"");
    match &v.key {
        None => format!("SELECT CAST(({}) AS DOUBLE), 0 {from}", v.expr),
        Some(k) => {
            let k = ident(k);
            let (was, is) = (format!("CAST(\"old\".{k} AS VARCHAR)"), format!("CAST(\"new\".{k} AS VARCHAR)"));
            let amount = format!("sum(CAST(({}) AS DOUBLE)) AS v {from}", v.expr);
            format!(
                "SELECT k, sum(v) AS v, count(*) OVER () FROM (
                   SELECT CASE WHEN \"new\".\"_rf_id\" IS NULL THEN {was} ELSE {is} END AS k, {amount} GROUP BY 1
                   UNION ALL
                   SELECT {was} AS k, {amount} WHERE \"old\".\"_rf_id\" IS NOT NULL AND \"new\".\"_rf_id\" IS NOT NULL AND {was} IS DISTINCT FROM {is} GROUP BY 1
                 ) GROUP BY k ORDER BY abs(sum(v)) DESC NULLS LAST LIMIT {MAX_KEYS}"
            )
        }
    }
}

/// An amount a budget can add up. A sum with a value that is not a number passes every limit it
/// is compared with, so it is an error, never an amount.
fn finite(amount: f64) -> Result<f64> {
    if !amount.is_finite() {
        bail!("its value is not a finite number");
    }
    Ok(amount)
}

/// Run a valuation's SQL: the amount (or the largest key's), the keys and their count.
fn run_valuation(conn: &Connection, v: &Valuation, sql: &str) -> Result<(Option<f64>, Vec<KeyAmount>, u64)> {
    let mut s = conn.prepare(sql)?;
    let mut rows = s.query([])?;
    if v.key.is_none() {
        let row = rows.next()?.ok_or_else(|| anyhow!("the expression returned no row; use an aggregate such as sum(…)"))?;
        let amount: Option<f64> = row.get(0)?;
        if rows.next()?.is_some() {
            bail!("the expression returned more than one row; use an aggregate such as sum(…)");
        }
        return Ok((Some(finite(amount.unwrap_or(0.0))?), Vec::new(), 0));
    }
    let mut keys = Vec::new();
    let mut total = 0u64;
    while let Some(row) = rows.next()? {
        let key: Option<String> = row.get(0)?;
        let amount: Option<f64> = row.get(1)?;
        total = row.get::<_, i64>(2)?.max(0) as u64;
        if let Some(a) = amount {
            keys.push(KeyAmount { key: key.unwrap_or_default(), amount: finite(a)? });
        }
    }
    let largest = keys.first().map(|k| k.amount).unwrap_or(0.0);
    Ok((Some(largest), keys, total))
}

/// Whether two runs of a valuation gave the same amounts (sums may add up in another order).
fn same_amounts(a: &ValuationResult, b: &ValuationResult) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0);
    let of = |r: &ValuationResult| r.keys.iter().map(|k| (k.key.clone(), k.amount)).collect::<std::collections::BTreeMap<_, _>>();
    let (ka, kb) = (of(a), of(b));
    a.error.is_none()
        && b.error.is_none()
        && a.keys_total == b.keys_total
        && matches!((a.amount, b.amount), (Some(x), Some(y)) if !ka.is_empty() || near(x, y))
        && ka.len() == kb.len()
        && ka.iter().zip(&kb).all(|((k, x), (l, y))| k == l && near(*x, *y))
}

impl Workbook {
    /// The workbook's key figures, by name.
    pub fn key_figures(&self) -> Result<Vec<KeyFigure>> {
        figures(&self.conn)
    }

    /// Pin a figure (`id` None) or change one. A query figure names a saved query (by id or
    /// name) that takes no parameters; a cell figure names a cell such as `Sheet1!B4`. The
    /// figure is computed once to check that it gives a number.
    #[allow(clippy::too_many_arguments)]
    pub fn save_key_figure(&mut self, id: Option<&str>, name: &str, source: FigureSource, query: &str, cell: &str, unit: &str, note: &str, author: &str) -> Result<KeyFigure> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            bail!(refuse("give the figure a name of 1 to 100 characters"));
        }
        if unit.chars().count() > 20 || note.chars().count() > 2_000 {
            bail!(refuse("keep the unit under 20 characters and the note under 2,000"));
        }
        let existing = self.key_figures()?;
        if existing.iter().any(|f| f.name.eq_ignore_ascii_case(name) && Some(f.id.as_str()) != id) {
            bail!(refuse(format!("there is already a key figure named {name:?}")));
        }
        match id {
            Some(i) if !existing.iter().any(|f| f.id == i) => bail!("key figure {i} not found"),
            None if existing.len() >= MAX_FIGURES => bail!(refuse(format!("a workbook pins at most {MAX_FIGURES} key figures"))),
            _ => {}
        }
        let (query, cell) = match source {
            FigureSource::Query => {
                let q = self
                    .saved_queries()?
                    .into_iter()
                    .find(|q| q.id == query.trim() || q.name.eq_ignore_ascii_case(query.trim()))
                    .ok_or_else(|| refuse(format!("there is no saved query {:?}; save the query first", query.trim())))?;
                if !q.params.is_empty() {
                    bail!(refuse("a key figure's query takes no parameters"));
                }
                (q.id, String::new())
            }
            FigureSource::Cell => {
                let at = parse_cell(cell).ok_or_else(|| refuse(format!("{:?} is not a cell such as Sheet1!B4", cell.trim())))?;
                (String::new(), format!("{}!{}{}", if at.sheet.contains([' ', '!', '\'']) { format!("'{}'", at.sheet.replace('\'', "''")) } else { at.sheet.clone() }, crate::sheets::column_name(at.column - 1), at.row))
            }
        };
        let draft = KeyFigure { id: String::new(), name: name.to_string(), source, query: query.clone(), cell: cell.clone(), unit: unit.trim().to_string(), note: note.trim().to_string(), author: author.to_string(), updated_at: 0 };
        // It must give a number now.
        let shared = self.shared.clone();
        timed(self.conn.interrupt_handle(), || figure_number(&self.db(), &|c| shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).cell_value(c), &draft)).map_err(|e| refuse(format!("the figure cannot be computed: {e}")))?;
        let new_id = match id {
            Some(i) => i.to_string(),
            None => short_id(&self.conn)?,
        };
        let now = storage::now_ms() as i64;
        let (unit, note) = (draft.unit.clone(), draft.note.clone());
        let src = if source == FigureSource::Cell { "cell" } else { "query" };
        self.mutating("save_key_figure", None, |wb| {
            wb.conn.execute_batch(DDL)?;
            if id.is_some() {
                wb.conn.execute(
                    "UPDATE _rf_key_figures SET name = ?, source = ?, query = ?, cell = ?, unit = ?, note = ?, author = ?, updated_at = ? WHERE id = ?",
                    params![name, src, query, cell, unit, note, author, now, new_id],
                )?;
            } else {
                wb.conn.execute(
                    "INSERT INTO _rf_key_figures (id, name, source, query, cell, unit, note, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![new_id, name, src, query, cell, unit, note, author, now, now],
                )?;
            }
            Ok(())
        })?;
        self.key_figures()?.into_iter().find(|f| f.id == new_id).ok_or_else(|| anyhow!("key figure {new_id} vanished"))
    }

    /// Unpin a figure; false when there is none with this id.
    pub fn delete_key_figure(&mut self, id: &str) -> Result<bool> {
        if !self.key_figures()?.iter().any(|f| f.id == id) {
            return Ok(false);
        }
        self.mutating("delete_key_figure", None, |wb| {
            wb.conn.execute("DELETE FROM _rf_key_figures WHERE id = ?", params![id])?;
            Ok(())
        })?;
        Ok(true)
    }

    /// Each figure's value now, on the writer's connection outside any transaction.
    pub(crate) fn figures_before(&self) -> Result<Vec<(KeyFigure, std::result::Result<f64, String>)>> {
        let list = self.key_figures()?;
        let shared = self.shared.clone();
        Ok(list
            .into_iter()
            .map(|f| {
                let v = timed(self.conn.interrupt_handle(), || figure_number(&self.db(), &|c| shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).cell_value(c), &f));
                (f, v)
            })
            .collect())
    }

    /// Inside a capture, after the change: each figure's value now. `healthy`: the transaction
    /// is still usable (nothing in it failed); after one figure fails, the rest are not run.
    pub(crate) fn figures_after(&mut self, before: &[(KeyFigure, std::result::Result<f64, String>)], healthy: bool) -> Vec<FigureImpact> {
        let mut ok = healthy;
        // Table cells follow the change before sheet figures are read.
        if ok && before.iter().any(|(f, b)| f.source == FigureSource::Cell && b.is_ok()) {
            if let Err(e) = self.sync_links() {
                return before.iter().map(|(f, b)| impact(f, b.clone().ok(), None, Some(format!("the sheets could not follow the change: {e:#}")))).collect();
            }
        }
        let shared = self.shared.clone();
        before
            .iter()
            .map(|(f, b)| match b {
                Err(e) => impact(f, None, None, Some(e.clone())),
                Ok(v) if !ok => impact(f, Some(*v), None, Some("not computed: an earlier query in this preview failed".into())),
                Ok(v) => match timed(self.conn.interrupt_handle(), || figure_number(&self.db(), &|c| shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).cell_value(c), f)) {
                    Ok(a) => impact(f, Some(*v), Some(a), None),
                    Err(e) => {
                        ok = false;
                        impact(f, Some(*v), None, Some(e))
                    }
                },
            })
            .collect()
    }

    /// Inside a capture: each valuation over the diff of its table. A table the change does
    /// not touch values at 0.
    pub(crate) fn eval_valuations(&self, diffs: &[DiffSource], valuations: &[Valuation], healthy: bool) -> Vec<ValuationResult> {
        let mut ok = healthy;
        valuations
            .iter()
            .map(|v| {
                let empty = ValuationResult { id: v.id.clone(), amount: None, keys: Vec::new(), keys_total: 0, error: None };
                let Some(d) = diffs.iter().find(|d| d.table.eq_ignore_ascii_case(&v.table)) else {
                    return ValuationResult { amount: Some(0.0), ..empty };
                };
                if !ok {
                    return ValuationResult { error: Some("not computed: an earlier query in this preview failed".into()), ..empty };
                }
                let sql = valuation_sql(v, &d.old, &d.new);
                let (out, fired) = with_time_limit(self.conn.interrupt_handle(), VALUATION_TIME, || run_valuation(&self.conn, v, &sql));
                match out {
                    Ok((amount, keys, keys_total)) => ValuationResult { amount, keys, keys_total, ..empty },
                    Err(e) => {
                        ok = false;
                        let error = if fired { format!("too expensive: stopped after {} seconds", VALUATION_TIME.as_secs()) } else { format!("{e:#}") };
                        ValuationResult { error: Some(error), ..empty }
                    }
                }
            })
            .collect()
    }

    /// What a partial revert of an applied changeset now would leave of each of `valuations`:
    /// its amount over the rows the revert leaves as they are (see
    /// [`Workbook::changeset_revert_plan`], same arguments). Only valuations that still give the
    /// amount stored with the changeset for the whole change are here: for any other, what was
    /// given back is not known. Writes nothing.
    pub fn valuations_left(&self, id: &str, key_columns: &[String], exclude: Option<&crate::ExcludeKeys>, valuations: &[Valuation]) -> Result<Vec<ValuationResult>> {
        let cs = self.changeset(id)?.ok_or_else(|| anyhow!("changeset {id} not found"))?;
        let Some(rev) = cs.applied_revision.filter(|_| cs.state == "applied") else { return Ok(Vec::new()) };
        self.with_rows_left(rev, key_columns, exclude, |table, before, after, keep| {
            let diff = |only: &str| [DiffSource { table: table.to_string(), old: format!("SELECT * FROM {before}{only}"), new: format!("SELECT * FROM {after}{only}") }];
            let mut out = Vec::new();
            for v in valuations.iter().filter(|v| v.table.eq_ignore_ascii_case(table)) {
                let one = std::slice::from_ref(v);
                let whole = self.eval_valuations(&diff(""), one, true).remove(0);
                if !cs.effect.valuations.iter().any(|s| s.id == v.id && same_amounts(s, &whole)) {
                    continue;
                }
                let left = self.eval_valuations(&diff(&format!(" WHERE \"_rf_id\" IN ({keep})")), one, true).remove(0);
                if left.error.is_none() && left.keys_total <= MAX_KEYS as u64 {
                    out.push(left);
                }
            }
            Ok(out)
        })
    }

    /// Recompute `figures` with each group of revisions taken back, one scratch transaction per
    /// group, always rolled back: nothing is written. Stops computing groups once `budget` has
    /// passed (later groups are marked skipped).
    pub fn figures_without(&mut self, figures: &[KeyFigure], groups: &[RevertGroup], budget: Duration) -> Result<Vec<GroupValues>> {
        let started = Instant::now();
        let mut out = Vec::with_capacity(groups.len());
        for g in groups {
            if started.elapsed() > budget {
                out.push(GroupValues { label: g.label.clone(), values: Vec::new(), reverted: Vec::new(), refused: Vec::new(), skipped: Some(format!("not computed: this view stops after {} seconds", budget.as_secs())) });
                continue;
            }
            let mut slot: Option<GroupValues> = None;
            let m = Mutation { id: None, op: "figures_without", actor: None, summary: format!("scratch: {}", g.label) };
            let ran = self.mutate(m, None, |wb| {
                let mut reverted = Vec::new();
                let mut refused = Vec::new();
                let mut usable = true;
                for &rev in &g.revisions {
                    match wb.undo_rows(rev, &format!("revision {rev} cannot be undone")) {
                        Ok(_) => reverted.push(rev),
                        Err(e) => {
                            refused.push(RevertRefusal { revision: rev, reason: format!("{e:#}") });
                            // A refusal leaves the transaction usable; an engine error does not.
                            if wb.conn.execute_batch("SELECT 1").is_err() {
                                usable = false;
                                break;
                            }
                        }
                    }
                }
                let before: Vec<(KeyFigure, std::result::Result<f64, String>)> = figures.iter().map(|f| (f.clone(), Ok(0.0))).collect();
                let impacts = if usable { wb.figures_after(&before, true) } else { wb.figures_after(&before, false) };
                let values = impacts.into_iter().map(|i| FigureValue { figure: i.figure, name: i.name, unit: i.unit, value: i.after, error: i.error }).collect();
                slot = Some(GroupValues { label: g.label.clone(), values, reverted, refused, skipped: None });
                Err(anyhow::Error::new(Scratch))
            });
            match ran {
                Err(e) if e.downcast_ref::<Scratch>().is_some() => {}
                Err(e) => return Err(e),
                Ok(_) => bail!("internal: a scratch transaction committed"),
            }
            out.push(slot.ok_or_else(|| anyhow!("the scratch transaction computed nothing"))?);
        }
        Ok(out)
    }

    /// Committed changes since `since_ms`, newest first (see [`PeriodChange`]).
    pub fn changes_since(&self, since_ms: u64, limit: usize) -> Result<Vec<PeriodChange>> {
        changes_since(&self.conn, since_ms, limit)
    }
}

fn impact(f: &KeyFigure, before: Option<f64>, after: Option<f64>, error: Option<String>) -> FigureImpact {
    FigureImpact { figure: f.id.clone(), name: f.name.clone(), unit: f.unit.clone(), before, after, error }
}

fn changes_since(conn: &Connection, since_ms: u64, limit: usize) -> Result<Vec<PeriodChange>> {
    let mut s = conn.prepare(
        "SELECT h.revision, h.op, h.actor, h.at_ms, u.table_name, u.kind, u.undoes, u.undone_by, c.id, c.state, c.proposer, c.title
         FROM _rf_history h LEFT JOIN _rf_undo u ON u.revision = h.revision LEFT JOIN _rf_changesets c ON c.applied_revision = h.revision
         WHERE h.at_ms >= ? ORDER BY h.revision DESC LIMIT ?",
    )?;
    let rows = s.query_map(params![since_ms as i64, limit as i64], |r| {
        Ok((
            r.get::<_, i64>(0)? as u64,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, i64>(3)?.max(0) as u64,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
            r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
            r.get::<_, Option<String>>(8)?,
            r.get::<_, Option<String>>(9)?,
            r.get::<_, Option<String>>(10)?,
            r.get::<_, Option<String>>(11)?,
        ))
    })?;
    let rows: Vec<_> = rows.collect::<duckdb::Result<Vec<_>>>()?;
    let first = rows.iter().map(|r| r.0).min().unwrap_or(0);
    // Read-only previews and scratch work never commit, so every entry here changed something
    // (or nothing undoable). Pairs that cancel inside the period count for nobody.
    Ok(rows
        .into_iter()
        .map(|(revision, op, actor, at_ms, table, kind, undoes, undone_by, changeset, changeset_state, proposer, title)| {
            let cancelled = undone_by.is_some() || (kind.as_deref().is_some_and(|k| k != "change") && undoes.is_some_and(|u| u >= first));
            PeriodChange { revision, op, actor, at_ms, reversible: table.is_some() && undone_by.is_none(), table, cancelled, changeset, changeset_state, proposer, title }
        })
        .collect())
}

impl Reader {
    pub fn key_figures(&self) -> Result<Vec<KeyFigure>> {
        figures(&self.conn)
    }

    /// Every figure's value now, each stopped after [`FIGURE_TIME`].
    pub fn figure_values(&self) -> Result<Vec<FigureValue>> {
        let list = figures(&self.conn)?;
        Ok(list
            .iter()
            .map(|f| {
                let v = timed(self.conn.interrupt_handle(), || figure_number(&self.db(), &|c| self.sheets().cell_value(c), f));
                FigureValue { figure: f.id.clone(), name: f.name.clone(), unit: f.unit.clone(), value: v.as_ref().ok().copied(), error: v.err() }
            })
            .collect())
    }

    /// Committed changes since `since_ms`, newest first.
    pub fn changes_since(&self, since_ms: u64, limit: usize) -> Result<Vec<PeriodChange>> {
        changes_since(&self.conn, since_ms, limit)
    }

    /// Check a valuation before it is saved: a table of the workbook, a key that is one of its
    /// stored columns, and an expression that passes the SQL policy, stays inside its
    /// parentheses and runs on the table's columns (an aggregate without a key, a row
    /// expression with one).
    pub fn check_valuation(&self, v: &Valuation) -> Result<()> {
        plain_expression(&v.expr)?;
        let tables = storage::user_tables(&self.conn)?;
        let table = tables.iter().find(|t| t.eq_ignore_ascii_case(&v.table)).cloned().ok_or_else(|| refuse(format!("there is no table named {:?}", v.table)))?;
        if let Some(k) = &v.key {
            let stored: Option<String> = self
                .conn
                .query_row(
                    "SELECT column_name FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND lower(column_name) = lower(?) AND column_name NOT LIKE '\\_rf\\_%' ESCAPE '\\'",
                    params![table, k],
                    |r| r.get(0),
                )
                .optional()?;
            if stored.is_none() {
                bail!(refuse(format!("{k:?} is not a stored column of {table:?}")));
            }
        }
        // The SQL policy, as for people's queries: one read-only SELECT, allowed functions.
        let t = ident(&table);
        crate::sqlpolicy::check_select(&self.conn, &tables, &format!("SELECT ({}) AS v FROM {t} AS old, {t} AS new", v.expr)).map_err(|e| refuse(format!("the expression is not allowed: {e:#}")))?;
        let empty = format!("SELECT * EXCLUDE (\"_rf_ord\") FROM main.{t} WHERE false");
        let sql = valuation_sql(v, &empty, &empty);
        let (out, fired) = with_time_limit(self.conn.interrupt_handle(), FIGURE_TIME, || run_valuation(&self.conn, v, &sql));
        match out {
            Ok(_) => Ok(()),
            Err(_) if fired => bail!(refuse("the expression takes too long on an empty change")),
            Err(e) => bail!(refuse(format!("the expression does not run on {table:?}: {e:#}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_parse() {
        let c = parse_cell("Sheet1!B4").unwrap();
        assert_eq!((c.sheet.as_str(), c.row, c.column), ("Sheet1", 4, 2));
        let c = parse_cell("'My sheet'!$AA$10").unwrap();
        assert_eq!((c.sheet.as_str(), c.row, c.column), ("My sheet", 10, 27));
        assert!(parse_cell("B4").is_none());
        assert!(parse_cell("Sheet1!4").is_none());
    }

    #[test]
    fn expressions_stay_in_their_parentheses() {
        assert!(plain_expression("sum((new.qty - old.qty) * new.unit_cost)").is_ok());
        assert!(plain_expression("sum(x)) AS v FROM t").is_err());
        assert!(plain_expression("sum(x); DROP TABLE t").is_err());
        assert!(plain_expression("sum(x) -- note").is_err());
        assert!(plain_expression("sum(x /* c */)").is_err());
        assert!(plain_expression("sum((x)").is_err());
        assert!(plain_expression("max(abs(new.price / old.price - 1))").is_ok());
    }
}
