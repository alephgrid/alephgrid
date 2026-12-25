//! How a Table looks on its sheet, beside its values: text formats and colour rules of its
//! columns, a style, and the row of totals under it. All of it is part of the Table's
//! [`Presentation`], belongs to a column by name and follows the column when it is renamed or
//! deleted. A change of it is one undo step ([`crate::steps::Part::Look`]).
//!
//! The client draws a rule from the values it shows. What it cannot know from those is worked
//! out here: the numbers a rule goes by, over the whole column ([`Reader::table_rule_values`]),
//! and which of the records on screen repeat a value or meet a formula
//! ([`Reader::table_rule_marks`]). Rules look at every record, also the ones a filter hides, as
//! rules on ordinary cells do. Totals are of the records shown.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::analysis::{Presentation, PRESENTATIONS};
use crate::catalog::Materialized;
use crate::model::{Column, Conflict, Kind};
use crate::reads::{Db, ERROR_PREFIX};
use crate::sheetrules::{ColorScale, DataBar, ScaleAt, ScalePoint};
use crate::sheets::CellStyle;
use crate::sql::{ident, lit};
use crate::steps::Part;
use crate::storage::{self, ID};
use crate::table_formula::{Reference, Ty};
use crate::wire;
use crate::workbook::{Reader, Workbook};

/// Most colour rules of one Table.
pub const MAX_COLUMN_RULES: usize = 64;
/// Most records asked about at once.
pub const MAX_MARKED: usize = 5_000;

/// A colour rule on a Table's column. Of two rules that both colour a cell the later one counts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ColumnColorRule {
    pub column: String,
    pub condition: ColumnCondition,
    /// A number, a date, words, how many (`10`, or `10%`), or a formula over the row
    /// (`=[@amount]>[@limit]`).
    #[serde(default)]
    pub value: String,
    /// The other end of `between`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub and: Option<String>,
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scale: Option<ColorScale>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bar: Option<DataBar>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ColumnCondition {
    Greater,
    Less,
    Between,
    Equal,
    Contains,
    Empty,
    NotEmpty,
    /// The value is in the column more than once.
    Duplicate,
    /// The value is in the column once.
    Unique,
    Top,
    Bottom,
    AboveAverage,
    BelowAverage,
    Formula,
    Scale,
    Bar,
}

impl ColumnCondition {
    /// The client needs a number of the whole column for it.
    fn measured(self) -> bool {
        use ColumnCondition::*;
        matches!(self, Top | Bottom | AboveAverage | BelowAverage | Scale | Bar)
    }

    /// Only the engine can say which records meet it.
    fn marked(self) -> bool {
        use ColumnCondition::*;
        matches!(self, Duplicate | Unique | Formula)
    }
}

/// How the whole Table is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TableStyle {
    /// Every other record on a light band.
    Banded,
    /// The column names on the accent colour.
    Accent,
    AccentBanded,
}

/// What the row of totals says under a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TotalKind {
    Sum,
    Average,
    /// Cells that are not blank.
    Count,
    Min,
    Max,
}

/// The number a colour rule goes by now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ColumnRuleValue {
    /// Which rule, by position in the Table's `colors`.
    pub rule: u32,
    /// The average, or the last value that is still in the top or bottom: as the grid holds
    /// values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string | number")]
    pub at: Option<Value>,
    /// The points of a scale or the ends of a bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mid: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub high: Option<f64>,
}

/// The records, of those asked about, that meet a rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ColumnRuleMarks {
    pub rule: u32,
    #[ts(type = "number[]")]
    pub records: Vec<i64>,
    /// Why the rule cannot be worked out any more, such as a column its formula reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub problem: Option<String>,
}

/// A total of the records shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ColumnTotal {
    pub column: String,
    pub kind: TotalKind,
    /// As the grid holds values; `null` when there is nothing to add up.
    #[ts(type = "string | number | null")]
    pub value: Value,
}

