//! When the formulas of the sheets are calculated: with every change, or only when asked to;
//! and whether a formula may read its own result, round by round. Kept with the workbook, not
//! with a sheet. Formulas over Tables and calculated columns always follow their data.
//!
//! By hand, a calculation can wait for formulas over large Tables (see `recalc.rs`). It is noted in
//! the file until none waits: as their results are stored, its sheets are calculated again.

use std::collections::BTreeSet;

use anyhow::{bail, Result};
use ironcalc::base::calculation::Calculation;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::workbook::Workbook;
use crate::{storage, Reader};

/// Its key in the workbook.
const KEY: &str = "calculation";
const MAX_ROUNDS: u32 = 32_767;
/// `_rf_meta` key of the calculations that still wait for results: `[null]` for all sheets, or the
/// ids of the sheets. Earlier versions do not know it. One they left behind goes with the next
/// change, after one more calculation at most.
const ASKED: &str = "calculation_asked";
/// The most times one request calculates its sheets, however much reads their cells.
const MAX_PASSES: usize = 100;

/// The sheets, by id, that someone asked to calculate; `None` in it is all of them.
pub(crate) type Asked = BTreeSet<Option<u32>>;

pub(crate) fn asked(conn: &duckdb::Connection) -> Result<Asked> {
    Ok(storage::meta_get(conn, ASKED)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
}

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
    /// total kept before; those that read too much for one change wait (see `recalc.rs`). By hand
    /// it then goes on when their results are there. One that does not come to rest, or that its
    /// limits stop on the way, ends with the results there are and says that they may be out of date.
    pub fn calculate(&mut self, sheet: Option<u32>) -> Result<CalculationState> {
        self.mutating("calculate_sheets", None, |wb| {
            // Taken: an edit leaves results waiting for it (see `sync_slots`), this works them out.
            let mut asked = std::mem::take(&mut wb.asked);
            wb.from_rows = Some(sheet);
            wb.slots_written = false;
            if let Err(e) = wb.with_sheets(|s| s.calculate(sheet)) {
                wb.from_rows = None;
                wb.asked = asked;
                return Err(e);
            }
            // By hand, formulas that read a corrected total kept their old results.
            let state = wb.sheets().calculation();
            if state.options.manual {
                wb.passes = 1;
                let id = sheet.map(|s| wb.sheets().sheet_id(s)).transpose()?;
                let rests = !(wb.slots_written && state.pending) || wb.calculate_through(&[id].into())?;
                asked.insert(id);
                // It came to rest: what it took does not count against the results still to come.
                // Those do count, together, so a calculation that never rests ends all the same.
                wb.passes = 1;
                wb.note_asked(if rests && !wb.waiting.is_empty() { asked } else { Asked::new() })?;
            }
            wb.block_step(crate::steps::CALCULATED);
            Ok(wb.sheets().calculation())
        })
    }

    /// Calculate these sheets until no formula over a Table gets another result from it. The totals
    /// kept before are used, not read from the rows. False when that takes too many calculations,
    /// or one is stopped: the workbook then says that results may be out of date. A result comes back
    /// to a Table whose columns read cells, or to a formula over a Table that reads some, say as a
    /// criterion. Each can take one more, all of them in a chain. A cell with `RAND` that one of them
    /// reads, or a circle through `INDIRECT`, would never end.
    fn calculate_through(&mut self, asked: &Asked) -> Result<bool> {
        let all = asked.contains(&None);
        let sheets: Vec<Option<u32>> = if all { vec![None] } else { asked.iter().flatten().filter_map(|id| self.sheets().index_of(*id)).map(Some).collect() };
        if sheets.is_empty() {
            return Ok(true);
        }
        let reads = |formula: &str| !crate::links::sheets_read(formula).is_empty();
        let tables: BTreeSet<String> = self.all_sheet_formulas()?.into_iter().filter(|(_, _, f)| reads(f)).map(|(table, ..)| table).collect();
        let in_use: BTreeSet<u32> = self.sheets().slot_cells().into_iter().map(|p| p.slot).collect();
        let formulas = storage::table_cells(&self.conn)?.iter().filter(|c| in_use.contains(&c.slot) && reads(&c.formula)).count();
        // Not more than there are formulas over Tables either: the circle check of `sync_slots`
        // counts those, and must not come first.
        let most = ((tables.len() + formulas).min(in_use.len()) + 2).min(MAX_PASSES);
        while self.passes < most {
            self.passes += 1;
            self.slots_written = false;
            let stopped = sheets.iter().any(|sheet| self.sheets().calculate(*sheet).is_err());
            if stopped {
                self.sheets().leave_pending();
            }
            self.sheet_epoch += 1;
            self.derived_sheets = true;
            self.save_sheets()?;
            self.sync_links()?;
            let more = if all { self.sheets().calculation().pending } else { self.slots_written };
            if stopped || !more {
                return Ok(!stopped);
            }
        }
        Ok(false)
    }

    /// Results were stored, `new` ones among them or not: go on with what waited for them.
    pub(crate) fn go_on_calculating(&mut self, new: bool) -> Result<()> {
        let state = self.sheets().calculation();
        if self.asked.is_empty() || !state.pending || !(new || self.waiting.is_empty()) {
            return Ok(());
        }
        // Not while this goes on, as in [`Self::calculate`].
        let asked = std::mem::take(&mut self.asked);
        let rests = self.calculate_through(&asked)?;
        self.note_asked(if rests { asked } else { Asked::new() })
    }

    /// At the end of a change: a calculation that waits for nothing any more has ended.
    pub(crate) fn end_asked(&mut self) -> Result<()> {
        if !self.asked.is_empty() && (self.waiting.is_empty() || !self.sheets().calculation().options.manual) {
            self.note_asked(Asked::new())?;
        }
        Ok(())
    }

    fn note_asked(&mut self, asked: Asked) -> Result<()> {
        if asked != self::asked(&self.conn)? {
            storage::meta_set(&self.conn, ASKED, &serde_json::to_string(&asked)?)?;
        }
        self.asked = asked;
        Ok(())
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
