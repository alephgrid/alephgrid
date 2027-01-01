//! Data tables: a range that shows what a formula gives for many values of one or two input
//! cells. The table is kept beside the cells and worked out again, in the same undo step, by
//! every change of something it reads. The results are ordinary values in the cells.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use ironcalc::base::{LineChange, StepLines};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::goalseek::CellPlace;
use crate::sheetfollow::{area_after, line_after, SheetThing};
use crate::sheets::blind::{Judge, Through, Why};
use crate::sheets::trace::{Block, DataTableCells, Formulas, Once};
use crate::sheets::whatif::{input, late, Held, Trial};
use crate::sheets::{column_name, CellArea, HiddenToo, SheetInput, Sheets};
use crate::steps::Part;
use crate::workbook::Workbook;
use crate::Reader;

const MAX_TABLES: usize = 50;
/// The most times one table works the workbook out.
const MAX_RUNS: u32 = 2_500;
const MAX_CELLS: u32 = 10_000;
/// How long a table may hold up the change it follows, and one that is asked for.
const FOLLOW_TIME: Duration = Duration::from_millis(1500);
#[cfg(test)]
thread_local! {
    /// Another [`FOLLOW_TIME`] on this thread, for tests that must not go by the speed of the machine.
    pub(crate) static LONGEST_FOLLOW: std::cell::Cell<Duration> = const { std::cell::Cell::new(FOLLOW_TIME) };
    /// How many rounds of data tables and pivots were made on this thread.
    pub(crate) static FOLLOW_ROUNDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}
pub(crate) fn follow_time() -> Duration {
    #[cfg(test)]
    return LONGEST_FOLLOW.with(std::cell::Cell::get);
    #[cfg(not(test))]
    FOLLOW_TIME
}
const ASKED_TIME: Duration = Duration::from_secs(10);
/// Stands for the mark of a table whose results cannot be worked out for other values of its input cells
/// ([`crate::sheets::blind`]). To every version it is out of date; this one looks at it again with every change.
const CANNOT: &str = "cannot";
/// The mark of a table whose results change what it reads, every time it is worked out.
const RESTLESS: &str = "restless";
/// Ranges with more cells are compared as a whole and not cell by cell.
const SMALL: i64 = 64;

/// A cell of the same sheet, from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
pub struct CellSpot {
    pub row: u32,
    pub column: u32,
}

/// A data table. With one input cell the formulas stand in the line next to the values; with
/// two the formula stands in the top left corner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DataTable {
    /// The whole range: values, formulas and results.
    pub area: CellArea,
    /// The cell that takes the values of the top row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row_input: Option<CellSpot>,
    /// The cell that takes the values of the left column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub column_input: Option<CellSpot>,
    /// It takes too long to follow every change: the results are from an earlier state until
    /// somebody asks for them again.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub stale: bool,
    /// Why it cannot be worked out again as the formulas are now: *Recalculate* does not help then. Worked
    /// out for the list of data tables, and never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// What everything it reads held when it was last worked out.
    #[serde(default)]
    #[ts(skip)]
    mark: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SheetDataTables {
    tables: Vec<DataTable>,
}

impl SheetDataTables {
    /// Whether the cell holds a result.
    pub(crate) fn fills(&self, row: u32, column: u32) -> bool {
        self.tables.iter().any(|t| inside(&t.results(), row, column))
    }

    /// Whether these are the same tables, whatever they were worked out from.
    fn same_tables(&self, other: &SheetDataTables) -> bool {
        let of = |t: &DataTable| (t.area, t.row_input, t.column_input);
        self.tables.iter().map(of).eq(other.tables.iter().map(of))
    }
}

/// The data tables in a stored setting of a sheet, when the setting is that one.
fn read_setting(key: &str, value: Option<&str>) -> Option<SheetDataTables> {
    key.strip_prefix(SheetDataTables::KEY).filter(|rest| rest.starts_with(':'))?;
    serde_json::from_str(value?).ok()
}

/// The data tables a sheet has now, when a step left the same ones (`left`) and their results were
/// worked out again since, by no step: undoing or redoing that step then goes on.
pub(crate) fn worked_out_since(key: &str, now: Option<&str>, left: Option<&str>) -> Option<SheetDataTables> {
    if now == left {
        return None;
    }
    let now = read_setting(key, now)?;
    now.same_tables(&read_setting(key, left)?).then_some(now)
}

/// What to store when a step puts the data tables back to `to`. A table says which values its
/// results were worked out from. That is true of the cells once the step is undone only when they
/// are as the step left them: `now` is what is stored, `from` what it left, `cells` whether the step
/// puts cells back too (and so has checked them). Otherwise the table says nothing and is worked out
/// again at the end of the change ([`Workbook::settle_data_tables`]).
pub(crate) fn put_back(key: &str, now: Option<&str>, from: Option<&str>, to: &str, cells: bool) -> Result<String> {
    let Some(mut all) = read_setting(key, Some(to)) else { return Ok(to.to_string()) };
    let had = read_setting(key, from).map_or(0, |t| t.tables.len());
    if now == from && (cells || had == all.tables.len()) {
        return Ok(to.to_string());
    }
    for t in &mut all.tables {
        // Whether it can be worked out is judged again as well.
        t.stale &= !t.judged_again();
        t.mark.clear();
    }
    Ok(serde_json::to_string(&all)?)
}

fn inside(a: &CellArea, row: u32, column: u32) -> bool {
    row >= a.row && row < a.row + a.rows && column >= a.column && column < a.column + a.columns
}

fn overlap(a: &CellArea, b: &CellArea) -> bool {
    a.row < b.row + b.rows && b.row < a.row + a.rows && a.column < b.column + b.columns && b.column < a.column + a.columns
}

impl DataTable {
    pub fn new(area: CellArea, row_input: Option<CellSpot>, column_input: Option<CellSpot>) -> DataTable {
        DataTable { area, row_input, column_input, stale: false, reason: None, mark: String::new() }
    }

    /// It was found that its results cannot follow. Not the same as `stale`: that goes for one that takes
    /// too long, too, and *Recalculate* helps that one.
    fn cannot(&self) -> bool {
        self.stale && self.mark == CANNOT
    }

    /// Its results did not come to rest. Whether they can is judged again with every change.
    fn restless(&self) -> bool {
        self.stale && self.mark == RESTLESS
    }

    fn judged_again(&self) -> bool {
        self.cannot() || self.restless()
    }

    /// Whether its results go by themselves. `None` when that cannot be told.
    fn comes_back(&self, judge: &Judge, s: &Sheets, sheet: u32) -> Option<bool> {
        let here = |a: &CellArea| Block { sheet, ..Block::of(0, a) };
        let cells = self.formulas().into_iter().map(|c| CellArea { row: c.row, column: c.column, rows: 1, columns: 1 });
        let from: Vec<Block> = cells.chain(self.values()).map(|a| here(&a)).collect();
        judge.circle(s, &from, &here(&self.results()), &self.tries(s, sheet))
    }

    /// The values it tries, each with the input cells they go into.
    fn tries(&self, s: &Sheets, sheet: u32) -> Vec<Vec<(CellPlace, String)>> {
        let a = &self.area;
        let value = |row: u32, column: u32| s.held(sheet, row, column).map(|v| v.input()).unwrap_or_default();
        let into = |spot: CellSpot, v: &String| (CellPlace { sheet, row: spot.row, column: spot.column }, v.clone());
        let top: Vec<String> = (1..a.columns).map(|c| value(a.row, a.column + c)).collect();
        let left: Vec<String> = (1..a.rows).map(|r| value(a.row + r, a.column)).collect();
        match (self.row_input, self.column_input) {
            (Some(ri), Some(ci)) => left.iter().flat_map(|l| top.iter().map(move |t| vec![into(ri, t), into(ci, l)])).collect(),
            (None, Some(ci)) => left.iter().map(|l| vec![into(ci, l)]).collect(),
            (Some(ri), None) => top.iter().map(|t| vec![into(ri, t)]).collect(),
            (None, None) => Vec::new(),
        }
    }

    /// Keep the results and say that they may be wrong.
    fn leave(&mut self) {
        (self.stale, self.mark) = (true, CANNOT.into());
    }

    /// Why its results cannot be worked out for its values.
    fn why(&self, judge: &Judge, s: &Sheets, sheet: u32) -> Option<Why> {
        let at = |c: &CellSpot| CellPlace { sheet, row: c.row, column: c.column };
        let tried: Vec<CellPlace> = [self.row_input, self.column_input].iter().flatten().map(at).collect();
        judge.why(s, &tried, &self.formulas().iter().map(at).collect::<Vec<_>>())
    }

    /// The cells that hold results.
    pub(crate) fn results(&self) -> CellArea {
        CellArea { row: self.area.row + 1, column: self.area.column + 1, rows: self.area.rows - 1, columns: self.area.columns - 1 }
    }

