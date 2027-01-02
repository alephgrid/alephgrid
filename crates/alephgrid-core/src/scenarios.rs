//! Scenarios: named sets of values for some cells of a sheet. Showing one writes its values,
//! as one undo step. A report compares what chosen formulas give under each of them.

use anyhow::{bail, Result};
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::datatables::CellSpot;
use crate::goalseek::CellPlace;
use crate::sheetfollow::{line_after, SheetThing};
use crate::sheets::blind::Judge;
use crate::sheets::whatif::{as_text, input, Held, Trial};
use crate::sheets::{column_name, CellArea, SheetInfo, SheetInput, StylePatch};
use crate::workbook::Workbook;
use crate::Reader;

const MAX_SCENARIOS: usize = 50;
const MAX_CELLS: usize = 100;
/// The most changing cells a scenario of a spreadsheet file has.
pub(crate) const FILE_CELLS: usize = 32;
const MAX_RESULTS: usize = 100;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ScenarioCell {
    pub row: u32,
    pub column: u32,
    /// The value as typed.
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Scenario {
    pub name: String,
    #[serde(default)]
    #[ts(optional, as = "Option<String>")]
    pub note: String,
    pub cells: Vec<ScenarioCell>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SheetScenarios {
    scenarios: Vec<Scenario>,
}

/// The scenarios of a sheet as the file has them.
pub(crate) fn write_xlsx(all: &[Scenario]) -> String {
    use crate::xlsxparts::esc;
    if all.is_empty() { return String::new(); }
    let each: String = all.iter().map(|s| {
        let cells: String = s.cells.iter().map(|c| format!(r#"<inputCells r="{}{}" val="{}"/>"#, column_name(c.column), c.row + 1, esc(&c.value))).collect();
        format!(r#"<scenario name="{}" count="{}"{}>{cells}</scenario>"#, esc(&s.name), s.cells.len(), if s.note.is_empty() { String::new() } else { format!(r#" comment="{}""#, esc(&s.note)) })
    }).collect();
    format!(r#"<scenarios current="0">{each}</scenarios>"#)
}

pub(crate) fn read_xlsx(sheet: &crate::xlsxparts::Node) -> Vec<Scenario> {
    sheet.all("scenarios").flat_map(|n| n.all("scenario")).take(MAX_SCENARIOS).map(|s| Scenario {
        name: s.attr("name").unwrap_or_default().chars().take(60).collect(),
        note: s.attr("comment").unwrap_or_default().chars().take(500).collect(),
        cells: s.all("inputCells").filter(|c| c.attr("deleted") != Some("1")).filter_map(|c| {
            let at = crate::xlsxparts::area_of(c.attr("r")?)?;
            Some(ScenarioCell { row: at.row, column: at.column, value: c.attr("val")?.to_string() })
        }).collect(),
    }).collect()
}

impl SheetThing for SheetScenarios {
    const KEY: &'static str = "sheet_scenarios";
    const NAME: &'static str = "scenarios";
    fn follow(&mut self, line: &StepLines) -> bool {
        let before = self.scenarios.clone();
        for s in &mut self.scenarios {
            s.cells.retain_mut(|c| {
                let at = if line.rows { &mut c.row } else { &mut c.column };
                line_after(*at, line).map(|to| *at = to).is_some()
            });
        }
        self.scenarios.retain(|s| !s.cells.is_empty());
        before != self.scenarios
    }
}

fn named(list: &[Scenario], name: &str) -> Result<usize> {
    match list.iter().position(|s| s.name.to_lowercase() == name.to_lowercase()) {
        Some(i) => Ok(i),
        None => bail!("there is no scenario {name:?} on this sheet; someone changed the list"),
    }
}

/// The most decimals a report adds to show a value as it is.
const MAX_DECIMALS: usize = 4;

/// The decimals `n` is written with, [`MAX_DECIMALS`] at most.
fn decimals_of(n: f64) -> usize {
    (0..MAX_DECIMALS)
        .find(|d| {
            let v = n * 10f64.powi(*d as i32);
            (v - v.round()).abs() < (v.abs() * 1e-14).max(1e-6)
        })
        .unwrap_or(MAX_DECIMALS)
}

/// The number format `code` with as many decimals as `values` need, or None where it has
/// enough or is not a plain number format (dates, fractions, powers, numbers in thousands).
fn widened(code: &str, values: &[f64]) -> Option<String> {
    let mut out = String::new();
    // Of the section being read: where its digits end in `out`, its decimals once it has a
    // point, whether its digits are over, and whether it is a percentage.
    let (mut end, mut decimals, mut over, mut percent) = (None::<usize>, None::<usize>, false, false);
    let mut chars = code.chars();
    loop {
        let c = chars.next();
        match c {
            None | Some(';') => {
                if let Some(at) = end {
                    let need = values.iter().map(|n| decimals_of(if percent { n * 100.0 } else { *n })).max().unwrap_or(0);
                    let more = need.saturating_sub(decimals.unwrap_or(0));
                    if more > 0 {
                        let point = if decimals.is_none() { "." } else { "" };
                        out.insert_str(at, &format!("{point}{}", "0".repeat(more)));
                    }
                }
                (end, decimals, over, percent) = (None, None, false, false);
                if c.is_none() {
                    break;
                }
                out.push(';');
            }
            Some(c @ ('0' | '#' | '?')) => {
                if over {
                    return None;
                }
                out.push(c);
                end = Some(out.len());
                if let Some(d) = &mut decimals {
                    *d += 1;
                }
            }
            Some('.') => {
                if over || decimals.is_some() || end.is_none() {
                    return None;
                }
                out.push('.');
                end = Some(out.len());
                decimals = Some(0);
            }
            Some(',') => {
                // After the last digit it divides by a thousand.
                if over || end.is_none() || decimals.is_some() || !chars.as_str().starts_with(['0', '#', '?']) {
                    return None;
                }
                out.push(',');
            }
            Some(c) => {
                over = end.is_some();
                out.push(c);
                match c {
                    '"' => loop {
                        let q = chars.next()?;
                        out.push(q);
                        if q == '"' {
                            break;
                        }
                    },
                    '\\' | '_' | '*' => out.push(chars.next()?),
                    '[' => {
                        let (inside, _) = chars.as_str().split_once(']')?;
                        let colour = ["black", "blue", "cyan", "green", "magenta", "red", "white", "yellow"].contains(&inside.to_lowercase().as_str());
                        if !colour && !inside.starts_with('$') {
                            return None;
                        }
                        out.push_str(inside);
                        out.push(']');
                        chars = chars.as_str()[inside.len() + 1..].chars();
                    }
                    '%' if percent => return None,
                    '%' => percent = true,
                    ' ' | '$' | '€' | '£' | '¥' | '₹' | '-' | '+' | '(' | ')' => {}
                    _ => return None,
                }
            }
        }
    }
    (out != code).then_some(out)
}

impl Workbook {
    /// Add a scenario, or change the one called `was`.
    pub fn set_scenario(&mut self, sheet: u32, was: Option<&str>, mut scenario: Scenario) -> Result<Vec<Scenario>> {
        self.expect_unlocked(sheet)?;
        scenario.name = scenario.name.trim().to_string();
        if scenario.name.is_empty() || scenario.name.chars().count() > 60 {
            bail!("give the scenario a name of at most 60 characters");
        }
        if scenario.note.chars().count() > 500 {
            bail!("a note on a scenario takes at most 500 characters");
        }
        if scenario.cells.is_empty() || scenario.cells.len() > MAX_CELLS {
            bail!("a scenario changes 1 to {MAX_CELLS} cells");
        }
        let mut seen = std::collections::HashSet::new();
        for c in &scenario.cells {
            let at = format!("{}{}", column_name(c.column), c.row + 1);
            CellArea { row: c.row, column: c.column, rows: 1, columns: 1 }.check("scenario")?;
            if !seen.insert((c.row, c.column)) {
                bail!("{at} is in the list twice");
            }
            if c.value.trim_start().starts_with('=') {
                bail!("{at}: a scenario holds values, not formulas");
            }
            if c.value.len() > 1000 {
                bail!("{at}: a value takes at most 1,000 characters");
            }
            if self.sheets().typed(sheet, c.row, c.column)?.starts_with('=') {
                bail!("{at} holds a formula, which showing the scenario would replace; choose cells that hold values");
            }
        }
        let mut all: SheetScenarios = self.thing(sheet)?;
        let at = was.map(|w| named(&all.scenarios, w)).transpose()?;
        if all.scenarios.iter().enumerate().any(|(i, s)| Some(i) != at && s.name.to_lowercase() == scenario.name.to_lowercase()) {
            bail!("this sheet has a scenario called {:?} already", scenario.name);
        }
        match at {
            Some(i) => all.scenarios[i] = scenario,
            None if all.scenarios.len() == MAX_SCENARIOS => bail!("a sheet holds at most {MAX_SCENARIOS} scenarios"),
            None => all.scenarios.push(scenario),
        }
        self.put_thing(sheet, &all)?;
        Ok(all.scenarios)
    }

    pub fn delete_scenario(&mut self, sheet: u32, name: &str) -> Result<Vec<Scenario>> {
        self.expect_unlocked(sheet)?;
        let mut all: SheetScenarios = self.thing(sheet)?;
        all.scenarios.remove(named(&all.scenarios, name)?);
        self.put_thing(sheet, &all)?;
        Ok(all.scenarios)
    }

    /// Write a scenario's values into its cells.
    pub fn show_scenario(&mut self, sheet: u32, name: &str) -> Result<()> {
        let all: SheetScenarios = self.thing(sheet)?;
        let s = &all.scenarios[named(&all.scenarios, name)?];
        let inputs: Vec<SheetInput> = s.cells.iter().map(|c| input(c.row, c.column, c.value.clone())).collect();
        self.check_sheet_results(sheet, &inputs)?;
        self.set_sheet_results(sheet, &inputs, &[])
    }

    /// Compare the result cells under every scenario on a new sheet. The numbers are those of
    /// now; the report does not follow later changes.
    pub fn report_scenarios(&mut self, sheet: u32, results: &[CellSpot]) -> Result<SheetInfo> {
        let all: SheetScenarios = self.thing(sheet)?;
        if all.scenarios.is_empty() {
            bail!("this sheet has no scenarios to compare");
        }
        if results.is_empty() || results.len() > MAX_RESULTS {
            bail!("name 1 to {MAX_RESULTS} result cells");
        }
        let judge = Judge::of(&self.db())?;
        let (bytes, home, formats) = {
            let s = self.sheets();
            for r in results {
                if !s.typed(sheet, r.row, r.column)?.starts_with('=') {
                    bail!("the result cell {}{} holds no formula", column_name(r.column), r.row + 1);
                }
            }
            let formats: Vec<String> = results.iter().map(|r| s.number_format(sheet, r.row, r.column)).collect::<Result<_>>()?;
            (s.for_trial("a scenario report")?, s.name_of(sheet)?, formats)
        };
        let at = |r: u32, c: u32| CellPlace { sheet, row: r, column: c };
        let mut changing: Vec<(u32, u32)> = Vec::new();
        for c in all.scenarios.iter().flat_map(|s| &s.cells) {
            if !changing.contains(&(c.row, c.column)) {
                changing.push((c.row, c.column));
            }
        }
        changing.sort_unstable();
        let changing_formats: Vec<String> = { let s = self.sheets(); changing.iter().map(|(r, c)| s.number_format(sheet, *r, *c)).collect::<Result<_>>()? };
        let mut trial = Trial::open(&bytes)?;
        let now: Vec<Held> = changing.iter().map(|(r, c)| trial.held(at(*r, *c))).collect();
        // One column for the present state and one for each scenario, each with the cells it changes.
        let mut columns: Vec<(Vec<Held>, Vec<Held>)> = vec![(now.clone(), results.iter().map(|r| trial.held(at(r.row, r.column))).collect())];
        let mut moved: Vec<Vec<CellPlace>> = Vec::new();
        for s in &all.scenarios {
            for ((r, c), v) in changing.iter().zip(&now) {
                trial.put(at(*r, *c), &v.input())?;
            }
            for c in &s.cells {
                trial.put(at(c.row, c.column), &c.value)?;
            }
            if !trial.work_out() {
                bail!(crate::limits::TooLarge("the workbook takes too long to work out for a scenario report".into()));
            }
            let tried: Vec<Held> = changing.iter().map(|(r, c)| trial.held(at(*r, *c))).collect();
            // A cell that keeps its value moves nothing.
            moved.push(changing.iter().zip(tried.iter().zip(&now)).filter(|(_, (a, b))| a != b).map(|((r, c), _)| at(*r, *c)).collect());
            columns.push((tried, results.iter().map(|r| trial.held(at(r.row, r.column))).collect()));
        }
        {
            // Only now, and only to judge: others read the sheets while the scenarios are worked out.
            let sheets = self.sheets();
            for (tried, (_, sums)) in moved.iter().zip(&mut columns[1..]) {
                for (r, sum) in results.iter().zip(sums) {
                    if let Some(why) = judge.why(&sheets, tried, &[at(r.row, r.column)]) {
                        *sum = Held::Text(why.note());
                    }
                }
            }
        }
        let label = |r: u32, c: u32| -> Result<String> {
            // The text to the left says what a cell is.
            let s = self.sheets();
            let name = if c > 0 { s.held(sheet, r, c - 1)? } else { Held::Empty };
            Ok(match name { Held::Text(t) => format!("{t} ({}{})", column_name(c), r + 1), _ => format!("{}{}", column_name(c), r + 1) })
        };
        let mut cells: Vec<(SheetInput, bool)> = Vec::new();
        let mut text = |row: u32, column: u32, t: &str| cells.push((input(row, column, as_text(t)), true));
        text(0, 0, &format!("Scenarios of {home}"));
        text(2, 1, "Current");
        for (i, s) in all.scenarios.iter().enumerate() {
            text(2, 2 + i as u32, &s.name);
        }
        text(3, 0, "Changing cells");
        for (i, (r, c)) in changing.iter().enumerate() {
            text(4 + i as u32, 0, &label(*r, *c)?);
        }
        let below = 4 + changing.len() as u32;
        text(below, 0, "Results");
        for (i, r) in results.iter().enumerate() {
            text(below + 1 + i as u32, 0, &label(r.row, r.column)?);
        }
        for (i, (values, sums)) in columns.iter().enumerate() {
            for (row, v) in (4..).zip(values).chain((below + 1..).zip(sums)) {
                let words = matches!(v, Held::Text(_));
                cells.push((input(row, 1 + i as u32, if words { as_text(&v.words()) } else { v.input() }), words));
            }
        }
        // The numbers of each row of inputs: its format must not round what was put in. Results
        // keep the format of their cell, as on the sheet.
        let mut rows: std::collections::HashMap<u32, Vec<f64>> = std::collections::HashMap::new();
        for (values, _) in &columns {
            for (row, v) in (4..).zip(values) {
                rows.entry(row).or_default().extend(v.number());
            }
        }
        let width = columns.len() as u32;
        // The names left of the cells are in the report too.
        let read = |r: u32, c: u32| crate::SheetRange { sheet, area: CellArea { row: r, column: c.saturating_sub(1), rows: 1, columns: 1 + (c > 0) as u32 }, gone: None };
        let reads: Vec<crate::SheetRange> = changing.iter().map(|(r, c)| read(*r, *c)).chain(results.iter().map(|r| read(r.row, r.column))).collect();
        let label = self.label_of_reads(&reads)?;
        let all = CellArea { row: 0, column: 0, rows: below + 1 + results.len() as u32, columns: width + 1 };
        self.mutating("scenario_report", None, |wb| {
            let made = wb.with_sheets(|s| {
                let made = s.create("Scenario report")?;
                s.set_values(made.index, &cells)?;
                let bold = StylePatch { b: Some(true), ..Default::default() };
                for (row, column, columns) in [(0, 0, 1), (2, 1, width), (3, 0, 1), (below, 0, 1)] {
                    s.set_style(made.index, CellArea { row, column, rows: 1, columns }, &bold)?;
                }
                s.set_style(made.index, CellArea { row: 2, column: 1, rows: 1, columns: width }, &StylePatch { h: Some("right".into()), ..Default::default() })?;
                for (row, f) in (4..).zip(&changing_formats).chain((below + 1..).zip(&formats)).filter(|(_, f)| !f.is_empty() && *f != "general") {
                    let f = rows.get(&row).and_then(|values| widened(f, values)).unwrap_or_else(|| f.clone());
                    s.set_style(made.index, CellArea { row, column: 1, rows: 1, columns: width }, &StylePatch { num_fmt: Some(f), ..Default::default() })?;
                }
                s.resize(made.index, crate::sheets::Axis::Columns, 0, 1, 220)?;
                s.resize(made.index, crate::sheets::Axis::Columns, 1, width, 120)?;
                Ok(made)
            })?;
            wb.carry_label(label, made.index, &all, "scenarios over masked cells")?;
            Ok(made)
        })
    }
}

impl Reader {
    pub fn scenarios(&self, sheet: u32) -> Result<Vec<Scenario>> {
        Ok(self.thing::<SheetScenarios>(sheet)?.scenarios)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_widened_only_where_that_is_safe() {
        for (code, values, wide) in [
            ("0%", &[0.035, 0.005][..], Some("0.0%")),
            ("0%", &[0.29, 0.07], None),
            ("0.0 %", &[0.12345], Some("0.000 %")),
            ("0", &[1.0 / 3.0], Some("0.0000")),
            ("#,##0.00", &[1.5], None),
            ("0.", &[1.5], Some("0.0")),
            ("\"about 0;\"0", &[1.5], Some("\"about 0;\"0.0")),
            ("[Red]$#,##0_);[$€-407]\\-0;\"-\"", &[1.25], Some("[Red]$#,##0.00_);[$€-407]\\-0.00;\"-\"")),
            // Dates, times, powers, fractions, thousands, written numbers and text stay.
            ("yyyy-mm-dd", &[1.5], None),
            ("[h]:mm", &[1.5], None),
            ("0E+00", &[1.5], None),
            ("# ?/?", &[1.5], None),
            ("#,##0,", &[1.5], None),
            ("000-00", &[1.5], None),
            ("@", &[1.5], None),
            ("0\"open", &[1.5], None),
        ] {
            assert_eq!(widened(code, values).as_deref(), wide, "{code}");
        }
    }
}
