//! S.10: conditional formatting and data validation on sheets. Rules are kept per sheet (by
//! its stable id) in the workbook and follow its rows and columns. Colour rules are drawn by the
//! client from the shown values; what a cell may hold is enforced here, before what is typed,
//! pasted from outside or written by an agent is applied. Results of formulas, and values that
//! were there before the rule, are not refused: `sheet_rule_problems` finds them.

use std::borrow::Cow;

use anyhow::{anyhow, bail, Result};
use ironcalc::base::cell::CellValue;
use ironcalc::base::{LineChange, StepLines};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{area_after, follow_areas, line_after, SheetThing};
use crate::sheets::{column_name, is_truth_value, CellArea, PasteMode, PasteShape, PastedCell, SheetInput, Sheets, TEXT_FORMAT};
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
    /// The heading of that message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// How a person hears about it. `warning` asks whether to keep the value and `information`
    /// says so and keeps it: both go with `warn`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub alert: Option<AlertStyle>,
    /// What to say beside the cell while it is selected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub prompt_title: Option<String>,
    /// For `custom`: a formula that is true for what is allowed, as `=B2>0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub formula: Option<String>,
    /// The cell the formula is written for; the first of the area when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub formula_at: Option<RuleCell>,
    /// Draw the values of a list as chips.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub chips: bool,
    /// The colours somebody chose for chips; the others get one in turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ChipColor>>")]
    pub chip_colors: Vec<ChipColor>,
    /// A cell may hold several values of the list, as `red, green`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub several: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    List,
    Number,
    Whole,
    Date,
    /// A time of day; its limits are parts of a day, so 0.5 is noon.
    Time,
    Text,
    /// Whatever makes `formula` true.
    Custom,
    /// TRUE or FALSE, drawn as a checkbox.
    Checkbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AlertStyle {
    Stop,
    Warning,
    Information,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RuleCell {
    pub row: u32,
    pub column: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ChipColor {
    pub value: String,
    /// One of the names in [`CHIP_COLORS`].
    pub color: String,
}

/// The colours a chip may have. The client has a light and a dark tone for each.
pub const CHIP_COLORS: &[&str] = &["gray", "green", "teal", "red", "pink", "olive", "brown", "slate"];

/// What a value about to be entered would break.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RuleAnswer {
    pub alert: AlertStyle,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
}

/// What putting checkboxes in cells did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Checkboxes {
    /// Empty cells that now hold FALSE.
    pub filled: u32,
    /// Cells left as they were, because they hold something else.
    pub others: u32,
}

/// Cells of a sheet, by the sheet's stable id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ListCells {
    pub sheet_id: u32,
    pub area: CellArea,
}