    /// The cells whose formulas it works out.
    fn formulas(&self) -> Vec<CellSpot> {
        let a = &self.area;
        match (self.row_input, self.column_input) {
            (Some(_), Some(_)) => vec![CellSpot { row: a.row, column: a.column }],
            (None, _) => (1..a.columns).map(|c| CellSpot { row: a.row, column: a.column + c }).collect(),
            _ => (1..a.rows).map(|r| CellSpot { row: a.row + r, column: a.column }).collect(),
        }
    }

    /// The cells with the values it tries.
    fn values(&self) -> Vec<CellArea> {
        let (a, results) = (&self.area, self.results());
        let top = self.row_input.map(|_| CellArea { row: a.row, rows: 1, ..results });
        let left = self.column_input.map(|_| CellArea { column: a.column, columns: 1, ..results });
        top.into_iter().chain(left).collect()
    }

    fn runs(&self) -> u32 {
        let (rows, columns) = (self.area.rows - 1, self.area.columns - 1);
        match (self.row_input, self.column_input) {
            (Some(_), Some(_)) => rows * columns,
            (None, _) => rows,
            _ => columns,
        }
    }

    fn check(&self, s: &Sheets, sheet: u32) -> Result<()> {
        let a = &self.area;
        a.check("data table")?;
        if a.rows < 2 || a.columns < 2 {
            bail!("a data table has at least two rows and two columns: values along one side, a formula, and room for the results");
        }
        if self.row_input.is_none() && self.column_input.is_none() {
            bail!("name the cell that takes the values of the top row, the left column, or both");
        }
        if self.row_input == self.column_input {
            bail!("the two input cells are different cells");
        }
        for spot in [self.row_input, self.column_input].into_iter().flatten() {
            if inside(a, spot.row, spot.column) {
                bail!("the input cell {}{} lies inside the table; it is a cell the formula reads, outside of it", column_name(spot.column), spot.row + 1);
            }
            if s.typed(sheet, spot.row, spot.column)?.starts_with('=') {
                bail!("the input cell {}{} holds a formula; choose one that holds a value", column_name(spot.column), spot.row + 1);
            }
        }
        if self.runs() > MAX_RUNS || (a.rows - 1) * (a.columns - 1) > MAX_CELLS {
            bail!(crate::limits::TooLarge(format!("a data table tries at most {MAX_RUNS} values and holds at most {MAX_CELLS} results")));
        }
        let with = |spot: &CellSpot| s.typed(sheet, spot.row, spot.column).map(|t| t.starts_with('='));
        let mut any = false;
        for spot in self.formulas() {
            any |= with(&spot)?;
        }
        if !any {
            bail!(match (self.row_input, self.column_input) {
                (Some(_), Some(_)) => "the top left cell of the range must hold the formula",
                (None, _) => "the top row of the range must hold a formula, from its second cell on",
                _ => "the left column of the range must hold a formula, from its second cell on",
            });
        }
        Ok(())
    }
}

impl SheetThing for SheetDataTables {
    const KEY: &'static str = "sheet_data_tables";
    const NAME: &'static str = "data tables";
    fn follow(&mut self, line: &StepLines) -> bool {
        let before = self.tables.clone();
        self.tables.retain_mut(|t| {
            // Without its first row or column, or an input cell, it is a table no more; the
            // results stay as values.
            let first = if line.rows { t.area.row } else { t.area.column } as i64 + 1;
            if line.change == LineChange::Deleted && first >= line.at as i64 && first < line.at as i64 + line.count as i64 {
                return false;
            }
            let Some(area) = area_after(&t.area, line).filter(|a| a.rows > 1 && a.columns > 1) else { return false };
            t.area = area;
            for spot in [&mut t.row_input, &mut t.column_input].into_iter().flatten() {
                let at = if line.rows { &mut spot.row } else { &mut spot.column };
                let Some(to) = line_after(*at, line) else { return false };
                *at = to;
            }
            true
        });
        before != self.tables
    }
}

pub(crate) fn any(conn: &duckdb::Connection) -> Result<bool> {
    let sql = format!("SELECT count(*) FROM _rf_meta WHERE starts_with(key, '{}:') AND contains(value, '\"area\"')", SheetDataTables::KEY);
    Ok(crate::storage::one(conn, &sql, [], |r| r.get::<_, i64>(0))? > 0)
}

/// Whether the file says of a data table that its results are from an earlier state.
pub(crate) fn any_behind(conn: &duckdb::Connection) -> Result<bool> {
    let sql = format!("SELECT count(*) FROM _rf_meta WHERE starts_with(key, '{}:') AND contains(value, '\"stale\":true')", SheetDataTables::KEY);
    Ok(crate::storage::one(conn, &sql, [], |r| r.get::<_, i64>(0))? > 0)
}

/// The data tables of all sheets, and which of them are marked as out of date.
pub(crate) fn cells_of(conn: &duckdb::Connection) -> Result<Vec<DataTableCells>> {
    let mut q = conn.prepare_cached("SELECT key, value FROM _rf_meta WHERE starts_with(key, 'sheet_data_tables:') ORDER BY key")?;
    let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for (key, value) in rows {
        let Some(sheet) = key.rsplit(':').next().and_then(|id| id.parse().ok()) else { continue };
        for t in read_setting(&key, Some(&value)).unwrap_or_default().tables {
            let from_1 = |a: &CellArea| Block::of(0, a);
            let results = t.results();
            let formulas = from_1(&match (t.row_input, t.column_input) {
                (Some(_), Some(_)) => CellArea { rows: 1, columns: 1, ..t.area },
                (None, _) => CellArea { row: t.area.row, rows: 1, ..results },
                _ => CellArea { column: t.area.column, columns: 1, ..results },
            });
            let values = t.values().iter().map(from_1).collect();
            let inputs = [t.row_input, t.column_input].iter().flatten().map(|c| (c.row as i32 + 1, c.column as i32 + 1)).collect();
            out.push(DataTableCells { sheet, results: from_1(&results), formulas, values, inputs, behind: t.stale });
        }
    }
    Ok(out)
}

/// The data tables of a sheet, with the reasons of those that cannot be worked out.
fn with_reasons(db: &crate::reads::Db, sheet: u32, mut tables: Vec<DataTable>) -> Result<Vec<DataTable>> {
    if tables.iter().any(|t| t.stale) {
        let judge = Judge::of(db)?;
        let s = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
        for t in tables.iter_mut().filter(|t| t.stale) {
            t.reason = t.why(&judge, &s, sheet).map(|w| w.note());
            if t.restless() && t.reason.is_none() {
                t.reason = Some(match t.comes_back(&judge, &s, sheet) {
                    None => "not worked out: it may go by its own results, because a formula on the way uses INDIRECT or OFFSET, and they did not come to rest".into(),
                    Some(_) => "not worked out: it goes by its own results, so they never come to rest".into(),
                });
            }
        }
    }
    Ok(tables)
}

