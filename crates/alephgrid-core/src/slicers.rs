//! Slicers: small panels on a sheet that list the values of one column of a Table. What is
//! picked in one is not kept here: it is the Table's own filter on that column, the same for
//! everyone. A slicer stands at a cell and follows its rows and columns as a picture does, and
//! follows its Table and column when they are renamed.

use anyhow::{bail, Result};
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{line_after, SheetThing};
use crate::sheets::{MAX_COLUMNS, MAX_ROWS};
use crate::storage;
use crate::workbook::{Reader, Workbook};

const MAX_SLICERS: usize = 50;
const WIDTHS: std::ops::RangeInclusive<u32> = 120..=1_200;
const HEIGHTS: std::ops::RangeInclusive<u32> = 96..=2_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetSlicer {
    /// Unique within the sheet.
    pub slicer: String,
    pub table: String,
    /// The column whose values it lists. A deleted column keeps a name no column can have,
    /// until its deletion is undone.
    pub column: String,
    pub place: SlicerPlace,
}

/// Where a slicer stands: the cell of its top left corner, and its size in grid pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SlicerPlace {
    pub row: u32,
    pub column: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SheetSlicers {
    pub slicers: Vec<SheetSlicer>,
}

impl SheetThing for SheetSlicers {
    const KEY: &'static str = "sheet_slicers";
    const NAME: &'static str = "slicers";
    fn follow(&mut self, line: &StepLines) -> bool {
        let before = self.slicers.clone();
        for s in &mut self.slicers {
            let at = if line.rows { &mut s.place.row } else { &mut s.place.column };
            *at = line_after(*at, line).unwrap_or(line.at as u32 - 1);
        }
        before != self.slicers
    }
}

impl SlicerPlace {
    fn check(&self) -> Result<()> {
        if self.row >= MAX_ROWS || self.column >= MAX_COLUMNS {
            bail!("the cell is outside the sheet");
        }
        if !WIDTHS.contains(&self.width) || !HEIGHTS.contains(&self.height) {
            bail!("a slicer is {} to {} pixels wide and {} to {} high", WIDTHS.start(), WIDTHS.end(), HEIGHTS.start(), HEIGHTS.end());
        }
        Ok(())
    }
}

pub(crate) fn table_renamed(s: &mut SheetSlicers, from: &str, to: &str) {
    for x in s.slicers.iter_mut().filter(|x| x.table == from) {
        x.table = to.to_string();
    }
}

pub(crate) fn column_renamed(s: &mut SheetSlicers, table: &str, from: &str, to: &str) {
    for x in s.slicers.iter_mut().filter(|x| x.table == table && x.column == from) {
        x.column = to.to_string();
    }
}

/// Rewrite the slicers a step kept, when that is what its setting `key` is.
pub(crate) fn setting_follows(key: &str, sides: [&mut Option<String>; 2], change: impl Fn(&mut SheetSlicers)) {
    if !key.starts_with(SheetSlicers::KEY) {
        return;
    }
    for text in sides.into_iter().flatten() {
        if let Some(new) = rewritten(text, &change) {
            *text = new;
        }
    }
}

fn rewritten(text: &str, change: impl Fn(&mut SheetSlicers)) -> Option<String> {
    let mut all: SheetSlicers = serde_json::from_str(text).ok()?;
    let before = all.clone();
    change(&mut all);
    (all != before).then(|| serde_json::to_string(&all).ok()).flatten()
}

fn follow(conn: &duckdb::Connection, change: impl Fn(&mut SheetSlicers)) -> Result<()> {
    let mut stmt = conn.prepare("SELECT key, value FROM _rf_meta WHERE starts_with(key, 'sheet_slicers:')")?;
    let all = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
    for (key, value) in all {
        if let Some(new) = rewritten(&value, &change) {
            storage::meta_set(conn, &key, &new)?;
        }
    }
    Ok(())
}

/// The columns of a Table that have a slicer, on any sheet.
pub(crate) fn columns_of(conn: &duckdb::Connection, table: &str) -> Result<std::collections::HashSet<String>> {
    let mut stmt = conn.prepare("SELECT value FROM _rf_meta WHERE starts_with(key, 'sheet_slicers:')")?;
    let all = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<Vec<_>>>()?;
    let slicers = all.iter().filter_map(|text| serde_json::from_str::<SheetSlicers>(text).ok()).flat_map(|s| s.slicers);
    Ok(slicers.filter(|s| s.table.eq_ignore_ascii_case(table)).map(|s| s.column).collect())
}

pub(crate) fn rename_table(conn: &duckdb::Connection, from: &str, to: &str) -> Result<()> {
    follow(conn, |s| table_renamed(s, from, to))
}

pub(crate) fn rename_column(conn: &duckdb::Connection, table: &str, from: &str, to: &str) -> Result<()> {
    follow(conn, |s| column_renamed(s, table, from, to))
}

impl Workbook {
    /// Put a slicer for a Table's column on a sheet (any sheet, not only the Table's).
    pub fn add_slicer(&mut self, sheet: u32, table: &str, column: &str, place: SlicerPlace) -> Result<SheetSlicer> {
        place.check()?;
        if !self.table_exists(table)? {
            bail!("unknown table {table:?}");
        }
        if !self.columns(table)?.iter().any(|c| c.name == column) {
            bail!("unknown column {column:?}");
        }
        self.expect_objects_open(sheet)?;
        let mut all: SheetSlicers = self.thing(sheet)?;
        if all.slicers.len() >= MAX_SLICERS {
            bail!("a sheet holds at most {MAX_SLICERS} slicers");
        }
        let slicer = (1..).map(|i| format!("s{i}")).find(|id| all.slicers.iter().all(|s| s.slicer != *id)).unwrap_or_default();
        let made = SheetSlicer { slicer, table: table.to_string(), column: column.to_string(), place };
        all.slicers.push(made.clone());
        self.put_thing(sheet, &all)?;
        Ok(made)
    }

    /// Move or size a slicer; `None` takes it off. The Table's filter stays as it is.
    pub fn set_slicer(&mut self, sheet: u32, slicer: &str, place: Option<SlicerPlace>) -> Result<()> {
        let mut all: SheetSlicers = self.thing(sheet)?;
        let Some(at) = all.slicers.iter().position(|s| s.slicer == slicer) else { bail!("the slicer is not on this sheet any more") };
        match place {
            None => { all.slicers.remove(at); }
            Some(p) => {
                p.check()?;
                all.slicers[at].place = p;
            }
        }
        self.expect_objects_open(sheet)?;
        self.put_thing(sheet, &all)
    }
}

impl Reader {
    pub fn slicers(&self, sheet: u32) -> Result<Vec<SheetSlicer>> {
        Ok(self.thing::<SheetSlicers>(sheet)?.slicers)
    }
}