fn ordered(kind: Kind) -> bool {
    matches!(kind, Kind::Int | Kind::Number | Kind::Date | Kind::Datetime)
}

/// `10` or `10%`.
fn how_many(value: &str) -> Option<(f64, bool)> {
    let t = value.trim();
    let (n, percent) = match t.strip_suffix('%') {
        Some(n) => (n.trim().parse::<f64>().ok()?, true),
        None => (t.parse::<f64>().ok()?, false),
    };
    let fits = if percent { n > 0.0 && n <= 100.0 } else { (1.0..=1e9).contains(&n) && n.fract() == 0.0 };
    fits.then_some((n, percent))
}

impl ColumnColorRule {
    fn check(&self, db: &Db, table: &str, column: &Column) -> Result<()> {
        use ColumnCondition::*;
        let name = &self.column;
        if !crate::sheets::is_hex_color(&self.color) {
            bail!("colours are written #RRGGBB");
        }
        if self.value.chars().count() > 2_000 || self.and.as_ref().is_some_and(|v| v.chars().count() > 256) {
            bail!("the value of a rule is too long");
        }
        crate::sheetrules::check_scale_and_bar(self.scale.as_ref(), self.bar.as_ref())?;
        if (self.condition == Bar) != self.bar.is_some() || (self.condition == Scale) != self.scale.is_some() {
            bail!("a rule draws a scale or a bar, or fills the cells that meet its condition");
        }
        if matches!(self.condition, Scale | Bar | AboveAverage | BelowAverage) && !column.kind.is_numeric() {
            bail!("{name:?} holds no numbers, which this rule goes by");
        }
        if matches!(self.condition, Greater | Less | Between | Top | Bottom) && !ordered(column.kind) {
            bail!("{name:?} holds no numbers or dates, which this rule compares");
        }
        let fits = |v: &str| -> Result<bool> {
            Ok(match column.kind {
                Kind::Int | Kind::Number => v.trim().parse::<f64>().is_ok_and(f64::is_finite),
                Kind::Date | Kind::Datetime => db.conn.query_row(&format!("SELECT TRY_CAST({} AS TIMESTAMP) IS NOT NULL", lit(v.trim())), [], |r| r.get(0))?,
                _ => true,
            })
        };
        let wanted = if column.kind.is_numeric() { "a number" } else { "a date, such as 2026-01-31" };
        match self.condition {
            Greater | Less | Equal if !fits(&self.value)? => bail!("the rule on {name:?} needs {wanted}"),
            Between if !fits(&self.value)? || !fits(self.and.as_deref().unwrap_or(""))? => bail!("the rule on {name:?} goes from {wanted} to another"),
            Contains if self.value.is_empty() => bail!("a rule needs the words to look for"),
            Top | Bottom if how_many(&self.value).is_none() => bail!("a top or bottom rule takes a whole number, or up to 100%"),
            Formula => rule_formula(db, table, &self.value).map(|_| ())?,
            _ => {}
        }
        Ok(())
    }
}

/// `SELECT _rf_id, v (whether the rule is met) FROM …` for a formula over the row, reading the
/// Table through `base`.
fn formula_select(db: &Db, table: &str, formula: &str, base: &str) -> Result<String> {
    let described = db.describe(base)?;
    let errors: Vec<(String, String)> = described.iter().filter_map(|c| c.name.strip_prefix(ERROR_PREFIX).map(|n| (n.to_string(), c.name.clone()))).collect();
    let columns: Vec<(String, String)> = described.into_iter().filter(|c| !crate::reads::is_internal(&c.name)).map(|c| (c.name, c.sql_type)).collect();
    let c = db.compile_over(table, formula, &columns, &errors, "_rf_look_").map_err(|e| anyhow!("formula error: {e}"))?;
    let met = match c.ty {
        Ty::Bool => c.value.clone(),
        Ty::Number => format!("(({}) <> 0)", c.value),
        _ => bail!("the formula of a rule says TRUE or FALSE for a row, such as =[@amount]>100"),
    };
    Ok(format!("SELECT {ID}, coalesce({met}, false) AND ({}) IS NULL AS v FROM ({})", c.error, c.wrap(base)))
}

