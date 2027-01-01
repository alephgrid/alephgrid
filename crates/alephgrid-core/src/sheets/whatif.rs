//! What the what-if and data tools need of the cells: values as they are, several rows inserted
//! at once, and a copy of the sheets to try numbers on.

use std::time::Instant;

use anyhow::{anyhow, bail, Result};
use ironcalc::base::cell::CellValue;
use ironcalc::base::types::CellType;
use ironcalc::base::UserModel;

use super::trace::Block;
use super::{CellArea, SheetInput, Sheets, MAX_ROWS};
use crate::goalseek::CellPlace;

/// Workbooks with more cells are not copied to try numbers on.
const MAX_CELLS: usize = 500_000;

/// What is put into cells of a copy to see where it goes: a number that goes through what catches errors, and
/// last an error, which goes through nearly every other function.
pub(super) const SPOILS: [&str; 2] = ["1E+100", "#N/A"];

/// What a cell shows, before its number format.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Held {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(String),
}

impl Held {
    fn of(m: &UserModel, index: u32, row: u32, column: u32) -> Held {
        let (r, c) = (row as i32 + 1, column as i32 + 1);
        if matches!(m.get_cell_type(index, r, c), Ok(CellType::ErrorValue)) {
            return Held::Error(m.get_formatted_cell_value(index, r, c).unwrap_or_default());
        }
        match m.get_model().get_cell_value_by_index(index, r, c) {
            Ok(CellValue::Number(n)) => Held::Number(n),
            Ok(CellValue::Boolean(b)) => Held::Bool(b),
            Ok(CellValue::String(s)) if !s.is_empty() => Held::Text(s),
            _ => Held::Empty,
        }
    }

    pub(crate) fn number(&self) -> Option<f64> {
        match self {
            Held::Number(n) if n.is_finite() => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        matches!(self, Held::Empty)
    }

    /// An error, or a number so large that it was made from one put there ([`SPOILS`]).
    pub(super) fn is_spoiled(&self) -> bool {
        match self {
            Held::Error(_) => true,
            Held::Number(n) => !n.is_finite() || n.abs() > 1e50,
            _ => false,
        }
    }

    /// The input that gives a cell this value: text is marked as text.
    pub(crate) fn input(&self) -> String {
        match self {
            Held::Empty => String::new(),
            Held::Number(n) => format!("{n}"),
            Held::Text(s) => as_text(s),
            Held::Bool(b) => (if *b { "TRUE" } else { "FALSE" }).into(),
            Held::Error(e) => e.clone(),
        }
    }

    /// As words, for comparing and for labels.
    pub(crate) fn words(&self) -> String {
        match self {
            Held::Text(s) => s.clone(),
            other => other.input(),
        }
    }
}

/// An input for one cell.
pub(crate) fn input(row: u32, column: u32, value: impl Into<String>) -> SheetInput {
    SheetInput { row, column, value: value.into(), base: None }
}

impl Sheets {
    pub(crate) fn held(&self, index: u32, row: u32, column: u32) -> Result<Held> {
        self.check_index(index)?;
        Ok(Held::of(self.model()?, index, row, column))
    }

    /// The values of an area, row by row.
    pub(crate) fn area_values(&self, index: u32, area: &CellArea) -> Result<Vec<Vec<Held>>> {
        self.check_index(index)?;
        let m = self.model()?;
        Ok((area.row..area.row + area.rows).map(|r| (area.column..area.column + area.columns).map(|c| Held::of(m, index, r, c)).collect()).collect())
    }

    /// What the cell holds as typed, formulas with their `=`.
    pub(crate) fn typed(&self, index: u32, row: u32, column: u32) -> Result<String> {
        self.check_index(index)?;
        let content = self.model()?.get_cell_content(index, row as i32 + 1, column as i32 + 1).unwrap_or_default();
        Ok(self.shown_input(index, content))
    }

    /// What the cell shows on screen.
    pub(crate) fn shown_text(&self, index: u32, row: u32, column: u32) -> Result<String> {
        self.check_index(index)?;
        Ok(self.model()?.get_formatted_cell_value(index, row as i32 + 1, column as i32 + 1).unwrap_or_default())
    }

    pub(crate) fn number_format(&self, index: u32, row: u32, column: u32) -> Result<String> {
        Ok(self.model()?.get_cell_style(index, row as i32 + 1, column as i32 + 1).map_err(|e| anyhow!(e))?.num_fmt)
    }

    /// `area` without the rows and columns after the last filled one: whole columns are chosen
    /// by their letters.
    pub(crate) fn used_part(&self, index: u32, area: &CellArea) -> Result<CellArea> {
        let info = self.info(index)?;
        if area.row >= info.rows.max(1) || area.column >= info.columns.max(1) {
            bail!("the range holds nothing");
        }
        Ok(CellArea { rows: area.rows.min(info.rows - area.row), columns: area.columns.min(info.columns - area.column), ..*area })
    }

    /// Insert one row before each of `at` (rows as they are now, in order), then write `inputs`,
    /// which name the rows as they are after that. The sheets are worked out once.
    pub(crate) fn insert_rows_and_set(&mut self, index: u32, at: &[u32], inputs: &[SheetInput]) -> Result<()> {
        self.check_index(index)?;
        if at.iter().any(|r| *r >= MAX_ROWS) {
            bail!("there is no room below for the new rows");
        }
        let m = self.model_mut()?;
        m.pause_evaluation();
        let mut done = 0;
        let out: Result<()> = at.iter().rev().try_for_each(|r| {
            m.insert_rows(index, *r as i32 + 1, 1).map_err(|e| anyhow!(e))?;
            done += 1;
            Ok(())
        });
        m.resume_evaluation();
        self.record(done);
        self.moved(index);
        out?;
        if inputs.is_empty() {
            self.model_mut()?.evaluate();
            return Ok(());
        }
        self.set(index, inputs)
    }

