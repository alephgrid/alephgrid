//! How a sheet is printed: paper, margins, scale, what repeats on each page, where pages break,
//! and what stands above and below the cells. One setting per sheet; the pages themselves are
//! laid out by the client.

use anyhow::{bail, Result};
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{area_after, line_after, span_after, SheetThing};
use crate::sheets::{CellArea, MAX_COLUMNS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::Reader;

/// Page breaks a sheet can hold, for rows and for columns.
pub(crate) const MAX_BREAKS: usize = 1_000;
/// Characters in one part of a header or footer.
pub(crate) const MAX_PART: usize = 80;
/// Smallest and largest scale, in percent.
pub(crate) const SCALES: std::ops::RangeInclusive<u32> = 10..=400;
/// Lines that can repeat on every page.
const MAX_REPEAT: u32 = 100;
/// What margins must leave of the paper, in millimetres.
const LEAST_BODY: f64 = 20.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Paper {
    #[default]
    A4,
    A3,
    Letter,
    Legal,
}

impl Paper {
    /// Width and height upright, in millimetres.
    pub fn size(self) -> (f64, f64) {
        match self {
            Paper::A4 => (210.0, 297.0),
            Paper::A3 => (297.0, 420.0),
            Paper::Letter => (215.9, 279.4),
            Paper::Legal => (215.9, 355.6),
        }
    }
}

/// Whether the sheet is made smaller to fit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PageFit {
    /// `percent` counts.
    #[default]
    None,
    /// All columns on one page across.
    Width,
    /// Everything on one page.
    Page,
}

/// Distances from the edges of the paper, in millimetres. The header and the footer stand
/// inside the top and the bottom margin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
pub struct PageMargins {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
    pub header: f64,
    pub footer: f64,
}

impl Default for PageMargins {
    fn default() -> Self {
        PageMargins { top: 19.1, right: 17.8, bottom: 19.1, left: 17.8, header: 7.6, footer: 7.6 }
    }
}

/// Text above or below the cells. `{page}`, `{pages}`, `{sheet}`, `{workbook}` and `{date}`
/// stand for what they name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct PageText {
    pub left: String,
    pub center: String,
    pub right: String,
}

impl PageText {
    pub(crate) fn parts(&self) -> [&String; 3] {
        [&self.left, &self.center, &self.right]
    }
}

/// A run of rows or columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LineRun {
    /// First row or column, from 0.
    pub start: u32,
    pub count: u32,
}

/// The page setup of a sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct PageSetup {
    /// The cells to print; all that are used when there is none.
    pub area: Option<CellArea>,
    pub paper: Paper,
    pub landscape: bool,
    pub margins: PageMargins,
    pub fit: PageFit,
    /// The scale when nothing is fitted.
    pub percent: u32,
    pub gridlines: bool,
    /// Column letters and row numbers.
    pub headings: bool,
    /// Rows and columns at the start of every page.
    pub repeat_rows: Option<LineRun>,
    pub repeat_columns: Option<LineRun>,
    pub center_across: bool,
    pub center_down: bool,
    /// Pages go across before they go down.
    pub over_then_down: bool,
    pub header: PageText,
    pub footer: PageText,
    /// Rows and columns that start a new page, from 0, in order.
    pub row_breaks: Vec<u32>,
    pub column_breaks: Vec<u32>,
}

impl Default for PageSetup {
    fn default() -> Self {
        PageSetup {
            area: None, paper: Paper::A4, landscape: false, margins: PageMargins::default(), fit: PageFit::None, percent: 100,
            gridlines: false, headings: false, repeat_rows: None, repeat_columns: None, center_across: false, center_down: false,
            over_then_down: false, header: PageText::default(), footer: PageText::default(), row_breaks: vec![], column_breaks: vec![],
        }
    }
}

impl PageSetup {
    /// In order and within bounds, or why not.
    pub(crate) fn settled(mut self) -> Result<PageSetup> {
        if let Some(a) = &self.area {
            let within = |start: u32, count: u32, limit: u32| count > 0 && start as u64 + count as u64 <= limit as u64;
            if !within(a.row, a.rows, MAX_ROWS) || !within(a.column, a.columns, MAX_COLUMNS) {
                bail!("the print area is not on the sheet");
            }
        }
        if !SCALES.contains(&self.percent) {
            bail!("the scale is from {} to {} percent", SCALES.start(), SCALES.end());
        }
        let m = &mut self.margins;
        for v in [&mut m.top, &mut m.right, &mut m.bottom, &mut m.left, &mut m.header, &mut m.footer] {
            if !v.is_finite() || *v < 0.0 {
                bail!("a margin is a length in millimetres, 0 or more");
            }
            *v = (*v * 10.0 + 1e-6).round() / 10.0;
        }
        let (w, h) = self.paper.size();
        let (w, h) = if self.landscape { (h, w) } else { (w, h) };
        if m.left + m.right > w - LEAST_BODY || m.top + m.bottom > h - LEAST_BODY {
            bail!("the margins leave no room on the paper");
        }
        if m.header > h / 2.0 || m.footer > h / 2.0 {
            bail!("the header and the footer stand in the margins; give them a smaller distance");
        }
        for (run, limit, what) in [(&mut self.repeat_rows, MAX_ROWS, "rows"), (&mut self.repeat_columns, MAX_COLUMNS, "columns")] {
            if run.is_some_and(|r| r.count == 0) {
                *run = None;
            }
            if let Some(r) = run {
                if r.count > MAX_REPEAT || r.start as u64 + r.count as u64 > limit as u64 {
                    bail!("at most {MAX_REPEAT} {what} repeat on every page");
                }
            }
        }
        for (breaks, limit, what) in [(&mut self.row_breaks, MAX_ROWS, "rows"), (&mut self.column_breaks, MAX_COLUMNS, "columns")] {
            breaks.retain(|b| *b > 0 && *b < limit);
            breaks.sort_unstable();
            breaks.dedup();
            if breaks.len() > MAX_BREAKS {
                bail!("a sheet holds at most {MAX_BREAKS} page breaks between {what}");
            }
        }
        for part in self.header.parts().into_iter().chain(self.footer.parts()) {
            if part.chars().count() > MAX_PART {
                bail!("each part of a header or footer holds at most {MAX_PART} characters");
            }
            if part.chars().any(char::is_control) {
                bail!("a header or footer is one line of text");
            }
        }
        Ok(self)
    }
}