/// Check the formula of a rule against the Table as it is.
fn rule_formula(db: &Db, table: &str, formula: &str) -> Result<()> {
    if !formula.trim_start().starts_with('=') {
        bail!("the formula of a rule starts with =");
    }
    let sql = formula_select(db, table, formula.trim(), &db.base_select(table)?)?;
    db.describe(&sql).map_err(|e| anyhow!("formula error: {e}"))?;
    Ok(())
}

/// Check what this module adds to a Table's presentation.
pub(crate) fn check(db: &Db, table: &str, p: &Presentation) -> Result<()> {
    let columns = db.columns(table)?;
    let of = |name: &str| columns.iter().find(|c| c.name == name).ok_or_else(|| anyhow!("unknown column {name:?}"));
    if p.colors.len() > MAX_COLUMN_RULES {
        bail!("a Table takes at most {MAX_COLUMN_RULES} colour rules");
    }
    for r in &p.colors {
        r.check(db, table, of(&r.column)?)?;
    }
    for (name, s) in &p.styles {
        of(name)?;
        if ![&s.color, &s.fill].into_iter().flatten().all(|c| crate::sheets::is_hex_color(c)) {
            bail!("colours are written #RRGGBB");
        }
        if s.h.as_deref().is_some_and(|h| !["left", "center", "right"].contains(&h)) {
            bail!("a column is aligned left, center or right");
        }
        let plain = CellStyle { b: s.b, i: s.i, u: s.u, s: s.s, color: s.color.clone(), fill: s.fill.clone(), h: s.h.clone(), wrap: s.wrap, ..Default::default() };
        if *s != plain {
            bail!("a column takes bold, italic, underline, strikethrough, colours, alignment and wrapping");
        }
    }
    for (name, kind) in &p.totals {
        let c = of(name)?;
        if matches!(kind, TotalKind::Sum | TotalKind::Average) && !c.kind.is_numeric() {
            bail!("{name:?} holds no numbers to add up");
        }
    }
    Ok(())
}

/// Leave out what names a column the Table does not have now.
pub(crate) fn retain(p: &mut Presentation, valid: &BTreeSet<&str>) {
    p.styles.retain(|n, _| valid.contains(n.as_str()));
    p.totals.retain(|n, _| valid.contains(n.as_str()));
    p.colors.retain(|r| valid.contains(r.column.as_str()) && !reads_gone(r, valid));
}

fn reads_gone(r: &ColumnColorRule, valid: &BTreeSet<&str>) -> bool {
    r.condition == ColumnCondition::Formula
        && crate::table_formula::references(&r.value).unwrap_or_default().iter().any(|f| match f {
            Reference::Own { column, .. } => !valid.iter().any(|v| v.eq_ignore_ascii_case(column)),
            _ => false,
        })
}

// ------------------------------------------------------------------ the undo step

/// One thing about a Table's look that a step changed: a whole part of its presentation, or
/// what that part says of one column.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LookChange {
    part: String,
    column: Option<String>,
    before: Value,
    after: Value,
}

/// The parts kept by column name.
const BY_COLUMN: &[&str] = &["formats", "styles", "totals"];

/// What is not said and what is said to be empty are the same.
fn said(v: Option<&Value>) -> Value {
    match v {
        None | Some(Value::Bool(false)) => Value::Null,
        Some(Value::Array(a)) if a.is_empty() => Value::Null,
        Some(Value::Object(o)) if o.is_empty() => Value::Null,
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Value::Null,
        Some(v) => v.clone(),
    }
}

fn object(p: &Presentation) -> Result<Map<String, Value>> {
    match serde_json::to_value(p)? {
        Value::Object(o) => Ok(o),
        _ => bail!("a presentation is an object"),
    }
}

