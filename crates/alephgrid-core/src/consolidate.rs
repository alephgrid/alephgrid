//! Consolidate: several ranges become one, cell by cell in the same place or by the labels in
//! their top row and left column. The result is numbers, or formulas that follow the ranges.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::goalseek::CellPlace;
use crate::sheets::whatif::{input, Held, Trial};
use crate::sheets::{column_name, CellArea, SheetInput};
use crate::subtotals::Combine;
use crate::workbook::Workbook;

const MAX_SOURCES: usize = 100;
const MAX_CELLS: usize = 200_000;
const MAX_RESULTS: usize = 50_000;
/// The most references one formula names.
const MAX_ARGS: usize = 250;

/// A range on some sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SheetRange {
    pub sheet: u32,
    pub area: CellArea,
    /// Values copied earlier from a sheet that is no longer there: its stable id. The other
    /// fields say nothing then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gone: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConsolidatePlan {
    pub sources: Vec<SheetRange>,
    pub combine: Combine,
    /// Match columns by the labels in the top row, rows by those in the left column.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub top: bool,
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub left: bool,
    /// Write formulas that follow the ranges, in place of numbers.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub linked: bool,
    /// The top left cell of the result.
    pub to: CellPlace,
    /// Write over what is there.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub replace: bool,
}

/// Labels in the order they first appear; the same in capitals or not is one.
#[derive(Default)]
struct Labels {
    shown: Vec<String>,
    at: std::collections::HashMap<String, usize>,
}

impl Labels {
    fn of(&mut self, label: &Held) -> Option<usize> {
        let words = label.words();
        let key = words.trim().to_lowercase();
        if key.is_empty() {
            return None;
        }
        Some(*self.at.entry(key).or_insert_with(|| { self.shown.push(label.input()); self.shown.len() - 1 }))
    }
}

