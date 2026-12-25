//! What a sheet shows around its cells: the lines between them, and the row numbers and column
//! letters. The sheet engine keeps the lines; the headings are kept beside it.

use anyhow::{anyhow, Result};
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::SheetThing;
use crate::workbook::Workbook;
use crate::Reader;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SheetShows {
    pub gridlines: bool,
    /// Row numbers and column letters.
    pub headings: bool,
}

impl Default for SheetShows {
    fn default() -> Self {
        SheetShows { gridlines: true, headings: true }
    }
}

/// The stored part: only what the sheet engine has no place for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Headings {
    hidden: bool,
}

impl SheetThing for Headings {
    const KEY: &'static str = "sheet_headings";
    const NAME: &'static str = "view";
    fn follow(&mut self, _: &StepLines) -> bool {
        false
    }
}

impl Reader {
    pub fn sheet_shows(&self, sheet: u32) -> Result<SheetShows> {
        let headings: Headings = self.thing(sheet)?;
        Ok(SheetShows { gridlines: self.sheets().shows_gridlines(sheet)?, headings: !headings.hidden })
    }
}

impl Workbook {
    /// Show or hide them; what is not given stays. One undo step.
    pub fn set_sheet_shows(&mut self, sheet: u32, gridlines: Option<bool>, headings: Option<bool>) -> Result<SheetShows> {
        self.expect_unlocked(sheet)?;
        self.mutating("sheet_shows", None, |wb| {
            let before: Headings = wb.thing(sheet)?;
            let mut now = SheetShows { gridlines: wb.sheets().shows_gridlines(sheet)?, headings: !before.hidden };
            if let Some(on) = gridlines.filter(|on| *on != now.gridlines) {
                wb.with_sheets(|s| s.show_gridlines(sheet, on))?;
                now.gridlines = on;
            }
            if let Some(on) = headings.filter(|on| *on != now.headings) {
                wb.put_thing(sheet, &Headings { hidden: !on })?;
                now.headings = on;
            }
            Ok(now)
        })
    }
}

impl crate::sheets::Sheets {
    pub(crate) fn shows_gridlines(&self, index: u32) -> Result<bool> {
        self.info(index)?;
        self.model()?.get_show_grid_lines(index).map_err(|e| anyhow!(e))
    }
}
