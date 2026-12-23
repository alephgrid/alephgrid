//! Sparklines: a small line, bars or wins and losses drawn in one cell from a row or column of
//! numbers on the same sheet. What to draw is stored with the sheet; the numbers are read each
//! time, so they are never old.

use anyhow::{bail, Result};
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::area::GridRange;
use crate::sheetfollow::{area_after, line_after, SheetThing};
use crate::sheets::CellArea;
use crate::workbook::Workbook;
use crate::Reader;

const MAX_LINES: usize = 1_000;
/// The most values one draws: a cell has no room for more.
const MAX_POINTS: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SparkKind {
    Line,
    Bars,
    /// Up for a number above zero, down for one below.
    WinLoss,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Sparkline {
    pub row: u32,
    pub column: u32,
    pub data: CellArea,
    pub kind: SparkKind,
}

/// A sparkline and its numbers now, in order; `null` for a cell without one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DrawnSparkline {
    #[serde(flatten)]
    #[ts(flatten)]
    pub line: Sparkline,
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SheetSparklines {
    pub lines: Vec<Sparkline>,
}

impl SheetThing for SheetSparklines {
    const KEY: &'static str = "sheet_sparklines";
    const NAME: &'static str = "sparklines";
    fn follow(&mut self, line: &StepLines) -> bool {
        let before = self.lines.clone();
        self.lines.retain_mut(|s| {
            let at = if line.rows { &mut s.row } else { &mut s.column };
            let (Some(to), Some(data)) = (line_after(*at, line), area_after(&s.data, line)) else { return false };
            *at = to;
            s.data = data;
            true
        });
        before != self.lines
    }
}

/// One sparkline for each cell of `into`: a cell takes its share of `data`, a row of it when
/// the cells are below each other, a column when they are side by side.
pub(crate) fn spread(into: &CellArea, data: &CellArea, kind: SparkKind) -> Result<Vec<Sparkline>> {
    into.check("draw in")?;
    data.check("draw")?;
    let cells = into.rows as u64 * into.columns as u64;
    if cells > MAX_LINES as u64 {
        bail!("a sheet holds at most {MAX_LINES} sparklines");
    }
    let one = |i: u32| -> CellArea {
        if cells == 1 { *data }
        else if into.columns == 1 { CellArea { row: data.row + i, rows: 1, ..*data } }
        else { CellArea { column: data.column + i, columns: 1, ..*data } }
    };
    let fits = cells == 1 && (data.rows == 1 || data.columns == 1) || cells > 1 && (into.columns == 1 && into.rows == data.rows || into.rows == 1 && into.columns == data.columns);
    if !fits {
        bail!("choose one row or one column of numbers for one cell, or as many rows (or columns) of numbers as there are cells to draw in");
    }
    if one(0).rows as u64 * one(0).columns as u64 > MAX_POINTS {
        bail!("a sparkline draws at most {MAX_POINTS} values");
    }
    Ok((0..cells as u32).map(|i| Sparkline {
        row: into.row + if into.columns == 1 { i } else { 0 },
        column: into.column + if into.columns == 1 { 0 } else { i },
        data: one(i),
        kind,
    }).collect())
}

impl Workbook {
    /// Draw sparklines in the cells of `into`, or take them out when `draw` is `None`.
    pub fn set_sparklines(&mut self, sheet: u32, into: &CellArea, draw: Option<(&CellArea, SparkKind)>) -> Result<()> {
        let new = draw.map(|(data, kind)| spread(into, data, kind)).transpose()?.unwrap_or_default();
        self.put_sparklines(sheet, into, new)
    }

    pub(crate) fn put_sparklines(&mut self, sheet: u32, into: &CellArea, new: Vec<Sparkline>) -> Result<()> {
        let mut all: SheetSparklines = self.thing(sheet)?;
        all.lines.retain(|s| !(s.row >= into.row && s.row - into.row < into.rows && s.column >= into.column && s.column - into.column < into.columns));
        all.lines.extend(new);
        if all.lines.len() > MAX_LINES {
            bail!("a sheet holds at most {MAX_LINES} sparklines");
        }
        all.lines.sort_by_key(|s| (s.row, s.column));
        self.expect_unlocked(sheet)?;
        self.put_thing(sheet, &all)
    }
}

impl Reader {
    pub(crate) fn sparkline_list(&self, sheet: u32) -> Result<Vec<Sparkline>> {
        Ok(self.thing::<SheetSparklines>(sheet)?.lines)
    }

    pub fn sparklines(&self, sheet: u32) -> Result<Vec<DrawnSparkline>> {
        self.sparkline_list(sheet)?.into_iter().map(|line| {
            let d = &line.data;
            let mut values = vec![None; d.rows as usize * d.columns as usize];
            let mut put = |row: u64, column: u32, n: Option<f64>| {
                if row >= d.row as u64 && row < (d.row + d.rows) as u64 && column >= d.column && column < d.column + d.columns {
                    values[(row - d.row as u64) as usize * d.columns as usize + (column - d.column) as usize] = n.filter(|n| n.is_finite());
                }
            };
            let area = self.area_read(sheet, GridRange { row: d.row as u64, column: d.column, rows: d.rows as u64, columns: d.columns })?;
            for (i, row) in area.numbers.iter().enumerate() {
                for (j, n) in row.iter().enumerate() {
                    put(area.cells.row_start as u64 + i as u64, area.cells.column_start + j as u32, *n);
                }
            }
            for block in &area.tables {
                for (i, row) in block.records.rows.iter().enumerate() {
                    for (j, v) in row.iter().enumerate() {
                        put(block.row_start + i as u64, block.column_start + j as u32, v.as_f64());
                    }
                }
            }
            Ok(DrawnSparkline { line, values })
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
        CellArea { row, column, rows, columns }
    }

    #[test]
    fn each_cell_takes_its_share() {
        let made = spread(&area(1, 5, 3, 1), &area(1, 1, 3, 4), SparkKind::Bars).unwrap();
        assert_eq!(made.iter().map(|s| (s.row, s.column, s.data)).collect::<Vec<_>>(), [(1, 5, area(1, 1, 1, 4)), (2, 5, area(2, 1, 1, 4)), (3, 5, area(3, 1, 1, 4))]);
        let across = spread(&area(9, 1, 1, 2), &area(1, 1, 8, 2), SparkKind::Line).unwrap();
        assert_eq!(across[1].data, area(1, 2, 8, 1));
        assert!(spread(&area(0, 0, 1, 1), &area(1, 1, 2, 2), SparkKind::Line).is_err());
        assert!(spread(&area(0, 0, 2, 1), &area(1, 1, 3, 2), SparkKind::Line).is_err());
        assert!(spread(&area(0, 9, 1, 1), &area(0, 0, 501, 1), SparkKind::Line).is_err());
    }
}