fn changes(before: &Presentation, after: &Presentation) -> Result<Vec<LookChange>> {
    let (a, b) = (object(before)?, object(after)?);
    let parts: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    let mut out = Vec::new();
    let mut note = |part: &str, column: Option<&String>, before: Value, after: Value| {
        if before != after {
            out.push(LookChange { part: part.to_string(), column: column.cloned(), before, after });
        }
    };
    for part in parts {
        if BY_COLUMN.contains(&part.as_str()) {
            let (x, y) = (a.get(part).and_then(Value::as_object), b.get(part).and_then(Value::as_object));
            let columns: BTreeSet<&String> = x.into_iter().chain(y).flat_map(Map::keys).collect();
            for c in columns {
                note(part, Some(c), said(x.and_then(|m| m.get(c))), said(y.and_then(|m| m.get(c))));
            }
        } else {
            note(part, None, said(a.get(part)), said(b.get(part)));
        }
    }
    Ok(out)
}

/// What to call the step.
fn label(changes: &[LookChange]) -> &'static str {
    let only = |parts: &[&str]| changes.iter().all(|c| parts.contains(&c.part.as_str()));
    match () {
        _ if only(&["formats", "styles"]) => "format",
        _ if only(&["colors", "rules"]) => "rule change",
        _ if only(&["totals"]) => "total row",
        _ if only(&["style", "bold_first"]) => "table style",
        _ if only(&["frozen"]) => "freeze",
        _ if only(&["hidden"]) => "hide or show columns",
        _ => "table presentation",
    }
}

fn rename_text(v: &mut Value, from: &str, to: &str) {
    if v.as_str() == Some(from) {
        *v = Value::String(to.to_string());
    }
}

/// `from` of Table `table` became `to`: in what `part` of a presentation says, which belongs
/// to `table` itself when `own`.
fn rename_in(part: &str, v: &mut Value, own: bool, table: &str, from: &str, to: &str) {
    let Value::Array(items) = v else { return };
    for item in items {
        match part {
            "hidden" if own => rename_text(item, from, to),
            "rules" | "colors" => {
                if own {
                    if let Some(c) = item.get_mut("column") {
                        rename_text(c, from, to);
                    }
                }
                formula_in(item, |f| {
                    let mine = if own { crate::table_formula::rename_column(f, from, to).ok().flatten() } else { None };
                    let named = crate::table_formula::rename_table_column(mine.as_deref().unwrap_or(f), table, from, to).ok().flatten();
                    named.or(mine)
                });
            }
            _ => {}
        }
    }
}

fn formula_in(rule: &mut Value, new: impl Fn(&str) -> Option<String>) {
    if rule.get("condition").and_then(Value::as_str) != Some("formula") {
        return;
    }
    if let Some(v) = rule.get_mut("value") {
        if let Some(f) = v.as_str().and_then(new) {
            *v = Value::String(f);
        }
    }
}

impl LookChange {
    pub(crate) fn column_renamed(&mut self, own: bool, table: &str, from: &str, to: &str) {
        if own && self.column.as_deref() == Some(from) {
            self.column = Some(to.to_string());
        }
        rename_in(&self.part, &mut self.before, own, table, from, to);
        rename_in(&self.part, &mut self.after, own, table, from, to);
    }

    pub(crate) fn table_renamed(&mut self, from: &str, to: &str) {
        for v in [&mut self.before, &mut self.after] {
            for rule in v.as_array_mut().into_iter().flatten() {
                formula_in(rule, |f| crate::table_formula::rename_table(f, from, to).ok().flatten());
            }
        }
    }
}

fn all(conn: &duckdb::Connection) -> Result<BTreeMap<String, Presentation>> {
    crate::analysis::read_meta(conn, PRESENTATIONS)
}

