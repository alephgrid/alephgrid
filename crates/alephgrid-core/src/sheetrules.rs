//! S.10: conditional formatting and data validation on sheets. Rules are kept per sheet (by
//! its stable id) in the workbook and follow its rows and columns. Colour rules are drawn by the
//! client from the shown values; what a cell may hold is enforced here, before what is typed,
//! pasted from outside or written by an agent is applied. Results of formulas, and values that
//! were there before the rule, are not refused: `sheet_rule_problems` finds them.

use anyhow::{anyhow, bail, Result};
use ironcalc::base::cell::CellValue;
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{area_after, follow_areas, SheetThing};
use crate::sheets::{column_name, CellArea, SheetInput, Sheets};
use crate::sql::ident;
use crate::workbook::Workbook;
use crate::Reader;

/// A colour rule: cells of `area` meeting `condition` against `value` get `color` as fill.
/// Conditions: greater, less, equal, contains, empty, not_empty; `scale` shades every number by
/// its size (`scale`, or `value` "low,high" in older files), `bar` draws a bar as long as it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetColorRule {
    pub area: CellArea,
    pub condition: String,
    #[serde(default)]
    pub value: String,
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scale: Option<ColorScale>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bar: Option<DataBar>,
}

/// Two or three colours; a number between two points gets a mix of theirs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ColorScale {
    pub low: ScalePoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mid: Option<ScalePoint>,
    pub high: ScalePoint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ScalePoint {
    pub at: ScaleAt,
    /// For `number`, `percent` and `percentile`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value: Option<f64>,
    pub color: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ScaleAt {
    Lowest,
    Highest,
    Number,
    /// So far between the lowest and the highest.
    Percent,
    Percentile,
}

/// A bar in every cell of the area that holds a number. The colour is the rule's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct DataBar {
    /// The numbers with no bar and with a full one. Left out: zero or the lowest, the highest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub high: Option<f64>,
}

/// The numbers the points of a scale or a bar stand at now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct RuleScale {
    /// Which colour rule, by position.
    pub rule: u32,
    pub low: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mid: Option<f64>,
    pub high: f64,
}

/// What the cells of `area` may hold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetValidation {
    pub area: CellArea,
    /// Left out in older files: a list or a number, by what is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<RuleKind>,
    /// The allowed values of a list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub list: Vec<String>,
    /// Cells that hold the allowed values of a list, as they are now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from: Option<ListCells>,
    /// The least and the most: of a number, a date (its day number) or the length of a text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max: Option<f64>,
    /// Words a text has to contain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub contains: Option<String>,
    /// Mark what breaks the rule instead of refusing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub warn: bool,
    /// What to say when a value breaks the rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    List,
    Number,
    Whole,
    Date,
    Text,
}

/// Cells of a sheet, by the sheet's stable id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ListCells {
    pub sheet_id: u32,
    pub area: CellArea,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetRules {
    #[serde(default)]
    pub colors: Vec<SheetColorRule>,
    #[serde(default)]
    pub validations: Vec<SheetValidation>,
}

/// The values a cell with a list rule offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct RuleList {
    pub values: Vec<String>,
    /// There are more than fit.
    pub more: bool,
}

/// A cell that holds what its rule does not allow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct RuleProblem {
    pub row: u32,
    pub column: u32,
    pub why: String,
}

const CONDITIONS: &[&str] = &["greater", "less", "equal", "contains", "empty", "not_empty", "scale", "bar"];
/// Most values of a list.
const MAX_LIST: usize = 500;
/// Most problems named for one part of a sheet.
const MAX_PROBLEMS: usize = 1000;
/// Most cells looked at for one answer.
const MAX_CHECKED: u64 = 500_000;

impl SheetThing for SheetRules {
    const KEY: &'static str = "sheet_rules";
    const NAME: &'static str = "colour and validation rules";
    fn follow(&mut self, line: &StepLines) -> bool {
        let a = follow_areas(&mut self.colors, line, |r| &mut r.area);
        let b = follow_areas(&mut self.validations, line, |v| &mut v.area);
        a | b
    }
}