/// FNV-1a, which gives the same in every version: the marks are stored.
struct Marker(u64);
impl Marker {
    fn add(&mut self, bytes: &[u8]) {
        for b in bytes.iter().chain(&[0xff]) {
            self.0 = (self.0 ^ *b as u64).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// How much longer to work out tables whose results do not come to rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Patience {
    /// Where nobody can tell whether they go by themselves, work them out once more, and mark those that get other
    /// results again. Leave the others as they are: what they read changes by itself.
    None,
    /// Mark those that go by themselves. The others may come to rest then.
    Little,
    Full,
}

impl Formulas {
    /// A fingerprint of everything the table reads, directly or through other formulas.
    fn mark(&self, s: &Sheets, sheet: u32, t: &DataTable) -> Result<String> {
        let one = |row: u32, column: u32| Block { sheet, r0: row as i32 + 1, c0: column as i32 + 1, r1: row as i32 + 1, c1: column as i32 + 1 };
        let a = &t.area;
        let edge = [
            Block { r1: a.row as i32 + 1, c1: (a.column + a.columns) as i32, ..one(a.row, a.column) },
            Block { r1: (a.row + a.rows) as i32, c1: a.column as i32 + 1, ..one(a.row, a.column) },
        ];
        let mut queue: Vec<Block> = edge.into_iter().chain([t.row_input, t.column_input].into_iter().flatten().map(|i| one(i.row, i.column))).collect();
        let mut blocks: HashSet<Block> = queue.iter().copied().collect();
        let mut once = Once::default();
        // With a reference that is worked out as the formula runs, it may read any cell.
        let mut anything = false;
        while let Some(b) = queue.pop() {
            for i in once.within(self, &b) {
                queue.extend(self.reads[i].1.iter().filter(|b| blocks.insert(**b)));
                let (left, computed) = self.behind(s, i);
                queue.extend(left.into_iter().filter(|b| blocks.insert(*b)));
                anything |= computed;
            }
        }
        // Small ranges cell by cell; the cells of large ones as the sheets hold them.
        let own = t.results();
        // Its own results only when it goes by them: then it is worked out until they do not change any more.
        let reads_own = anything || blocks.iter().any(|b| b.meets(&Block { sheet, ..Block::of(0, &own) }));
        let mut cells: std::collections::BTreeSet<(u32, i32, i32)> = Default::default();
        let mut large: HashMap<u32, Vec<Block>> = HashMap::new();
        for b in &blocks {
            if (b.r1 - b.r0 + 1) as i64 * (b.c1 - b.c0 + 1) as i64 <= SMALL {
                cells.extend((b.r0..=b.r1).flat_map(|r| (b.c0..=b.c1).map(move |c| (b.sheet, r, c))));
            } else {
                large.entry(b.sheet).or_default().push(*b);
            }
        }
        let model = s.model()?.get_model();
        for (index, blocks) in &large {
            let Ok(ws) = model.workbook.worksheet(*index) else { continue };
            // Too many ranges to look through for each cell: the sheet as a whole.
            let all = blocks.len() > 200;
            cells.extend(ws.sheet_data.cells().filter(|(r, c, _)| all || blocks.iter().any(|b| *r >= b.r0 && *r <= b.r1 && *c >= b.c0 && *c <= b.c1)).map(|(r, c, _)| (*index, r, c)));
        }
        if anything {
            for (index, ws) in model.workbook.worksheets.iter().enumerate() {
                cells.extend(ws.sheet_data.cells().map(|(r, c, _)| (index as u32, r, c)));
            }
        }
        let mut m = Marker(0xcbf2_9ce4_8422_2325);
        m.add(format!("{:?}{:?}{:?}", t.area, t.row_input, t.column_input).as_bytes());
        for (index, r, c) in cells {
            if !reads_own && index == sheet && inside(&own, r as u32 - 1, c as u32 - 1) {
                continue;
            }
            let content = s.model()?.get_cell_content(index, r, c).unwrap_or_default();
            if !content.is_empty() {
                m.add(format!("{index},{r},{c}").as_bytes());
                m.add(content.as_bytes());
            }
        }
        Ok(format!("{:016x}", m.0))
    }
}

/// What the results are now; `None` when time ran out first.
fn work_out(trial: &mut Trial, sheet: u32, t: &DataTable, until: Instant) -> Result<Option<Vec<Vec<Held>>>> {
    let a = &t.area;
    let place = |spot: CellSpot| CellPlace { sheet, row: spot.row, column: spot.column };
    let (rows, columns) = ((a.rows - 1) as usize, (a.columns - 1) as usize);
    let top: Vec<String> = (1..a.columns).map(|c| trial.held(place(CellSpot { row: a.row, column: a.column + c })).input()).collect();
    let left: Vec<String> = (1..a.rows).map(|r| trial.held(place(CellSpot { row: a.row + r, column: a.column })).input()).collect();
    let before: Vec<(CellPlace, String)> = [t.row_input, t.column_input].into_iter().flatten().map(|s| (place(s), trial.held(place(s)).input())).collect();
    let mut out = vec![vec![Held::Empty; columns]; rows];
    let run = |trial: &mut Trial, writes: &[(CellSpot, &String)]| -> Result<bool> {
        if late(until) {
            return Ok(false);
        }
        for (spot, value) in writes {
            trial.put(place(*spot), value)?;
        }
        if !trial.work_out() {
            bail!(crate::limits::TooLarge("the workbook takes too long to work out for a data table".into()));
        }
        Ok(true)
    };
    let done = match (t.row_input, t.column_input) {
        (Some(ri), Some(ci)) => {
            let mut done = true;
            'all: for (r, l) in left.iter().enumerate() {
                for (c, v) in top.iter().enumerate() {
                    if !run(trial, &[(ri, v), (ci, l)])? {
                        done = false;
                        break 'all;
                    }
                    out[r][c] = trial.held(place(CellSpot { row: a.row, column: a.column }));
                }
            }
            done
        }
        (None, Some(ci)) => left.iter().enumerate().try_fold(true, |ok, (r, l)| -> Result<bool> {
            if !ok || !run(trial, &[(ci, l)])? {
                return Ok(false);
            }
            for (c, cell) in out[r].iter_mut().enumerate() {
                *cell = trial.held(place(CellSpot { row: a.row, column: a.column + 1 + c as u32 }));
            }
            Ok(true)
        })?,
        (Some(ri), None) => top.iter().enumerate().try_fold(true, |ok, (c, v)| -> Result<bool> {
            if !ok || !run(trial, &[(ri, v)])? {
                return Ok(false);
            }
            for (r, line) in out.iter_mut().enumerate() {
                line[c] = trial.held(place(CellSpot { row: a.row + 1 + r as u32, column: a.column }));
            }
            Ok(true)
        })?,
        (None, None) => true,
    };
    // The copy goes on to the next table.
    for (at, value) in &before {
        trial.put(*at, value)?;
    }
    if done && !trial.work_out() {
        return Ok(None);
    }
    Ok(done.then_some(out))
}

impl Workbook {
    /// The data tables of a sheet.
    pub fn data_tables(&self, sheet: u32) -> Result<Vec<DataTable>> {
        with_reasons(&self.db(), sheet, self.thing::<SheetDataTables>(sheet)?.tables)
    }

    /// Make a data table of a range, or change the input cells of the one there.
    pub fn set_data_table(&mut self, sheet: u32, table: DataTable) -> Result<Vec<DataTable>> {
        self.expect_unlocked(sheet)?;
        table.check(&self.sheets(), sheet)?;
        self.refuse_area_over_tables(sheet, table.area.column, table.area.columns, "a data table")?;
        let mut all: SheetDataTables = self.thing(sheet)?;
        all.tables.retain(|t| t.area != table.area);
        if all.tables.iter().any(|t| overlap(&t.area, &table.area)) {
            bail!("another data table covers some of these cells");
        }
        if all.tables.len() == MAX_TABLES {
            bail!("a sheet holds at most {MAX_TABLES} data tables");
        }
        let mut table = DataTable::new(table.area, table.row_input, table.column_input);
        self.mutating("sheet_data_table_set", None, |wb| {
            let judge = Judge::of(&wb.db())?;
            if let Some(why) = table.why(&judge, &wb.sheets(), sheet) {
                bail!("{}", why.refusal("A data table"));
            }
            let Some(values) = wb.data_table_values(sheet, &table, ASKED_TIME)? else {
                bail!("this data table takes too long to work out; use fewer values");
            };
            // A lock on the cells stands against making the table, not against its results later.
            table.mark = wb.data_table_mark(sheet, &table)?;
            wb.with_sheets(|s| s.set(sheet, &inputs_of(&table, &values)))?;
            all.tables.push(table);
            // Its results are fixed values for the others from now on, also when they are what was there.
            wb.columns_judged = None;
            wb.put_thing(sheet, &all)
        })?;
        self.data_tables(sheet)
    }

    /// Forget a data table. Its results stay as plain values, or are cleared.
    pub fn delete_data_table(&mut self, sheet: u32, area: CellArea, clear: bool) -> Result<Vec<DataTable>> {
        self.expect_unlocked(sheet)?;
        let mut all: SheetDataTables = self.thing(sheet)?;
        let Some(at) = all.tables.iter().position(|t| t.area == area) else { bail!("this data table is gone; someone removed it") };
        let gone = all.tables.remove(at);
        self.mutating("sheet_data_table_delete", None, |wb| {
            wb.data_tables_labelled()?;
            wb.put_thing(sheet, &all)?;
            // Others may be able to follow now, though no cell changes.
            wb.columns_judged = None;
            if clear {
                let none = vec![vec![Held::Empty; area.columns as usize - 1]; area.rows as usize - 1];
                wb.with_sheets(|s| s.set(sheet, &inputs_of(&gone, &none)))?;
            }
            Ok(())
        })?;
        self.data_tables(sheet)
    }