fn put(conn: &duckdb::Connection, all: &BTreeMap<String, Presentation>) -> Result<()> {
    crate::analysis::save_meta(conn, PRESENTATIONS, all)
}

/// How a renamed (or deleted, or brought back) column looks stays with it.
pub(crate) fn rename_column(conn: &duckdb::Connection, table: &str, from: &str, to: &str) -> Result<()> {
    if storage::meta_get(conn, PRESENTATIONS)?.is_none() {
        return Ok(());
    }
    let mut looks = all(conn)?;
    for (name, p) in &mut looks {
        let own = name == table;
        let mut o = object(p)?;
        for (part, v) in &mut o {
            match v {
                Value::Object(m) if own && BY_COLUMN.contains(&part.as_str()) => {
                    if let Some(x) = m.remove(from) {
                        m.insert(to.to_string(), x);
                    }
                }
                v => rename_in(part, v, own, table, from, to),
            }
        }
        *p = serde_json::from_value(Value::Object(o))?;
    }
    put(conn, &looks)
}

pub(crate) fn rename_table(conn: &duckdb::Connection, from: &str, to: &str) -> Result<()> {
    if storage::meta_get(conn, PRESENTATIONS)?.is_none() {
        return Ok(());
    }
    let mut looks = all(conn)?;
    if let Some(p) = looks.remove(from) {
        looks.insert(to.to_string(), p);
    }
    for r in looks.values_mut().flat_map(|p| &mut p.colors).filter(|r| r.condition == ColumnCondition::Formula) {
        if let Ok(Some(f)) = crate::table_formula::rename_table(&r.value, from, to) {
            r.value = f;
        }
    }
    put(conn, &looks)
}

/// A new Table of the same name does not look like the deleted one.
pub(crate) fn forget_table(conn: &duckdb::Connection, table: &str) -> Result<()> {
    if storage::meta_get(conn, PRESENTATIONS)?.is_none() {
        return Ok(());
    }
    let mut looks = all(conn)?;
    if looks.remove(table).is_some() {
        put(conn, &looks)?;
    }
    Ok(())
}

/// How a Table looks, as text, for when it comes back (`tablekeep.rs`).
pub(crate) fn kept(conn: &duckdb::Connection, table: &str) -> Result<Option<String>> {
    if storage::meta_get(conn, PRESENTATIONS)?.is_none() {
        return Ok(None);
    }
    Ok(all(conn)?.get(table).map(serde_json::to_string).transpose()?)
}

pub(crate) fn bring(conn: &duckdb::Connection, table: &str, look: Option<&str>) -> Result<()> {
    let Some(look) = look else { return Ok(()) };
    let mut looks = all(conn)?;
    looks.insert(table.to_string(), serde_json::from_str(look)?);
    put(conn, &looks)
}

/// The totals chosen, for formulas that read them (`Table[[#Totals],[column]]`).
pub(crate) fn totals(conn: &duckdb::Connection) -> Result<BTreeMap<String, BTreeMap<String, TotalKind>>> {
    Ok(all(conn)?.into_iter().map(|(t, p)| (t, p.totals)).collect())
}

impl Workbook {
    /// Store a checked presentation, as an undoable change. What it leaves out about deleted
    /// columns stays, for when one is brought back.
    pub(crate) fn put_look(&mut self, table: &str, p: &Presentation) -> Result<()> {
        let mut looks = all(&self.conn)?;
        let before = looks.get(table).cloned().unwrap_or_default();
        let mut after = p.clone();
        let gone = crate::steps::is_gone;
        after.formats.extend(before.formats.iter().filter(|(c, _)| gone(c)).map(|(c, f)| (c.clone(), f.clone())));
        after.styles.extend(before.styles.iter().filter(|(c, _)| gone(c)).map(|(c, f)| (c.clone(), f.clone())));
        after.totals.extend(before.totals.iter().filter(|(c, _)| gone(c)).map(|(c, f)| (c.clone(), *f)));
        after.colors.extend(before.colors.iter().filter(|r| gone(&r.column) || r.value.contains(crate::steps::GONE)).cloned());
        let changes = changes(&before, &after)?;
        if changes.is_empty() {
            return Ok(());
        }
        // Formulas may read the totals.
        self.derived_sheets |= changes.iter().any(|c| c.part == "totals");
        self.name_step(label(&changes));
        self.note_part(Part::Look { table: table.to_string(), changes });
        looks.insert(table.to_string(), after);
        put(&self.conn, &looks)
    }

