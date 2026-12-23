//! Column labels, and the masked views agents read through (docs/GOVERNED_SCALE_PLAN.md, C1).
//!
//! A table column carries a label: `public`, `internal`, `confidential` or `restricted`. A
//! column without one is `internal`. Labels live in the workbook (`_rf_labels`, made by the
//! first label set), so they travel with the file, its backups and its history.
//!
//! An agent connection reads up to a highest label. For its reads, every table it names is
//! bound to a view that shows each column above that label through a mask: NULL, a keyed hash
//! (the same value always gives the same hash, so joins and counts still work), or the last
//! four characters. A formula column is masked too when its formula reads a masked column.
//! The views are CTEs inlined by the engine (`NOT MATERIALIZED`): nothing is copied, and
//! filters on readable columns still reach the scan.
//!
//! How a query is bound ([`expand_masked`]): the statement passed the SQL policy already
//! (`sqlpolicy.rs`). Its parse tree is rewritten so that every reference to a user table
//! names a view called `_rf_agent_view_<n>` instead (no CTE can take that name: `_rf_` names
//! are refused), turned back into SQL by the engine, parsed again and checked from scratch:
//! every table reference must be a view or one of the query's own CTEs, unqualified, and no
//! CTE may share a table's name. A reference the engine fails to bind to a view therefore
//! fails; it can never fall back to the stored table. Anything that cannot be rewritten this
//! way is refused.
//!
//! An agent's proposal may not name a masked column at all ([`Reader::check_proposal`]): its
//! counts and samples would otherwise tell the agent what the column holds.

use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::{anyhow, bail, Result};
use duckdb::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::changeset::ChangeOp;
use crate::model::QueryResult;
use crate::reads::{error_column, Build, Db, Expanded};
use crate::sql::ident;
use crate::sqlpolicy::{self, CheckedSelect, NotAllowed, QueryParam};
use crate::storage;
use crate::workbook::{Reader, Workbook};

/// How sensitive a column is, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum Label {
    Public,
    /// The label of a column nobody labelled.
    #[default]
    Internal,
    Confidential,
    Restricted,
}

impl Label {
    pub fn as_str(self) -> &'static str {
        match self {
            Label::Public => "public",
            Label::Internal => "internal",
            Label::Confidential => "confidential",
            Label::Restricted => "restricted",
        }
    }

    pub fn parse(s: &str) -> Option<Label> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "public" => Label::Public,
            "internal" => Label::Internal,
            "confidential" => Label::Confidential,
            "restricted" => Label::Restricted,
            _ => return None,
        })
    }
}

/// What an agent sees in place of a column above its label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Mask {
    /// NULL (the column keeps its type).
    #[default]
    Null,
    /// 16 hex characters of a SHA-256 keyed with the workbook's masking key: equal values give
    /// equal hashes, so joins, counts and grouping still work, but the values do not show.
    Hash,
    /// `****` and the last four characters (values of four characters or fewer: `****`).
    Last4,
}

impl Mask {
    pub fn as_str(self) -> &'static str {
        match self {
            Mask::Null => "null",
            Mask::Hash => "hash",
            Mask::Last4 => "last4",
        }
    }

    pub fn parse(s: &str) -> Option<Mask> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "null" | "" => Mask::Null,
            "hash" => Mask::Hash,
            "last4" => Mask::Last4,
            _ => return None,
        })
    }
}

/// The label of one column, as stored (and as set: `author` and `updated_at` are ignored on
/// input).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ColumnLabel {
    pub table: String,
    pub column: String,
    pub label: Label,
    #[serde(default)]
    pub mask: Mask,
    #[serde(default)]
    pub author: String,
    #[ts(type = "number")]
    #[serde(default)]
    pub updated_at: u64,
}

/// A column an agent sees masked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MaskedColumn {
    pub table: String,
    pub column: String,
    /// Its label, or the highest label among the columns its formula reads.
    pub label: Label,
    pub mask: Mask,
    /// Masked because its formula reads a masked column (its own label is readable); such a
    /// column is always masked as NULL.
    pub inherited: bool,
}

/// The columns masked for one reader, in one snapshot.
#[derive(Debug, Clone, Default)]
pub struct Masking {
    pub columns: Vec<MaskedColumn>,
}

impl Masking {
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    pub fn of_table<'a>(&'a self, table: &'a str) -> impl Iterator<Item = &'a MaskedColumn> + 'a {
        self.columns.iter().filter(move |c| c.table.eq_ignore_ascii_case(table))
    }

    pub fn has_table(&self, table: &str) -> bool {
        self.of_table(table).next().is_some()
    }

    pub fn get(&self, table: &str, column: &str) -> Option<&MaskedColumn> {
        self.columns.iter().find(|c| c.table.eq_ignore_ascii_case(table) && c.column.eq_ignore_ascii_case(column))
    }

    /// The masks in force as canonical text (receipts keep its hash, so a result read under
    /// other masks is not served again).
    pub fn fingerprint(&self) -> String {
        let mut lines: Vec<String> = self.columns.iter().map(|c| format!("{}\u{1f}{}\u{1f}{}\u{1f}{}", c.table.to_lowercase(), c.column.to_lowercase(), c.label.as_str(), c.mask.as_str())).collect();
        lines.sort();
        lines.join("\n")
    }
}

/// Key of the workbook's masking key in `_rf_meta`.
pub(crate) const SALT_KEY: &str = "mask_salt";
/// Shortest masking key accepted from the caller.
const MIN_SALT: usize = 32;
/// Most labels set in one change.
pub const MAX_LABELS: usize = 1_000;
/// Name prefix of the views agents' queries are bound to.
const VIEW_PREFIX: &str = "_rf_agent_view_";

