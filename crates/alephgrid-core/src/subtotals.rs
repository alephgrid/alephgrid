//! Subtotals: a row under every run of the same value in one column, with `SUBTOTAL` formulas
//! and groups that fold, and a grand total under all of them. Whole rows of the sheet are
//! inserted, so what stands beside the range moves down with it.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::comments;
use crate::outline::{LineGroup, SheetOutline};
use crate::sheets::whatif::{as_text, input, Held};
use crate::sheets::{column_name, Axis, CellArea, SortBy, StylePatch, MAX_ROWS};
use crate::workbook::Workbook;

/// A sheet takes 500 groups; one holds all rows.
const MAX_RUNS: usize = 499;
const MAX_AREA_ROWS: u32 = 100_000;

/// How several numbers become one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum Combine {
    Sum,
    /// How many cells are filled.
    Count,
    /// How many cells hold numbers.
    Numbers,
    Average,
    Max,
    Min,
    Product,
    /// The standard deviation of a sample.
    Deviation,
    /// The variance of a sample.
    Variance,
}

impl Combine {
    /// The number that names it in `SUBTOTAL`.
    fn code(self) -> u32 {
        match self {
            Combine::Average => 1,
            Combine::Numbers => 2,
            Combine::Count => 3,
            Combine::Max => 4,
            Combine::Min => 5,
            Combine::Product => 6,
            Combine::Deviation => 7,
            Combine::Sum => 9,
            Combine::Variance => 10,
        }
    }

    /// The function that does it.
    pub(crate) fn function(self) -> &'static str {
        match self {
            Combine::Sum => "SUM",
            Combine::Count => "COUNTA",
            Combine::Numbers => "COUNT",
            Combine::Average => "AVERAGE",
            Combine::Max => "MAX",
            Combine::Min => "MIN",
            Combine::Product => "PRODUCT",
            Combine::Deviation => "STDEV.S",
            Combine::Variance => "VAR.S",
        }
    }

    fn word(self) -> &'static str {
        match self {
            Combine::Sum => "Total",
            Combine::Count | Combine::Numbers => "Count",
            Combine::Average => "Average",
            Combine::Max => "Max",
            Combine::Min => "Min",
            Combine::Product => "Product",
            Combine::Deviation => "Deviation",
            Combine::Variance => "Variance",
        }
    }
}