    /// Put a Table's look back as it was before (or after) a step.
    pub(crate) fn flip_look(&mut self, table: &str, changes: &[LookChange], undo: bool, what: &str) -> Result<()> {
        let mut looks = all(&self.conn)?;
        let mut o = object(&looks.get(table).cloned().unwrap_or_default())?;
        for c in changes {
            let (from, to) = if undo { (&c.after, &c.before) } else { (&c.before, &c.after) };
            let now = match &c.column {
                Some(column) => said(o.get(&c.part).and_then(|m| m.get(column))),
                None => said(o.get(&c.part)),
            };
            if now != *from {
                bail!(Conflict::values(format!("{what}: how {table:?} looks changed since; nothing was changed")));
            }
            let place = match &c.column {
                Some(column) => match o.entry(c.part.clone()).or_insert_with(|| Value::Object(Map::new())) {
                    Value::Object(m) => (m, column.as_str()),
                    _ => bail!("{what}: how {table:?} looks cannot be read"),
                },
                None => (&mut o, c.part.as_str()),
            };
            match to {
                Value::Null => { place.0.remove(place.1); }
                v => { place.0.insert(place.1.to_string(), v.clone()); }
            }
        }
        looks.insert(table.to_string(), serde_json::from_value(Value::Object(o))?);
        self.derived_sheets |= changes.iter().any(|c| c.part == "totals");
        put(&self.conn, &looks)
    }
}

// ------------------------------------------------------------------ reading

/// The numbers of a column that a scale or a bar can use.
fn finite(column: &Column) -> String {
    let c = format!("CAST({} AS DOUBLE)", ident(&column.name));
    format!("CASE WHEN isfinite({c}) THEN {c} END")
}