impl ListCells {
    /// Follow the cells to where they are now. Without any left the area has no rows, and the list
    /// offers nothing. True when that changed something.
    pub(crate) fn follow(&mut self, to: Option<CellArea>) -> bool {
        if self.area.rows == 0 {
            return false;
        }
        let to = to.unwrap_or(CellArea { rows: 0, ..self.area });
        std::mem::replace(&mut self.area, to) != to
    }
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
/// Most cells made checkboxes at once.
const MAX_CHECKBOXES: u64 = 10_000;
/// Most cells of a workbook that has rules by formula: they are checked on a copy.
const MAX_COPIED: usize = 500_000;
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
/// is. False when nothing of `rules` changed. `tables` are the columns (first, end) of the Tables
/// on that sheet: a list read from one stays when the ordinary rows beside it change.
pub(crate) fn lists_follow(rules: &mut SheetRules, line: &StepLines, tables: &[(u32, u32)]) -> bool {
    let mut changed = false;
    for from in rules.validations.iter_mut().filter_map(|v| v.from.as_mut()).filter(|f| f.sheet_id == line.sheet) {
        if line.rows && tables.iter().any(|(first, end)| (*first..*end).contains(&from.area.column)) {
            continue;
        }
        changed |= from.follow(area_after(&from.area, line));
    }
    changed
}

pub(crate) fn inside(a: &CellArea, row: u32, column: u32) -> bool {
    row >= a.row && row - a.row < a.rows && column >= a.column && column - a.column < a.columns
}

/// The cells two areas share.
fn common(a: &CellArea, b: &CellArea) -> Option<CellArea> {
    let (row, column) = (a.row.max(b.row), a.column.max(b.column));
    let end = (a.row.saturating_add(a.rows).min(b.row.saturating_add(b.rows)), a.column.saturating_add(a.columns).min(b.column.saturating_add(b.columns)));
    (row < end.0 && column < end.1).then(|| CellArea { row, column, rows: end.0 - row, columns: end.1 - column })
}

/// What is left of `a` without `b`: up to four areas.
pub(crate) fn area_without(a: &CellArea, b: &CellArea) -> Vec<CellArea> {
    let Some(x) = common(a, b) else { return vec![*a] };
    let (end, x_end) = (a.row + a.rows, x.row + x.rows);
    let (right, x_right) = (a.column + a.columns, x.column + x.columns);
    [
        CellArea { rows: x.row - a.row, ..*a },
        CellArea { row: x_end, rows: end - x_end, ..*a },
        CellArea { row: x.row, rows: x.rows, column: a.column, columns: x.column - a.column },
        CellArea { row: x.row, rows: x.rows, column: x_right, columns: right - x_right },
    ].into_iter().filter(|p| p.rows > 0 && p.columns > 0).collect()
}

/// A formula with the name of a sheet changed, in references and not in texts.
fn renamed(formula: &str, from: &str, to: &str) -> String {
    let quote = |s: &str| format!("'{}'!", s.replace('\'', "''"));
    let (quoted, plain) = (quote(from).to_lowercase(), format!("{from}!").to_lowercase());
    let (mut out, mut rest, mut before) = (String::new(), formula, ' ');
    while let Some(c) = rest.chars().next() {
        let starts = |p: &str| rest.char_indices().map(|(i, _)| i).chain([rest.len()]).find(|i| rest[..*i].to_lowercase() == p);
        let word = before.is_alphanumeric() || ['_', '.', '\''].contains(&before);
        let name = if c == '\'' { starts(&quoted) } else if !word { starts(&plain) } else { None };
        let len = match (name, c) {
            (Some(n), _) => { out += &quote(to); before = '!'; rest = &rest[n..]; continue; }
            // A text or another quoted name is copied whole.
            (None, '"' | '\'') => rest[1..].find(c).map_or(rest.len(), |i| i + 2),
            _ => c.len_utf8(),
        };
        out += &rest[..len];
        before = rest[..len].chars().last().unwrap_or(' ');
        rest = &rest[len..];
    }
    out
}

/// What a cell holds, or would hold once typed.
enum Held {
    Number(f64),
    Text,
}

/// How a cell reads the text of an input: the number it makes there, when the text alone does not
/// say it, and whether the day comes first in a date.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReadAs {
    pub number: Option<f64>,
    pub day_first: bool,
}

/// The number that `text` makes when it is typed; `day_first` as the cell's date format has it.
pub(crate) fn typed_number(text: &str, day_first: bool) -> Option<f64> {
    if let Some((time, _)) = crate::sheets::times::typed_time(text, day_first) {
        return Some(time);
    }
    let locale = ironcalc::base::locale::get_locale("en").ok()?;
    if day_first {
        return ironcalc::base::formatter::format::number_typed_day_first(text, locale);
    }
    ironcalc::base::formatter::format::number_typed(text, locale)
}

fn number_text(n: f64) -> String {
    format!("{n}")
}

/// Whether a number written so is a day or a time, and not an amount.
fn reads_as_date(shown: &str) -> bool {
    shown.replace(',', "").trim().parse::<f64>().is_err() && !shown.contains(['%', '$', '€', '£', '(']) && shown.contains(|c: char| c.is_ascii_digit())
}

/// A part of a day as people write it.
fn time_text(n: f64) -> String {
    let seconds = (n.rem_euclid(1.0) * 86_400.0).round() as u64;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if n >= 1.0 { "24:00".into() } else if s == 0 { format!("{h:02}:{m:02}") } else { format!("{h:02}:{m:02}:{s:02}") }
}

fn day_text(n: f64) -> String {
    ironcalc::base::formatter::dates::from_excel_date(n.floor() as i64).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|_| number_text(n))
}

impl SheetValidation {
    /// A rule for `area` that says nothing yet.
    pub(crate) fn new(area: CellArea) -> SheetValidation {
        SheetValidation {
            area, kind: None, list: vec![], from: None, min: None, max: None, contains: None, warn: false, message: None, title: None, alert: None,
            prompt: None, prompt_title: None, formula: None, formula_at: None, chips: false, chip_colors: vec![], several: false,
        }
    }