/// A list read from cells of the sheet `line` is about follows them, on whatever sheet the rule
/// is. False when nothing of `rules` reads there.
pub(crate) fn lists_follow(rules: &mut SheetRules, line: &StepLines) -> bool {
    let mut changed = false;
    for from in rules.validations.iter_mut().filter_map(|v| v.from.as_mut()).filter(|f| f.sheet_id == line.sheet) {
        // Cells that are gone leave the rule with what follows them, as a reference would read.
        if let Some(to) = area_after(&from.area, line) {
            changed |= to != from.area;
            from.area = to;
        }
    }
    changed
}

pub(crate) fn inside(a: &CellArea, row: u32, column: u32) -> bool {
    row >= a.row && row - a.row < a.rows && column >= a.column && column - a.column < a.columns
}

/// What a cell holds, or would hold once typed.
enum Held {
    Number(f64),
    Text,
}

fn typed_number(text: &str) -> Option<f64> {
    let locale = ironcalc::base::locale::get_locale("en").ok()?;
    ironcalc::base::formatter::format::number_typed(text, locale)
}

fn number_text(n: f64) -> String {
    format!("{n}")
}

/// Whether a number written so is a day or a time, and not an amount.
fn reads_as_date(shown: &str) -> bool {
    shown.replace(',', "").trim().parse::<f64>().is_err() && !shown.contains(['%', '$', '€', '£', '(']) && shown.contains(|c: char| c.is_ascii_digit())
}

fn day_text(n: f64) -> String {
    ironcalc::base::formatter::dates::from_excel_date(n.floor() as i64).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|_| number_text(n))
}

impl SheetValidation {
    fn is(&self) -> RuleKind {
        self.kind.unwrap_or(if self.list.is_empty() && self.from.is_none() { RuleKind::Number } else { RuleKind::List })
    }

    /// Why typed text is refused, if it is; `list` holds the allowed values of a list rule.
    /// Formulas and empty cells are not checked.
    fn refuses(&self, typed: &str, list: &[String]) -> Option<String> {
        if typed.is_empty() || typed.starts_with('=') {
            return None;
        }
        // A leading quote keeps what follows as text.
        if let Some(text) = typed.strip_prefix('\'') {
            return self.breaks(&Held::Text, text, list);
        }
        match typed_number(typed) {
            Some(n) => self.breaks(&Held::Number(n), typed, list),
            None => self.breaks(&Held::Text, typed, list),
        }
    }

    /// Why a cell that holds this, shown as `shown`, breaks the rule.
    fn breaks(&self, held: &Held, shown: &str, list: &[String]) -> Option<String> {
        let between = |n: f64, write: &dyn Fn(f64) -> String| {
            if self.min.is_none_or(|m| n >= m) && self.max.is_none_or(|m| n <= m) {
                return None;
            }
            Some(match (self.min, self.max) {
                (Some(a), Some(b)) => format!("from {} to {}", write(a), write(b)),
                (Some(a), None) => format!("{} or more", write(a)),
                (None, Some(b)) => format!("{} or less", write(b)),
                (None, None) => return None,
            })
        };
        let must = match (self.is(), held) {
            (RuleKind::List, _) => {
                let same = |v: &String| v == shown || matches!(held, Held::Number(n) if typed_number(v) == Some(*n));
                if list.iter().any(same) {
                    return None;
                }
                let some = list.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
                format!("one of {some}{}", if list.len() > 8 { " and others" } else { "" })
            }
            (RuleKind::Number, Held::Number(n)) => format!("a number {}", between(*n, &number_text)?),
            (RuleKind::Whole, Held::Number(n)) if n.fract() == 0.0 => format!("a whole number {}", between(*n, &number_text)?),
            (RuleKind::Date, Held::Number(n)) if reads_as_date(shown) => format!("a date {}", between(*n, &day_text)?.replace("or more", "or later").replace("or less", "or earlier")),
            (RuleKind::Number, _) => "a number".into(),
            (RuleKind::Whole, _) => "a whole number".into(),
            (RuleKind::Date, _) => "a date, such as 2026-01-31".into(),
            (RuleKind::Text, _) => {
                let missing = self.contains.as_ref().filter(|c| !shown.to_lowercase().contains(&c.to_lowercase()));
                match missing {
                    Some(c) => format!("text that contains {c:?}"),
                    None => format!("text of {} characters", between(shown.chars().count() as f64, &number_text)?),
                }
            }
        };
        let short: String = shown.chars().take(60).collect();
        Some(match self.message.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            Some(m) => m.to_string(),
            None => format!("{short:?} is not allowed here: it must be {must}"),
        })
    }

    fn check(&self) -> Result<()> {
        let kind = self.is();
        if kind == RuleKind::List {
            if self.list.is_empty() == self.from.is_none() {
                bail!("a list rule needs its values, or the cells that hold them");
            }
            if self.list.len() > MAX_LIST {
                bail!("a list takes at most {MAX_LIST} values");
            }
            if self.list.iter().any(|v| v.chars().count() > 256) {
                bail!("a value of a list takes at most 256 characters");
            }
            if let Some(f) = &self.from {
                f.area.check("list")?;
            }
        } else if self.kind.is_none() && self.min.is_none() && self.max.is_none() {
            bail!("a validation rule needs a list or a number range");
        }
        if [self.min, self.max].into_iter().flatten().any(|v| !v.is_finite()) {
            bail!("the limits of a rule are numbers");
        }
        if matches!((self.min, self.max), (Some(a), Some(b)) if a > b) {
            bail!("the least is more than the most");
        }
        if kind == RuleKind::Text && self.min.is_none() && self.max.is_none() && self.contains.as_deref().unwrap_or("").is_empty() {
            bail!("a text rule needs a length or words to contain");
        }
        if [&self.message, &self.contains].into_iter().flatten().any(|t| t.chars().count() > 256) {
            bail!("the words of a rule take at most 256 characters");
        }
        Ok(())
    }
}

