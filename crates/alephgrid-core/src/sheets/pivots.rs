//! What pivots on a sheet (`sheetpivots.rs`) need of the sheet engine. Their cells are worked
//! out, not entered: they are written outside the undo history, like the results of formulas
//! over Tables.

use anyhow::{anyhow, Result};
use ironcalc::base::types::Style;
use ironcalc::base::PivotHook;

use super::{CellArea, Sheets};
use crate::table_formula::CellValue;

/// Whether a text stays this text when it is entered as it is.
fn only_words(t: &str) -> bool {
    t.starts_with(char::is_alphabetic)
        && !t.contains(|c: char| c.is_numeric())
        && t.trim() == t
        && t.parse::<f64>().is_err()
        && !["true", "false"].contains(&t.to_lowercase().as_str())
}

impl Sheets {
    /// The pivots `GETPIVOTDATA` finds. The caller evaluates again.
    pub(crate) fn set_pivots(&mut self, hook: Option<PivotHook>) {
        self.pivots = hook;
        self.attach();
    }

    /// The first cell of `area`, outside `but`, that holds something.
    pub(crate) fn filled_cell(&self, index: u32, area: &CellArea, but: Option<&CellArea>) -> Result<Option<(u32, u32)>> {
        let m = self.model()?;
        let ws = m.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        for r in area.row..area.row.saturating_add(area.rows) {
            for (c, _) in ws.sheet_data.cells_in_row(r as i32 + 1) {
                let column = c as u32 - 1;
                if column < area.column || column >= area.column + area.columns || but.is_some_and(|b| crate::sheetrules::inside(b, r, column)) {
                    continue;
                }
                let empty = m.get_cell_content(index, r as i32 + 1, c).unwrap_or_default().is_empty()
                    && m.get_formatted_cell_value(index, r as i32 + 1, c).unwrap_or_default().is_empty();
                if !empty {
                    return Ok(Some((r, column)));
                }
            }
        }
        Ok(None)
    }

    /// Empty `clear` and write `cells` (row, column, value, format), then evaluate once.
    pub(crate) fn write_pivot(&mut self, index: u32, clear: Option<&CellArea>, cells: Vec<(u32, u32, CellValue, Style)>) -> Result<()> {
        let m = self.model_mut()?;
        m.pause_evaluation();
        let out = (|| -> std::result::Result<(), String> {
            if let Some(a) = clear {
                let plain = Style::default();
                for r in a.row..a.row + a.rows {
                    for c in a.column..a.column + a.columns {
                        m.set_unrecorded_input(index, r as i32 + 1, c as i32 + 1, "")?;
                        m.set_unrecorded_style(index, r as i32 + 1, c as i32 + 1, &plain)?;
                    }
                }
            }
            for (r, c, value, mut style) in cells {
                let words = match &value {
                    CellValue::Text(t) if only_words(t) => Some(t.clone()),
                    _ => None,
                };
                // Any other text gets an apostrophe, which is kept in the format of its cell.
                style.quote_prefix = words.is_none() && matches!(value, CellValue::Text(_));
                m.set_unrecorded_input(index, r as i32 + 1, c as i32 + 1, &words.unwrap_or_else(|| super::links::typed(&value)))?;
                m.set_unrecorded_style(index, r as i32 + 1, c as i32 + 1, &style)?;
            }
            Ok(())
        })();
        m.resume_evaluation();
        m.evaluate();
        out.map_err(|e| anyhow!(e))
    }
}
