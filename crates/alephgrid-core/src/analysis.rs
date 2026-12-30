//! Typed no-code analysis plans. Only validated identifiers and literals enter SQL;
//! the existing query path owns snapshots, calculation expansion and reply bounds.
use crate::{
    reads::Db,
    sql::{ident, lit},
    storage, Column, QueryResult, TableInfo, Workbook,
};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use ts_rs::TS;

pub const OUTPUT_ROWS: usize = 500;
const COPY_ROWS: usize = 10_000;
/// Cells a replacement shows before it is made.
const SAMPLE_CELLS: usize = 50;
/// Characters it shows of each.
const SAMPLE_TEXT: usize = 1_000;
/// Text one cell may hold after a replacement.
const REPLACED_CELL_BYTES: i64 = 4 << 20;
/// Text a replacement may read and write in all: the undo log keeps both.
const REPLACED_BYTES: i64 = 512 << 20;
const ANALYSES: &str = "analyses";
pub(crate) const PRESENTATIONS: &str = "presentations";
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Aggregate {
    Count,
    Sum,
    Average,
    Min,
    Max,
    /// How many different values (blanks do not count).
    CountDistinct,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Pivot {
    pub column: String,
    pub values: Vec<Option<String>>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum JoinKind {
    Inner,
    Left,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AnalysisSpec {
    Summary { table: String, groups: Vec<String>, aggregate: Aggregate, value: Option<String>, pivot: Option<Pivot> },
    Join { left: String, right: String, left_key: String, right_key: String, join: JoinKind },
    Profile { table: String, columns: Vec<String> },
    /// A pivot report (F.11): several measures, calculated measures, totals and subtotals,
    /// filters, and an optional pivot column. See `reports.rs`.
    Report {
        table: String,
        groups: Vec<String>,
        measures: Vec<crate::reports::Measure>,
        #[serde(default)]
        calculated: Vec<crate::reports::Calculated>,
        #[serde(default)]
        totals: bool,
        #[serde(default)]
        filters: Vec<crate::Filter>,
        #[serde(default)]
        #[ts(optional)]
        pivot: Option<Pivot>,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct AnalysisResult {
    pub result: QueryResult,
    pub diagnostics: Option<QueryResult>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SavedAnalysis {
    pub id: String,
    pub name: String,
    pub spec: AnalysisSpec,
    pub chart: bool,
    /// How a chart draws it (F.11): bars (default), lines or points.
    #[serde(default)]
    pub chart_kind: crate::reports::ChartKind,
}
/// Text to replace in a table: in one column, some, or all of them, and in every record or the
/// ones a view shows at some rows.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct ReplaceSpec {
    pub table: String,
    /// The one column to replace in. It is refused when its values cannot be replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub column: Option<String>,
    /// The columns to replace in; those that cannot be are skipped, and the reply says why.
    /// Without this and `column`: every column, or with `rows` every column the view shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub columns: Option<Vec<String>>,
    pub find: String,
    pub replacement: String,
    /// Whether capital letters count: they do unless this is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub match_case: Option<bool>,
    /// Only the records at these rows of a view; without it, every record of the table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rows: Option<ReplaceRows>,
}
/// Rows `start` (from 0) to `start + count` of an open view.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ReplaceRows {
    pub view_id: u64,
    pub start: u64,
    pub count: u64,
}
/// A column a replacement leaves alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SkippedColumn {
    pub column: String,
    /// Why, as a sentence for people.
    pub reason: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ReplacePreview {
    /// Cells that hold the text.
    pub matches: u64,
    /// The first 50 of them: `before`, `after` (1,000 characters of each) and `column`.
    pub sample: QueryResult,
    pub skipped: Vec<SkippedColumn>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ReplaceOutcome {
    pub table: String,
    /// Records it changed.
    pub rows: u64,
    /// Cells it changed. An undo counts records only, and gives their number here too.
    pub cells: u64,
    pub undo_revision: u64,
    pub skipped: Vec<SkippedColumn>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DisplayKind {
    General,
    Number,
    Percent,
    /// A number with a currency symbol before it (`symbol`). Shown only: no conversion.
    Currency,
    Date,
    Datetime,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct DisplayFormat {
    pub kind: DisplayKind,
    pub decimals: u8,
    pub locale: String,
    pub timezone: String,
    /// A number without marks between its thousands (`1234.5`): the code `0`, not `#,##0`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub plain: bool,
    /// The symbol of a currency format, `$` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub symbol: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    Greater,
    Less,
    Equal,
    Empty,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ColorRule {
    pub column: String,
    pub condition: Condition,
    pub value: f64,
    pub color: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct Presentation {
    pub hidden: Vec<String>,
    pub frozen: u8,
    pub formats: BTreeMap<String, DisplayFormat>,
    pub rules: Vec<ColorRule>,
    /// Text formats by column: bold, italic, underline, strikethrough, colours, alignment and
    /// wrapping (see `tablelook.rs`, as for the rest).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<String, crate::CellStyle>>")]
    pub styles: BTreeMap<String, crate::CellStyle>,
    /// Colour rules of columns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<crate::tablelook::ColumnColorRule>>")]
    pub colors: Vec<crate::tablelook::ColumnColorRule>,
    /// The row of totals, by column. It is shown while it names one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<String, crate::tablelook::TotalKind>>")]
    pub totals: BTreeMap<String, crate::tablelook::TotalKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub style: Option<crate::tablelook::TableStyle>,
    /// The first column in bold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub bold_first: bool,
}
/// Whether a Table's column shows its dates with the day before the month: its language does.
pub(crate) fn shows_day_first(conn: &duckdb::Connection, table: &str, column: &str) -> Result<bool> {
    let all: BTreeMap<String, Presentation> = read_meta(conn, PRESENTATIONS)?;
    // A report may name the Table in other letters than it was made with.
    let look = all.iter().find(|(name, _)| name.eq_ignore_ascii_case(table)).map(|(_, p)| p);
    Ok(look.and_then(|p| p.formats.get(column)).is_some_and(|f| {
        matches!(f.kind, DisplayKind::Date | DisplayKind::Datetime) && ["en-GB", "de-DE", "fr-FR", "hi-IN"].contains(&f.locale.as_str())
    }))
}
pub(crate) fn read_meta<T: serde::de::DeserializeOwned + Default>(conn: &duckdb::Connection, key: &str) -> Result<T> {
    match storage::meta_get(conn, key)? {
        Some(s) => Ok(serde_json::from_str(&s)?),
        None => Ok(T::default()),
    }
}
pub(crate) fn save_meta<T: Serialize>(conn: &duckdb::Connection, key: &str, value: &T) -> Result<()> {
    let json = serde_json::to_string(value)?;
    if json.len() > 4 << 20 {
        bail!("saved analysis data exceeds 4 MiB");
    }
    storage::meta_set(conn, key, &json)
}
pub(crate) fn analyses(conn: &duckdb::Connection) -> Result<Vec<SavedAnalysis>> {
    read_meta(conn, ANALYSES)
}
pub(crate) fn presentation(db: &Db, table: &str) -> Result<Presentation> {
    db.columns(table)?;
    let all: BTreeMap<String, Presentation> = read_meta(db.conn, PRESENTATIONS)?;
    let columns = db.columns(table)?;
    let valid: BTreeSet<_> = columns.iter().map(|c| c.name.as_str()).collect();
    let mut p = all.get(table).cloned().unwrap_or_default();
    p.hidden.retain(|n| valid.contains(n.as_str()));
    if p.hidden.len() >= columns.len() {
        p.hidden.clear();
    }
    p.formats.retain(|n, _| valid.contains(n.as_str()));
    p.rules.retain(|r| valid.contains(r.column.as_str()));
    crate::tablelook::retain(&mut p, &valid);
    Ok(p)
}
pub(crate) fn column(db: &Db, table: &str, name: &str) -> Result<Column> {
    db.columns(table)?
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| anyhow!("unknown column {name} in {table}; update this analysis after schema changes"))
}
pub(crate) fn names(db: &Db, table: &str, list: &[String], max: usize) -> Result<()> {
    if list.len() > max || list.iter().collect::<BTreeSet<_>>().len() != list.len() {
        bail!("select at most {max} different columns");
    }
    for n in list {
        column(db, table, n)?;
    }
    Ok(())
}
fn compile(db: &Db, spec: &AnalysisSpec) -> Result<(String, Option<String>)> {
    Ok(match spec {
        AnalysisSpec::Summary { table, groups, aggregate, value, pivot } => {
            db.columns(table)?;
            names(db, table, groups, 4)?;
            let measure = match aggregate {
                Aggregate::Count => "count(*)".into(),
                other => {
                    let name = value.as_deref().ok_or_else(|| anyhow!("select a value column"))?;
                    let c = column(db, table, name)?;
                    if matches!(other, Aggregate::Sum | Aggregate::Average) && !c.kind.is_numeric() {
                        bail!("sum and average require a numeric column");
                    }
                    match other {
                        Aggregate::Sum => format!("sum({})", ident(name)),
                        Aggregate::Average => format!("avg({})", ident(name)),
                        Aggregate::Min => format!("min({})", ident(name)),
                        Aggregate::Max => format!("max({})", ident(name)),
                        Aggregate::CountDistinct => format!("count(DISTINCT {})", ident(name)),
                        Aggregate::Count => unreachable!(),
                    }
                }
            };
            let mut select: Vec<String> = groups.iter().map(|n| ident(n)).collect();
            if let Some(p) = pivot {
                column(db, table, &p.column)?;
                if p.values.is_empty() || p.values.len() > 24 || p.values.iter().collect::<BTreeSet<_>>().len() != p.values.len() {
                    bail!("pivot needs 1–24 distinct explicit values");
                }
                for (i, v) in p.values.iter().enumerate() {
                    if v.as_ref().is_some_and(|s| s.len() > 1024) {
                        bail!("pivot value too long");
                    }
                    let cond = match v {
                        Some(v) => format!("CAST({} AS VARCHAR)={}", ident(&p.column), lit(v)),
                        None => format!("{} IS NULL", ident(&p.column)),
                    };
                    select.push(format!(
                        "{measure} FILTER (WHERE {cond}) AS {}",
                        ident(&format!("pivot_{}: {}", i + 1, v.as_deref().unwrap_or("NULL")))
                    ));
                }
            } else {
                select.push(format!("{measure} AS {}", ident("measure")));
            }
            let group = if groups.is_empty() {
                String::new()
            } else {
                format!(
                    " GROUP BY {} ORDER BY {}",
                    groups.iter().map(|n| ident(n)).collect::<Vec<_>>().join(","),
                    (1..=groups.len()).map(|n| n.to_string()).collect::<Vec<_>>().join(",")
                )
            };
            // Formula columns too (F.11): a summary can group by a looked-up value.
            (format!("SELECT {} FROM ({}) t{group}", select.join(","), db.relation(table)?), None)
        }
        AnalysisSpec::Report { table, groups, measures, calculated, totals, filters, pivot } => {
            (crate::reports::compile_report(db, table, groups, measures, calculated, *totals, filters, pivot.as_ref(), &[])?, None)
        }
        AnalysisSpec::Join { left, right, left_key, right_key, join } => {
            let l = column(db, left, left_key)?;
            let r = column(db, right, right_key)?;
            if l.sql_type != r.sql_type {
                bail!("join keys must have identical types ({} versus {}); convert them explicitly first", l.sql_type, r.sql_type);
            }
            let left_cols = db.columns(left)?;
            let right_cols = db.columns(right)?;
            if left_cols.len() + right_cols.len() > 100 {
                bail!("join output exceeds 100 columns");
            }
            let select: Vec<String> = left_cols
                .iter()
                .map(|c| format!("l.{} AS {}", ident(&c.name), ident(&format!("left_{}", c.name))))
                .chain(right_cols.iter().map(|c| format!("r.{} AS {}", ident(&c.name), ident(&format!("right_{}", c.name)))))
                .collect();
            let op = match join {
                JoinKind::Inner => "INNER",
                JoinKind::Left => "LEFT",
            };
            let sql = format!(
                "SELECT {} FROM {} l {op} JOIN {} r ON l.{}=r.{}",
                select.join(","),
                ident(left),
                ident(right),
                ident(left_key),
                ident(right_key)
            );
            // Count multiplicities before joining rows, so duplicate diagnostics do not
            // materialize a potentially enormous Cartesian product.
            let diag=format!("WITH l AS (SELECT {} AS k,count(*) AS n FROM {} GROUP BY 1), r AS (SELECT {} AS k,count(*) AS n FROM {} GROUP BY 1) SELECT (SELECT count(*) FROM l WHERE k IS NOT NULL AND n>1) AS left_duplicate_keys,(SELECT count(*) FROM r WHERE k IS NOT NULL AND n>1) AS right_duplicate_keys,(SELECT coalesce(sum(l.n::HUGEINT * {}),0) FROM l {op} JOIN r ON l.k=r.k) AS output_rows",ident(left_key),ident(left),ident(right_key),ident(right),if matches!(join,JoinKind::Left){"coalesce(r.n,1)"}else{"r.n"});
            (sql, Some(diag))
        }
        AnalysisSpec::Profile { table, columns } => {
            if columns.is_empty() {
                bail!("select at least one column to profile");
            }
            names(db, table, columns, 32)?;
            let parts=columns.iter().map(|name|{
                let c=column(db,table,name)?;let n=ident(name);
                Ok(format!("SELECT {} AS column_name,{} AS sql_type,count(*) AS rows,count(*)-count({n}) AS nulls,count(DISTINCT {n}) AS distinct_non_null,count({n})-count(DISTINCT {n}) AS duplicate_non_null FROM {}",lit(name),lit(&c.sql_type),ident(table)))
            }).collect::<Result<Vec<_>>>()?;
            (parts.join(" UNION ALL "), None)
        }
    })
}
pub(crate) fn analyze(db: &Db, spec: &AnalysisSpec) -> Result<AnalysisResult> {
    db.snapshot(|| {
        let snap = Db { conn: db.conn, shared: db.shared, in_txn: true, keep: Default::default(), built: Default::default(), in_snapshot: Default::default(), agent: db.agent };
        let (sql, diagnostics) = compile(&snap, spec)?;
        let diagnostics = diagnostics.map(|q| snap.run_query(&q, &[], 1)).transpose()?;
        Ok(AnalysisResult { result: snap.run_query(&sql, &[], OUTPUT_ROWS)?, diagnostics })
    })
}
/// A replacement worked out: the columns it writes and which records it looks at.
struct Replacement {
    columns: Vec<Column>,
    skipped: Vec<SkippedColumn>,
    /// SQL condition of the records in scope.
    scope: String,
    find: String,
    replacement: String,
    match_case: bool,
}
impl Replacement {
    /// `m`: the view of `spec.rows`, built in the snapshot `db` reads.
    fn of(db: &Db, spec: &ReplaceSpec, m: Option<&crate::catalog::Materialized>) -> Result<Replacement> {
        if spec.find.is_empty() || spec.find.len() > 1024 || spec.replacement.len() > 4096 {
            bail!("find must be 1–1024 bytes; replacement at most 4096 bytes");
        }
        if !storage::user_tables(db.conn)?.contains(&spec.table) {
            bail!("there is no table named {:?} in this workbook", spec.table);
        }
        let all = db.columns(&spec.table)?;
        if m.is_some_and(|m| m.spec.table != spec.table) {
            bail!("the view shows another table than {:?}", spec.table);
        }
        let wanted: Vec<Column> = match (&spec.column, &spec.columns) {
            (Some(_), Some(_)) => bail!("give either column or columns, not both"),
            (Some(name), None) => vec![column(db, &spec.table, name)?],
            (None, Some(list)) => {
                names(db, &spec.table, list, 1000)?;
                all.into_iter().filter(|c| list.contains(&c.name)).collect()
            }
            (None, None) => match m {
                Some(m) => all.into_iter().filter(|c| m.columns.iter().any(|v| v.name == c.name)).collect(),
                None => all,
            },
        };
        let (mut columns, mut skipped) = (Vec::new(), Vec::new());
        for c in wanted {
            match unreplaceable(&c) {
                Some(why) if spec.column.is_some() => bail!("{:?} was left as it is. {why}", c.name),
                Some(why) => skipped.push(SkippedColumn { column: c.name, reason: why.into() }),
                None => columns.push(c),
            }
        }
        let scope = match (&spec.rows, m) {
            (Some(r), Some(m)) => {
                let end = r.start.saturating_add(r.count).min(m.row_count);
                if r.start < end { db.range_condition(m, r.start, end)? } else { "false".into() }
            }
            (Some(_), None) => bail!("the rows to replace in need their view"),
            _ => "true".into(),
        };
        Ok(Replacement { columns, skipped, scope, find: spec.find.clone(), replacement: spec.replacement.clone(), match_case: spec.match_case.unwrap_or(true) })
    }
    fn holds(&self, c: &Column) -> String {
        crate::reads::holds_text(&ident(&c.name), &self.find, self.match_case)
    }
    fn with(&self, c: &Column, replacement: &str) -> String {
        let name = ident(&c.name);
        if self.match_case {
            return format!("replace({name},{},{})", lit(&self.find), lit(replacement));
        }
        // A backslash would stand for a group.
        format!("regexp_replace({name},{},{},'gi')", lit(&regex::escape(&self.find)), lit(&replacement.replace('\\', "\\\\")))
    }
    fn after(&self, c: &Column) -> String {
        self.with(c, &self.replacement)
    }
    /// The bytes a cell holds after it, without building the text.
    fn size(&self, c: &Column) -> String {
        let n = ident(&c.name);
        let (kept, times) = if self.match_case {
            let kept = format!("strlen({})", self.with(c, ""));
            (kept.clone(), format!("((strlen({n}) - {kept}) // {})", self.find.len()))
        } else {
            (format!("strlen({})", self.with(c, "")), format!("len(regexp_extract_all({n},{},0,'i'))", lit(&regex::escape(&self.find))))
        };
        format!("CASE WHEN {} THEN {kept} + {times} * {} ELSE 0 END", self.holds(c), self.replacement.len())
    }
    /// The records in scope with the text in one of the columns.
    fn records(&self) -> String {
        let any = self.columns.iter().map(|c| self.holds(c)).collect::<Vec<_>>().join(" OR ");
        format!("({}) AND ({})", self.scope, if any.is_empty() { "false" } else { &any })
    }
}
/// Why the values of a column cannot be replaced as text, if so.
fn unreplaceable(c: &Column) -> Option<&'static str> {
    use crate::Kind;
    if c.is_computed() {
        return Some("It is calculated: change its formula instead.");
    }
    if c.sql_type == "VARCHAR" {
        return None;
    }
    Some(match c.kind {
        Kind::Int | Kind::Number => "It holds numbers, and only text is replaced.",
        Kind::Date | Kind::Datetime | Kind::Time => "It holds dates or times, and only text is replaced.",
        Kind::Bool => "It holds TRUE and FALSE, and only text is replaced.",
        Kind::Text => "It does not hold plain text, and only text is replaced.",
    })
}
pub(crate) fn replace_preview(db: &Db, spec: &ReplaceSpec) -> Result<ReplacePreview> {
    let read = |snap: &Db, m: Option<&crate::catalog::Materialized>| {
        let started = std::time::Instant::now();
        let r = Replacement::of(snap, spec, m)?;
        let table = ident(&spec.table);
        let mut matches = 0u64;
        for c in &r.columns {
            matches += snap.conn.query_row(&format!("SELECT count(*) FROM main.{table} WHERE ({}) AND {}", r.scope, r.holds(c)), [], |r| r.get::<_, u64>(0))?;
        }
        let parts: Vec<String> = r.columns.iter().enumerate().map(|(i, c)| format!(
            "SELECT left({},{SAMPLE_TEXT}) AS before,left({},{SAMPLE_TEXT}) AS after,{} AS \"column\",{} AS place,{i} AS nth FROM main.{table} WHERE ({}) AND {}",
            ident(&c.name), r.after(c), lit(&c.name), storage::ORD, r.scope, r.holds(c)
        )).collect();
        let parts = if parts.is_empty() { "SELECT '' AS before,'' AS after,'' AS \"column\",0 AS place,0 AS nth WHERE false".to_string() } else { parts.join(" UNION ALL ") };
        let shown = snap.run_select(&format!("SELECT before,after,\"column\" FROM ({parts}) ORDER BY place,nth"), SAMPLE_CELLS)?;
        let data_rev = storage::data_revisions(snap.conn)?.get(&spec.table).copied().unwrap_or(0);
        Ok(ReplacePreview {
            matches,
            sample: QueryResult {
                columns: shown.columns,
                rows: shown.rows,
                truncated: shown.truncated,
                row_limit: SAMPLE_CELLS as u64,
                elapsed_ms: started.elapsed().as_millis() as u64,
                revision: storage::revision(snap.conn)?,
                sources: vec![crate::SourceRevision { table: spec.table.clone(), data_rev }],
            },
            skipped: r.skipped,
        })
    };
    let inside = || Db { conn: db.conn, shared: db.shared, in_txn: true, keep: Default::default(), built: Default::default(), in_snapshot: Default::default(), agent: db.agent };
    match &spec.rows {
        Some(rows) => db.with_view(rows.view_id, |m| read(&inside(), Some(m))),
        None => db.snapshot(|| read(&inside(), None)),
    }
}
impl Workbook {
    pub fn analyze(&self, spec: &AnalysisSpec) -> Result<AnalysisResult> {
        analyze(&self.db(), spec)
    }
    pub fn analyses(&self) -> Result<Vec<SavedAnalysis>> {
        analyses(&self.conn)
    }
    pub fn presentation(&self, table: &str) -> Result<Presentation> {
        presentation(&self.db(), table)
    }
    pub fn replace_preview(&self, spec: &ReplaceSpec) -> Result<ReplacePreview> {
        replace_preview(&self.db(), spec)
    }
    pub fn save_analysis(&mut self, id: Option<&str>, name: &str, spec: AnalysisSpec, chart: bool) -> Result<SavedAnalysis> {
        self.save_analysis_as(id, name, spec, chart, crate::reports::ChartKind::Bar)
    }
    /// [`Self::save_analysis`] with a chart kind (F.11).
    pub fn save_analysis_as(&mut self, id: Option<&str>, name: &str, spec: AnalysisSpec, chart: bool, chart_kind: crate::reports::ChartKind) -> Result<SavedAnalysis> {
        self.mutating("save_analysis", None, |wb| {
            if name.trim().is_empty() || name.len() > 200 {
                bail!("analysis name must be 1–200 bytes");
            }
            compile(&wb.db(), &spec)?;
            if chart && !matches!(spec, AnalysisSpec::Summary { .. } | AnalysisSpec::Report { .. }) {
                bail!("charts require a summary, not raw joined rows");
            }
            let mut all = wb.analyses()?;
            let i = if let Some(id) = id {
                Some(all.iter().position(|a| a.id == id).ok_or_else(|| anyhow!("unknown analysis"))?)
            } else {
                None
            };
            if i.is_none() && all.len() >= 128 {
                bail!("at most 128 saved analyses");
            }
            let id = if let Some(id) = id {
                id.to_string()
            } else {
                let next = storage::meta_get(&wb.conn, "analysis_seq")?
                    .unwrap_or_else(|| "0".into())
                    .parse::<u64>()?
                    .checked_add(1)
                    .ok_or_else(|| anyhow!("analysis id limit"))?;
                storage::meta_set(&wb.conn, "analysis_seq", &next.to_string())?;
                format!("a{next}")
            };
            let a = SavedAnalysis { id, name: name.trim().into(), spec, chart, chart_kind };
            if let Some(i) = i {
                all[i] = a.clone();
            } else {
                all.push(a.clone());
            }
            save_meta(&wb.conn, ANALYSES, &all)?;
            Ok(a)
        })
    }
    pub fn delete_analysis(&mut self, id: &str) -> Result<()> {
        self.mutating("delete_analysis", None, |wb| {
            let mut all = wb.analyses()?;
            if !all.iter().any(|a| a.id == id) {
                bail!("unknown analysis");
            }
            all.retain(|a| a.id != id);
            save_meta(&wb.conn, ANALYSES, &all)
        })
    }
    pub fn materialize_analysis(&mut self, name: &str, spec: &AnalysisSpec) -> Result<TableInfo> {
        self.mutating("materialize_analysis", None, |wb| {
            let (sql, _) = compile(&wb.db(), spec)?;
            if wb.run_query(&sql, &[], COPY_ROWS)?.truncated {
                bail!("analysis exceeds the 10,000-row snapshot limit; summarize it first");
            }
            wb.create_table_from_query(name, &sql)
        })
    }
    pub fn replace_apply(&mut self, spec: &ReplaceSpec, revision: u64) -> Result<ReplaceOutcome> {
        self.mutating("replace_apply", spec.rows.as_ref().map(|r| r.view_id), |wb| {
            if wb.revision()? != revision {
                bail!("workbook changed; preview replacement again");
            }
            let r = {
                let db = wb.db();
                let view = match &spec.rows {
                    Some(rows) => {
                        let entry = db.shared.view(rows.view_id)?;
                        Some(db.materialize(&entry)?)
                    }
                    None => None,
                };
                Replacement::of(&db, spec, view.as_deref())?
            };
            if r.columns.is_empty() {
                let why = r.skipped.first().map(|s| format!(" {:?}: {}", s.column, s.reason)).unwrap_or_default();
                bail!("no column here holds text to replace.{why}");
            }
            // How much it changes, before any of it is written.
            let table = ident(&spec.table);
            let sizes: Vec<String> = r.columns.iter().map(|c| r.size(c)).collect();
            let cells: Vec<String> = r.columns.iter().map(|c| format!("CASE WHEN {} THEN 1 ELSE 0 END", r.holds(c))).collect();
            let was: Vec<String> = r.columns.iter().map(|c| format!("coalesce(strlen({}),0)", ident(&c.name))).collect();
            let (records, cells, widest, bytes): (i64, i64, i64, i64) = wb.conn.query_row(
                &format!(
                    "SELECT count(*),CAST(coalesce(sum({}),0) AS BIGINT),CAST(coalesce(max(greatest(0,{})),0) AS BIGINT),CAST(coalesce(sum({}+{}),0) AS BIGINT) FROM main.{table} WHERE {}",
                    cells.join("+"), sizes.join(","), sizes.join("+"), was.join("+"), r.records()
                ),
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            if records as u64 > crate::undo::MAX_UNDO_ROWS {
                bail!(crate::limits::TooLarge(format!(
                    "this would change {}, and a change that can be undone holds at most {}; replace in fewer rows at a time",
                    crate::words::counted(records as u64, "record"),
                    crate::words::grouped(crate::undo::MAX_UNDO_ROWS)
                )));
            }
            if widest > REPLACED_CELL_BYTES {
                bail!(crate::limits::TooLarge(format!("a cell would hold more than {} MiB of text after this; nothing was changed", REPLACED_CELL_BYTES >> 20)));
            }
            if bytes > REPLACED_BYTES {
                bail!(crate::limits::TooLarge(format!("these cells hold more than {} MiB of text, before and after; replace in fewer rows at a time", REPLACED_BYTES >> 20)));
            }
            let names: Vec<String> = r.columns.iter().map(|c| c.name.clone()).collect();
            let columns = wb.writable_columns(&spec.table, Some(&names))?;
            let values: Vec<String> = r.columns.iter().enumerate().map(|(i, c)| format!(",{} AS _rf_v{i}", r.after(c))).collect();
            let staged = wb.stage(&format!("SELECT {} AS _rf_target{} FROM main.{table} WHERE {}", storage::ID, values.concat(), r.records()), 0, &[])?;
            let rows = wb.update_staged(&spec.table, &columns, &staged)?;
            Ok(ReplaceOutcome { table: spec.table.clone(), rows, cells: cells as u64, undo_revision: revision + 1, skipped: r.skipped })
        })
    }
    /// Take back the replacement made as revision `revision` (a step of the undo log): refused
    /// when any cell it changed holds something else now.
    pub fn replace_undo(&mut self, revision: u64) -> Result<ReplaceOutcome> {
        self.mutating("replace_undo", None, |wb| {
            let out = wb.undo_in_txn(Some(revision), false)?.ok_or_else(|| anyhow!("no replacement to undo"))?;
            if out.kind != crate::UndoKind::Undo {
                bail!("this replacement was already undone");
            }
            Ok(ReplaceOutcome { table: out.table, rows: out.rows, cells: out.rows, undo_revision: 0, skipped: vec![] })
        })
    }
    pub fn save_presentation(&mut self, table: &str, p: Presentation) -> Result<Presentation> {
        self.mutating("save_presentation", None, |wb| {
            names(&wb.db(), table, &p.hidden, 1000)?;
            let cols = wb.columns(table)?;
            if p.hidden.len() >= cols.len() || p.frozen > 8 || p.rules.len() > 16 || p.formats.len() > 100 {
                bail!("keep a visible column; at most 8 frozen columns, 16 rules and 100 formats");
            }
            for (name, f) in &p.formats {
                let c = column(&wb.db(), table, name)?;
                if matches!(f.kind, DisplayKind::Number | DisplayKind::Percent | DisplayKind::Currency) && !c.kind.is_numeric() {
                    bail!("numeric format requires a numeric column");
                }
                if matches!(f.kind, DisplayKind::Date | DisplayKind::Datetime)
                    && !matches!(c.kind, crate::Kind::Date | crate::Kind::Datetime)
                {
                    bail!("date format requires a date or timestamp column");
                }
                if let Some(s) = &f.symbol {
                    if !matches!(f.kind, DisplayKind::Currency) {
                        bail!("only a currency format has a symbol");
                    }
                    // Digits, signs and separators would read as part of the number.
                    let mark = |c: char| c.is_alphabetic() || c == '.' || (!c.is_ascii() && !c.is_numeric() && !c.is_control() && !c.is_whitespace()) || c == '$';
                    if s.is_empty() || s.chars().count() > 5 || !s.chars().all(mark) || s.starts_with('.') {
                        bail!("a currency symbol is 1 to 5 letters or currency signs, such as $, € or CHF");
                    }
                }
                if f.decimals > 12
                    || !["en-US", "en-GB", "de-DE", "fr-FR", "hi-IN", "ja-JP"].contains(&f.locale.as_str())
                    || !["UTC", "Asia/Kolkata", "America/New_York", "Europe/London", "Asia/Tokyo"].contains(&f.timezone.as_str())
                {
                    bail!("unsupported locale, timezone or precision");
                }
            }
            for r in &p.rules {
                let c = column(&wb.db(), table, &r.column)?;
                if !matches!(r.condition, Condition::Empty) && !c.kind.is_numeric() {
                    bail!("numeric conditional rules require a numeric column");
                }
                if !r.value.is_finite() || !["red", "green", "amber"].contains(&r.color.as_str()) {
                    bail!("invalid conditional format");
                }
            }
            crate::tablelook::check(&wb.db(), table, &p)?;
            wb.put_look(table, &p)?;
            Ok(p)
        })
    }
}
