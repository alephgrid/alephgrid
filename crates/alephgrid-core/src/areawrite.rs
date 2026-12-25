//! Changes that touch a Table and the ordinary cells beside it, or fill a Table's column.
//!
//! One transaction holds both halves, so they are one step of the undo log (`steps.rs`). The
//! Table's half is written first: a refusal there leaves the sheet engine untouched.

use std::collections::HashMap;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::limits;
use crate::model::{CellEdit, Conflict, EditOutcome, Kind};
use crate::sheets::series::{civil_from_serial, serial_from_civil, Series, SeriesCell};
use crate::sheets::{SheetInfo, SheetInput};
use crate::sql::{id_list, ident};
use crate::storage::ID;
use crate::workbook::Workbook;

/// What a write across a Table's edge did.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct AreaWritten {
    pub edit: EditOutcome,
    /// The sheet after the write.
    pub sheet: SheetInfo,
}

/// What taking back (or putting back) a sheet step did.
#[derive(Debug, Clone, Default)]
pub struct SheetStep {
    /// There was a step to take back.
    pub changed: bool,
    /// The Table whose records were part of it.
    pub table: Option<String>,
}

/// Whole numbers up to here are exact as floating-point numbers.
const EXACT: f64 = 9_007_199_254_740_992.0;

impl Workbook {
    /// Write into a Table and into the ordinary cells of its sheet as one step: all of it or
    /// nothing.
    pub fn area_write(&mut self, sheet: u32, view: u64, edits: &[CellEdit], cells: &[SheetInput]) -> Result<AreaWritten> {
        if edits.is_empty() || cells.is_empty() {
            bail!("a write across a table's edge changes both the table and the cells beside it");
        }
        if edits.len() + cells.len() > limits::MAX_EDIT_CELLS {
            bail!(limits::TooLarge(format!("too many cells in one edit (max {})", limits::MAX_EDIT_CELLS)));
        }
        let table = self.shared.view(view)?.spec().table;
        if self.placed(&table)?.sheet != sheet {
            bail!("table {table:?} is not on this sheet");
        }
        self.check_sheet_inputs(sheet, cells)?;
        self.refuse_cells_under_tables(sheet, cells)?;
        self.mutating("area_write", Some(view), |wb| {
            let edit = wb.edit(view, edits)?;
            wb.set_sheet_cells(sheet, cells)?;
            wb.derived_sheets = true;
            let sheet = wb.sheets().info(sheet)?;
            Ok(AreaWritten { edit, sheet })
        })
    }

    /// Take back (`redo`: put back) the caller's own last step that changed ordinary cells, with
    /// everything that belongs to it. Changes of tables alone are passed over; see
    /// [`Workbook::undo_step`] for the last step of any kind.
    pub fn undo_sheet_step(&mut self, redo: bool) -> Result<SheetStep> {
        self.mutating(if redo { "sheet_redo" } else { "sheet_undo" }, None, |wb| {
            let out = wb.flip_next(redo, crate::steps::Kinds::Sheets)?;
            Ok(SheetStep { changed: out.is_some(), table: out.and_then(|(_, o)| o.table) })
        })
    }

    /// Fill cells of one column of a Table from other cells of it. `source` and `target` are
    /// record ids in view order; the target is below the source, or above it (`up`). With
    /// `series` a run of numbers, dates or names continues as it does in ordinary cells;
    /// otherwise the source repeats.
    pub fn table_fill(&mut self, view: u64, column: &str, source: &[i64], target: &[i64], up: bool, series: bool) -> Result<EditOutcome> {
        if source.is_empty() || target.is_empty() {
            bail!("a fill needs cells to copy from and cells to fill");
        }
        if source.len() + target.len() > limits::MAX_EDIT_CELLS {
            bail!(limits::TooLarge(format!("a fill covers at most {} cells", limits::MAX_EDIT_CELLS)));
        }
        let table = self.shared.view(view)?.spec().table;
        let col = self.columns(&table)?.into_iter().find(|c| c.name == column).ok_or_else(|| anyhow!(Conflict::moved(format!("unknown column {column:?}"))))?;
        if col.is_computed() {
            bail!("{column:?} is a formula column; edit its formula instead");
        }
        let c = ident(column);
        let mut values: HashMap<i64, Option<String>> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(&format!("SELECT {ID}, CAST({c} AS VARCHAR) FROM main.{} WHERE {ID} IN ({})", ident(&table), id_list(source)))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                values.insert(row.get(0)?, row.get(1)?);
            }
        }
        let texts: Vec<Option<String>> = source
            .iter()
            .map(|id| values.get(id).cloned().ok_or_else(|| anyhow!(Conflict::moved("a row being copied was deleted by someone else; nothing was changed"))))
            .collect::<Result<_>>()?;
        let dates = matches!(col.kind, Kind::Date | Kind::Datetime);
        let plan = if series {
            let cells: Vec<SeriesCell> = texts
                .iter()
                .map(|t| {
                    let t = t.as_deref();
                    match col.kind {
                        Kind::Text => SeriesCell { text: t, number: None },
                        Kind::Int | Kind::Number => SeriesCell { text: None, number: t.and_then(exact_number) },
                        Kind::Date | Kind::Datetime => SeriesCell { text: None, number: t.and_then(date_serial) },
                        _ => SeriesCell { text: None, number: None },
                    }
                })
                .collect();
            Series::of(&cells, dates)
        } else {
            Series::Repeat
        };
        let n = source.len() as i64;
        let edits: Vec<CellEdit> = target
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let k = if up { i as i64 - target.len() as i64 } else { n + i as i64 };
                let value = match plan.at(k) {
                    Some((serial, _)) if dates => Some(serial_date(&serial)?),
                    Some((text, _)) => Some(text),
                    None => texts[k.rem_euclid(n) as usize].clone(),
                };
                Ok(CellEdit { row: 0, column: column.to_string(), value, record: Some(*id), base: None })
            })
            .collect::<Result<_>>()?;
        self.edit(view, &edits)
    }
}

/// A number a series can continue without losing digits.
fn exact_number(text: &str) -> Option<f64> {
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    text.parse::<f64>().ok().filter(|v| v.is_finite() && v.abs() <= EXACT && digits <= 17)
}

/// `2024-02-29`, also with a midnight time, as a sheet serial number.
fn date_serial(text: &str) -> Option<f64> {
    let day = text.strip_suffix(" 00:00:00").unwrap_or(text);
    let mut parts = day.splitn(3, '-');
    let (y, m, d) = (parts.next()?.parse::<i64>().ok()?, parts.next()?.parse::<u32>().ok()?, parts.next()?.parse::<u32>().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| serial_from_civil(y, m, d) as f64)
}

fn serial_date(serial: &str) -> Result<String> {
    let day = serial.parse::<f64>()?.round() as i64;
    let (y, m, d) = civil_from_serial(day);
    if !(1..=9999).contains(&y) {
        bail!("the series runs past the dates that can be stored");
    }
    Ok(format!("{y:04}-{m:02}-{d:02}"))
}