    pub(crate) fn is(&self) -> RuleKind {
        self.kind.unwrap_or(if self.list.is_empty() && self.from.is_none() { RuleKind::Number } else { RuleKind::List })
    }

    /// Why typed text is refused, if it is; `list` holds the allowed values of a list rule.
    /// Formulas and empty cells are not checked, and rules by formula are not looked at here.
    /// `number`: what the cell reads the text as, when its format counts hours past 24.
    fn refuses(&self, typed: &str, number: Option<f64>, list: &[String], day_first: bool) -> Option<String> {
        if typed.is_empty() || typed.starts_with('=') {
            return None;
        }
        // A leading quote keeps what follows as text.
        if let Some(text) = typed.strip_prefix('\'') {
            return self.breaks(&Held::Text, text, list, day_first);
        }
        match number.or_else(|| typed_number(typed, day_first)) {
            Some(n) => self.breaks(&Held::Number(n), typed, list, day_first),
            None => self.breaks(&Held::Text, typed, list, day_first),
        }
    }

    /// Why a cell that holds this, shown as `shown`, breaks the rule.
    fn breaks(&self, held: &Held, shown: &str, list: &[String], day_first: bool) -> Option<String> {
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
            (RuleKind::Custom, _) => return None,
            (RuleKind::Checkbox, _) if ["true", "false"].iter().any(|b| shown.eq_ignore_ascii_case(b)) => return None,
            (RuleKind::Checkbox, _) => "TRUE or FALSE".into(),
            (RuleKind::Time, Held::Number(n)) if (0.0..1.0).contains(n) && reads_as_date(shown) => format!("a time {}", between(*n, &time_text)?.replace("or more", "or later").replace("or less", "or earlier")),
            // Text that reads as a time, as in a cell of text.
            (RuleKind::Time, Held::Text) => match ironcalc::base::formula_rule::typed_time(shown) {
                Some(n) => format!("a time {}", between(n, &time_text)?.replace("or more", "or later").replace("or less", "or earlier")),
                None => "a time of day, such as 14:30".into(),
            },
            (RuleKind::Time, _) => "a time of day, such as 14:30".into(),
            (RuleKind::List, _) if self.several && shown.split(',').all(|one| list.iter().any(|v| v == one.trim())) => return None,
            (RuleKind::List, _) => {
                let same = |v: &String| v == shown || matches!(held, Held::Number(n) if typed_number(v, day_first) == Some(*n));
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
        Some(self.says(shown, &format!("it must be {must}")))
    }

    /// The words for a value that breaks the rule.
    fn says(&self, shown: &str, must: &str) -> String {
        let short: String = shown.chars().take(60).collect();
        match self.message.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            Some(m) => m.to_string(),
            None => format!("{short:?} is not allowed here: {must}"),
        }
    }

    fn breaks_formula(&self, shown: &str) -> String {
        self.says(shown, &format!("the rule {} is not met", self.formula.as_deref().unwrap_or("")))
    }

    /// The rule's formula without `=`, and the cell it is written for.
    pub(crate) fn formula_parts(&self) -> Option<(&str, RuleCell)> {
        let f = self.formula.as_deref().filter(|_| self.is() == RuleKind::Custom)?.trim();
        Some((f.strip_prefix('=').unwrap_or(f), self.formula_at.unwrap_or(RuleCell { row: self.area.row, column: self.area.column })))
    }

    /// Fill in what other fields say already, so that every reader finds it in one place.
    fn settle(&mut self) {
        if self.alert.is_some_and(|a| a != AlertStyle::Stop) {
            self.warn = true;
        }
        if self.is() == RuleKind::Custom {
            self.formula_at.get_or_insert(RuleCell { row: self.area.row, column: self.area.column });
        } else {
            self.formula = None;
            self.formula_at = None;
        }
    }

