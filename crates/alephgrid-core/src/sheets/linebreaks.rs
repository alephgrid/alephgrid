//! Text of several lines: a cell that gets a line break wraps, so that every line shows.

use anyhow::{bail, Result};

use super::{Axis, CellArea, RowHeights, SheetInput, Sheets, StylePatch};

impl Sheets {
    /// [`Sheets::set`] for what a person typed or pasted: cells whose text has a line break
    /// wrap from now on, and `heights` are the rows of such cells that grow with them. One undo
    /// step.
    pub fn set_typed(&mut self, index: u32, inputs: &[SheetInput], heights: &[RowHeights]) -> Result<()> {
        if heights.len() > 1_000 {
            bail!("too many rows to grow at once");
        }
        let grows = |row: u32| inputs.iter().any(|i| i.row == row && i.value.contains('\n'));
        if heights.iter().any(|h| h.count != 1 || !grows(h.start)) {
            bail!("only rows of cells with a line break grow with them");
        }
        let groups = self.undo_groups.len();
        self.set(index, inputs)?;
        for i in inputs.iter().filter(|i| i.value.contains('\n') && !i.value.trim_start().starts_with('=')) {
            let style = self.model()?.get_cell_style(index, i.row as i32 + 1, i.column as i32 + 1).map_err(|e| anyhow::anyhow!(e))?;
            if !style.alignment.is_some_and(|a| a.wrap_text) {
                self.set_style(index, CellArea { row: i.row, column: i.column, rows: 1, columns: 1 }, &StylePatch { wrap: Some(true), ..Default::default() })?;
            }
        }
        for h in heights {
            self.resize(index, Axis::Rows, h.start, 1, h.size)?;
        }
        self.merge_groups_since(groups);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_break_wraps_its_cell_in_the_same_step() {
        let mut s = Sheets::from_bytes(None).unwrap();
        s.create("S").unwrap();
        let input = |row: u32, value: &str| SheetInput { row, column: 0, value: value.into(), base: None };
        s.set_typed(0, &[input(0, "one\ntwo"), input(1, "plain"), input(2, "=1+\n2")], &[RowHeights { start: 0, count: 1, size: 60 }]).unwrap();
        let m = |s: &Sheets, row: i32| {
            let m = s.model().unwrap();
            (m.get_formatted_cell_value(0, row, 1).unwrap(), m.get_cell_style(0, row, 1).unwrap().alignment.is_some_and(|a| a.wrap_text))
        };
        assert_eq!(m(&s, 1), ("one\ntwo".to_string(), true));
        assert_eq!(m(&s, 2), ("plain".to_string(), false));
        assert_eq!(m(&s, 3), ("3".to_string(), false), "a formula may be written over several lines");
        let tall = |s: &Sheets| s.model().unwrap().get_row_height(0, 1).unwrap();
        let grown = tall(&s);
        assert!(s.undo().unwrap());
        assert_eq!(m(&s, 1), (String::new(), false));
        assert!(tall(&s) < grown, "the height goes with the text");
        assert!(s.set_typed(0, &[input(1, "plain")], &[RowHeights { start: 1, count: 1, size: 60 }]).is_err(), "no other row grows");
    }
}