const WORDS: [&str; 8] = ["Total", "Count", "Average", "Max", "Min", "Product", "Deviation", "Variance"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SubtotalPlan {
    pub area: CellArea,
    /// The first row names the columns.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub header: bool,
    /// The column whose changes end a group, and the ones to total: from 0 within the area.
    pub by: u32,
    pub columns: Vec<u32>,
    pub combine: Combine,
    /// Sort the rows by `by` first.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub sort: bool,
    /// Take the subtotals off that are there.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SubtotalsMade {
    /// The range with its new rows, or without the ones taken off.
    pub area: CellArea,
    /// How many subtotal rows were added or taken off, the grand total among them.
    pub rows: u32,
}

impl Workbook {
    /// The rows of `area` that hold subtotals: a `SUBTOTAL` formula and a label that says so.
    fn subtotal_rows(&self, sheet: u32, area: &CellArea) -> Result<Vec<u32>> {
        let s = self.sheets();
        let mut out = Vec::new();
        for (row, line) in (area.row..).zip(s.area_values(sheet, area)?) {
            let labelled = line.iter().any(|v| matches!(v, Held::Text(t) if WORDS.iter().any(|w| t.strip_suffix(w).is_some_and(|t| t.ends_with(' ')))));
            if !labelled {
                continue;
            }
            for c in area.column..area.column + area.columns {
                if s.typed(sheet, row, c)?.to_ascii_uppercase().starts_with("=SUBTOTAL(") {
                    out.push(row);
                    break;
                }
            }
        }
        Ok(out)
    }

    fn subtotal_area(&self, sheet: u32, area: &CellArea) -> Result<CellArea> {
        area.check("subtotal")?;
        self.refuse_area_over_tables(sheet, area.column, area.columns, "subtotals")?;
        let area = self.sheets().used_part(sheet, area)?;
        if area.rows > MAX_AREA_ROWS {
            bail!(crate::limits::TooLarge(format!("subtotals work on at most {MAX_AREA_ROWS} rows")));
        }
        Ok(area)
    }

    /// Add subtotals to a range, as one undo step.
    pub fn add_subtotals(&mut self, sheet: u32, plan: &SubtotalPlan) -> Result<SubtotalsMade> {
        let area = self.subtotal_area(sheet, &plan.area)?;
        if plan.by >= area.columns || plan.columns.iter().any(|c| *c >= area.columns) {
            bail!("choose columns of the range");
        }
        if plan.columns.is_empty() {
            bail!("choose at least one column to total");
        }
        if plan.columns.contains(&plan.by) {
            bail!("the column to group by holds the labels of the subtotals; choose other columns to total");
        }
        self.expect_unlocked(sheet)?;
        self.mutating("sheet_subtotals", None, |wb| {
            let mut area = area;
            if plan.replace {
                area = wb.take_subtotals(sheet, &area)?.area;
            } else if !wb.subtotal_rows(sheet, &area)?.is_empty() {
                bail!("this range has subtotals already; replace them, or remove them first");
            }
            let first = area.row + plan.header as u32;
            let end = area.row + area.rows;
            if first >= end {
                bail!("the range has no rows below its heading");
            }
            let key = area.column + plan.by;
            if plan.sort {
                wb.with_sheets(|s| s.sort_range(sheet, area, &[SortBy { column: plan.by, ..Default::default() }], plan.header))?;
            }
            // Runs of the same value: (label, first row, rows).
            let mut runs: Vec<(String, u32, u32)> = Vec::new();
            {
                let s = wb.sheets();
                let mut last: Option<String> = None;
                for row in first..end {
                    let same = s.held(sheet, row, key)?.words().to_lowercase();
                    if last.as_ref() == Some(&same) {
                        if let Some(r) = runs.last_mut() { r.2 += 1; }
                    } else {
                        let shown = s.shown_text(sheet, row, key)?;
                        runs.push((if shown.trim().is_empty() { "(Empty)".into() } else { shown }, row, 1));
                        last = Some(same);
                    }
                }
            }
            if runs.len() > MAX_RUNS {
                bail!(crate::limits::TooLarge(format!("the column to group by changes {} times; subtotals make at most {MAX_RUNS} groups", runs.len())));
            }
            let mut seen = std::collections::HashSet::new();
            if let Some(r) = runs.iter().find(|r| !seen.insert(r.0.to_lowercase())) {
                bail!("{:?} comes back further down in column {}, so it would have more than one subtotal; sort the rows by this column first", r.0, column_name(key));
            }
            let added = runs.len() as u32 + 1;
            if end + added >= MAX_ROWS {
                bail!("there is no room below for the subtotals");
            }
            let (word, code) = (plan.combine.word(), plan.combine.code());
            let mut inputs = Vec::new();
            let mut groups = Vec::new();
            let mut at: Vec<u32> = Vec::new();
            let mut write = |row: u32, label: String, from: u32, to: u32| {
                inputs.push(input(row, key, as_text(&label)));
                for c in &plan.columns {
                    let c = area.column + c;
                    let name = column_name(c);
                    inputs.push(input(row, c, format!("=SUBTOTAL({code},{name}{}:{name}{})", from + 1, to)));
                }
            };
            for (i, (label, start, count)) in runs.iter().enumerate() {
                let start = start + i as u32;
                at.push(start + count - i as u32);
                write(start + count, format!("{label} {word}"), start, start + count);
                groups.push(LineGroup { start, count: *count, collapsed: false });
            }
            let total = end + added - 1;
            at.push(end);
            write(total, format!("Grand {word}"), first, total);
            groups.push(LineGroup { start: first, count: total - first, collapsed: false });
            // The names of the groups are values of the column to group by.
            let label = wb.label_of_values(sheet, &CellArea { row: area.row, column: key, rows: area.rows, columns: 1 }, crate::labelcarry::Taken::Values)?;
            let before = wb.comments(sheet)?;
            wb.with_sheets(|s| {
                s.insert_rows_and_set(sheet, &at, &inputs)?;
                let bold = StylePatch { b: Some(true), ..Default::default() };
                for row in groups.iter().map(|g| g.start + g.count) {
                    s.set_style(sheet, CellArea { row, column: area.column, rows: 1, columns: area.columns }, &bold)?;
                }
                Ok(())
            })?;
            if !before.is_empty() {
                for row in at.iter().rev() {
                    wb.shift_comments(sheet, comments::Axis::Rows, *row, 1)?;
                }
                wb.note_comment_step(vec![(sheet, before)])?;
            }
            let mut outline: SheetOutline = wb.thing(sheet)?;
            outline.add_rows(groups)?;
            wb.put_thing(sheet, &outline)?;
            wb.carry_label(label, sheet, &CellArea { row: area.row, column: key, rows: area.rows + added, columns: 1 }, "subtotals of masked cells")?;
            Ok(SubtotalsMade { area: CellArea { rows: area.rows + added, ..area }, rows: added })
        })
    }

    /// Take the subtotal rows of a range off again, with their groups.
    pub fn remove_subtotals(&mut self, sheet: u32, area: &CellArea) -> Result<SubtotalsMade> {
        let area = self.subtotal_area(sheet, area)?;
        self.expect_unlocked(sheet)?;
        self.mutating("sheet_subtotals_remove", None, |wb| {
            let made = wb.take_subtotals(sheet, &area)?;
            if made.rows == 0 {
                bail!("this range has no subtotals");
            }
            Ok(made)
        })
    }

    fn take_subtotals(&mut self, sheet: u32, area: &CellArea) -> Result<SubtotalsMade> {
        // The grand total stands right under a range chosen without it.
        let wide = CellArea { rows: (area.rows + 1).min(MAX_ROWS - area.row), ..*area };
        let rows = self.subtotal_rows(sheet, &wide)?;
        if rows.is_empty() {
            return Ok(SubtotalsMade { area: *area, rows: 0 });
        }
        let mut outline: SheetOutline = self.thing(sheet)?;
        let folded = outline.drop_rows_above(&rows);
        self.put_thing(sheet, &outline)?;
        let before = self.comments(sheet)?;
        self.with_sheets(|s| {
            for g in &folded {
                s.set_hidden(sheet, Axis::Rows, g.start, g.count, false)?;
            }
            s.delete_each_row(sheet, &rows)
        })?;
        if !before.is_empty() {
            for row in rows.iter().rev() {
                self.shift_comments(sheet, comments::Axis::Rows, *row, -1)?;
            }
            self.note_comment_step(vec![(sheet, before)])?;
        }
        let inside = rows.iter().filter(|r| **r < area.row + area.rows).count() as u32;
        Ok(SubtotalsMade { area: CellArea { rows: area.rows - inside, ..*area }, rows: rows.len() as u32 })
    }
}