    /// Work every data table of a sheet out again, however long it took before.
    pub fn recalculate_data_tables(&mut self, sheet: u32) -> Result<Vec<DataTable>> {
        let mut all: SheetDataTables = self.thing(sheet)?;
        self.mutating("sheet_data_tables_recalculate", None, |wb| {
            // One may read the results of another, so go on until nothing changes: after as many rounds
            // as there are tables, unless they read each other in a circle. In a large workbook that can be
            // long: the rounds after the first have a limit, and Recalculate again goes on from there.
            let most = if all.tables.len() == 1 { 1 } else { all.tables.len() + 1 };
            let mut again = false;
            let mut until = None;
            {
                // These keep their results, and say why in the list.
                let judge = Judge::of(&wb.db())?;
                let s = wb.sheets();
                for t in &mut all.tables {
                    if t.why(&judge, &s, sheet).is_some() {
                        t.leave();
                    } else if t.cannot() {
                        t.mark.clear();
                    }
                }
            }
            'rounds: for _ in 0..most {
                again = false;
                for t in all.tables.iter_mut().filter(|t| !t.cannot()) {
                    if until.is_some_and(late) {
                        again = true;
                        break 'rounds;
                    }
                    let Some(values) = wb.data_table_values(sheet, t, ASKED_TIME)? else {
                        bail!("the data table {} takes too long to work out; use fewer values", crate::xlsxparts::area_ref(&t.area));
                    };
                    let other = !{ let s = wb.sheets(); changed_inputs(&s, sheet, t, &values)? }.is_empty();
                    t.mark = wb.data_table_mark(sheet, t)?;
                    wb.derive(|wb| wb.with_sheets(|s| s.set(sheet, &inputs_of(t, &values))))?;
                    t.stale = false;
                    again |= other;
                }
                if !again {
                    break;
                }
                until.get_or_insert_with(|| Instant::now() + ASKED_TIME);
            }
            if again && most > 1 {
                // Which of them no longer fit is found at the end of the change, where the marks tell
                // what a table reads. In a workbook too large for that it may be any of them.
                let now = wb.mark_of_now();
                all.tables.iter_mut().filter(|t| !t.cannot()).for_each(|t| t.stale = t.mark == now);
            }
            wb.put_thing(sheet, &all)?;
            if all.tables.iter().all(DataTable::cannot) {
                // Nothing was worked out. It is a step to undo all the same, like every Recalculate.
                let (id, now) = ({ let s = wb.sheets(); s.sheet_id(sheet)? }, serde_json::to_string(&all)?);
                wb.note_part(Part::Setting { sheet: id, what: SheetDataTables::NAME.into(), key: format!("{}:{id}", SheetDataTables::KEY), before: Some(now.clone()), after: Some(now) });
            }
            Ok(())
        })?;
        self.data_tables(sheet)
    }

    fn data_table_values(&self, sheet: u32, t: &DataTable, time: Duration) -> Result<Option<Vec<Vec<Held>>>> {
        let bytes = self.sheets().for_trial("a data table")?;
        work_out(&mut Trial::open(&bytes)?, sheet, t, Instant::now() + time)
    }

    fn data_table_mark(&self, sheet: u32, t: &DataTable) -> Result<String> {
        let s = self.sheets();
        Ok(Formulas::of(&s).map(|r| r.mark(&s, sheet, t)).transpose()?.unwrap_or_else(|| self.mark_of_now()))
    }

    /// The mark of a table worked out by the change in progress, in a workbook with too many formulas to
    /// tell what the table reads: it holds for this change only.
    fn mark_of_now(&self) -> String {
        format!("at {}", self.txn_revision)
    }

    /// Run `f` as the workbook's own doing: locks stand against people, not against results.
    fn derive<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let before = std::mem::replace(&mut self.deriving, true);
        let out = f(self);
        self.deriving = before;
        out
    }

    /// The data tables of all sheets, and which of them may be out of date: all while the check of a file is
    /// not done, and those that do not follow.
    pub(crate) fn data_table_cells(&self) -> Result<Vec<DataTableCells>> {
        let all = self.unmended.is_some();
        let mut out = cells_of(&self.conn)?;
        out.iter_mut().for_each(|t| t.behind |= all);
        Ok(out)
    }

    /// Mark the results that are out of date now, and take the mark off the others.
    pub(crate) fn mark_data_tables(&mut self) {
        match self.data_table_cells() {
            Ok(tables) => {
                let through = if tables.iter().any(|t| t.behind) || crate::sheetpivots::any_restless(&self.conn).unwrap_or(false) { Through::of(&self.db()) } else { Ok(Through::default()) };
                let through = through.unwrap_or_else(|e| {
                    eprintln!("alephgrid-core: could not read what the Tables and pivots go by, so marks do not go on through them: {e:#}");
                    Through::default()
                });
                let other = self.sheets().set_data_tables(tables, through);
                // The marks changed, whether or not a value did.
                self.derived_sheets |= other;
            }
            Err(e) => eprintln!("alephgrid-core: could not read the data tables, so their marks stay as they are: {e:#}"),
        }
    }

    /// Whether the formulas of calculated columns are others than when the data tables were last judged. Such a
    /// formula can begin to read an input cell while every value stays the same.
    pub(crate) fn columns_changed(&mut self) -> Result<bool> {
        if !self.sheets().has_data_tables() {
            return Ok(false);
        }
        let mut now = Marker(0xcbf2_9ce4_8422_2325);
        let mut q = self.conn.prepare_cached("SELECT concat_ws(chr(31), table_name, name, language, formula) FROM _rf_columns ORDER BY table_name, name")?;
        for row in q.query_map([], |r| r.get::<_, String>(0))? {
            now.add(row?.as_bytes());
        }
        drop(q);
        Ok(self.columns_judged.replace(now.0) != Some(now.0))
    }

    /// The data tables, and the pivots that go by their results: those were written before the results were.
    pub(crate) fn settle_data_tables_and_pivots(&mut self) -> Result<()> {
        let mut until = Instant::now() + follow_time();
        // A data table may read a pivot in turn: after as many rounds as there are such data tables all are
        // right, unless one goes by itself. A few rounds are made without counting.
        let mut circle_seen = 0;
        for round in 0.. {
            let mut patience = Patience::Full;
            if round > 3 {
                let judge = Judge::of(&self.db())?;
                let (over, circles) = judge.tables_over_pivots(&self.sheets());
                if circles {
                    circle_seen = round;
                } else if round > circle_seen + over + 1 {
                    // Only cells that change by themselves, such as RAND, are left: no round would be the last.
                    break;
                }
                if round > over + 1 {
                    patience = if round > 2 * over + 3 { Patience::None } else { Patience::Little };
                }
            }
            #[cfg(test)]
            FOLLOW_ROUNDS.with(|n| n.set(n.get() + 1));
            let before = self.sheet_epoch;
            self.settle_data_tables(&mut until, patience)?;
            let settled = self.sheet_epoch;
            if settled == before || !crate::sheetpivots::any_pivots(&self.conn)? {
                break;
            }
            self.sync_pivots()?;
            if self.sheet_epoch == settled {
                break;
            }
        }
        Ok(())
    }

    /// Work the data tables out again whose inputs the change in progress touched, as part of it.
    /// Undo and redo as well: a step puts back the results it knew, and those are of other inputs
    /// when the table did not follow then (up to 0.7.0 one on a hidden sheet did not) or was worked
    /// out since by no step. Where the step's results are the right ones, comparing is all it costs.
    fn settle_data_tables(&mut self, until: &mut Instant, patience: Patience) -> Result<()> {
        if !any(&self.conn)? {
            return Ok(());
        }
        // Those on a hidden sheet follow as well: what is shown may read them.
        let _hidden = HiddenToo::new();
        // A table may read the results of another, so go on until nothing changes: after as many rounds as
        // there are tables, unless they read each other in a circle.
        let (mut rounds, mut tables_before) = (0, 0);
        // The formulas as they are. Results written below are values, which only change where a formula that
        // fills cells reaches.
        let mut known: Option<(Option<Rc<Formulas>>, Judge)> = None;
        loop {
            let (mut changed, mut tables) = (false, 0);
            let sheets = self.sheets().list();
            for info in sheets {
                let mut all: SheetDataTables = self.thing(info.index)?;
                tables += all.tables.len();
                if all.tables.iter().all(|t| t.stale && !t.judged_again()) {
                    continue;
                }
                if known.is_none() {
                    let formulas = Formulas::of(&self.sheets()).map(Rc::new);
                    let judge = Judge::of(&self.db())?.with(formulas.clone());
                    known = Some((formulas, judge));
                }
                let Some((formulas, judge)) = &known else { continue };
                // With too many formulas to follow, none follows, and each says so when it is asked for.
                let state = |t: &DataTable| (t.cannot(), t.restless());
                let before: Vec<(bool, bool)> = all.tables.iter().map(state).collect();
                if formulas.is_some() {
                    let s = self.sheets();
                    for t in all.tables.iter_mut().filter(|t| !t.stale || t.judged_again()) {
                        if t.why(judge, &s, info.index).is_some() {
                            t.leave();
                        } else if t.cannot() || t.restless() && patience == Patience::Full && rounds == 0 && t.comes_back(judge, &s, info.index) == Some(false) {
                            t.stale = false;
                            t.mark.clear();
                        }
                    }
                }
                let judged = all.tables.iter().map(state).ne(before);
                let marks: Vec<Option<String>> = {
                    let s = self.sheets();
                    all.tables.iter().map(|t| formulas.as_ref().filter(|_| !t.stale).map(|r| r.mark(&s, info.index, t)).transpose()).collect::<Result<_>>()?
                };
                let now = self.mark_of_now();
                let mut due: Vec<usize> = (0..all.tables.len()).filter(|i| !all.tables[*i].stale && marks[*i].as_ref().unwrap_or(&now) != &all.tables[*i].mark).collect();
                // Still not at rest after so many rounds: those that go by themselves never will be.
                let patience = patience.min(if rounds > 2 * tables_before + 1 { Patience::None } else if rounds > tables_before { Patience::Little } else { Patience::Full });
                let (mut given_up, mut unsure) = (false, HashSet::new());
                if patience < Patience::Full && formulas.is_some() {
                    let (s, at) = (self.sheets(), Instant::now());
                    due.retain(|i| {
                        let t = &mut all.tables[*i];
                        let (circle, last) = (t.comes_back(judge, &s, info.index), patience == Patience::None);
                        if circle == Some(true) {
                            (t.stale, t.mark, given_up) = (true, RESTLESS.into(), true);
                        } else if last && circle.is_none() {
                            unsure.insert(*i);
                        }
                        !t.stale && (!last || unsure.contains(i))
                    });
                    // Looking for a circle has a limit of its own, and takes no time from the tables.
                    *until += at.elapsed();
                }
                if due.is_empty() {
                    if judged || given_up {
                        self.put_thing(info.index, &all)?;
                    }
                    continue;
                }
                let bytes = self.sheets().for_trial("a data table");
                let mut trial = bytes.ok().and_then(|b| Trial::open(&b).ok());
                let mut wrote = false;
                for i in due {
                    let t = &mut all.tables[i];
                    let values = match (&mut trial, &marks[i]) {
                        (Some(trial), Some(_)) => work_out(trial, info.index, t, *until).ok().flatten(),
                        _ => None,
                    };
                    match values {
                        Some(values) => {
                            t.mark = marks[i].clone().unwrap_or_default();
                            let inputs = { let s = self.sheets(); changed_inputs(&s, info.index, t, &values)? };
                            if !inputs.is_empty() && unsure.contains(&i) {
                                (t.stale, t.mark) = (true, RESTLESS.into());
                            } else if !inputs.is_empty() {
                                (changed, wrote) = (true, true);
                                self.derive(|wb| wb.with_sheets(|s| s.set(info.index, &inputs)))?;
                            }
                        }
                        None => t.stale = true,
                    }
                }
                self.put_thing(info.index, &all)?;
                if wrote {
                    known = None;
                }
            }
            if !changed {
                break;
            }
            (rounds, tables_before) = (rounds + 1, tables);
        }
        self.data_tables_labelled()
    }

    /// Refuse a change of some of a data table's results: they would come back. A change of all
    /// of them takes the table away with it.
    pub(crate) fn check_data_tables(&mut self, diffs: &ironcalc::base::StepDiffs, lines: &[StepLines]) -> Result<()> {
        if self.deriving || self.is_flipping().is_some() || !any(&self.conn)? {
            return Ok(());
        }
        let mut written: HashMap<u32, HashSet<(u32, u32)>> = HashMap::new();
        for (cell, content) in diffs.cells() {
            if content && !lines.iter().any(|l| l.sheet == cell.sheet) {
                written.entry(cell.sheet).or_default().insert((cell.row as u32 - 1, cell.column as u32 - 1));
            }
        }
        for (id, cells) in written {
            let Some(index) = self.sheets().index_of(id) else { continue };
            if !self.sheets().list().iter().any(|s| s.index == index) {
                continue;
            }
            let mut all: SheetDataTables = self.thing(index)?;
            let had = all.tables.len();
            let mut held = None;
            all.tables.retain(|t| {
                let own = t.results();
                let hit = cells.iter().filter(|(r, c)| inside(&own, *r, *c)).count();
                if hit > 0 && hit < (own.rows * own.columns) as usize {
                    held = Some(own);
                }
                hit < (own.rows * own.columns) as usize
            });
            if let Some(own) = held {
                bail!("{} holds the results of a data table, which cannot be changed one by one. Clear all of them, or remove the table in Data > What-if analysis > Data table.", crate::xlsxparts::area_ref(&own));
            }
            if all.tables.len() != had {
                self.put_thing(index, &all)?;
            }
        }
        Ok(())
    }
}

