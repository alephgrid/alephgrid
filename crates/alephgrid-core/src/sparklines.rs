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
use crate::table_formula::{parse_cell, CellRef, ExprKind, RangeForm, RangeRef};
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
    /// Drawn by the cell's own `=SPARKLINE(…)`: `data` is what the formula names, which can be on
    /// another sheet, and the formula is the place to change it.
    pub formula: bool,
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

/// The range and the kind of `=SPARKLINE(range, [options])`; none for any other formula.
fn drawn_by(formula: &str, home: &str, name: impl Fn(&str) -> Option<String>) -> Option<(RangeRef, SparkKind)> {
    let ExprKind::Call { name: function, args } = parse_cell(formula, Some(home)).ok()?.kind else { return None };
    if !function.eq_ignore_ascii_case("SPARKLINE") || args.len() > 2 {
        return None;
    }
    let one = |c: CellRef| RangeRef { sheet: c.sheet, row: c.row, column: c.column, end_row: c.row, end_column: c.column, fixed: [true; 4], form: RangeForm::Cells };
    let place = |kind: ExprKind| match kind {
        ExprKind::Cell { cell, .. } => Some(one(cell)),
        ExprKind::Range(r) => Some(r),
        _ => None,
    };
    let mut args = args.into_iter();
    let range = match args.next()?.kind {
        ExprKind::Table { table } => place(parse_cell(&name(&table)?, None).ok()?.kind)?,
        other => place(other)?,
    };
    // The engine takes only an array written in the formula: `{"charttype","column";…}`.
    let options: String = match args.next() {
        Some(e) => formula.chars().skip(e.span.start).take(e.span.end - e.span.start).collect(),
        None => String::new(),
    };
    let texts: Vec<String> = options.split('"').skip(1).step_by(2).map(str::to_ascii_lowercase).collect();
    let kind = match texts.iter().position(|t| t == "charttype").and_then(|i| texts.get(i + 1)).map(String::as_str) {
        None | Some("line") => SparkKind::Line,
        Some("column") => SparkKind::Bars,
        Some("winloss") => SparkKind::WinLoss,
        Some(_) => return None,
    };
    Some((range, kind))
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

    /// What the `=SPARKLINE(range, [options])` cells of a sheet draw, and the sheet the numbers
    /// are on. The sheet engine checks the formula and shows an error for one that is wrong.
    fn formula_sparklines(&self, sheet: u32) -> Result<Vec<(Sparkline, u32)>> {
        let sheets = self.sheets();
        let cells = sheets.typed_calls(sheet, "SPARKLINE")?;
        if cells.is_empty() {
            return Ok(vec![]);
        }
        let (home, names) = (sheets.name_of(sheet)?, sheets.names());
        Ok(cells.into_iter().filter_map(|(row, column, formula)| {
            // A cell that shows an error draws nothing over it.
            if sheets.cell_detail(sheet, row, column).ok()?.error.is_some() {
                return None;
            }
            let (range, kind) = drawn_by(&formula, &home, |name| {
                let own = names.iter().filter(|n| n.name.eq_ignore_ascii_case(name));
                own.clone().find(|n| n.scope == Some(sheet)).or_else(|| own.clone().find(|n| n.scope.is_none())).map(|n| n.refers_to.clone())
            })?;
            let (on, _) = sheets.visible_sheet(&range.sheet)?;
            let data = CellArea { row: range.row - 1, column: range.column - 1, rows: range.end_row - range.row + 1, columns: range.end_column - range.column + 1 };
            ((data.rows == 1 || data.columns == 1) && data.rows as u64 * data.columns as u64 <= MAX_POINTS).then_some((Sparkline { row, column, data, kind }, on))
        }).take(MAX_LINES).collect())
    }

    pub fn sparklines(&self, sheet: u32) -> Result<Vec<DrawnSparkline>> {
        let placed = self.sparkline_list(sheet)?;
        // One put on a cell by hand goes before the one of its formula.
        let mut drawn: Vec<(Sparkline, u32, bool)> = self.formula_sparklines(sheet)?.into_iter()
            .filter(|(s, _)| !placed.iter().any(|p| (p.row, p.column) == (s.row, s.column)))
            .map(|(s, on)| (s, on, true)).collect();
        drawn.extend(placed.into_iter().map(|s| (s, sheet, false)));
        drawn.sort_by_key(|(s, ..)| (s.row, s.column));
        let home = sheet;
        drawn.into_iter().map(|(mut line, sheet, formula)| {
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
            // The range is part of the formula: a hidden one tells only what it draws.
            if formula && self.is_veiled(home, line.row, line.column) {
                line.data = CellArea { row: line.row, column: line.column, rows: 1, columns: 1 };
            }
            Ok(DrawnSparkline { line, formula, values })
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

    #[test]
    fn a_formula_names_its_numbers_and_its_kind() {
        let see = |f: &str| drawn_by(f, "Data", |n| (n == "sales").then(|| "=Other!$B$2:$B$9".to_string())).map(|(r, k)| (r.text(), k));
        let is = |range: &str, kind| Some((range.to_string(), kind));
        assert_eq!(see("=SPARKLINE(B2:F2)"), is("Data!B2:F2", SparkKind::Line));
        assert_eq!(see("=sparkline('My sheet'!B2:B9,{\"charttype\",\"column\"})"), is("'My sheet'!B2:B9", SparkKind::Bars));
        assert_eq!(see("=SPARKLINE(B2:F2,{\"color\",\"red\";\"charttype\",\"winloss\"})"), is("Data!B2:F2", SparkKind::WinLoss));
        assert_eq!(see("=SPARKLINE(sales)"), is("Other!$B$2:$B$9", SparkKind::Line));
        for not in ["=SPARKLINE(B2:F2,{\"charttype\",\"bar\"})", "=SPARKLINE(nothing)", "=IF(TRUE,SPARKLINE(B2:F2))", "=SUM(B2:F2)", "=SPARKLINE()"] {
            assert_eq!(see(not), None, "{not}");
        }
    }
}