impl Workbook {
    /// Write the consolidated range, as one undo step. Returns where it is.
    pub fn consolidate(&mut self, plan: &ConsolidatePlan) -> Result<CellArea> {
        if plan.sources.is_empty() || plan.sources.len() > MAX_SOURCES {
            bail!("name 1 to {MAX_SOURCES} ranges to consolidate");
        }
        let (top, left) = (plan.top as u32, plan.left as u32);
        let mut cells: std::collections::BTreeMap<(usize, usize), Vec<String>> = Default::default();
        let (mut down, mut across) = (Labels::default(), Labels::default());
        let (mut rows, mut columns) = (0, 0);
        let mut formats: std::collections::HashMap<usize, String> = Default::default();
        let mut count = 0;
        for source in &plan.sources {
            source.area.check("consolidate")?;
            self.refuse_area_over_tables(source.sheet, source.area.column, source.area.columns, "Consolidate")?;
            let s = self.sheets();
            let area = s.used_part(source.sheet, &source.area)?;
            if area.rows <= top || area.columns <= left {
                bail!("{} holds labels only", crate::xlsxparts::area_ref(&area));
            }
            count += area.rows as usize * area.columns as usize;
            if count > MAX_CELLS {
                bail!(crate::limits::TooLarge(format!("consolidate reads at most {MAX_CELLS} cells")));
            }
            let name = s.name_of(source.sheet)?.replace('\'', "''");
            let values = s.area_values(source.sheet, &area)?;
            // Where each column and row of this range goes; those without a label are left out.
            let to_column: Vec<Option<usize>> = (0..area.columns as usize).map(|c| if c < left as usize { None } else if plan.top { across.of(&values[0][c]) } else { Some(c - left as usize) }).collect();
            for (r, line) in values.iter().enumerate().skip(top as usize) {
                let Some(row) = (if plan.left { down.of(&line[0]) } else { Some(r - top as usize) }) else { continue };
                rows = rows.max(row + 1);
                for (c, v) in line.iter().enumerate() {
                    let Some(column) = to_column[c] else { continue };
                    columns = columns.max(column + 1);
                    let list = cells.entry((row, column)).or_default();
                    if v.is_empty() {
                        continue;
                    }
                    let (at_row, at_column) = (area.row + r as u32, area.column + c as u32);
                    list.push(format!("'{name}'!${}${}", column_name(at_column), at_row + 1));
                    if v.number().is_some() {
                        if let std::collections::hash_map::Entry::Vacant(e) = formats.entry(column) {
                            e.insert(s.number_format(source.sheet, at_row, at_column)?);
                        }
                    }
                }
            }
        }
        if rows == 0 || columns == 0 {
            bail!("the ranges hold nothing to consolidate");
        }
        if (rows + 1) * (columns + 1) > MAX_RESULTS {
            bail!(crate::limits::TooLarge(format!("consolidate writes at most {MAX_RESULTS} cells")));
        }
        let out = CellArea { row: plan.to.row, column: plan.to.column, rows: rows as u32 + top, columns: columns as u32 + left };
        self.expect_room(plan.to.sheet, &out, plan.replace)?;
        for s in &plan.sources {
            let a = &s.area;
            if s.sheet == plan.to.sheet && a.row < out.row + out.rows && out.row < a.row + a.rows && a.column < out.column + out.columns && out.column < a.column + a.columns {
                bail!("the result, {}, would lie over one of its ranges; choose another place", crate::xlsxparts::area_ref(&out));
            }
        }
        let mut inputs: Vec<SheetInput> = Vec::new();
        if plan.top && plan.left {
            inputs.push(input(out.row, out.column, ""));
        }
        for (i, l) in across.shown.iter().enumerate() {
            inputs.push(input(out.row, out.column + left + i as u32, l.clone()));
        }
        for (i, l) in down.shown.iter().enumerate() {
            inputs.push(input(out.row + top + i as u32, out.column, l.clone()));
        }
        let function = plan.combine.function();
        let mut formulas = Vec::new();
        for ((r, c), list) in &cells {
            if list.len() > MAX_ARGS {
                bail!(crate::limits::TooLarge(format!("more than {MAX_ARGS} cells share one place in the result; use a summary for data like this")));
            }
            let value = if list.is_empty() { String::new() } else { format!("={function}({})", list.join(",")) };
            formulas.push(input(out.row + top + *r as u32, out.column + left + *c as u32, value));
        }
        if !plan.linked {
            // The formulas give the numbers on a copy, so both ways count alike.
            let mut trial = Trial::open(&self.sheets().for_trial("consolidate")?)?;
            let at = |i: &SheetInput| CellPlace { sheet: plan.to.sheet, row: i.row, column: i.column };
            for f in &formulas {
                trial.put(at(f), &f.value)?;
            }
            if !trial.work_out() {
                bail!(crate::limits::TooLarge("the workbook takes too long to work out for this".into()));
            }
            for f in &mut formulas {
                f.value = trial.held(at(f)).input();
            }
        }
        inputs.extend(formulas);
        let label = self.label_of_reads(&plan.sources)?;
        self.mutating("sheet_consolidate", None, |wb| {
            wb.with_sheets(|s| {
                s.set_results(plan.to.sheet, &inputs)?;
                if !matches!(plan.combine, Combine::Count | Combine::Numbers) {
                    for (c, f) in formats.iter().filter(|(_, f)| !f.is_empty() && *f != "general") {
                        let area = CellArea { row: out.row + top, column: out.column + left + *c as u32, rows: rows as u32, columns: 1 };
                        s.set_style(plan.to.sheet, area, &crate::sheets::StylePatch { num_fmt: Some(f.clone()), ..Default::default() })?;
                    }
                }
                Ok(())
            })?;
            wb.carry_label(label, plan.to.sheet, &out, "consolidated from masked cells")
        })?;
        Ok(out)
    }

    /// Refuse to write `area` over Tables, outside the sheet, or over filled cells unless told to.
    pub(crate) fn expect_room(&self, sheet: u32, area: &CellArea, replace: bool) -> Result<()> {
        area.check("result")?;
        self.refuse_area_over_tables(sheet, area.column, area.columns, "the result")?;
        if !replace && self.sheets().area_values(sheet, area)?.iter().flatten().any(|v| !v.is_empty()) {
            bail!("there is something in {} already; choose another place, or let the result replace it", crate::xlsxparts::area_ref(area));
        }
        Ok(())
    }
}