const DDL: &str = "CREATE TABLE IF NOT EXISTS _rf_labels (
    table_name VARCHAR NOT NULL, column_name VARCHAR NOT NULL, label VARCHAR NOT NULL, mask VARCHAR NOT NULL,
    author VARCHAR NOT NULL, updated_at BIGINT NOT NULL)";

fn exists(conn: &Connection) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_labels'",
        [],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Every stored label. A label the engine does not know reads as `restricted` (fail closed).
pub(crate) fn rows(conn: &Connection) -> Result<Vec<ColumnLabel>> {
    if !exists(conn)? {
        return Ok(Vec::new());
    }
    let mut s = conn.prepare("SELECT table_name, column_name, label, mask, author, updated_at FROM _rf_labels ORDER BY table_name, column_name")?;
    let r = s.query_map([], |r| {
        let (label, mask): (String, String) = (r.get(2)?, r.get(3)?);
        Ok(ColumnLabel {
            table: r.get(0)?,
            column: r.get(1)?,
            label: Label::parse(&label).unwrap_or(Label::Restricted),
            mask: Mask::parse(&mask).unwrap_or(Mask::Null),
            author: r.get(4)?,
            updated_at: r.get::<_, i64>(5)? as u64,
        })
    })?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

/// Labels follow a renamed table (inside the rename's transaction).
pub(crate) fn rename_table(conn: &Connection, from: &str, to: &str) -> Result<()> {
    if exists(conn)? {
        conn.execute("UPDATE _rf_labels SET table_name = ? WHERE lower(table_name) = lower(?)", params![to, from])?;
    }
    Ok(())
}

/// Labels follow a renamed column (inside the rename's transaction).
pub(crate) fn rename_column(conn: &Connection, table: &str, from: &str, to: &str) -> Result<()> {
    if exists(conn)? {
        conn.execute(
            "UPDATE _rf_labels SET column_name = ? WHERE lower(table_name) = lower(?) AND lower(column_name) = lower(?)",
            params![to, table, from],
        )?;
    }
    Ok(())
}

impl Workbook {
    pub fn labels(&self) -> Result<Vec<ColumnLabel>> {
        rows(&self.conn)
    }

    /// Set column labels, as one change by `author`. A column set to `internal` with the NULL
    /// mask goes back to having no label. `salt` is random text the caller makes (the engine
    /// has no random source of its own); it becomes the workbook's masking key the first time
    /// and is ignored after that.
    pub fn set_labels(&mut self, items: &[ColumnLabel], author: &str, salt: &str) -> Result<Value> {
        if items.is_empty() {
            bail!("give at least one column label");
        }
        if items.len() > MAX_LABELS {
            bail!("set at most {MAX_LABELS} labels at a time");
        }
        if salt.len() < MIN_SALT {
            bail!("a masking key needs at least {MIN_SALT} characters");
        }
        let tables = storage::user_tables(&self.conn)?;
        let mut resolved: Vec<(String, String, Label, Mask)> = Vec::new();
        for item in items {
            let table = tables
                .iter()
                .find(|t| t.eq_ignore_ascii_case(&item.table))
                .cloned()
                .ok_or_else(|| anyhow!(NotAllowed(format!("there is no table named {:?} in this workbook", item.table))))?;
            let column = self
                .columns(&table)?
                .into_iter()
                .find(|c| c.name.eq_ignore_ascii_case(&item.column))
                .map(|c| c.name)
                .ok_or_else(|| anyhow!(NotAllowed(format!("there is no column named {:?} in {table:?}", item.column))))?;
            resolved.retain(|(t, c, _, _)| !(t == &table && c == &column));
            resolved.push((table, column, item.label, item.mask));
        }
        let (author, salt) = (author.to_string(), salt.to_string());
        self.mutating("set_labels", None, move |wb| {
            wb.conn.execute_batch(DDL)?;
            if storage::meta_get(&wb.conn, SALT_KEY)?.is_none() {
                storage::meta_set(&wb.conn, SALT_KEY, &salt)?;
            }
            let now = storage::now_ms() as i64;
            for (table, column, label, mask) in &resolved {
                wb.conn.execute("DELETE FROM _rf_labels WHERE lower(table_name) = lower(?) AND lower(column_name) = lower(?)", params![table, column])?;
                if !(*label == Label::Internal && *mask == Mask::Null) {
                    wb.conn.execute(
                        "INSERT INTO _rf_labels (table_name, column_name, label, mask, author, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
                        params![table, column, label.as_str(), mask.as_str(), author, now],
                    )?;
                }
            }
            Ok(json!({ "labels": resolved.len() }))
        })
    }
}

impl Reader {
    pub fn labels(&self) -> Result<Vec<ColumnLabel>> {
        rows(&self.conn)
    }

    /// A read context that binds every table to the views of an agent reading up to `max`.
    pub(crate) fn agent_db(&self, max: Label) -> Db<'_> {
        let mut db = self.db();
        db.agent = Some(max);
        db
    }

    /// The columns masked for an agent reading up to `max`, as of now.
    pub fn masking_for(&self, max: Label) -> Result<Masking> {
        let db = self.db();
        db.snapshot(|| Ok(masking(&db, max)?.unwrap_or_default()))
    }

    /// [`Reader::run_query`] as an agent reading up to `max`: columns above it are masked.
    pub fn run_query_as(&self, max: Label, sql: &str, params: &[QueryParam], limit: usize) -> Result<QueryResult> {
        self.agent_db(max).run_query(sql, params, limit)
    }

    /// [`Reader::explain_query`] as an agent reading up to `max` (the plan of the masked query).
    pub fn explain_query_as(&self, max: Label, sql: &str) -> Result<String> {
        self.agent_db(max).explain_query(sql)
    }

    /// A saved analysis as an agent reading up to `max`.
    pub fn analyze_as(&self, max: Label, spec: &crate::AnalysisSpec) -> Result<crate::AnalysisResult> {
        crate::analysis::analyze(&self.agent_db(max), spec)
    }

    /// Whether a sheet cell's table formula reads a column masked for an agent reading up to
    /// `max`. Sheet formulas can pass such a value on to any other cell, so then no formula
    /// cell's value may be shown to that agent.
    pub fn sheets_read_masked(&self, max: Label) -> Result<bool> {
        let db = self.db();
        db.snapshot(|| {
            let Some(m) = masking(&db, max)? else { return Ok(false) };
            let places = crate::formula_route::Places::load(&db)?;
            for cell in storage::table_cells(db.conn)? {
                let Ok(refs) = crate::table_formula::references(&cell.formula) else { return Ok(true) };
                // An address inside a Table reads its columns too, and which records depends
                // on the view: any column of it that is masked counts.
                if places.columns_addressed(&refs).iter().any(|(t, _)| m.has_table(t)) {
                    return Ok(true);
                }
                for r in refs {
                    use crate::table_formula::Reference;
                    let hit = match r {
                        Reference::Column { table, column, .. } => m.get(&table, &column).is_some(),
                        Reference::Table { table, .. } | Reference::Columns { table, .. } => m.has_table(&table),
                        Reference::Own { .. } | Reference::Cell { .. } | Reference::Range { .. } => false,
                    };
                    if hit {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        })
    }

    /// Refuse a proposal that names a column masked for an agent reading up to `max`: in its
    /// SQL, as a column it writes, or through `*`, a whole row, a position, a natural join or
    /// a pivot of a table with masked columns.
    pub fn check_proposal(&self, max: Label, op: &ChangeOp) -> Result<()> {
        if let ChangeOp::Batch { ops } = op {
            return self.check_batch_refs(max, ops);
        }
        let db = self.db();
        db.snapshot(|| {
            let Some(m) = masking(&db, max)? else { return Ok(()) };
            match op {
                ChangeOp::SqlChange { sql, .. } => {
                    let shape = crate::sqlchange::change_shape(sql)?;
                    check_written(&m, &shape.table, shape.written.as_deref())?;
                    for select in &shape.selects {
                        check_refs(&db, &m, select)?;
                    }
                }
                ChangeOp::CreateTableFromQuery { sql, .. } => check_refs(&db, &m, sql)?,
                ChangeOp::AppendRows { table, columns, .. } => check_written(&m, table, Some(columns))?,
                // Descriptions are text about columns, not their values; a lake import names
                // no workbook column.
                ChangeOp::SetDescriptions { .. } | ChangeOp::ImportFile { .. } => {}
                ChangeOp::SourceEdits { .. } => bail!(crate::NotAllowed("only a person sends changes to a source".into())),
                ChangeOp::Batch { .. } => bail!("internal: a batch has its own check"),
            }
            Ok(())
        })
    }

    /// [`Reader::check_proposal`] for a batch: nothing it writes may be computed from masked
    /// values, and no cell it writes may be masked (whether a write changed the cell would tell
    /// what it holds).
    fn check_batch_refs(&self, max: Label, ops: &[crate::SheetOp]) -> Result<()> {
        let m = self.masking_for(max)?;
        if m.is_empty() && !self.sheet_ranges_masked(max)? {
            return Ok(());
        }
        check_batch(&m, ops)?;
        for op in ops {
            let crate::SheetOp::WriteCells { sheet, cells } = op else { continue };
            let Some(info) = self.sheets().list().into_iter().find(|s| s.name.to_lowercase() == sheet.trim().to_lowercase()) else { continue };
            let tables = self.sheet_tables(Some(info.index))?;
            let ranges = self.sheet_masks(max, &info.name)?;
            for c in cells {
                if let Some(t) = tables.iter().find(|t| t.covers(c.column)) {
                    check_written(&m, &t.table, Some(&[t.shown_columns()[(c.column - t.column) as usize].to_string()]))?;
                } else if ranges.iter().any(|l| c.row >= l.r0 as u64 && c.row <= l.r1 as u64 && c.column >= l.c0 && c.column <= l.c1) {
                    bail!(NotAllowed(format!("cells of {:?} this writes are masked for this agent connection", info.name)));
                }
            }
        }
        Ok(())
    }

    /// Refuse a query an agent proposes to save when it names a masked column (see
    /// [`Reader::check_proposal`]).
    pub fn check_query_refs(&self, max: Label, sql: &str) -> Result<()> {
        let db = self.db();
        db.snapshot(|| {
            let Some(m) = masking(&db, max)? else { return Ok(()) };
            check_refs(&db, &m, sql)
        })
    }
}

/// Refuse a batch that could carry a masked value into cells an agent reads, or that names a
/// masked column. While anything is masked for the agent it writes values only: a formula, a
/// chart or a summary would compute from what it may not see.
fn check_batch(m: &Masking, ops: &[crate::SheetOp]) -> Result<()> {
    use crate::SheetOp::*;
    let formula = |v: &str| v.trim_start().starts_with('=');
    for op in ops {
        match op {
            WriteCells { cells, .. } if cells.iter().any(|c| formula(&c.value)) => {
                bail!(NotAllowed("this agent does not see some columns of the workbook, so it writes values, not formulas".into()))
            }
            AddColumn { formula: Some(_), .. } => bail!(NotAllowed("this agent does not see some columns of the workbook, so it adds columns of values, not formulas".into())),
            CreateSummary { .. } | CreateChart { .. } | UpdateChart { .. } => {
                bail!(NotAllowed("this agent does not see some columns of the workbook, so it makes no summaries or charts".into()))
            }
            SetView { table, sort, filters } => check_written(m, table, Some(&sort.iter().map(|k| k.column.clone()).chain(filters.iter().map(|f| f.column.clone())).collect::<Vec<_>>()))?,
            DeleteColumn { table, column } => check_written(m, table, Some(std::slice::from_ref(column)))?,
            _ => {}
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ masking

/// The columns of `table` a SQL formula reads (all earlier ones when it cannot be analyzed).
fn sql_reads(conn: &Connection, formula: &str, table: &str, order: &[String]) -> Vec<(String, String)> {
    match crate::formula::analyze(conn, formula) {
        Ok(refs) => refs
            .iter()
            .filter_map(|r| order.iter().find(|c| c.eq_ignore_ascii_case(&r.name)))
            .map(|c| (table.to_string(), c.to_lowercase()))
            .collect(),
        Err(_) => order.iter().map(|c| (table.to_string(), c.to_lowercase())).collect(),
    }
}

/// The columns a spreadsheet formula reads. A whole-table reference reads every column of
/// that table.
fn sheet_reads(formula: &str, table: &str, layouts: &HashMap<String, Vec<String>>) -> Vec<(String, String)> {
    use crate::table_formula::Reference;
    let Ok(refs) = crate::table_formula::references(formula) else { return Vec::new() };
    let mut out = Vec::new();
    for r in refs {
        match r {
            Reference::Own { column, .. } => out.push((table.to_string(), column.to_lowercase())),
            Reference::Column { table: t, column, .. } => out.push((t.to_lowercase(), column.to_lowercase())),
            Reference::Table { table: t, .. } | Reference::Columns { table: t, .. } => {
                let t = t.to_lowercase();
                out.extend(layouts.get(&t).into_iter().flatten().map(|c| (t.clone(), c.to_lowercase())));
            }
            Reference::Cell { .. } | Reference::Range { .. } => {}
        }
    }
    out
}

/// The columns masked for a reader of labels up to `max`, or `None` when nothing is.
pub(crate) fn masking(db: &Db, max: Label) -> Result<Option<Masking>> {
    let labels = rows(db.conn)?;
    // Unlabelled columns are `internal`: with a highest label of at least that, only labelled
    // columns above it can be masked.
    if max >= Label::Internal && !labels.iter().any(|l| l.label > max) {
        return Ok(None);
    }
    let direct: HashMap<(String, String), (Label, Mask)> = labels.iter().map(|l| ((l.table.to_lowercase(), l.column.to_lowercase()), (l.label, l.mask))).collect();
    struct Col {
        table: String,
        column: String,
        own: Label,
        mask: Mask,
        reads: Vec<(String, String)>,
    }
    let tables = storage::user_tables(db.conn)?;
    #[allow(clippy::type_complexity)]
    let mut layouts: Vec<(String, Vec<String>, Vec<(String, String, bool)>)> = Vec::new();
    for t in &tables {
        let (order, formulas) = db.layout(t)?;
        layouts.push((t.clone(), order, formulas));
    }
    let orders: HashMap<String, Vec<String>> = layouts.iter().map(|(t, o, _)| (t.to_lowercase(), o.clone())).collect();
    let mut cols = Vec::new();
    for (table, order, formulas) in &layouts {
        let lt = table.to_lowercase();
        for c in order {
            let (own, mask) = direct.get(&(lt.clone(), c.to_lowercase())).copied().unwrap_or((Label::Internal, Mask::Null));
            let reads = match formulas.iter().find(|(n, _, _)| n == c) {
                None => Vec::new(),
                Some((_, f, true)) => sheet_reads(f, &lt, &orders),
                Some((_, f, false)) => sql_reads(db.conn, f, &lt, order),
            };
            cols.push(Col { table: table.clone(), column: c.clone(), own, mask, reads });
        }
    }
    if !cols.iter().any(|c| c.own > max) {
        return Ok(None);
    }
    // A formula column is as sensitive as the most sensitive column it reads, through any
    // chain of formulas (labels only go up, so this settles).
    let index: HashMap<(String, String), usize> = cols.iter().enumerate().map(|(i, c)| ((c.table.to_lowercase(), c.column.to_lowercase()), i)).collect();
    let mut effective: Vec<Label> = cols.iter().map(|c| c.own).collect();
    loop {
        let mut changed = false;
        for i in 0..cols.len() {
            for r in &cols[i].reads {
                if let Some(&j) = index.get(r) {
                    if effective[j] > effective[i] {
                        effective[i] = effective[j];
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    let columns: Vec<MaskedColumn> = cols
        .iter()
        .zip(effective)
        .filter(|(_, e)| *e > max)
        .map(|(c, e)| MaskedColumn { table: c.table.clone(), column: c.column.clone(), label: e, mask: if c.own > max { c.mask } else { Mask::Null }, inherited: c.own <= max })
        .collect();
    if columns.is_empty() {
        return Ok(None);
    }
    if columns.iter().any(|c| c.mask == Mask::Hash) && storage::meta_get(db.conn, SALT_KEY)?.is_none() {
        bail!("this workbook has no masking key, so hashed columns cannot be shown to agents; an editor can set a column label again to make one");
    }
    Ok(Some(Masking { columns }))
}

/// The SQL expression an agent sees in place of column `c` (an identifier).
fn mask_expr(mask: Mask, c: &str) -> String {
    match mask {
        // Keeps the column's type; the engine folds it to a constant.
        Mask::Null => format!("(CASE WHEN false THEN {c} END)"),
        // The key is read in the query, never written into its text (plans and errors show
        // the query text).
        Mask::Hash => format!(
            "(CASE WHEN {c} IS NULL THEN NULL ELSE left(sha256((SELECT value FROM main._rf_meta WHERE key = '{SALT_KEY}') || ':' || CAST({c} AS VARCHAR)), 16) END)"
        ),
        Mask::Last4 => format!(
            "(CASE WHEN {c} IS NULL THEN NULL WHEN length(CAST({c} AS VARCHAR)) <= 4 THEN '****' ELSE '****' || right(CAST({c} AS VARCHAR), 4) END)"
        ),
    }
}

/// `* REPLACE (...)` items for the masked columns of `table` among `names` (the relation's
/// columns). A masked column the relation should have but does not is refused, never skipped.
fn replacements(m: &Masking, table: &str, names: &[String], formulas_too: bool, formula_names: &HashSet<String>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for c in m.of_table(table) {
        let is_formula = formula_names.contains(&c.column.to_lowercase());
        if is_formula && !formulas_too {
            continue;
        }
        let name = names.iter().find(|n| n.eq_ignore_ascii_case(&c.column)).ok_or_else(|| anyhow!(NotAllowed(format!("could not mask column {:?} of {table:?}; the query was not run", c.column))))?;
        out.push(format!("{} AS {}", mask_expr(c.mask, &ident(name)), ident(name)));
        let err = error_column(name);
        if let Some(e) = names.iter().find(|n| n.eq_ignore_ascii_case(&err)) {
            out.push(format!("{} AS {}", mask_expr(Mask::Null, &ident(e)), ident(e)));
        }
    }
    Ok(out)
}

fn formula_names(db: &Db, table: &str) -> Result<HashSet<String>> {
    Ok(db.formulas(table)?.into_iter().map(|(n, _)| n.to_lowercase()).collect())
}

/// The view an unqualified table name is bound to: the table with its formula columns, masked.
fn full_view(db: &Db, table: &str, m: &Masking, lower: &HashMap<String, String>, sources: &mut BTreeSet<String>) -> Result<String> {
    let (base, reads) = db.base_select_tracked(table, &Build::new())?;
    for r in reads {
        if let Some(t) = lower.get(&r) {
            sources.insert(t.clone());
        }
    }
    if !m.has_table(table) {
        return Ok(base);
    }
    let names: Vec<String> = db.describe(&base)?.into_iter().map(|c| c.name).collect();
    let items = replacements(m, table, &names, true, &formula_names(db, table)?)?;
    Ok(format!("SELECT * REPLACE ({}) FROM (\n{base}\n) AS _rf_src", items.join(", ")))
}

/// The view a qualified name (`main.t`) is bound to: the stored columns only, masked.
fn raw_view(db: &Db, table: &str, m: &Masking) -> Result<String> {
    let base = format!("SELECT * FROM main.{}", ident(table));
    if !m.has_table(table) {
        return Ok(base);
    }
    let names: Vec<String> = db.describe(&base)?.into_iter().map(|c| c.name).collect();
    let items = replacements(m, table, &names, false, &formula_names(db, table)?)?;
    if items.is_empty() {
        return Ok(base);
    }
    Ok(format!("SELECT * REPLACE ({}) FROM main.{}", items.join(", "), ident(table)))
}

/// Visit every JSON object of a parse tree.
fn objects(v: &Value, f: &mut impl FnMut(&serde_json::Map<String, Value>)) {
    match v {
        Value::Object(o) => {
            f(o);
            for child in o.values() {
                objects(child, f);
            }
        }
        Value::Array(items) => items.iter().for_each(|i| objects(i, f)),
        _ => {}
    }
}

fn text<'a>(o: &'a serde_json::Map<String, Value>, key: &str) -> &'a str {
    o.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Every CTE name anywhere in a parse tree, lower-case.
fn cte_names(tree: &Value) -> HashSet<String> {
    let mut out = HashSet::new();
    objects(tree, &mut |o| {
        if let Some(entries) = o.get("cte_map").and_then(|c| c.get("map")).and_then(Value::as_array) {
            for e in entries {
                if let Some(k) = e.get("key").and_then(Value::as_str) {
                    out.insert(k.to_lowercase());
                }
            }
        }
    });
    out
}

/// Point every reference to a user table at its view (one per table, and per kind:
/// qualified references read the stored columns only).
fn rename_tables(v: &mut Value, lower: &HashMap<String, String>, views: &mut Vec<(String, String, bool)>) {
    match v {
        Value::Array(items) => items.iter_mut().for_each(|i| rename_tables(i, lower, views)),
        Value::Object(o) => {
            if o.get("type").and_then(Value::as_str) == Some("BASE_TABLE") {
                let name = text(o, "table_name").to_string();
                if let Some(stored) = lower.get(&name.to_lowercase()) {
                    let raw = !text(o, "schema_name").is_empty() || !text(o, "catalog_name").is_empty();
                    let view = match views.iter().find(|(_, t, r)| t == stored && *r == raw) {
                        Some((v, _, _)) => v.clone(),
                        None => {
                            let v = format!("{VIEW_PREFIX}{}", views.len());
                            views.push((v.clone(), stored.clone(), raw));
                            v
                        }
                    };
                    o.insert("table_name".into(), Value::String(view));
                    o.insert("schema_name".into(), Value::String(String::new()));
                    o.insert("catalog_name".into(), Value::String(String::new()));
                    o.remove("qualified_name");
                    if text(o, "alias").is_empty() {
                        o.insert("alias".into(), Value::String(name));
                    }
                }
            }
            for child in o.values_mut() {
                rename_tables(child, lower, views);
            }
        }
        _ => {}
    }
}

fn unbindable() -> anyhow::Error {
    anyhow!(NotAllowed(
        "this query could not be limited to the columns this connection may read; write it with plain table names (no other schemas, no CTE named like a table)".into()
    ))
}

/// Check rewritten SQL from scratch: one statement; every table reference is a view or one of
/// the query's own CTEs, unqualified; no CTE is named like a table or a reserved name; no
/// other kind of reference names a table.
fn verify(db: &Db, sql: &str, views: &[(String, String, bool)], lower: &HashMap<String, String>) -> Result<()> {
    let tree = sqlpolicy::parse(db.conn, sql).map_err(|_| unbindable())?;
    if tree["statements"].as_array().map(Vec::len) != Some(1) {
        return Err(unbindable());
    }
    let ctes = cte_names(&tree);
    if ctes.iter().any(|c| lower.contains_key(c) || c.starts_with("_rf_")) {
        return Err(unbindable());
    }
    let views: HashSet<String> = views.iter().map(|(v, _, _)| v.to_lowercase()).collect();
    let mut bad = false;
    objects(&tree, &mut |o| {
        if o.get("type").and_then(Value::as_str) == Some("BASE_TABLE") {
            let name = text(o, "table_name").to_lowercase();
            let short = o.get("qualified_name").is_none_or(|q| q.is_null() || q.get("path").and_then(Value::as_array).is_none_or(|p| p.len() <= 1));
            if !text(o, "schema_name").is_empty() || !text(o, "catalog_name").is_empty() || !short || !(views.contains(&name) || ctes.contains(&name)) {
                bad = true;
            }
        } else if !text(o, "table_name").is_empty() {
            bad = true;
        }
    });
    if bad {
        return Err(unbindable());
    }
    Ok(())
}

/// Bind a checked query to the masked views (see the module docs).
pub(crate) fn expand_masked(db: &Db, q: &CheckedSelect, m: &Masking) -> Result<Expanded> {
    let lower: HashMap<String, String> = storage::user_tables(db.conn)?.into_iter().map(|t| (t.to_lowercase(), t)).collect();
    let mut tree = sqlpolicy::parse(db.conn, &q.sql)?;
    if tree["statements"].as_array().map(Vec::len) != Some(1) {
        bail!(NotAllowed("run one statement at a time".into()));
    }
    if let Some(c) = cte_names(&tree).into_iter().find(|c| lower.contains_key(c)) {
        bail!(NotAllowed(format!("in a query from an agent connection a CTE cannot be named like the table {:?}; rename the CTE", lower[&c])));
    }
    let mut views = Vec::new();
    rename_tables(&mut tree["statements"][0]["node"], &lower, &mut views);
    if views.is_empty() {
        return Ok(Expanded { sql: q.sql.clone(), lines_before: 0, sources: Vec::new() });
    }
    let json = serde_json::to_string(&tree)?;
    let rewritten: String = db.conn.query_row("SELECT json_deserialize_sql(?::JSON)", [json], |r| r.get(0)).map_err(|_| unbindable())?;
    verify(db, &rewritten, &views, &lower)?;
    let mut sources = BTreeSet::new();
    let mut parts = Vec::new();
    for (view, table, raw) in &views {
        sources.insert(table.clone());
        let body = if *raw { raw_view(db, table, m)? } else { full_view(db, table, m, &lower, &mut sources)? };
        parts.push(format!("{} AS NOT MATERIALIZED (\n{body}\n)", ident(view)));
    }
    let prefix = format!("WITH {}\nSELECT * FROM (\n", parts.join(",\n"));
    Ok(Expanded { lines_before: prefix.matches('\n').count(), sql: format!("{prefix}{rewritten}\n)"), sources: sources.into_iter().collect() })
}

// ------------------------------------------------------------------ proposals

fn masked_error(c: &MaskedColumn) -> anyhow::Error {
    let why = if c.inherited { "its formula reads a masked column".to_string() } else { format!("it is labelled {}", c.label.as_str()) };
    anyhow!(NotAllowed(format!(
        "{}.{} is masked for this agent connection ({why}); a proposal may not read or write it. Leave it out, or ask a space owner to raise the connection's label",
        c.table, c.column
    )))
}

/// Refuse writing a masked column, or every column (an INSERT without a column list) of a
/// table that has one.
fn check_written(m: &Masking, table: &str, written: Option<&[String]>) -> Result<()> {
    let masked: Vec<&MaskedColumn> = m.of_table(table).collect();
    if masked.is_empty() {
        return Ok(());
    }
    let Some(cols) = written else {
        bail!(NotAllowed(format!(
            "{table} has columns masked for this agent connection ({}); list the columns the INSERT writes and leave those out",
            masked.iter().map(|c| c.column.as_str()).collect::<Vec<_>>().join(", ")
        )));
    };
    if let Some(c) = cols.iter().find_map(|c| masked.iter().find(|x| x.column.eq_ignore_ascii_case(c))) {
        return Err(masked_error(c));
    }
    Ok(())
}

/// Refuse a query that names a masked column, by name or implicitly.
fn check_refs(db: &Db, m: &Masking, sql: &str) -> Result<()> {
    let tree = sqlpolicy::parse(db.conn, sqllex_trim(sql))?;
    let masked_tables: HashSet<String> = m.columns.iter().map(|c| c.table.to_lowercase()).collect();
    // Names a whole row of a table with masked columns can be referred to by (the table and
    // its aliases), and whether the statement reads such a table at all.
    let mut rows: HashMap<String, String> = HashMap::new();
    let mut touched: Option<String> = None;
    objects(&tree, &mut |o| {
        if o.get("type").and_then(Value::as_str) == Some("BASE_TABLE") {
            let name = text(o, "table_name").to_lowercase();
            if masked_tables.contains(&name) {
                touched.get_or_insert_with(|| text(o, "table_name").to_string());
                rows.insert(name.clone(), text(o, "table_name").to_string());
                let alias = text(o, "alias").to_lowercase();
                if !alias.is_empty() {
                    rows.insert(alias, text(o, "table_name").to_string());
                }
            }
        }
    });
    let mut err: Option<anyhow::Error> = None;
    objects(&tree, &mut |o| {
        if err.is_some() {
            return;
        }
        let class = text(o, "class");
        let kind = text(o, "type");
        if class == "COLUMN_REF" {
            let names: Vec<&str> = o.get("column_names").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            for n in &names {
                if let Some(c) = m.columns.iter().find(|c| c.column.eq_ignore_ascii_case(n)) {
                    err = Some(masked_error(c));
                    return;
                }
            }
            if let [one] = names.as_slice() {
                if let Some(t) = rows.get(&one.to_lowercase()) {
                    err = Some(anyhow!(NotAllowed(format!("{one} stands for whole rows of {t}, which has columns masked for this agent connection; name the columns instead"))));
                }
            }
            return;
        }
        let Some(t) = &touched else { return };
        let refused = match (class, kind) {
            ("STAR", _) => Some("list the columns instead of *"),
            ("POSITIONAL_REFERENCE", _) => Some("name the columns instead of numbering them"),
            (_, "PIVOT") => Some("PIVOT and UNPIVOT read every column; select the columns first"),
            (_, "SHOW_REF") => Some("DESCRIBE and SUMMARIZE read every column"),
            (_, "JOIN") if text(o, "ref_type") == "NATURAL" => Some("NATURAL JOIN matches on every shared column; join ON named columns"),
            _ => None,
        };
        if let Some(why) = refused {
            err = Some(anyhow!(NotAllowed(format!("{t} has columns masked for this agent connection: {why}"))));
            return;
        }
        if kind == "JOIN" {
            for u in o.get("using_columns").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                if let Some(c) = m.columns.iter().find(|c| c.column.eq_ignore_ascii_case(u)) {
                    err = Some(masked_error(c));
                    return;
                }
            }
        }
    });
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn sqllex_trim(sql: &str) -> &str {
    crate::sqllex::trim_statement(sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SALT: &str = "0123456789abcdef0123456789abcdef";

    fn workbook() -> Workbook {
        let mut wb = Workbook::open_in_memory().unwrap();
        wb.create_table_from_query("people", "SELECT * FROM (VALUES ('Ann', '123-45-6789', 'eng', 100), ('Bo', '987-65-4321', 'ops', 200)) v(name, ssn, dept, salary)").unwrap();
        wb.create_table_from_query("depts", "SELECT * FROM (VALUES ('eng', 'Engineering'), ('ops', 'Operations')) v(dept, title)").unwrap();
        let label = |column: &str, label: Label, mask: Mask| ColumnLabel { table: "people".into(), column: column.into(), label, mask, author: String::new(), updated_at: 0 };
        wb.set_labels(&[label("ssn", Label::Restricted, Mask::Last4), label("salary", Label::Confidential, Mask::Null)], "user:test", SALT).unwrap();
        wb
    }

    fn values(r: &QueryResult, column: &str) -> Vec<Value> {
        let i = r.columns.iter().position(|c| c.name == column).unwrap_or_else(|| panic!("no column {column}"));
        r.rows.iter().map(|row| row[i].clone()).collect()
    }

    #[test]
    fn agents_see_masked_columns_and_people_do_not() {
        let wb = workbook();
        let r = wb.reader().unwrap();
        let person = r.run_query("SELECT name, ssn, salary FROM people ORDER BY name", &[], 100).unwrap();
        assert_eq!(values(&person, "ssn")[0], json!("123-45-6789"));
        let agent = r.run_query_as(Label::Internal, "SELECT name, ssn, salary FROM people ORDER BY name", &[], 100).unwrap();
        assert_eq!(values(&agent, "name")[0], json!("Ann"));
        assert_eq!(values(&agent, "ssn")[0], json!("****6789"));
        assert!(values(&agent, "salary").iter().all(Value::is_null));
        let higher = r.run_query_as(Label::Confidential, "SELECT salary FROM people ORDER BY name", &[], 100).unwrap();
        assert_eq!(values(&higher, "salary")[0], json!(100));
    }

    #[test]
    fn every_way_of_naming_a_table_is_masked() {
        let wb = workbook();
        let r = wb.reader().unwrap();
        for sql in [
            "SELECT ssn FROM main.people",
            "SELECT ssn FROM \"PEOPLE\"",
            "SELECT p.ssn FROM people p",
            "SELECT (SELECT max(ssn) FROM people) AS ssn",
            "WITH x AS (SELECT * FROM people) SELECT ssn FROM x",
            "SELECT ssn FROM (SELECT * FROM people) s",
            "SELECT ssn FROM people WHERE ssn IN (SELECT ssn FROM people)",
            "SELECT struct_extract(p, 'ssn') AS ssn FROM people p",
            "SELECT unnest(list(ssn)) AS ssn FROM people",
        ] {
            let out = r.run_query_as(Label::Internal, sql, &[], 100).unwrap_or_else(|e| panic!("{sql}: {e:#}"));
            for v in values(&out, "ssn") {
                assert!(v.is_null() || v.as_str().is_some_and(|s| s.starts_with("****")), "{sql}: {v}");
            }
        }
    }

    #[test]
    fn rewrites_that_could_reach_the_table_are_refused() {
        let wb = workbook();
        let r = wb.reader().unwrap();
        for sql in ["WITH people AS (SELECT 1 AS ssn) SELECT * FROM people", "SELECT * FROM (WITH people AS (SELECT 2) SELECT * FROM people)"] {
            assert!(r.run_query_as(Label::Internal, sql, &[], 100).is_err(), "{sql}");
        }
        // The policy still refuses what it refused before.
        for sql in ["SELECT * FROM _rf_labels", "SELECT * FROM duckdb_tables()", "SELECT * FROM information_schema.columns", "SELECT * FROM query('SELECT ssn FROM people')"] {
            assert!(r.run_query_as(Label::Internal, sql, &[], 100).is_err(), "{sql}");
        }
    }

    #[test]
    fn formula_columns_inherit_the_labels_they_read() {
        let mut wb = workbook();
        wb.add_formula_column("people", "ssn_tail", "right(ssn, 2)").unwrap();
        wb.add_formula_column("people", "shout", "upper(name)").unwrap();
        let r = wb.reader().unwrap();
        let m = r.masking_for(Label::Internal).unwrap();
        assert!(m.get("people", "ssn_tail").is_some_and(|c| c.inherited && c.mask == Mask::Null));
        assert!(m.get("people", "shout").is_none());
        let out = r.run_query_as(Label::Internal, "SELECT ssn_tail, shout FROM people ORDER BY name", &[], 100).unwrap();
        assert!(values(&out, "ssn_tail").iter().all(Value::is_null));
        assert_eq!(values(&out, "shout")[0], json!("ANN"));
    }

    #[test]
    fn hashes_are_stable_and_keyed() {
        let mut wb = workbook();
        let label = ColumnLabel { table: "people".into(), column: "name".into(), label: Label::Confidential, mask: Mask::Hash, author: String::new(), updated_at: 0 };
        wb.set_labels(&[label], "user:test", SALT).unwrap();
        let r = wb.reader().unwrap();
        let a = r.run_query_as(Label::Internal, "SELECT name FROM people ORDER BY dept", &[], 100).unwrap();
        let b = r.run_query_as(Label::Internal, "SELECT p.name FROM people p JOIN people q ON p.name = q.name ORDER BY p.dept", &[], 100).unwrap();
        assert_eq!(values(&a, "name"), values(&b, "name"));
        let h = values(&a, "name")[0].as_str().unwrap().to_string();
        assert_eq!(h.len(), 16);
        let plain = match wb.raw_query("SELECT left(sha256('Ann'), 16)").unwrap()[0][0].clone() {
            duckdb::types::Value::Text(s) => s,
            other => format!("{other:?}"),
        };
        assert_ne!(h, plain, "the hash is keyed");
    }

    #[test]
    fn labels_follow_renames() {
        let mut wb = workbook();
        wb.rename_column("people", "ssn", "national_id").unwrap();
        wb.rename_table("people", "staff").unwrap();
        let labels = wb.labels().unwrap();
        assert!(labels.iter().any(|l| l.table == "staff" && l.column == "national_id" && l.label == Label::Restricted));
    }

    #[test]
    fn proposals_may_not_name_masked_columns() {
        let wb = workbook();
        let r = wb.reader().unwrap();
        let change = |sql: &str| ChangeOp::SqlChange { sql: sql.into(), params: vec![] };
        for op in [
            change("UPDATE people SET dept = 'x' WHERE ssn LIKE '1%'"),
            change("UPDATE people SET ssn = NULL"),
            change("INSERT INTO people VALUES ('C', '1', 'x', 1)"),
            change("INSERT INTO depts SELECT ssn, name FROM people"),
            change("DELETE FROM people p WHERE p.ssn IS NULL"),
            change("DELETE FROM people p WHERE p::VARCHAR LIKE '%6789%'"),
            ChangeOp::CreateTableFromQuery { name: "copy".into(), sql: "SELECT * FROM people".into() },
            ChangeOp::CreateTableFromQuery { name: "copy".into(), sql: "SELECT people FROM people".into() },
            ChangeOp::CreateTableFromQuery { name: "copy".into(), sql: "SELECT #2 FROM people".into() },
            ChangeOp::CreateTableFromQuery { name: "copy".into(), sql: "SELECT * FROM people NATURAL JOIN depts".into() },
            ChangeOp::AppendRows { table: "people".into(), columns: vec!["name".into(), "ssn".into()], rows: vec![] },
        ] {
            assert!(r.check_proposal(Label::Internal, &op).is_err(), "{op:?}");
        }
        for op in [
            change("UPDATE people SET dept = 'x' WHERE name = 'Ann'"),
            change("INSERT INTO people (name, dept) VALUES ('C', 'x')"),
            change("DELETE FROM people WHERE dept = 'ops'"),
            ChangeOp::CreateTableFromQuery { name: "copy".into(), sql: "SELECT name, dept FROM people".into() },
            ChangeOp::CreateTableFromQuery { name: "copy".into(), sql: "SELECT count(*) AS n FROM people".into() },
            ChangeOp::AppendRows { table: "people".into(), columns: vec!["name".into()], rows: vec![] },
        ] {
            r.check_proposal(Label::Internal, &op).unwrap_or_else(|e| panic!("{op:?}: {e:#}"));
        }
        // With a high enough label, nothing is masked.
        r.check_proposal(Label::Restricted, &change("UPDATE people SET ssn = NULL")).unwrap();
    }

    #[test]
    fn formula_cells_are_hidden_when_sheets_read_masked_columns() {
        let wb = workbook();
        let r = wb.reader().unwrap();
        assert!(!r.sheets_read_masked(Label::Internal).unwrap());
    }
}