impl SheetThing for PageSetup {
    const KEY: &'static str = "sheet_page_setup";
    const NAME: &'static str = "page setup";
    fn follow(&mut self, line: &StepLines) -> bool {
        let before = self.clone();
        self.area = self.area.as_ref().and_then(|a| area_after(a, line));
        let (run, breaks) = if line.rows { (&mut self.repeat_rows, &mut self.row_breaks) } else { (&mut self.repeat_columns, &mut self.column_breaks) };
        *run = run.and_then(|r| span_after(r.start, r.count, line)).map(|(start, count)| LineRun { start, count: count.min(MAX_REPEAT) });
        *breaks = breaks.iter().filter_map(|b| line_after(*b, line)).filter(|b| *b > 0).collect();
        breaks.sort_unstable();
        breaks.dedup();
        before != *self
    }
}

impl Workbook {
    /// Set how a sheet is printed. It changes no cell, so a locked sheet takes it too.
    pub fn set_sheet_page_setup(&mut self, sheet: u32, setup: PageSetup) -> Result<()> {
        let setup = setup.settled()?;
        if setup == self.thing::<PageSetup>(sheet)? {
            return Ok(());
        }
        self.put_thing(sheet, &setup)
    }
}

impl Reader {
    /// How a sheet is printed.
    pub fn sheet_page_setup(&self, sheet: u32) -> Result<PageSetup> {
        self.thing(sheet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironcalc::base::LineChange;

    fn line(rows: bool, change: LineChange, at: i32, count: i32) -> StepLines {
        StepLines { sheet: 1, rows, at, count, change }
    }

    #[test]
    fn page_setup_is_checked_and_put_in_order() {
        let s = PageSetup { row_breaks: vec![9, 3, 0, 9], repeat_rows: Some(LineRun { start: 0, count: 0 }), margins: PageMargins { top: 19.05, ..Default::default() }, ..Default::default() }.settled().unwrap();
        assert_eq!((s.row_breaks, s.repeat_rows, s.margins.top), (vec![3, 9], None, 19.1));
        let no = |s: PageSetup| s.settled().unwrap_err().to_string();
        assert!(no(PageSetup { percent: 5, ..Default::default() }).contains("from 10 to 400"));
        let wide = PageMargins { left: 100.0, right: 100.0, ..Default::default() };
        assert!(no(PageSetup { margins: wide, ..Default::default() }).contains("no room"));
        assert!(PageSetup { margins: wide, landscape: true, ..Default::default() }.settled().is_ok());
        assert!(no(PageSetup { margins: PageMargins { left: f64::NAN, ..Default::default() }, ..Default::default() }).contains("millimetres"));
        assert!(no(PageSetup { area: Some(CellArea { row: MAX_ROWS, column: 0, rows: 1, columns: 1 }), ..Default::default() }).contains("not on the sheet"));
        assert!(no(PageSetup { header: PageText { left: "x".repeat(81), ..Default::default() }, ..Default::default() }).contains("80"));
        assert!(no(PageSetup { footer: PageText { right: "a\nb".into(), ..Default::default() }, ..Default::default() }).contains("one line"));
    }

    #[test]
    fn page_setup_follows_rows_and_columns() {
        let mut s = PageSetup {
            area: Some(CellArea { row: 2, column: 1, rows: 10, columns: 3 }), repeat_rows: Some(LineRun { start: 0, count: 2 }),
            row_breaks: vec![5, 8], column_breaks: vec![2], ..Default::default()
        };
        assert!(s.follow(&line(true, LineChange::Inserted, 6, 2)));
        assert_eq!((s.area.unwrap().rows, s.repeat_rows.unwrap().count, &s.row_breaks[..], &s.column_breaks[..]), (12, 2, &[7, 10][..], &[2][..]));
        assert!(s.follow(&line(true, LineChange::Deleted, 8, 1)));
        assert_eq!(s.row_breaks, [9], "the break of a deleted row goes with it");
        assert!(s.follow(&line(false, LineChange::Deleted, 2, 3)));
        assert_eq!((s.area, s.column_breaks.len()), (None, 0));
        assert!(!s.follow(&line(false, LineChange::Inserted, 1, 1)));
    }
}
