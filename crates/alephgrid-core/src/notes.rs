//! Notes on cells: a short text that belongs to the cell and travels with it, also in Excel
//! files. A comment (`comments.rs`) is a conversation between people instead.

use anyhow::{bail, Result};
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{line_after, SheetThing};
use crate::sheets::{MAX_COLUMNS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::Reader;

const MAX_NOTES: usize = 5_000;
const MAX_CHARS: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CellNote {
    pub row: u32,
    pub column: u32,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SheetNotes {
    pub notes: Vec<CellNote>,
}

impl SheetThing for SheetNotes {
    const KEY: &'static str = "sheet_notes";
    const NAME: &'static str = "notes";
    fn follow(&mut self, line: &StepLines) -> bool {
        let before = self.notes.clone();
        self.notes.retain_mut(|n| {
            let at = if line.rows { &mut n.row } else { &mut n.column };
            line_after(*at, line).map(|to| *at = to).is_some()
        });
        before != self.notes
    }
}

impl Workbook {
    /// Write the note of a cell; an empty text takes it off.
    pub fn set_cell_note(&mut self, sheet: u32, row: u32, column: u32, text: &str) -> Result<()> {
        self.set_cell_notes(sheet, vec![CellNote { row, column, text: text.to_string() }])
    }

    pub(crate) fn set_cell_notes(&mut self, sheet: u32, new: Vec<CellNote>) -> Result<()> {
        let mut all: SheetNotes = self.thing(sheet)?;
        for mut n in new {
            if n.row >= MAX_ROWS || n.column >= MAX_COLUMNS {
                bail!("the cell is outside the sheet");
            }
            n.text = n.text.trim().to_string();
            if n.text.chars().count() > MAX_CHARS {
                bail!("a note takes at most {MAX_CHARS} characters");
            }
            all.notes.retain(|o| (o.row, o.column) != (n.row, n.column));
            if !n.text.is_empty() {
                all.notes.push(n);
            }
        }
        if all.notes.len() > MAX_NOTES {
            bail!("a sheet holds at most {MAX_NOTES} notes");
        }
        all.notes.sort_by_key(|n| (n.row, n.column));
        self.expect_objects_open(sheet)?;
        self.put_thing(sheet, &all)
    }
}

impl Reader {
    pub fn cell_notes(&self, sheet: u32) -> Result<Vec<CellNote>> {
        Ok(self.thing::<SheetNotes>(sheet)?.notes)
    }
}