fn inputs_of(t: &DataTable, values: &[Vec<Held>]) -> Vec<SheetInput> {
    let own = t.results();
    values.iter().enumerate().flat_map(|(r, line)| line.iter().enumerate().map(move |(c, v)| input(own.row + r as u32, own.column + c as u32, v.input()))).collect()
}

fn changed_inputs(s: &Sheets, sheet: u32, t: &DataTable, values: &[Vec<Held>]) -> Result<Vec<SheetInput>> {
    let now = s.area_values(sheet, &t.results())?;
    let flat: Vec<bool> = now.iter().flatten().zip(values.iter().flatten()).map(|(a, b)| a != b).collect();
    Ok(inputs_of(t, values).into_iter().zip(flat).filter_map(|(i, other)| other.then_some(i)).collect())
}

impl Reader {
    pub fn data_tables(&self, sheet: u32) -> Result<Vec<DataTable>> {
        with_reasons(&self.db(), sheet, self.thing::<SheetDataTables>(sheet)?.tables)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempWb;

    const KEY: &str = "sheet_data_tables:";

    /// `A1` times ten, for the values 1 and 2 of `A1`, plus `B1`: the results are in `B4:B5`, and
    /// `D1` adds them up.
    fn made() -> TempWb {
        let mut t = TempWb::new();
        t.wb.with_sheets(|s| s.create("Plan").map(|_| ())).unwrap();
        let cells = [(0, 0, "7"), (0, 1, "100"), (2, 1, "=A1*10+B1"), (3, 0, "1"), (4, 0, "2")];
        t.wb.set_sheet_cells(0, &cells.map(|(r, c, v)| input(r, c, v))).unwrap();
        t.wb.set_data_table(0, DataTable::new(area(), None, Some(CellSpot { row: 0, column: 0 }))).unwrap();
        put(&mut t, 0, 3, "=B4+B5");
        assert_eq!(shown(&t), ["110", "120", "230"]);
        t
    }

    fn area() -> CellArea {
        CellArea { row: 2, column: 0, rows: 3, columns: 2 }
    }

    fn put(t: &mut TempWb, row: u32, column: u32, value: &str) {
        t.wb.set_sheet_cells(0, &[input(row, column, value)]).unwrap();
    }

    fn shown(t: &TempWb) -> [String; 3] {
        [(3, 1), (4, 1), (0, 3)].map(|(r, c)| t.wb.sheets().shown_text(0, r, c).unwrap())
    }

    /// Which of the three cells are marked.
    fn marked(t: &TempWb) -> [bool; 3] {
        let marked = t.wb.sheets().fetch(0, 0, 10, 10).unwrap().stale;
        [(3, 1), (4, 1), (0, 3)].map(|at| marked.contains(&at))
    }

    fn flip(t: &mut TempWb, redo: bool) {
        t.wb.undo_step(None, redo).unwrap().unwrap();
    }

    /// Change `B1` as a version that does not see the data table does: it does not follow.
    fn put_unseen(t: &mut TempWb, value: &str) {
        let rows = |t: &TempWb| t.wb.conn.query_row("SELECT key, value FROM _rf_meta WHERE starts_with(key, ?)", [KEY], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap();
        let (key, table) = rows(t);
        t.wb.conn.execute("DELETE FROM _rf_meta WHERE key = ?", [&key]).unwrap();
        put(t, 0, 1, value);
        crate::storage::meta_set(&t.wb.conn, &key, &table).unwrap();
    }

    #[test]
    fn a_step_without_current_results_gets_them_when_it_is_undone_or_redone() {
        let mut t = made();
        put_unseen(&mut t, "200");
        assert_eq!(shown(&t), ["110", "120", "230"], "it did not follow");
        // The next change brings the results; undone, it puts back those that were wrong.
        put(&mut t, 9, 9, "x");
        let (old, new) = (["110", "120", "230"], ["210", "220", "430"]);
        assert_eq!(shown(&t), new);
        for round in 0..2 {
            flip(&mut t, false);
            assert_eq!((shown(&t), marked(&t)), (new.map(String::from), [false; 3]), "round {round}: the later change undone");
            flip(&mut t, false);
            assert_eq!((shown(&t), marked(&t)), (old.map(String::from), [false; 3]), "round {round}: both undone");
            if round == 0 {
                t.reopen();
            }
            flip(&mut t, true);
            assert_eq!((shown(&t), marked(&t)), (new.map(String::from), [false; 3]), "round {round}: the first done again");
            flip(&mut t, true);
            assert_eq!((shown(&t), marked(&t)), (new.map(String::from), [false; 3]), "round {round}: both done again");
        }
    }

    #[test]
    fn a_data_table_that_comes_back_works_out_what_was_typed_over_it() {
        let mut t = made();
        t.wb.delete_data_table(0, area(), false).unwrap();
        let gone = t.wb.steps(1).unwrap().steps[0].step;
        put(&mut t, 3, 1, "7");
        t.wb.undo_step(Some(gone), false).unwrap().unwrap();
        assert_eq!((shown(&t), marked(&t)), (["110", "120", "230"].map(String::from), [false; 3]));
    }

    #[test]
    fn a_data_table_that_takes_too_long_marks_its_results() {
        let mut t = made();
        let slow = |t: &mut TempWb| t.wb.conn.execute("UPDATE _rf_meta SET value = replace(value, '\"stale\":false', '\"stale\":true') WHERE starts_with(key, ?)", [KEY]).unwrap();
        assert_eq!(slow(&mut t), 1);
        put(&mut t, 0, 1, "200");
        assert_eq!((shown(&t), marked(&t)), (["110", "120", "230"].map(String::from), [true; 3]), "also what reads it");
        t.reopen();
        assert_eq!(marked(&t), [true; 3], "opened again");
        t.wb.recalculate_data_tables(0).unwrap();
        assert_eq!((shown(&t), marked(&t)), (["210", "220", "430"].map(String::from), [false; 3]));
        flip(&mut t, false);
        assert_eq!((shown(&t), marked(&t)), (["110", "120", "230"].map(String::from), [true; 3]), "undone");
    }
}

/// Data tables that cannot follow through a Table (#443): Undo, Redo and a new start, and that the judge
/// agrees with what a real change of the cell shows.
#[cfg(test)]
mod through_tables {
    use super::*;
    use crate::tests::{sheet_input, TempWb};

    const ABOVE: &str = "=SUMIFS(big[amount],big[k],\">\"&$A$1)";
    const AREA: CellArea = CellArea { row: 0, column: 8, rows: 3, columns: 2 };

    /// `A1` is 0, and a data table in `I1:J3` tries 100 and 900 in it. `J1` is `D1`, a formula with `A1`
    /// and a total that does not depend on it.
    fn standing() -> TempWb {
        let mut t = TempWb::new();
        t.wb.create_table_from_query("big", "SELECT i AS k, 1.0::DOUBLE AS amount FROM range(1, 1001) r(i)").unwrap();
        t.wb.with_sheets(|s| s.create("Calc").map(|_| ())).unwrap();
        let sheet = calc(&t);
        let cells = [(0, 0, "0"), (0, 3, "=$A$1*2+SUM(big[amount])"), (0, 9, "=D1"), (1, 8, "100"), (2, 8, "900")];
        t.wb.set_sheet_cells(sheet, &cells.map(|(r, c, v)| sheet_input(r, c, v))).unwrap();
        t.wb.set_data_table(sheet, DataTable::new(AREA, None, Some(CellSpot { row: 0, column: 0 }))).unwrap();
        t
    }

    fn calc(t: &TempWb) -> u32 {
        t.wb.sheets().list().iter().find(|s| s.name == "Calc").unwrap().index
    }

    fn set(t: &mut TempWb, row: u32, column: u32, value: &str) {
        let sheet = calc(t);
        t.wb.set_sheet_cells(sheet, &[sheet_input(row, column, value)]).unwrap();
    }

    /// The two results, whether they are marked, and whether there is a reason.
    fn state(t: &TempWb) -> (String, bool, bool) {
        let sheet = calc(t);
        let s = t.wb.sheets();
        let shown = [1, 2].map(|r| s.shown_text(sheet, r, 9).unwrap()).join(" ");
        let marks = s.fetch(sheet, 0, 20, 20).unwrap().stale;
        drop(s);
        assert_eq!(marks.contains(&(1, 9)), marks.contains(&(2, 9)));
        let list = t.wb.data_tables(sheet).unwrap();
        assert_eq!(list[0].stale, marks.contains(&(1, 9)));
        (shown, list[0].stale, list[0].reason.is_some())
    }

    fn flip(t: &mut TempWb, redo: bool) {
        t.wb.undo_step(None, redo).unwrap().expect("a step");
    }

    /// Changes one after another, back to the beginning and forward again, with and without a new start
    /// between two of them: the state after each change is the same both ways.
    #[test]
    fn undo_and_redo_cross_a_state_that_cannot_be_worked_out() {
        let changes: [(u32, u32, &str); 6] = [(0, 3, ABOVE), (1, 8, "200"), (0, 0, "50"), (0, 3, "=$A$1*3+SUM(big[amount])"), (0, 3, ABOVE), (0, 3, "=$A$1*5")];
        for reopen in [false, true] {
            let mut t = standing();
            let mut seen = vec![state(&t)];
            for (row, column, value) in changes {
                set(&mut t, row, column, value);
                seen.push(state(&t));
            }
            let right = |a: &str| (a.to_string(), false, false);
            let kept = |a: &str| (a.to_string(), true, true);
            assert_eq!(seen, [right("1200 2800"), kept("1200 2800"), kept("1200 2800"), kept("1200 2800"), right("1600 3700"), kept("1600 3700"), right("1000 4500")]);
            for pass in 0..2 {
                for (i, before) in seen.iter().enumerate().take(changes.len()).rev() {
                    if reopen { t.reopen(); }
                    flip(&mut t, false);
                    assert_eq!(&state(&t), before, "back to {i}, pass {pass}, reopen {reopen}");
                }
                for (i, after) in seen.iter().enumerate().skip(1) {
                    if reopen { t.reopen(); }
                    flip(&mut t, true);
                    assert_eq!(&state(&t), after, "forward to {i}, pass {pass}, reopen {reopen}");
                }
            }
        }
    }

    /// The same for a step that is only about a column of the Table, and for one that removes the data table.
    #[test]
    fn undo_and_redo_of_a_column_and_of_the_data_table_itself() {
        let mut t = standing();
        t.wb.add_formula_column_as("big", "kept", "=[@amount]", crate::FormulaLanguage::Sheet).unwrap();
        set(&mut t, 0, 3, "=$A$1*2+SUM(big[kept])");
        let right = state(&t);
        assert_eq!(right, ("1200 2800".into(), false, false));
        t.wb.update_formula("big", "kept", "=IF([@k]>Calc!$A$1,[@amount],0)").unwrap();
        let kept = ("1200 2800".to_string(), true, true);
        assert_eq!(state(&t), kept);
        for _ in 0..2 {
            flip(&mut t, false);
            assert_eq!(state(&t), right);
            flip(&mut t, true);
            assert_eq!(state(&t), kept);
        }
        let sheet = calc(&t);
        t.wb.delete_data_table(sheet, AREA, true).unwrap();
        flip(&mut t, false);
        assert_eq!(state(&t), kept);
        // Undone once more, by another change before: a data table that comes back is judged as the formulas are now.
        t.reopen();
        assert_eq!(state(&t), kept);
    }

    /// Rows above move the cells, and the answer stays.
    #[test]
    fn moved_cells_keep_their_reason() {
        let mut t = standing();
        set(&mut t, 0, 3, ABOVE);
        let sheet = calc(&t);
        t.wb.with_sheets(|s| s.insert_rows_and_set(sheet, &[0], &[])).unwrap();
        let list = t.wb.data_tables(sheet).unwrap();
        assert!(list[0].stale && list[0].reason.as_deref().is_some_and(|r| r.contains("Calc!D2 reads a Table")), "{list:?}");
    }

    /// For many formulas: when goal seek does not refuse, the copy gives what the workbook gives with the value
    /// in the cell.
    #[test]
    fn what_is_not_refused_is_right() {
        let mut wrong = Vec::new();
        let mut counts = [0, 0];
        for formula in [
            "=SUMIFS(big[amount],big[k],\">\"&$A$1)", "=SUMIFS(big[amount],big[k],$A$1)+$A$1", "=$A$1+SUMIFS(big[amount],big[k],\">\"&$A$1)-$A$1", "=COUNTIFS(big[k],\"<\"&E1)",
            "=IF(SUM(big[amount])>$A$1,$A$1,0)", "=XLOOKUP($A$1+1,big[k],big[amount],0)+$A$1", "=INDEX(big[k],3)+$A$1", "=INDEX(big[k],E1+1)", "=IFERROR(VLOOKUP($A$1,big,2,FALSE),$A$1)",
            "=AVERAGE(big[k])*E1", "=LARGE(big[k],$A$1+1)", "=ROUND(SUM(big[amount])/7,$A$1)", "=SUM(big[amount],$A$1:$A$3)", "=MAX(big[k],E1)", "=COUNTIF(big[k],$A$1)+COUNTIF($A$1:$A$3,$A$1)",
            "=LET(a,$A$1,SUMIFS(big[amount],big[k],\">\"&a))", "=SUM(big!A2:A11)*$A$1", "=SUM(INDEX(big[k],$A$1+1),$A$1)", "=input+SUMIFS(big[amount],big[k],input)", "=SUMPRODUCT((big[k]>$A$1)*1)+SUMIFS(big[amount],big[k],\"<\"&$A$1)",
        ] {
            let mut t = standing();
            let sheet = calc(&t);
            t.wb.with_sheets(|s| s.define_name("input", None, "=Calc!$A$1")).unwrap();
            set(&mut t, 0, 4, "=$A$1*1");
            if let Err(e) = t.wb.set_sheet_cells(sheet, &[sheet_input(6, 6, formula)]) {
                eprintln!("{formula}: not taken: {e:#}");
                continue;
            }
            let at = |row: u32, column: u32| CellPlace { sheet, row, column };
            let judge = Judge::of(&t.wb.db()).unwrap();
            if judge.why(&t.wb.sheets(), &[at(0, 0)], &[at(6, 6)]).is_some() {
                counts[0] += 1;
                continue;
            }
            counts[1] += 1;
            let mut trial = Trial::open(&t.wb.sheets().for_trial("a test").unwrap()).unwrap();
            for value in ["3", "250", "4"] {
                trial.put(at(0, 0), value).unwrap();
                assert!(trial.work_out());
                set(&mut t, 0, 0, value);
                let (got, right) = (trial.held(at(6, 6)).input(), t.wb.sheets().held(sheet, 6, 6).unwrap().input());
                if got != right {
                    wrong.push(format!("{formula} with {value}: {got}, right is {right}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        assert!(counts[0] >= 5 && counts[1] >= 5, "{counts:?}");
    }

    #[test]
    fn a_report_says_that_a_computed_reference_is_on_the_way() {
        let mut t = standing();
        let sheet = calc(&t);
        set(&mut t, 0, 5, ABOVE);
        set(&mut t, 0, 6, "=INDIRECT(\"F1\")");
        let cells = vec![crate::ScenarioCell { row: 0, column: 0, value: "100".into() }];
        t.wb.set_scenario(sheet, None, crate::Scenario { name: "s".into(), note: String::new(), cells }).unwrap();
        let report = t.wb.report_scenarios(sheet, &[CellSpot { row: 0, column: 6 }]).unwrap();
        assert_eq!(t.wb.sheets().shown_text(report.index, 6, 2).unwrap(), "not worked out: a formula on the way uses INDIRECT or OFFSET");
    }

    /// Results of another data table are fixed in the copy too, for every tool, and nothing is written.
    #[test]
    fn results_of_another_data_table_are_refused_by_every_tool() {
        for (row, column, value) in [(5, 2, "=A1+B1"), (6, 1, "=A1+1")] {
            let mut t = standing();
            let sheet = calc(&t);
            for (r, c, v) in [(5, 2, "=B1*2"), (6, 1, "1"), (row, column, value)] {
                set(&mut t, r, c, v);
            }
            let first = DataTable::new(CellArea { row: 5, column: 1, rows: 2, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }));
            t.wb.set_data_table(sheet, first).unwrap();
            set(&mut t, 0, 5, "=C7*2");
            set(&mut t, 0, 12, "=F1");
            set(&mut t, 1, 11, "100");
            let (steps, tables) = (t.wb.steps(1000).unwrap().steps.len(), t.wb.data_tables(sheet).unwrap());
            let why = |who: &str| format!("Calc!C7 is a result of a data table, and it depends on A1. {who} cannot work that out for other values yet.");
            let (a1, m1) = (CellSpot { row: 0, column: 0 }, CellSpot { row: 0, column: 12 });
            let over = DataTable::new(CellArea { row: 0, column: 11, rows: 2, columns: 2 }, None, Some(a1));
            assert_eq!(t.wb.set_data_table(sheet, over).unwrap_err().to_string(), why("A data table"));
            assert_eq!((t.wb.steps(1000).unwrap().steps.len(), t.wb.data_tables(sheet).unwrap()), (steps, tables));
            assert_eq!(t.wb.sheets().shown_text(sheet, 1, 12).unwrap(), "");
            let at = |c: CellSpot| CellPlace { sheet, row: c.row, column: c.column };
            assert_eq!(t.wb.reader().unwrap().goal_seek(at(m1), 50.0, at(a1)).unwrap_err().to_string(), why("Goal seek"));
            let by = vec![CellArea { row: 0, column: 0, rows: 1, columns: 1 }];
            let model = crate::SolveModel { cell: m1, aim: crate::SolveAim::Value, value: Some(50.0), by, limits: vec![], positive: true, method: crate::SolveMethod::Auto, seconds: Some(5) };
            assert_eq!(t.wb.reader().unwrap().solve(sheet, &model, "run").unwrap_err().to_string(), why("The solver"));
        }
    }

    /// A pivot over a Table goes by the columns it shows, and by no other.
    #[test]
    fn a_pivot_over_a_table_goes_by_the_columns_it_shows() {
        use crate::{PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};
        for (shown, moves) in [("amount", false), ("priced", true)] {
            let mut t = standing();
            let sheet = calc(&t);
            t.wb.add_formula_column_as("big", "priced", "=[@amount]*Calc!$A$1", crate::FormulaLanguage::Sheet).unwrap();
            let value = PivotValue { aggregate: crate::analysis::Aggregate::Sum, column: Some(shown.into()), name: None, format: None, show: PivotShow::Plain };
            let rows = vec![PivotField { column: "k".into(), items: Some(vec![Some("1".into()), Some("2".into())]), sort: PivotSort::default() }];
            let spec = PivotSpec { source: PivotSource::Table { table: "big".into() }, rows, columns: vec![], values: vec![value], filters: vec![], subtotals: true, total_row: true, total_column: true, slicers: true };
            let p = t.wb.create_pivot(Some(sheet), (14, 2), spec).unwrap();
            let total = format!("{}{}", column_name(p.area.column + p.area.columns - 1), p.area.row + p.area.rows);
            set(&mut t, 0, 5, &format!("={total}+$A$1"));
            let cells = vec![crate::ScenarioCell { row: 0, column: 0, value: "100".into() }];
            t.wb.set_scenario(sheet, None, crate::Scenario { name: "s".into(), note: String::new(), cells }).unwrap();
            let report = t.wb.report_scenarios(sheet, &[CellSpot { row: 0, column: 5 }]).unwrap();
            let told = t.wb.sheets().shown_text(report.index, 6, 2).unwrap();
            let at = |column: u32| CellPlace { sheet, row: 0, column };
            let sought = t.wb.reader().unwrap().goal_seek(at(5), 102.0, at(0));
            if moves {
                assert_eq!(told, format!("not worked out: Calc!{total} is in a pivot table"));
                assert_eq!(sought.unwrap_err().to_string(), format!("Calc!{total} is in a pivot table, and its numbers depend on A1. Goal seek cannot work that out for other values yet."));
            } else {
                assert_eq!((told.as_str(), sought.unwrap().value), ("102", 100.0));
            }
        }
    }

    /// The mark goes on through a calculated column that reads a marked result, and the total over the column.
    #[test]
    fn a_mark_goes_on_through_a_column_of_a_table() {
        let mut t = standing();
        let sheet = calc(&t);
        t.wb.add_formula_column_as("big", "priced", "=[@amount]*Calc!$J$2", crate::FormulaLanguage::Sheet).unwrap();
        set(&mut t, 4, 10, "=SUM(big[priced])");
        set(&mut t, 5, 10, "=K5+1");
        set(&mut t, 6, 10, "=SUM(big[amount])");
        let marks = |t: &TempWb| { let m = t.wb.sheets().fetch(sheet, 0, 20, 20).unwrap().stale; [4, 5, 6].map(|r| m.contains(&(r, 10))) };
        assert_eq!(marks(&t), [false; 3]);
        set(&mut t, 0, 3, ABOVE);
        assert_eq!(marks(&t), [true, true, false]);
        t.reopen();
        assert_eq!(marks(&t), [true, true, false], "opened again");
        set(&mut t, 0, 3, "=$A$1*2+SUM(big[amount])");
        assert_eq!(marks(&t), [false; 3]);
    }

    /// And through a pivot over cells that read a marked result. A pivot and a total go by the new results
    /// when the data table follows.
    #[test]
    fn a_mark_goes_on_through_a_pivot() {
        use crate::{PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};
        let mut t = standing();
        let sheet = calc(&t);
        for (r, c, v) in [(9, 2, "region"), (9, 3, "amount"), (10, 2, "East"), (10, 3, "=$J$2*2"), (11, 2, "West"), (11, 3, "=$A$1+10")] {
            set(&mut t, r, c, v);
        }
        let sheet_id = t.wb.sheets().sheet_id(sheet).unwrap();
        let value = PivotValue { aggregate: crate::analysis::Aggregate::Sum, column: Some("amount".into()), name: None, format: None, show: PivotShow::Plain };
        let rows = vec![PivotField { column: "region".into(), items: None, sort: PivotSort::default() }];
        let source = PivotSource::Cells { sheet_id, area: CellArea { row: 9, column: 2, rows: 3, columns: 2 } };
        let spec = PivotSpec { source, rows, columns: vec![], values: vec![value], filters: vec![], subtotals: true, total_row: true, total_column: true, slicers: true };
        let p = t.wb.create_pivot(Some(sheet), (14, 2), spec).unwrap();
        let (row, column) = (p.area.row + p.area.rows - 1, p.area.column + p.area.columns - 1);
        set(&mut t, 4, 10, &format!("={}{}+1", column_name(column), row + 1));
        set(&mut t, 5, 10, "=COUNTIFS(big[k],\"<=\"&$J$2)");
        set(&mut t, 6, 10, "=D12");
        let look = |t: &TempWb| {
            let s = t.wb.sheets();
            let marks = s.fetch(sheet, 0, 20, 20).unwrap().stale;
            [(row, column), (4, 10), (5, 10), (6, 10)].map(|at| (s.shown_text(sheet, at.0, at.1).unwrap(), marks.contains(&at)))
        };
        let are = |values: [&str; 4], marked: bool| { let mut i = 0; values.map(|v| { i += 1; (v.to_string(), marked && i < 4) }) };
        assert_eq!(look(&t), are(["2,410", "2,411", "1000", "10"], false));
        // A pivot over cells is no way to try other values either.
        let at = |row: u32, column: u32| CellPlace { sheet, row, column };
        let total = format!("{}{}", column_name(column), row + 1);
        let refused = t.wb.reader().unwrap().goal_seek(at(4, 10), 2500.0, at(0, 0)).unwrap_err().to_string();
        assert_eq!(refused, format!("Calc!{total} is in a pivot table, and its numbers depend on A1. Goal seek cannot work that out for other values yet."));
        set(&mut t, 0, 3, "=$A$1*2+COUNTIFS(big[k],\"<=500\")");
        assert_eq!(look(&t), are(["1,410", "1,411", "700", "10"], false), "it follows");
        set(&mut t, 0, 3, ABOVE);
        assert_eq!(look(&t), are(["1,410", "1,411", "700", "10"], true));
        t.reopen();
        assert_eq!(look(&t), are(["1,410", "1,411", "700", "10"], true), "opened again");
        set(&mut t, 0, 3, "=$A$1*2+SUM(big[amount])");
        assert_eq!(look(&t), are(["2,410", "2,411", "1000", "10"], false));
    }

    /// More changing cells than one walk looks for: the message has the right one, and the others are no obstacle.
    #[test]
    fn a_report_with_many_changing_cells() {
        let mut t = standing();
        let sheet = calc(&t);
        set(&mut t, 0, 5, "=SUM(O1:O90)+SUM(big[amount])");
        set(&mut t, 0, 6, "=F1+COUNTIFS(big[k],\">\"&O85)");
        let cells = (0..90).map(|row| crate::ScenarioCell { row, column: 14, value: "1".into() }).collect();
        t.wb.set_scenario(sheet, None, crate::Scenario { name: "s".into(), note: String::new(), cells }).unwrap();
        let report = t.wb.report_scenarios(sheet, &[CellSpot { row: 0, column: 5 }, CellSpot { row: 0, column: 6 }]).unwrap();
        let s = t.wb.sheets();
        // Four rows above the changing cells, and one between them and the results.
        assert_eq!([95, 96].map(|r| s.shown_text(report.index, r, 2).unwrap()), ["1090", "not worked out: Calc!G1 reads a Table"]);
        drop(s);
        let judge = Judge::of(&t.wb.db()).unwrap();
        let tried: Vec<CellPlace> = (0..90).map(|row| CellPlace { sheet, row, column: 14 }).collect();
        let why = judge.why(&t.wb.sheets(), &tried, &[CellPlace { sheet, row: 0, column: 6 }]).unwrap();
        assert!(why.refusal("It").contains("depends on O85."), "{}", why.refusal("It"));
    }

    /// Read by address, a Table that is sorted shows rows by the column it is sorted by.
    #[test]
    fn an_address_in_a_sorted_table_goes_by_every_column() {
        let mut t = standing();
        let sheet = calc(&t);
        t.wb.add_formula_column_as("big", "priced", "=[@k]*Calc!$A$1", crate::FormulaLanguage::Sheet).unwrap();
        set(&mut t, 0, 5, "=big!A2+$A$1");
        let refused = |t: &TempWb| {
            let at = |column: u32| CellPlace { sheet, row: 0, column };
            Judge::of(&t.wb.db()).unwrap().why(&t.wb.sheets(), &[at(0)], &[at(5)]).is_some()
        };
        assert!(!refused(&t));
        let view = crate::ViewSpec { table: "big".into(), sort: vec![crate::SortKey { column: "priced".into(), desc: true }], filters: vec![], hidden: vec![] };
        t.wb.set_table_view("big", view).unwrap();
        assert!(refused(&t));
    }

    /// A total that is put off holds nothing yet. The data table keeps its numbers, marked, until the total is
    /// stored, and then follows by itself.
    #[test]
    fn a_total_that_waits_marks_the_data_table_until_it_is_there() {
        let mut t = standing();
        t.wb.put_off_results(Some(0));
        set(&mut t, 0, 3, "=$A$1*3+SUM(big[amount])");
        let (shown, stale, _) = state(&t);
        assert!(stale || shown == "1300 3700", "{shown}");
        for _ in 0..10 {
            let Some(results) = t.wb.reader().unwrap().waiting_results().unwrap() else { break };
            t.wb.store_results(results).unwrap();
        }
        assert_eq!(state(&t), ("1300 3700".into(), false, false));
    }

    /// Prints how long one edit takes in a large workbook, without and with data tables. Run by hand.
    #[test]
    #[ignore]
    fn time_of_an_edit_with_many_formulas() {
        let mut t = standing();
        let sheet = calc(&t);
        t.wb.delete_data_table(sheet, AREA, true).unwrap();
        let many: Vec<SheetInput> = (0..290_000u32).map(|i| sheet_input(20 + i % 29_000, 20 + i / 29_000, &format!("=$B$1+{i}"))).collect();
        t.wb.set_sheet_cells(sheet, &many).unwrap();
        let look = |t: &mut TempWb, what: &str| {
            let times: Vec<u128> = (0..7).map(|i| { let at = Instant::now(); set(t, 9, 0, &i.to_string()); at.elapsed().as_millis() }).collect();
            eprintln!("TIME {what}: {times:?} ms");
        };
        look(&mut t, "no data table");
        for k in 0..3 {
            let row = 30 + 5 * k;
            set(&mut t, row, 1, "=$A$1*2");
            set(&mut t, row + 1, 0, "1");
            t.wb.set_data_table(sheet, DataTable::new(CellArea { row, column: 0, rows: 2, columns: 2 }, None, Some(CellSpot { row: 0, column: 0 }))).unwrap();
        }
        look(&mut t, "three data tables");
        set(&mut t, 0, 5, ABOVE);
        look(&mut t, "three data tables and a formula over a Table that reads the input");
        set(&mut t, 30, 1, "=F1");
        look(&mut t, "one of them marked, because it goes through that formula");
        // Running totals: 3,000 ranges that overlap. The edit itself is mostly the sheet engine, so this is the judging.
        let mut t = standing();
        let rows: Vec<SheetInput> = (0..3_000u32).flat_map(|i| [sheet_input(20 + i, 1, &format!("=$A$1+{i}")), sheet_input(20 + i, 2, &format!("=SUM(B$21:B{})", 21 + i))]).collect();
        t.wb.set_sheet_cells(sheet, &rows).unwrap();
        set(&mut t, 0, 5, "=SUMIFS(big[amount],big[k],\">\"&$B$1)");
        set(&mut t, 0, 3, "=SUM(C21:C3020)");
        let table = t.wb.data_tables(sheet).unwrap().remove(0);
        let times: Vec<u128> = (0..5).map(|_| {
            let at = Instant::now();
            let formulas = Formulas::of(&t.wb.sheets()).map(Rc::new);
            let judge = Judge::of(&t.wb.db()).unwrap().with(formulas.clone());
            let s = t.wb.sheets();
            assert!(table.why(&judge, &s, sheet).is_none());
            formulas.unwrap().mark(&s, sheet, &table).unwrap();
            at.elapsed().as_millis()
        }).collect();
        eprintln!("TIME judging one data table over running totals: {times:?} ms");
    }
}
