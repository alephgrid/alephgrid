//! A range of ordinary cells made into a Table, and a Table made into ordinary cells, in the
//! place where they are.

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::analysis::{DisplayFormat, DisplayKind};
use crate::limits;
use crate::model::{Kind, TableInfo};
use crate::sheets::{CellArea, CellStyle, SheetInput, Sheets, StylePatch, MAX_ROWS};
use crate::sheettables::TableSource;
use crate::sql::ident;
use crate::workbook::Workbook;

/// What became of a range that was made into a Table.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct RangeTable {
    pub table: TableInfo,
    /// The Table stands where the cells were. Otherwise it is on a sheet of its own, and the
    /// cells are as they were: a Table owns whole columns from row 1, and there was something
    /// else in these, or the range began lower.
    pub in_place: bool,
}

/// What became of a Table that was made into ordinary cells.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TableRange {
    pub sheet: u32,
    pub area: CellArea,
}

impl Sheets {
    /// The filled cells of whole columns, as (row, column); `None` once there are more than
    /// `most`.
    fn filled_in_columns(&self, index: u32, first: u32, columns: u32, most: usize) -> Result<Option<Vec<(u32, u32)>>> {
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut out = Vec::new();
        for row in 1..=ws.dimension().max_row {
            for (column, cell) in ws.sheet_data.cells_in_row_between(row, first as i32 + 1, (first + columns) as i32) {
                if crate::area::is_filled(&cell) {
                    out.push((row as u32 - 1, column as u32 - 1));
                }
            }
            if out.len() > most {
                return Ok(None);
            }
        }
        Ok(Some(out))
    }
}

/// The number format of a column that a cell's format code stands for, when there is one.
fn format_of(code: &str) -> Option<DisplayFormat> {
    let decimals = code.split_once('.').map_or(0, |(_, d)| d.chars().take_while(|c| *c == '0').count()) as u8;
    let symbol = ["$", "€", "£", "¥", "₹"].into_iter().find(|s| code.contains(s));
    let kind = if code.contains('%') { DisplayKind::Percent } else if symbol.is_some() { DisplayKind::Currency } else if code.contains("#,##0") || (code.starts_with('0') && code.chars().all(|c| matches!(c, '0' | '.'))) { DisplayKind::Number } else { return None };
    let plain = matches!(kind, DisplayKind::Number) && !code.contains(',');
    Some(DisplayFormat { kind, decimals: decimals.min(12), locale: "en-US".into(), timezone: "UTC".into(), plain, symbol: symbol.map(str::to_string) })
}

/// The format code of ordinary cells for a column's format.
fn code_of(f: Option<&DisplayFormat>, kind: Kind) -> Option<String> {
    let digits = |f: &DisplayFormat| if f.decimals == 0 { String::new() } else { format!(".{}", "0".repeat(f.decimals as usize)) };
    match f.map(|f| (&f.kind, f)) {
        Some((DisplayKind::Number, f)) => Some(format!("{}{}", if f.plain { "0" } else { "#,##0" }, digits(f))),
        Some((DisplayKind::Percent, f)) => Some(format!("0{}%", digits(f))),
        Some((DisplayKind::Currency, f)) => Some(match f.symbol.as_deref().unwrap_or("$") {
            "$" => format!("$#,##0{}", digits(f)),
            s => format!("\"{s}\"#,##0{}", digits(f)),
        }),
        _ if kind == Kind::Date => Some("yyyy-mm-dd".into()),
        _ if kind == Kind::Datetime => Some("yyyy-mm-dd hh:mm:ss".into()),
        _ => None,
    }
}

fn patch_of(s: Option<&CellStyle>, code: Option<String>) -> Option<StylePatch> {
    let on = |b: bool| b.then_some(true);
    let p = match s {
        None => StylePatch { num_fmt: code, ..Default::default() },
        Some(s) => StylePatch { b: on(s.b), i: on(s.i), u: on(s.u), s: on(s.s), color: s.color.clone(), fill: s.fill.clone(), h: s.h.clone(), wrap: on(s.wrap), num_fmt: code, ..Default::default() },
    };
    (p != StylePatch::default()).then_some(p)
}