    /// Delete these rows (as they are now, in order) and work the sheets out once.
    pub(crate) fn delete_each_row(&mut self, index: u32, at: &[u32]) -> Result<()> {
        self.check_index(index)?;
        let m = self.model_mut()?;
        m.pause_evaluation();
        let mut done = 0;
        let out: Result<()> = at.iter().rev().try_for_each(|r| {
            m.delete_rows(index, *r as i32 + 1, 1).map_err(|e| anyhow!(e))?;
            done += 1;
            Ok(())
        });
        m.resume_evaluation();
        m.evaluate();
        self.record(done);
        self.moved(index);
        out
    }

    /// Show the rows from `first` for which `hide` says no, and hide the others.
    pub(crate) fn hide_rows_where(&mut self, index: u32, first: u32, hide: &[bool]) -> Result<()> {
        self.check_index(index)?;
        if hide.is_empty() {
            return Ok(());
        }
        let m = self.model_mut()?;
        m.set_rows_hidden(index, first as i32 + 1, (first as usize + hide.len()) as i32, false).map_err(|e| anyhow!(e))?;
        let mut entries = 1;
        let mut at = first as i32 + 1;
        for run in hide.chunk_by(|a, b| a == b) {
            let next = at + run.len() as i32;
            if run[0] {
                m.set_rows_hidden(index, at, next - 1, true).map_err(|e| anyhow!(e))?;
                entries += 1;
            }
            at = next;
        }
        self.record(entries);
        Ok(())
    }

    /// The sheets as bytes, for [`Trial::open`], which needs no lock on them.
    pub(crate) fn for_trial(&self, what: &str) -> Result<ForTrial> {
        let m = self.model()?;
        if m.get_model().workbook.worksheets.iter().map(|w| w.sheet_data.cells().count()).sum::<usize>() > MAX_CELLS {
            bail!(crate::limits::TooLarge(format!("{what} works in workbooks with at most {MAX_CELLS} cells outside Tables")));
        }
        Ok(ForTrial { bytes: m.to_bytes(), hidden: self.hidden_formulas.clone() })
    }
}

/// The sheets as [`Trial::open`] takes them, and which formulas no formula may tell.
pub(crate) struct ForTrial {
    bytes: Vec<u8>,
    hidden: Vec<ironcalc::base::HiddenFormulas>,
}

/// A copy of the sheets to try values on. Nothing done to it reaches the workbook. Cells that
/// read a Table keep the results they have.
pub(crate) struct Trial {
    model: UserModel<'static>,
}

impl Trial {
    pub(crate) fn open(sheets: &ForTrial) -> Result<Trial> {
        let mut model = UserModel::from_bytes(&sheets.bytes, "en").map_err(|e| anyhow!(e))?;
        model.set_hidden_formulas(sheets.hidden.clone());
        model.set_evaluation_limits(crate::limits::SHEET_EVALUATION_CELLS, None);
        model.pause_evaluation();
        Ok(Trial { model })
    }

    /// Write one cell; nothing is worked out until [`Trial::work_out`].
    pub(crate) fn put(&mut self, at: CellPlace, value: &str) -> Result<()> {
        self.model.set_unrecorded_input(at.sheet, at.row as i32 + 1, at.column as i32 + 1, value).map_err(|e| anyhow!(e))
    }

    /// Work the sheets out; false when they are too large for it.
    pub(crate) fn work_out(&mut self) -> bool {
        self.model.evaluate();
        self.model.evaluation_stopped().is_none()
    }

    pub(crate) fn held(&self, at: CellPlace) -> Held {
        Held::of(&self.model, at.sheet, at.row, at.column)
    }

    /// The cells in `b` that exist, counted from 0.
    pub(super) fn filled(&self, b: &Block) -> Vec<CellPlace> {
        let w = self.model.get_model().workbook.worksheets.get(b.sheet as usize);
        let cells = w.into_iter().flat_map(|w| w.sheet_data.cells().map(|(row, column, _)| (row, column)));
        cells.filter(|(r, c)| (b.r0..=b.r1).contains(r) && (b.c0..=b.c1).contains(c)).map(|(r, c)| CellPlace { sheet: b.sheet, row: r as u32 - 1, column: c as u32 - 1 }).collect()
    }

    /// The cells, counted from 0, that hold an error or an enormous number here and not in `clean`.
    pub(super) fn spoiled(&self, clean: &Trial) -> Vec<CellPlace> {
        let sheets = self.model.get_model().workbook.worksheets.iter().enumerate();
        let cells = sheets.flat_map(|(i, w)| w.sheet_data.cells().map(move |(row, column, _)| CellPlace { sheet: i as u32, row: row as u32 - 1, column: column as u32 - 1 }));
        cells.filter(|c| self.held(*c).is_spoiled() && !clean.held(*c).is_spoiled()).collect()
    }
}

/// Whether a time is up, for loops that try many values.
pub(crate) fn late(until: Instant) -> bool {
    Instant::now() >= until
}

/// What to type so that a cell holds `text` as a text: never a formula, a number or a date. The
/// mark for it is left out where the text cannot be taken for one of them.
pub(crate) fn as_text(text: &str) -> String {
    let taken = text.starts_with(['=', '+', '-', '@', '\'', '(']) || (text.contains(|c: char| c.is_ascii_digit()) && !text.contains('(')) || text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("false");
    if taken { format!("'{text}") } else { text.to_string() }
}