fn measure(db: &Db, base: &str, column: &Column, rule: u32, r: &ColumnColorRule) -> Result<Option<ColumnRuleValue>> {
    use ColumnCondition::*;
    let mut out = ColumnRuleValue { rule, at: None, low: None, mid: None, high: None };
    let c = ident(&column.name);
    match r.condition {
        AboveAverage | BelowAverage => {
            let at: Option<f64> = db.conn.query_row(&format!("SELECT avg({}) FROM ({base})", finite(column)), [], |r| r.get(0))?;
            out.at = at.map(Value::from);
            return Ok(out.at.is_some().then_some(out));
        }
        Top | Bottom => {
            let Some((n, percent)) = how_many(&r.value) else { return Ok(None) };
            let n = if percent {
                let held: i64 = db.conn.query_row(&format!("SELECT count({c}) FROM ({base})"), [], |r| r.get(0))?;
                ((held as f64 * n / 100.0).floor() as u64).max(1)
            } else {
                n as u64
            };
            let (end, way) = if r.condition == Top { ("min", "DESC") } else { ("max", "ASC") };
            let sql = format!("SELECT {} FROM (SELECT {c} FROM ({base}) WHERE {c} IS NOT NULL ORDER BY {c} {way} LIMIT {n})", wire::projection(column, &format!("{end}({c})")));
            let mut stmt = db.conn.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            let Some(row) = rows.next()? else { return Ok(None) };
            let v = wire::decode(wire::codec(&column.sql_type), row.get_ref(0)?);
            out.at = Some(v).filter(|v| !v.is_null());
            return Ok(out.at.is_some().then_some(out));
        }
        Scale | Bar => {}
        _ => return Ok(None),
    }
    let n = finite(column);
    let points: Vec<&ScalePoint> = r.scale.iter().flat_map(|s| [Some(&s.low), s.mid.as_ref(), Some(&s.high)]).flatten().collect();
    let shares: Vec<String> = points.iter().filter(|p| p.at == ScaleAt::Percentile).map(|p| format!(", quantile_cont({n}, {})", p.value.unwrap_or(0.0) / 100.0)).collect();
    let sql = format!("SELECT min({n}), max({n}){} FROM ({base})", shares.concat());
    let found: Vec<Option<f64>> = db.conn.query_row(&sql, [], |row| (0..shares.len() + 2).map(|i| row.get(i)).collect())?;
    let (Some(lowest), Some(highest)) = (found[0], found[1]) else { return Ok(None) };
    if let Some(b) = &r.bar {
        let low = b.low.unwrap_or(lowest.min(0.0));
        let high = b.high.unwrap_or(highest.max(0.0));
        (out.low, out.high) = (Some(low), Some(if high > low { high } else { low + 1.0 }));
        return Ok(Some(out));
    }
    let mut percentiles = found[2..].iter();
    let at: Vec<f64> = points
        .iter()
        .map(|p| match p.at {
            ScaleAt::Lowest => lowest,
            ScaleAt::Highest => highest,
            ScaleAt::Number => p.value.unwrap_or(0.0),
            ScaleAt::Percent => lowest + (highest - lowest) * p.value.unwrap_or(0.0) / 100.0,
            ScaleAt::Percentile => percentiles.next().copied().flatten().unwrap_or(lowest),
        })
        .collect();
    (out.low, out.high) = (at.first().copied(), at.last().copied());
    out.mid = (at.len() == 3).then(|| at[1]);
    Ok(Some(out))
}

fn marks(db: &Db, table: &str, base: &str, column: &Column, r: &ColumnColorRule, ids: &str) -> Result<Vec<i64>> {
    let sql = if r.condition == ColumnCondition::Formula {
        format!("SELECT {ID} FROM ({}) WHERE {ID} IN ({ids}) AND v", formula_select(db, table, r.value.trim(), base)?)
    } else {
        // Capital letters make no difference, as when repeated rows are looked for.
        let c = ident(&column.name);
        let key = if column.kind == Kind::Text { format!("lower(CAST({c} AS VARCHAR))") } else { c };
        let many = if r.condition == ColumnCondition::Duplicate { "> 1" } else { "= 1" };
        format!(
            "WITH b AS (SELECT {ID}, {key} AS k FROM ({base})),
                  shown AS (SELECT {ID}, k FROM b WHERE {ID} IN ({ids}) AND k IS NOT NULL AND CAST(k AS VARCHAR) <> '')
             SELECT {ID} FROM shown WHERE k IN (SELECT k FROM b WHERE k IN (SELECT k FROM shown) GROUP BY k HAVING count(*) {many})"
        )
    };
    let mut out: Vec<i64> = db.conn.prepare(&sql)?.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
    out.sort_unstable();
    Ok(out)
}

impl Reader {
    /// `f` with the Table's relation, all its records in it, and what its columns are.
    fn look<T>(&self, table: &str, mut f: impl FnMut(&Db, &Materialized, &str, &[Column], &Presentation) -> Result<T>) -> Result<T> {
        let db = self.db();
        if !db.table_exists(table)? {
            bail!("unknown table {table:?}");
        }
        let view = db.shared.table_view(table).id;
        db.with_view(view, |m| {
            let base = db.view_base(m, true)?;
            f(&db, m, &base, &db.columns(table)?, &crate::analysis::presentation(&db, table)?)
        })
    }