impl SheetColorRule {
    fn check(&self) -> Result<()> {
        if !CONDITIONS.contains(&self.condition.as_str()) {
            bail!("unknown condition {:?}", self.condition);
        }
        let mut colors = vec![&self.color];
        if let Some(s) = &self.scale {
            for p in [Some(&s.low), s.mid.as_ref(), Some(&s.high)].into_iter().flatten() {
                colors.push(&p.color);
                match (p.at, p.value) {
                    (ScaleAt::Lowest | ScaleAt::Highest, _) => {}
                    (ScaleAt::Number, Some(v)) if v.is_finite() => {}
                    (ScaleAt::Percent | ScaleAt::Percentile, Some(v)) if (0.0..=100.0).contains(&v) => {}
                    (ScaleAt::Number, _) => bail!("a point of a colour scale needs its number"),
                    _ => bail!("a point of a colour scale is from 0 to 100 percent"),
                }
            }
        }
        if let Some(b) = &self.bar {
            if [b.low, b.high].into_iter().flatten().any(|v| !v.is_finite()) || matches!((b.low, b.high), (Some(a), Some(z)) if a >= z) {
                bail!("a bar goes from a smaller number to a larger one");
            }
        }
        if (self.condition == "bar") != self.bar.is_some() || (self.scale.is_some() && self.condition != "scale") {
            bail!("a rule draws a scale or a bar, or fills the cells that meet its condition");
        }
        if !colors.iter().all(|c| crate::sheets::is_hex_color(c)) {
            bail!("colours are written #RRGGBB");
        }
        Ok(())
    }

    /// Where the points of its scale or bar are, for these numbers (sorted).
    fn points(&self, rule: u32, sorted: &[f64]) -> Option<RuleScale> {
        let (lowest, highest) = (*sorted.first()?, *sorted.last()?);
        if let Some(b) = &self.bar {
            let low = b.low.unwrap_or(lowest.min(0.0));
            let high = b.high.unwrap_or(highest.max(0.0));
            return Some(RuleScale { rule, low, mid: None, high: if high > low { high } else { low + 1.0 } });
        }
        let s = self.scale.as_ref()?;
        let at = |p: &ScalePoint| {
            let share = p.value.unwrap_or(0.0) / 100.0;
            match p.at {
                ScaleAt::Lowest => lowest,
                ScaleAt::Highest => highest,
                ScaleAt::Number => p.value.unwrap_or(0.0),
                ScaleAt::Percent => lowest + (highest - lowest) * share,
                ScaleAt::Percentile => {
                    let place = share * (sorted.len() - 1) as f64;
                    let (a, b) = (sorted[place.floor() as usize], sorted[place.ceil() as usize]);
                    a + (b - a) * place.fract()
                }
            }
        };
        Some(RuleScale { rule, low: at(&s.low), mid: s.mid.as_ref().map(at), high: at(&s.high) })
    }
}