impl Workbook {
    /// Make a Table of a range, whose first row names the columns when `header`. Formulas in
    /// it become the values they show.
    pub fn range_to_table(&mut self, sheet: u32, area: CellArea, name: &str, header: bool) -> Result<RangeTable> {
        area.check("table")?;
        self.refuse_area_over_tables(sheet, area.column, area.columns, "Format as table")?;
        self.expect_unlocked(sheet)?;
        // Whole columns end with their last cell.
        let used = self.sheets().info(sheet)?.rows;
        let area = CellArea { rows: area.rows.min(used.saturating_sub(area.row)), ..area };
        let columns = self.sheets().typed_columns_in(sheet, &area, header)?;
        let first_row = area.row + header as u32;
        let looks: Vec<CellStyle> = {
            let sheets = self.sheets();
            (0..area.columns).map(|c| sheets.cell_style(sheet, first_row, area.column + c)).collect::<Result<_>>()?
        };
        let inside = |(row, column): &(u32, u32)| *row >= area.row && row - area.row < area.rows && *column >= area.column;
        let most = area.rows as usize * area.columns as usize;
        // Without a header row the names need a row of their own above the first record.
        let filled = self.sheets().filled_in_columns(sheet, area.column, area.columns, most)?;
        let cells = filled.filter(|cells| area.row == 0 && cells.iter().all(inside));
        let table = self.unique_table_name(name)?;
        let labels = self.labels_of_columns(sheet, &area)?;
        self.mutating("range_to_table", None, |wb| {
            wb.table_of_columns(&table, &columns)?;
            wb.label_new_columns(&table, &labels)?;
            let in_place = cells.is_some();
            match &cells {
                Some(cells) => {
                    let blank: Vec<SheetInput> = cells.iter().map(|(row, column)| SheetInput { row: *row, column: *column, value: String::new(), base: None }).collect();
                    wb.with_sheets(|s| s.set(sheet, &blank))?;
                    wb.place_table_at(&table, sheet, area.column)?;
                }
                None => wb.place_table_on_new_sheet(&table, &TableSource::default())?,
            }
            let made = wb.columns(&table)?;
            let mut look = crate::analysis::presentation(&wb.db(), &table)?;
            for (c, s) in made.iter().zip(looks) {
                if let Some(f) = s.num_fmt.as_deref().filter(|_| c.kind.is_numeric()).and_then(format_of) {
                    look.formats.insert(c.name.clone(), f);
                }
                let h = s.h.filter(|h| ["left", "center", "right"].contains(&h.as_str()));
                let s = CellStyle { b: s.b, i: s.i, u: s.u, s: s.s, color: s.color, fill: s.fill, h, wrap: s.wrap, ..Default::default() };
                if s != CellStyle::default() {
                    look.styles.insert(c.name.clone(), s);
                }
            }
            look.style = Some(crate::TableStyle::Banded);
            wb.save_presentation(&table, look)?;
            wb.note_new_table(&table)?;
            Ok(RangeTable { table: wb.table_info(&table)?, in_place })
        })
    }

    /// Turn a Table into ordinary cells where it stands: every record and column, in the order
    /// shown. Calculated columns become the values they show.
    pub fn table_to_range(&mut self, table: &str) -> Result<TableRange> {
        let home = self.placed(table)?;
        self.expect_table_unlocked(table)?;
        let rows = self.db().count_rows(table)?;
        let columns = home.columns.len();
        let most = Self::sheet_copy_limit(columns, MAX_ROWS as usize - 1);
        if rows as usize > most {
            bail!(limits::TooLarge(format!("{table:?} has {rows} records, and ordinary cells take at most {most} of this width; it stays a Table")));
        }
        let connected = crate::sources::links(&self.conn)?.iter().any(|l| l.table.eq_ignore_ascii_case(table));
        self.mutating("table_to_range", None, |wb| {
            let look = crate::analysis::presentation(&wb.db(), table)?;
            let all = wb.columns(table)?;
            let labels = crate::labels::of_columns(&wb.db(), table)?;
            let shown: Vec<&crate::model::Column> = home.columns.iter().filter_map(|n| all.iter().find(|c| c.name == *n)).collect();
            let list = shown.iter().map(|c| ident(&c.name)).collect::<Vec<_>>().join(", ");
            let mut order: Vec<String> = home.view.sort.iter().map(|k| format!("{} {} NULLS LAST", ident(&k.column), if k.desc { "DESC" } else { "ASC" })).collect();
            order.push(crate::storage::ORD.to_string());
            // Without the filter, so that nothing is left behind.
            let select = format!("SELECT {list} FROM ({}) ORDER BY {}", wb.db().base_select(table)?, order.join(", "));
            let found = wb.db().run_select(&select, most)?;
            let inputs = Self::cells_of(&found, home.column, true);
            // The home goes first: no ordinary cell may be put in a Table's columns.
            wb.note_table_gone(table)?;
            if connected {
                crate::sources::forget_table(&wb.conn, table)?;
                wb.block_step("the table was connected to a source, and that link is not kept");
            }
            let sheet = home.sheet;
            let area = CellArea { row: 0, column: home.column, rows: found.rows.len() as u32 + 1, columns: shown.len() as u32 };
            wb.with_sheets(|s| {
                s.set_values(sheet, &inputs)?;
                s.set_style(sheet, CellArea { rows: 1, ..area }, &StylePatch { b: Some(true), ..Default::default() })?;
                for (i, c) in shown.iter().enumerate().filter(|_| area.rows > 1) {
                    if let Some(p) = patch_of(look.styles.get(&c.name), code_of(look.formats.get(&c.name), c.kind)) {
                        s.set_style(sheet, CellArea { row: 1, column: area.column + i as u32, rows: area.rows - 1, columns: 1 }, &p)?;
                    }
                }
                Ok(())
            })?;
            for (i, c) in shown.iter().enumerate() {
                wb.carry_label(labels.get(&c.name).copied(), sheet, &CellArea { column: area.column + i as u32, columns: 1, ..area }, &format!("copied from {table}.{}", c.name))?;
            }
            wb.derived_sheets = true;
            Ok(TableRange { sheet, area })
        })
    }
}