    fn check(&self) -> Result<()> {
        let kind = self.is();
        if kind == RuleKind::Custom {
            match self.formula_parts() {
                Some((f, _)) if !f.trim().is_empty() && f.chars().count() <= 1_000 => {}
                Some((f, _)) if !f.trim().is_empty() => bail!("the formula of a rule takes at most 1,000 characters"),
                _ => bail!("a rule by formula needs its formula, such as =B2>0"),
            }
        }
        if self.warn && self.alert == Some(AlertStyle::Stop) {
            bail!("a rule refuses a value or marks it, not both");
        }
        if kind != RuleKind::List && (self.chips || self.several) {
            bail!("chips and several values are for lists");
        }
        if self.several && self.list.iter().any(|v| v.contains(',')) {
            bail!("a list that allows several values has no commas inside a value");
        }
        if self.chip_colors.len() > MAX_LIST || self.chip_colors.iter().any(|c| !CHIP_COLORS.contains(&c.color.as_str())) {
            bail!("a chip is one of these colours: {}", CHIP_COLORS.join(", "));
        }
        if kind == RuleKind::Time && [self.min, self.max].into_iter().flatten().any(|v| !(0.0..=1.0).contains(&v)) {
            bail!("the limits of a time are between 00:00 and 24:00");
        }
        if [&self.title, &self.prompt_title].into_iter().flatten().any(|t| t.chars().count() > 64) {
            bail!("a heading takes at most 64 characters");
        }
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
                // Without rows its cells were deleted. The rule stays, to be given others.
                CellArea { rows: f.area.rows.max(1), ..f.area }.check("list")?;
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
        if [&self.message, &self.contains, &self.prompt].into_iter().flatten().any(|t| t.chars().count() > 256) {
            bail!("the words of a rule take at most 256 characters");
        }
        Ok(())
    }
}

/// Whether a colour scale and a bar can be drawn as they are written.
pub(crate) fn check_scale_and_bar(scale: Option<&ColorScale>, bar: Option<&DataBar>) -> Result<()> {
    if let Some(s) = scale {
        for p in [Some(&s.low), s.mid.as_ref(), Some(&s.high)].into_iter().flatten() {
            if !crate::sheets::is_hex_color(&p.color) {
                bail!("colours are written #RRGGBB");
            }
            match (p.at, p.value) {
                (ScaleAt::Lowest | ScaleAt::Highest, _) => {}
                (ScaleAt::Number, Some(v)) if v.is_finite() => {}
                (ScaleAt::Percent | ScaleAt::Percentile, Some(v)) if (0.0..=100.0).contains(&v) => {}
                (ScaleAt::Number, _) => bail!("a point of a colour scale needs its number"),
                _ => bail!("a point of a colour scale is from 0 to 100 percent"),
            }
        }
    }
    if let Some(b) = bar {
        if [b.low, b.high].into_iter().flatten().any(|v| !v.is_finite()) || matches!((b.low, b.high), (Some(a), Some(z)) if a >= z) {
            bail!("a bar goes from a smaller number to a larger one");
        }
    }
    Ok(())
}