impl Sheets {
    /// The filled cells of an area: what each holds and shows. Formulas give their result.
    fn held(&self, index: u32, area: &CellArea, mut each: impl FnMut(u32, u32, Held, &str)) -> Result<()> {
        let m = self.model()?;
        let model = m.get_model();
        let ws = model.workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut left = MAX_CHECKED;
        let last_row = ws.dimension().max_row.min(area.row.saturating_add(area.rows).min(crate::sheets::MAX_ROWS) as i32);
        for row in area.row as i32 + 1..=last_row {
            for (column, _) in ws.sheet_data.cells_in_row_between(row, area.column as i32 + 1, area.column.saturating_add(area.columns).min(crate::sheets::MAX_COLUMNS) as i32) {
                left = left.checked_sub(1).ok_or_else(|| anyhow!(crate::limits::TooLarge("that is too many cells to check at once".into())))?;
                let shown = m.get_formatted_cell_value(index, row, column).unwrap_or_default();
                let (r, c) = (row as u32 - 1, column as u32 - 1);
                match model.get_cell_value_by_index(index, row, column) {
                    Ok(CellValue::Number(n)) => each(r, c, Held::Number(n), &shown),
                    Ok(CellValue::String(s)) if !s.is_empty() => each(r, c, Held::Text, &s),
                    Ok(CellValue::Boolean(_)) => each(r, c, Held::Text, &shown),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// The values list rules read, by rule: what a check needs beside the rules.
type Lists = Vec<Vec<String>>;

impl Sheets {
    /// The different texts shown in an area, row by row.
    fn shown_values(&self, index: u32, area: &CellArea) -> Result<Vec<String>> {
        let (mut out, mut seen) = (Vec::new(), std::collections::HashSet::new());
        self.held(index, area, |_, _, _, shown| {
            if !shown.is_empty() && out.len() <= MAX_LIST && seen.insert(shown.to_string()) {
                out.push(shown.to_string());
            }
        })?;
        Ok(out)
    }

    /// Where the sheet with a stable id is now.
    pub(crate) fn index_of(&self, sheet_id: u32) -> Option<u32> {
        self.list().into_iter().map(|i| i.index).find(|i| self.sheet_id(*i).ok() == Some(sheet_id))
    }
}

macro_rules! list_reads {
    ($on:ty) => {
        impl $on {
            /// The different values of a Table's column that `area` lies on, in Table order.
            fn table_list(&self, sheet: u32, area: &CellArea) -> Result<Option<Vec<String>>> {
                for t in self.sheet_tables(Some(sheet))? {
                    let columns = t.shown_columns();
                    let Some(c) = area.column.checked_sub(t.column).and_then(|i| columns.get(i as usize)) else { continue };
                    let c = ident(c);
                    let sql = format!(
                        "SELECT v FROM (SELECT CAST({c} AS VARCHAR) AS v, min(_rf_ord) AS at FROM ({}) WHERE {c} IS NOT NULL GROUP BY 1) WHERE v <> '' ORDER BY at LIMIT {}",
                        self.db().relation(&t.table)?,
                        MAX_LIST + 1
                    );
                    let mut stmt = self.conn.prepare(&sql)?;
                    let values = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<Vec<_>>>()?;
                    return Ok(Some(values));
                }
                Ok(None)
            }

            fn rule_lists(&self, rules: &[SheetValidation]) -> Result<Lists> {
                rules.iter().map(|v| self.rule_values(v)).collect()
            }

            /// The allowed values of a list rule. The sheets are locked for one step at a time:
            /// finding a Table locks them itself.
            fn rule_values(&self, v: &SheetValidation) -> Result<Vec<String>> {
                let Some(from) = v.from.as_ref().filter(|_| v.is() == RuleKind::List) else { return Ok(v.list.clone()) };
                // The sheet with that id may be gone: nothing is allowed then, and the rule says so.
                let found = self.sheets().index_of(from.sheet_id);
                let Some(index) = found else { return Ok(vec![]) };
                if let Some(values) = self.table_list(index, &from.area)? {
                    return Ok(values);
                }
                self.sheets().shown_values(index, &from.area)
            }

            /// The colour and validation rules of a sheet.
            pub fn sheet_rules(&self, sheet: u32) -> Result<SheetRules> {
                self.thing(sheet)
            }
        }
    };
}
list_reads!(Workbook);
list_reads!(Reader);

impl Workbook {
    /// Replace a sheet's rules (at most 100 of each kind).
    pub fn set_sheet_rules(&mut self, sheet: u32, rules: SheetRules) -> Result<()> {
        if rules.colors.len() > 100 || rules.validations.len() > 100 {
            bail!("a sheet takes at most 100 colour rules and 100 validation rules");
        }
        rules.colors.iter().try_for_each(SheetColorRule::check)?;
        rules.validations.iter().try_for_each(SheetValidation::check)?;
        self.expect_unlocked(sheet)?;
        self.put_thing(sheet, &rules)
    }

    /// Refuse cell inputs the sheet's validation rules do not allow (before writing them).
    pub fn check_sheet_inputs(&self, sheet: u32, inputs: &[SheetInput]) -> Result<()> {
        let mut rules = self.sheet_rules(sheet)?.validations;
        rules.retain(|v| !v.warn && inputs.iter().any(|i| inside(&v.area, i.row, i.column)));
        if rules.is_empty() {
            return Ok(());
        }
        let lists = self.rule_lists(&rules)?;
        for i in inputs {
            for (v, list) in rules.iter().zip(&lists).filter(|(v, _)| inside(&v.area, i.row, i.column)) {
                if let Some(why) = v.refuses(&i.value, list) {
                    bail!("{}{}: {why}", column_name(i.column), i.row + 1);
                }
            }
        }
        Ok(())
    }
}

impl Reader {
    /// The values the list rule of a cell offers; none when it has no such rule.
    pub fn sheet_rule_list(&self, sheet: u32, row: u32, column: u32) -> Result<RuleList> {
        let rules: Vec<SheetValidation> = self.sheet_rules(sheet)?.validations.into_iter().filter(|v| v.is() == RuleKind::List && inside(&v.area, row, column)).take(1).collect();
        let mut values = self.rule_lists(&rules)?.pop().unwrap_or_default();
        let more = values.len() > MAX_LIST;
        values.truncate(MAX_LIST);
        Ok(RuleList { values, more })
    }

    /// The cells of an area that hold what their rule does not allow, results of formulas too.
    pub fn sheet_rule_problems(&self, sheet: u32, area: CellArea) -> Result<Vec<RuleProblem>> {
        let rules: Vec<SheetValidation> = self.sheet_rules(sheet)?.validations;
        let mut out = Vec::new();
        if rules.is_empty() {
            return Ok(out);
        }
        let lists = self.rule_lists(&rules)?;
        self.sheets().held(sheet, &area, |row, column, held, shown| {
            if out.len() >= MAX_PROBLEMS {
                return;
            }
            let why = rules.iter().zip(&lists).filter(|(v, _)| inside(&v.area, row, column)).find_map(|(v, list)| v.breaks(&held, shown, list));
            out.extend(why.map(|why| RuleProblem { row, column, why }));
        })?;
        Ok(out)
    }

    /// Where the points of the sheet's colour scales and bars are now.
    pub fn sheet_rule_scales(&self, sheet: u32) -> Result<Vec<RuleScale>> {
        let rules = self.sheet_rules(sheet)?;
        let mut out = Vec::new();
        for (i, r) in rules.colors.iter().enumerate().filter(|(_, r)| r.scale.is_some() || r.bar.is_some()) {
            let mut numbers = Vec::new();
            self.sheets().held(sheet, &r.area, |_, _, held, _| if let Held::Number(n) = held { numbers.push(n) })?;
            numbers.sort_by(f64::total_cmp);
            out.extend(r.points(i as u32, &numbers));
        }
        Ok(out)
    }
}
