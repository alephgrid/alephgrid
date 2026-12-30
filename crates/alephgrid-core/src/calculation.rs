//! When the formulas of the sheets are calculated: with every change, or only when asked to;
//! and whether a formula may read its own result, round by round. Kept with the workbook, not
//! with a sheet. Formulas over Tables and calculated columns always follow their data.

use anyhow::{bail, Result};
use ironcalc::base::calculation::Calculation;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::workbook::Workbook;
use crate::{storage, Reader};

/// Its key in the workbook.
const KEY: &str = "calculation";
const MAX_ROUNDS: u32 = 32_767;

/// How the workbook calculates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct CalculationOptions {
    /// Formulas keep their results until someone calculates.
    pub manual: bool,
    /// Circular references are calculated round by round. Off, they are an error.
    pub iterate: bool,
    /// The most rounds, 1 to 32767.
    pub max_rounds: u32,
    /// The rounds end when no result changes by as much as this.
    pub max_change: f64,
}

impl Default for CalculationOptions {
    fn default() -> Self {
        Calculation::default().into()
    }
}

impl From<Calculation> for CalculationOptions {
    fn from(c: Calculation) -> Self {
        CalculationOptions { manual: c.manual, iterate: c.iterate, max_rounds: c.max_rounds, max_change: c.max_change }
    }
}

impl From<CalculationOptions> for Calculation {
    fn from(c: CalculationOptions) -> Self {
        Calculation { manual: c.manual, iterate: c.iterate, max_rounds: c.max_rounds, max_change: c.max_change }
    }
}

/// How the workbook calculates, and whether its results may be out of date.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct CalculationState {
    pub options: CalculationOptions,
    /// In manual mode: something was changed since everything was last calculated.
    pub pending: bool,
}

pub(crate) fn stored(conn: &duckdb::Connection) -> Result<CalculationState> {
    Ok(storage::meta_get(conn, KEY)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
}

pub(crate) fn store(conn: &duckdb::Connection, state: &CalculationState) -> Result<()> {
    if stored(conn)? != *state {
        storage::meta_set(conn, KEY, &serde_json::to_string(state)?)?;
    }
    Ok(())
}

impl Workbook {
    /// Set how the workbook calculates.
    pub fn set_calculation(&mut self, options: CalculationOptions) -> Result<CalculationState> {
        if !(1..=MAX_ROUNDS).contains(&options.max_rounds) {
            bail!("the number of rounds must be 1 to {MAX_ROUNDS}");
        }
        if !options.max_change.is_finite() || options.max_change < 0.0 {
            bail!("the largest change must be 0 or more");
        }
        self.mutating("set_calculation", None, |wb| {
            wb.with_sheets(|s| s.set_calculation(options))?;
            wb.block_step("how the workbook calculates is set in Calculation options");
            Ok(wb.sheets().calculation())
        })
    }

    /// Calculate now: all sheets, or one. Their formulas over Tables go by the rows, not by any
    /// total kept before; those that read too much for one change wait (see `recalc.rs`).
    pub fn calculate(&mut self, sheet: Option<u32>) -> Result<CalculationState> {
        // Not named as a recalculation of Table results (`recalc::OP`), which is no revision.
        self.mutating("calculate_sheets", None, |wb| {
            wb.from_rows = Some(sheet);
            wb.with_sheets(|s| s.calculate(sheet))?;
            // By hand, the formulas that read a total which is another now kept their results.
            let state = wb.sheets().calculation();
            if state.pending && wb.derived_sheets {
                wb.with_sheets(|s| s.calculate(sheet))?;
            }
            wb.block_step(crate::steps::CALCULATED);
            Ok(wb.sheets().calculation())
        })
    }
}

impl Reader {
    pub fn calculation(&self) -> CalculationState {
        self.sheets().calculation()
    }
}

/// The options in the workbook part of an `.xlsx` file.
pub(crate) fn read_xlsx(book: &[u8]) -> Option<CalculationOptions> {
    let tree = crate::xlsxparts::parse(book, &["sheets", "definedNames"]).ok()?;
    let pr = tree.child("calcPr")?;
    let standard = CalculationOptions::default();
    Some(CalculationOptions {
        manual: pr.attr("calcMode") == Some("manual"),
        iterate: pr.on("iterate").unwrap_or(false),
        max_rounds: pr.attr("iterateCount").and_then(|v| v.parse().ok()).filter(|n| (1..=MAX_ROUNDS).contains(n)).unwrap_or(standard.max_rounds),
        max_change: pr.attr("iterateDelta").and_then(|v| v.parse().ok()).filter(|d: &f64| d.is_finite() && *d >= 0.0).unwrap_or(standard.max_change),
    })
}

/// Write them into the workbook part.
pub(crate) fn write_xlsx(book: &mut String, options: &CalculationOptions) {
    if *options == CalculationOptions::default() {
        return;
    }
    let Some(at) = book.find("<calcPr") else { return };
    let Some(end) = book[at..].find("/>").map(|e| at + e + 2) else { return };
    let mode = if options.manual { " calcMode=\"manual\"" } else { "" };
    let rounds = if options.iterate { " iterate=\"1\"" } else { "" };
    book.replace_range(at..end, &format!("<calcPr{mode}{rounds} iterateCount=\"{}\" iterateDelta=\"{}\"/>", options.max_rounds, options.max_change));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_format_keeps_the_options() {
        let options = CalculationOptions { manual: true, iterate: true, max_rounds: 7, max_change: 0.5 };
        let mut book = "<workbook><sheets/><calcPr/></workbook>".to_string();
        write_xlsx(&mut book, &options);
        assert_eq!(read_xlsx(book.as_bytes()), Some(options));
        assert_eq!(read_xlsx(b"<workbook><calcPr calcId=\"1\"/></workbook>"), Some(CalculationOptions::default()));
        assert_eq!(read_xlsx(b"<workbook><calcPr iterate=\"1\" iterateCount=\"0\" iterateDelta=\"-1\"/></workbook>").map(|o| (o.iterate, o.max_rounds, o.max_change)), Some((true, 100, 0.001)));
        assert_eq!(read_xlsx(b"<workbook/>"), None);
    }
}