impl SheetColorRule {
    fn check(&self) -> Result<()> {
        if !CONDITIONS.contains(&self.condition.as_str()) {
            bail!("unknown condition {:?}", self.condition);
        }
        check_scale_and_bar(self.scale.as_ref(), self.bar.as_ref())?;
        if (self.condition == "bar") != self.bar.is_some() || (self.scale.is_some() && self.condition != "scale") {
            bail!("a rule draws a scale or a bar, or fills the cells that meet its condition");
        }
        if !crate::sheets::is_hex_color(&self.color) {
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
    fn held_in(&self, index: u32, area: &CellArea, mut each: impl FnMut(u32, u32, Held, &str)) -> Result<()> {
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

/// Cells a rule by formula does not allow, by the rule's position.
type Unmet = std::collections::HashSet<(usize, u32, u32)>;

impl Sheets {
    /// Whether the date format of a cell has the day before the month, so typed dates are read so.
    fn day_first(&self, sheet: u32, row: u32, column: u32) -> bool {
        let style = self.model().ok().and_then(|m| m.get_cell_style(sheet, row as i32 + 1, column as i32 + 1).ok());
        style.is_some_and(|s| ironcalc::base::formatter::format::is_day_first_date_format(&s.num_fmt))
    }

    /// How its cell reads an input: a time is a number in cells that are not for text, and one of
    /// more than 24 hours in some.
    pub(crate) fn read_as(&self, sheet: u32, i: &SheetInput) -> ReadAs {
        let day_first = self.day_first(sheet, i.row, i.column);
        let counted = self.model().ok().and_then(|m| crate::sheets::times::counted_time(m, sheet, i.row, i.column, &i.value));
        let typed = || crate::sheets::times::typed_time(&i.value, day_first).filter(|_| self.number_format(sheet, i.row, i.column).is_ok_and(|f| f != TEXT_FORMAT));
        ReadAs { number: counted.or_else(|| typed().map(|(n, _)| n)), day_first }
    }

    /// Which cells break the rules by formula. `typed` are values not entered yet: they are put
    /// in a copy, and the formulas read them there. Other formulas give the results they have.
    fn unmet(&self, index: u32, rules: &[SheetValidation], cells: &[(u32, u32)], typed: &[(&SheetInput, ReadAs)]) -> Result<Unmet> {
        let mut out = Unmet::new();
        if cells.is_empty() || !rules.iter().any(|v| v.is() == RuleKind::Custom) {
            return Ok(out);
        }
        let model = self.model()?.get_model();
        if model.workbook.worksheets.iter().map(|w| w.sheet_data.cells().count()).sum::<usize>() > MAX_COPIED {
            bail!(crate::limits::TooLarge(format!("rules by formula work in workbooks with at most {MAX_COPIED} cells outside Tables")));
        }
        let mut copy = model.copy_to_read().map_err(|e| anyhow!(e))?;
        copy.set_evaluation_limits(crate::limits::SHEET_EVALUATION_CELLS, None);
        for (i, read) in typed {
            let value = read.number.map_or_else(|| i.value.clone(), |n| n.to_string());
            copy.set_user_input(index, i.row as i32 + 1, i.column as i32 + 1, value).map_err(|e| anyhow!(e))?;
        }
        for (n, v) in rules.iter().enumerate() {
            let Some((formula, at)) = v.formula_parts() else { continue };
            let own: Vec<(u32, u32)> = cells.iter().copied().filter(|(r, c)| inside(&v.area, *r, *c)).collect();
            let from_one: Vec<(i32, i32)> = own.iter().map(|(r, c)| (*r as i32 + 1, *c as i32 + 1)).collect();
            let held = copy.evaluate_rule(formula, index, (at.row as i32 + 1, at.column as i32 + 1), &from_one).map_err(|e| anyhow!("the rule {formula:?} could not be worked out: {e}"))?;
            out.extend(own.iter().zip(held).filter(|(_, ok)| !ok).map(|((r, c), _)| (n, *r, *c)));
        }
        Ok(out)
    }

    /// A rule's formula after `line`, with the cell it is then written for.
    fn formula_after(&self, sheet_id: u32, v: &SheetValidation, line: &StepLines) -> Option<(String, RuleCell)> {
        let (index, changed) = (self.index_of(sheet_id)?, self.index_of(line.sheet)?);
        let (formula, at) = v.formula_parts()?;
        // The cell it is written for may be deleted: then the next one that stays stands in.
        let mut kept = at;
        if sheet_id == line.sheet && line.change == LineChange::Deleted {
            let (first, n) = (line.at as u32 - 1, line.count as u32);
            let place = if line.rows { &mut kept.row } else { &mut kept.column };
            if *place >= first && *place < first + n {
                *place = first + n;
            }
        }
        let one = |c: RuleCell| (c.row as i32 + 1, c.column as i32 + 1);
        let text = self.model().ok()?.get_model().rule_after(formula, index, one(at), one(kept), line, changed)?;
        if sheet_id == line.sheet {
            let place = if line.rows { &mut kept.row } else { &mut kept.column };
            *place = line_after(*place, line)?;
        }
        Some((format!("={text}"), kept))
    }

    /// The same formula, written for another cell.
    pub(crate) fn formula_for(&self, index: u32, v: &SheetValidation, cell: RuleCell) -> Option<String> {
        let (formula, at) = v.formula_parts()?;
        let still = StepLines { sheet: 0, rows: true, at: i32::MAX, count: 0, change: LineChange::Inserted };
        self.model().ok()?.get_model().rule_after(formula, index, (at.row as i32 + 1, at.column as i32 + 1), (cell.row as i32 + 1, cell.column as i32 + 1), &still, index)
    }
    /// The different texts shown in an area, row by row.
    fn shown_values(&self, index: u32, area: &CellArea) -> Result<Vec<String>> {
        let (mut out, mut seen) = (Vec::new(), std::collections::HashSet::new());
        self.held_in(index, area, |_, _, _, shown| {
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
                // Its cells were deleted. What stands there now is something else.
                if from.area.rows == 0 { return Ok(vec![]); }
                // The sheet with that id may be gone: nothing is allowed then, and the rule says so.
                // One on a hidden sheet offers its values like any other.
                let _hidden = crate::sheets::HiddenToo::new();
                let found = self.sheets().index_of(from.sheet_id);
                let Some(index) = found else { return Ok(vec![]) };
                if let Some(values) = self.table_list(index, &from.area)? {
                    return Ok(values);
                }
                self.sheets().shown_values(index, &from.area)
            }

            /// `inputs` as a person enters them: in a cell with the format Text they stay text, but
            /// a checkbox there takes TRUE and FALSE.
            pub(crate) fn as_typed<'a>(&self, sheet: u32, inputs: &'a [SheetInput]) -> Result<Cow<'a, [SheetInput]>> {
                let mut out = self.sheets().kept_as_text(sheet, inputs);
                if let Cow::Owned(kept) = &mut out {
                    let boxes = self.checkbox_areas(sheet)?;
                    for (k, i) in kept.iter_mut().zip(inputs) {
                        if is_truth_value(&i.value) && boxes.iter().any(|a| inside(a, i.row, i.column)) {
                            k.value.clone_from(&i.value);
                        }
                    }
                }
                Ok(out)
            }

            /// Where the checkboxes of a sheet are.
            pub(crate) fn checkbox_areas(&self, sheet: u32) -> Result<Vec<CellArea>> {
                Ok(self.sheet_rules(sheet)?.validations.into_iter().filter(|v| v.is() == RuleKind::Checkbox).map(|v| v.area).collect())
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
    pub fn set_sheet_rules(&mut self, sheet: u32, mut rules: SheetRules) -> Result<()> {
        if rules.colors.len() > 100 || rules.validations.len() > 100 {
            bail!("a sheet takes at most 100 colour rules and 100 validation rules");
        }
        rules.colors.iter().try_for_each(SheetColorRule::check)?;
        rules.validations.iter_mut().for_each(SheetValidation::settle);
        rules.validations.iter().try_for_each(SheetValidation::check)?;
        for (f, _) in rules.validations.iter().filter_map(SheetValidation::formula_parts) {
            self.sheets().model()?.get_model().check_rule(f, sheet).map_err(|e| anyhow!("the formula of a rule cannot be read: {e}"))?;
        }
        self.expect_unlocked(sheet)?;
        self.put_thing(sheet, &rules)
    }

    /// Rules by formula follow the rows and columns they read, on whatever sheet the rule is.
    /// Before the areas move: a formula is written for a cell of its area.
    pub(crate) fn rule_formulas_follow(&mut self, lines: &[StepLines]) -> Result<()> {
        let sheets: Vec<(u32, u32)> = { let s = self.sheets(); s.list().into_iter().filter_map(|i| Some((i.index, s.sheet_id(i.index).ok()?))).collect() };
        for (index, id) in sheets {
            let mut rules: SheetRules = self.thing(index)?;
            let mut changed = false;
            for line in lines {
                for v in rules.validations.iter_mut().filter(|v| v.is() == RuleKind::Custom) {
                    let after = self.sheets().formula_after(id, v, line);
                    if let Some((formula, at)) = after {
                        changed |= v.formula.as_ref() != Some(&formula) || v.formula_at != Some(at);
                        v.formula = Some(formula);
                        v.formula_at = Some(at);
                    }
                }
            }
            if changed {
                self.put_thing(index, &rules)?;
            }
        }
        Ok(())
    }

    /// Rules by formula that read a sheet by its name follow a new name.
    pub fn rule_formulas_renamed(&mut self, from: &str, to: &str) -> Result<()> {
        let sheets: Vec<u32> = self.sheets().list().into_iter().map(|i| i.index).collect();
        for index in sheets {
            let mut rules: SheetRules = self.thing(index)?;
            let mut changed = false;
            for f in rules.validations.iter_mut().filter_map(|v| v.formula.as_mut()) {
                let new = renamed(f, from, to);
                changed |= new != *f;
                *f = new;
            }
            if changed {
                self.put_thing(index, &rules)?;
            }
        }
        Ok(())
    }

    /// Make the cells of an area checkboxes (`on`), or ordinary cells again. Empty ones become
    /// FALSE; what else a cell holds stays. One step to undo.
    pub fn set_checkboxes(&mut self, sheet: u32, area: CellArea, on: bool) -> Result<Checkboxes> {
        area.check("make checkboxes of")?;
        if area.rows as u64 * area.columns as u64 > MAX_CHECKBOXES {
            bail!(crate::limits::TooLarge(format!("at most {MAX_CHECKBOXES} cells are made checkboxes at once")));
        }
        self.refuse_area_over_tables(sheet, area.column, area.columns, "a checkbox")?;
        self.mutating("sheet_checkboxes", None, |wb| {
            let mut rules: SheetRules = wb.thing(sheet)?;
            // Other rules of these cells would refuse TRUE and FALSE.
            rules.validations = rules.validations.into_iter().flat_map(|v| {
                let covers = on || v.is() == RuleKind::Checkbox;
                let areas = if covers { area_without(&v.area, &area) } else { vec![v.area] };
                areas.into_iter().map(move |a| SheetValidation { area: a, ..v.clone() })
            }).collect();
            let mut out = Checkboxes { filled: 0, others: 0 };
            if on {
                rules.validations.push(SheetValidation { area, kind: Some(RuleKind::Checkbox), ..SheetValidation::new(area) });
            }
            wb.set_sheet_rules(sheet, rules)?;
            if on {
                let mut taken = std::collections::HashSet::new();
                wb.sheets().held_in(sheet, &area, |r, c, _, shown| {
                    taken.insert((r, c));
                    out.others += u32::from(!["TRUE", "FALSE"].contains(&shown));
                })?;
                // Nothing to show a checkbox in: leave the cells and their rules as they are.
                if out.others as u64 == area.rows as u64 * area.columns as u64 {
                    bail!("No checkboxes added. {}", if out.others == 1 { "The cell holds something else.".into() } else { format!("The {} cells hold something else.", out.others) });
                }
                let empty: Vec<SheetInput> = (area.row..area.row + area.rows).flat_map(|r| (area.column..area.column + area.columns).map(move |c| (r, c)))
                    .filter(|at| !taken.contains(at))
                    .map(|(row, column)| SheetInput { row, column, value: "FALSE".into(), base: None })
                    .collect();
                out.filled = empty.len() as u32;
                if !empty.is_empty() {
                    wb.set_sheet_cells(sheet, &empty)?;
                }
            }
            Ok(out)
        })
    }

    /// Refuse cell inputs the sheet's validation rules do not allow (before writing them with
    /// [`Self::set_sheet_cells`]).
    pub fn check_sheet_inputs(&self, sheet: u32, inputs: &[SheetInput]) -> Result<()> {
        self.check_sheet_results(sheet, &self.as_typed(sheet, inputs)?)
    }

    /// [`Self::check_sheet_inputs`] for pasted cells, before [`Self::paste_cells`] writes them.
    pub fn check_pasted_cells(&self, sheet: u32, at: (u32, u32), cells: &[Vec<PastedCell>], mode: PasteMode) -> Result<()> {
        // Formats alone write nothing.
        if mode == PasteMode::Formats || self.sheet_rules(sheet)?.validations.is_empty() {
            return Ok(());
        }
        let boxes = self.checkbox_areas(sheet)?;
        let (inputs, read): (Vec<SheetInput>, Vec<ReadAs>) = self.sheets().pasted_inputs(sheet, at, cells, mode, &boxes)?.into_iter().unzip();
        self.check_as_read(sheet, &inputs, |_, k| read[k])
    }

    /// [`Sheets::paste_shaped`], where a checkbox takes TRUE and FALSE whatever its format is.
    pub fn paste_cells(&mut self, sheet: u32, at: (u32, u32), cells: &[Vec<PastedCell>], mode: PasteMode, shape: &PasteShape) -> Result<CellArea> {
        let boxes = self.checkbox_areas(sheet)?;
        self.with_sheets(|s| s.paste_beside(sheet, at, cells, mode, shape, &boxes))
    }

    /// [`Self::check_sheet_inputs`] for values that are entered as they are, also in cells with
    /// the format Text.
    pub fn check_sheet_results(&self, sheet: u32, inputs: &[SheetInput]) -> Result<()> {
        self.check_as_read(sheet, inputs, |s, k| s.read_as(sheet, &inputs[k]))
    }

    /// Check `inputs` against the rules of their cells; `read` says how the cell reads each.
    fn check_as_read(&self, sheet: u32, inputs: &[SheetInput], read: impl Fn(&Sheets, usize) -> ReadAs) -> Result<()> {
        let mut rules = self.sheet_rules(sheet)?.validations;
        rules.retain(|v| !v.warn && inputs.iter().any(|i| inside(&v.area, i.row, i.column)));
        if rules.is_empty() {
            return Ok(());
        }
        let lists = self.rule_lists(&rules)?;
        let read: Vec<ReadAs> = { let s = self.sheets(); (0..inputs.len()).map(|k| read(&s, k)).collect() };
        let typed: Vec<(&SheetInput, ReadAs)> = inputs.iter().zip(read.iter().copied()).filter(|(i, _)| rules.iter().any(|v| v.is() == RuleKind::Custom) && !i.value.starts_with('=')).collect();
        let cells: Vec<(u32, u32)> = typed.iter().filter(|(i, _)| !i.value.is_empty()).map(|(i, _)| (i.row, i.column)).collect();
        let unmet = self.sheets().unmet(sheet, &rules, &cells, &typed)?;
        for (i, read) in inputs.iter().zip(read) {
            if let Some(v) = rules.iter().enumerate().find(|(n, _)| unmet.contains(&(*n, i.row, i.column))).map(|(_, v)| v) {
                bail!("{}{}: {}", column_name(i.column), i.row + 1, v.breaks_formula(i.value.strip_prefix('\'').unwrap_or(&i.value)));
            }
            for (v, list) in rules.iter().zip(&lists).filter(|(v, _)| inside(&v.area, i.row, i.column)) {
                if let Some(why) = v.refuses(&i.value, read.number, list, read.day_first) {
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

    /// What entering `value` in a cell would break, for a person to decide on. Formulas and
    /// empty values break nothing.
    pub fn sheet_rule_check(&self, sheet: u32, row: u32, column: u32, value: &str) -> Result<Option<RuleAnswer>> {
        let rules: Vec<SheetValidation> = self.sheet_rules(sheet)?.validations.into_iter().filter(|v| inside(&v.area, row, column)).collect();
        if rules.is_empty() || value.is_empty() || value.starts_with('=') {
            return Ok(None);
        }
        let lists = self.rule_lists(&rules)?;
        let input = SheetInput { row, column, value: value.to_string(), base: None };
        let input = &self.as_typed(sheet, std::slice::from_ref(&input))?[0];
        let read = self.sheets().read_as(sheet, input);
        let unmet = self.sheets().unmet(sheet, &rules, &[(row, column)], &[(input, read)])?;
        Ok(rules.iter().zip(&lists).enumerate().find_map(|(n, (v, list))| {
            let why = if unmet.contains(&(n, row, column)) { v.breaks_formula(value) } else { v.refuses(&input.value, read.number, list, read.day_first)? };
            // A rule that only marks says nothing when a value is entered.
            let alert = match (v.alert, v.warn) { (Some(a), _) => a, (None, false) => AlertStyle::Stop, (None, true) => return None };
            Some(RuleAnswer { alert, why, title: v.title.clone().filter(|t| !t.trim().is_empty()) })
        }))
    }

    /// The cells of an area that hold what their rule does not allow, results of formulas too.
    pub fn sheet_rule_problems(&self, sheet: u32, area: CellArea) -> Result<Vec<RuleProblem>> {
        let rules: Vec<SheetValidation> = self.sheet_rules(sheet)?.validations;
        let mut out = Vec::new();
        if rules.is_empty() {
            return Ok(out);
        }
        let lists = self.rule_lists(&rules)?;
        let mut cells = Vec::new();
        for v in rules.iter().filter(|v| v.is() == RuleKind::Custom) {
            if let Some(part) = common(&v.area, &area) {
                self.sheets().held_in(sheet, &part, |r, c, _, _| cells.push((r, c)))?;
            }
        }
        let unmet = self.sheets().unmet(sheet, &rules, &cells, &[])?;
        let sheets = self.sheets();
        sheets.held_in(sheet, &area, |row, column, held, shown| {
            if out.len() >= MAX_PROBLEMS {
                return;
            }
            let why = rules.iter().zip(&lists).enumerate().filter(|(_, (v, _))| inside(&v.area, row, column)).find_map(|(n, (v, list))| {
                if unmet.contains(&(n, row, column)) { Some(v.breaks_formula(shown)) } else { v.breaks(&held, shown, list, sheets.day_first(sheet, row, column)) }
            });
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
            self.sheets().held_in(sheet, &r.area, |_, _, held, _| if let Held::Number(n) = held { numbers.push(n) })?;
            numbers.sort_by(f64::total_cmp);
            out.extend(r.points(i as u32, &numbers));
        }
        Ok(out)
    }
}