    /// The numbers the Table's colour rules go by now, over every record.
    pub fn table_rule_values(&self, table: &str) -> Result<Vec<ColumnRuleValue>> {
        self.look(table, |db, _, base, columns, p| {
            let mut out = Vec::new();
            for (i, r) in p.colors.iter().enumerate().filter(|(_, r)| r.condition.measured()) {
                if let Some(c) = columns.iter().find(|c| c.name == r.column && ordered(c.kind)) {
                    out.extend(measure(db, base, c, i as u32, r)?);
                }
            }
            Ok(out)
        })
    }

    /// Which of `records` meet the rules only the engine can work out: repeated values and
    /// formulas.
    pub fn table_rule_marks(&self, table: &str, records: &[i64]) -> Result<Vec<ColumnRuleMarks>> {
        if records.len() > MAX_MARKED {
            bail!(crate::limits::TooLarge(format!("at most {MAX_MARKED} records at once")));
        }
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let ids = records.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        self.look(table, |db, _, base, columns, p| {
            let mut out = Vec::new();
            for (i, r) in p.colors.iter().enumerate().filter(|(_, r)| r.condition.marked()) {
                let Some(c) = columns.iter().find(|c| c.name == r.column) else { continue };
                let rule = i as u32;
                out.push(match marks(db, table, base, c, r, &ids) {
                    Ok(records) => ColumnRuleMarks { rule, records, problem: None },
                    // One broken formula leaves the other rules standing.
                    Err(e) if r.condition == ColumnCondition::Formula => ColumnRuleMarks { rule, records: Vec::new(), problem: Some(format!("{e:#}")) },
                    Err(e) => return Err(e),
                });
            }
            Ok(out)
        })
    }

    /// The Table's row of totals: of the records its filters keep.
    pub fn table_totals(&self, table: &str) -> Result<Vec<ColumnTotal>> {
        self.look(table, |db, m, base, columns, p| {
            let wanted: Vec<(&Column, TotalKind)> = columns.iter().filter_map(|c| p.totals.get(&c.name).map(|k| (c, *k))).collect();
            if wanted.is_empty() {
                return Ok(Vec::new());
            }
            let asks: Vec<(String, wire::Codec)> = wanted
                .iter()
                .map(|(c, kind)| {
                    let name = ident(&c.name);
                    match (kind, wire::codec(&c.sql_type)) {
                        (TotalKind::Count, _) if c.kind == Kind::Text => (format!("count(CASE WHEN {name} <> '' THEN 1 END)"), wire::Codec::Native),
                        (TotalKind::Count, _) => (format!("count({name})"), wire::Codec::Native),
                        (TotalKind::Average, _) => (format!("avg({name})::DOUBLE"), wire::Codec::Native),
                        // Sums of whole numbers and decimals stay exact.
                        (TotalKind::Sum, _) if c.kind == Kind::Int => (format!("sum({name})::VARCHAR"), wire::Codec::IntText),
                        (TotalKind::Sum, wire::Codec::ExactText) => (format!("sum({name})::VARCHAR"), wire::Codec::ExactText),
                        (TotalKind::Sum, _) => (format!("sum({name})::DOUBLE"), wire::Codec::Native),
                        (TotalKind::Min | TotalKind::Max, codec) => {
                            let f = if *kind == TotalKind::Min { "min" } else { "max" };
                            (wire::projection(c, &format!("{f}({name})")), codec)
                        }
                    }
                })
                .collect();
            let shown = match &m.perm {
                None => "TRUE".to_string(),
                Some(p) => format!("{ID} IN (SELECT {ID} FROM {})", p.qualified()),
            };
            let sql = format!("SELECT {} FROM ({base}) WHERE {shown}", asks.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>().join(", "));
            let mut stmt = db.conn.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            let row = rows.next()?.ok_or_else(|| anyhow!("no totals"))?;
            wanted
                .iter()
                .zip(&asks)
                .enumerate()
                .map(|(i, ((c, kind), (_, codec)))| Ok(ColumnTotal { column: c.name.clone(), kind: *kind, value: wire::decode(*codec, row.get_ref(i)?) }))
                .collect()
        })
    }
}
