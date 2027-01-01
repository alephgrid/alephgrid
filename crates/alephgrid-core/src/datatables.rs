//! Data tables: a range that shows what a formula gives for many values of one or two input
//! cells. The table is kept beside the cells and worked out again, in the same undo step, by
//! every change of something it reads. The results are ordinary values in the cells.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use ironcalc::base::{LineChange, StepLines};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::goalseek::CellPlace;
use crate::sheetfollow::{area_after, line_after, SheetThing};
use crate::sheets::trace::{Block, DataTableCells};
use crate::sheets::whatif::{input, late, Held, Trial};
use crate::sheets::{column_name, CellArea, HiddenToo, SheetInput, Sheets};
use crate::workbook::Workbook;
use crate::Reader;

const MAX_TABLES: usize = 50;
/// The most times one table works the workbook out.
const MAX_RUNS: u32 = 2_500;
const MAX_CELLS: u32 = 10_000;
/// How long a table may hold up the change it follows, and one that is asked for.
const FOLLOW_TIME: Duration = Duration::from_millis(1500);
const ASKED_TIME: Duration = Duration::from_secs(10);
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
    all.tables.iter_mut().for_each(|t| t.mark.clear());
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
        DataTable { area, row_input, column_input, stale: false, mark: String::new() }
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

/// FNV-1a, which gives the same in every version: the marks are stored.
struct Marker(u64);
impl Marker {
    fn add(&mut self, bytes: &[u8]) {
        for b in bytes.iter().chain(&[0xff]) {
            self.0 = (self.0 ^ *b as u64).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// The formulas of the workbook by place, to follow what one reads.
struct Readers {
    reads: Vec<((u32, i32, i32), Vec<Block>)>,
    at: HashMap<(u32, i32), BTreeMap<i32, usize>>,
}

impl Readers {
    /// `None` when there are too many formulas to follow.
    fn of(s: &Sheets) -> Option<Readers> {
        let reads = s.formula_reads()?;
        let mut at: HashMap<(u32, i32), BTreeMap<i32, usize>> = HashMap::new();
        for (i, ((sheet, row, column), _)) in reads.iter().enumerate() {
            at.entry((*sheet, *column)).or_default().insert(*row, i);
        }
        Some(Readers { reads, at })
    }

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
        let mut followed: HashSet<usize> = HashSet::new();
        while let Some(b) = queue.pop() {
            let mut hit = Vec::new();
            let mut look = |rows: &BTreeMap<i32, usize>| hit.extend(rows.range(b.r0..=b.r1).map(|(_, i)| *i));
            if ((b.c1 - b.c0) as usize) < self.at.len() {
                (b.c0..=b.c1).filter_map(|c| self.at.get(&(b.sheet, c))).for_each(&mut look);
            } else {
                self.at.iter().filter(|((s, c), _)| *s == b.sheet && *c >= b.c0 && *c <= b.c1).for_each(|(_, rows)| look(rows));
            }
            for i in hit {
                if followed.insert(i) {
                    queue.extend(self.reads[i].1.iter().filter(|b| blocks.insert(**b)));
                }
            }
        }
        // Small ranges cell by cell; the cells of large ones as the sheets hold them.
        let own = t.results();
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
        let mut m = Marker(0xcbf2_9ce4_8422_2325);
        m.add(format!("{:?}{:?}{:?}", t.area, t.row_input, t.column_input).as_bytes());
        for (index, r, c) in cells {
            if index == sheet && inside(&own, r as u32 - 1, c as u32 - 1) {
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
        Ok(self.thing::<SheetDataTables>(sheet)?.tables)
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
            let Some(values) = wb.data_table_values(sheet, &table, ASKED_TIME)? else {
                bail!("this data table takes too long to work out; use fewer values");
            };
            // A lock on the cells stands against making the table, not against its results later.
            wb.with_sheets(|s| s.set(sheet, &inputs_of(&table, &values)))?;
            table.mark = wb.data_table_mark(sheet, &table)?;
            all.tables.push(table);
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
            'rounds: for _ in 0..most {
                again = false;
                for t in &mut all.tables {
                    if until.is_some_and(late) {
                        again = true;
                        break 'rounds;
                    }
                    let Some(values) = wb.data_table_values(sheet, t, ASKED_TIME)? else {
                        bail!("the data table {} takes too long to work out; use fewer values", crate::xlsxparts::area_ref(&t.area));
                    };
                    let other = !{ let s = wb.sheets(); changed_inputs(&s, sheet, t, &values)? }.is_empty();
                    wb.derive(|wb| wb.with_sheets(|s| s.set(sheet, &inputs_of(t, &values))))?;
                    t.mark = wb.data_table_mark(sheet, t)?;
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
                all.tables.iter_mut().for_each(|t| t.stale = t.mark == now);
            }
            wb.put_thing(sheet, &all)
        })?;
        self.data_tables(sheet)
    }

    fn data_table_values(&self, sheet: u32, t: &DataTable, time: Duration) -> Result<Option<Vec<Vec<Held>>>> {
        let bytes = self.sheets().for_trial("a data table")?;
        work_out(&mut Trial::open(&bytes)?, sheet, t, Instant::now() + time)
    }

    fn data_table_mark(&self, sheet: u32, t: &DataTable) -> Result<String> {
        let s = self.sheets();
        Ok(Readers::of(&s).map(|r| r.mark(&s, sheet, t)).transpose()?.unwrap_or_else(|| self.mark_of_now()))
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
    /// not done, and those that take too long to follow.
    pub(crate) fn data_table_cells(&self) -> Result<Vec<DataTableCells>> {
        let all = self.unmended.is_some();
        let mut q = self.conn.prepare_cached("SELECT key, value FROM _rf_meta WHERE starts_with(key, 'sheet_data_tables:') ORDER BY key")?;
        let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (key, value) in rows {
            let Some(sheet) = key.rsplit(':').next().and_then(|id| id.parse().ok()) else { continue };
            for t in read_setting(&key, Some(&value)).unwrap_or_default().tables {
                let from_1 = |a: &CellArea| Block { sheet: 0, r0: a.row as i32 + 1, c0: a.column as i32 + 1, r1: (a.row + a.rows) as i32, c1: (a.column + a.columns) as i32 };
                let edge = [CellArea { rows: 1, ..t.area }, CellArea { columns: 1, ..t.area }].map(|a| from_1(&a));
                out.push(DataTableCells { sheet, results: from_1(&t.results()), edge, behind: all || t.stale });
            }
        }
        Ok(out)
    }

    /// Mark the results that are out of date now, and take the mark off the others.
    pub(crate) fn mark_data_tables(&mut self) {
        match self.data_table_cells() {
            Ok(tables) => {
                let other = self.sheets().set_data_tables(tables);
                // The marks changed, whether or not a value did.
                self.derived_sheets |= other;
            }
            Err(e) => eprintln!("alephgrid-core: could not read the data tables, so their marks stay as they are: {e:#}"),
        }
    }

    /// Work the data tables out again whose inputs the change in progress touched, as part of it.
    /// Undo and redo as well: a step puts back the results it knew, and those are of other inputs
    /// when the table did not follow then (up to 0.7.0 one on a hidden sheet did not) or was worked
    /// out since by no step. Where the step's results are the right ones, comparing is all it costs.
    pub(crate) fn settle_data_tables(&mut self) -> Result<()> {
        if !any(&self.conn)? {
            return Ok(());
        }
        let until = Instant::now() + FOLLOW_TIME;
        // Those on a hidden sheet follow as well: what is shown may read them.
        let _hidden = HiddenToo::new();
        // A table may read the results of another, so go on until nothing changes: after as many rounds as
        // there are tables, unless they read each other in a circle.
        let (mut rounds, mut tables_before) = (0, 0);
        loop {
            let (mut changed, mut tables) = (false, 0);
            let sheets = self.sheets().list();
            for info in sheets {
                let mut all: SheetDataTables = self.thing(info.index)?;
                tables += all.tables.len();
                if all.tables.iter().all(|t| t.stale) {
                    continue;
                }
                let marks: Vec<Option<String>> = {
                    let s = self.sheets();
                    let readers = Readers::of(&s);
                    all.tables.iter().map(|t| readers.as_ref().map(|r| r.mark(&s, info.index, t)).transpose()).collect::<Result<_>>()?
                };
                let now = self.mark_of_now();
                let due: Vec<usize> = (0..all.tables.len()).filter(|i| !all.tables[*i].stale && marks[*i].as_ref().unwrap_or(&now) != &all.tables[*i].mark).collect();
                if due.is_empty() {
                    continue;
                }
                if rounds > tables_before {
                    // Still not at rest: these do not fit what they read.
                    due.iter().for_each(|i| all.tables[*i].stale = true);
                    self.put_thing(info.index, &all)?;
                    continue;
                }
                let bytes = self.sheets().for_trial("a data table");
                let mut trial = bytes.ok().and_then(|b| Trial::open(&b).ok());
                for i in due {
                    let t = &mut all.tables[i];
                    let values = match (&mut trial, &marks[i]) {
                        (Some(trial), Some(_)) => work_out(trial, info.index, t, until).ok().flatten(),
                        _ => None,
                    };
                    match values {
                        Some(values) => {
                            t.mark = marks[i].clone().unwrap_or_default();
                            let inputs = { let s = self.sheets(); changed_inputs(&s, info.index, t, &values)? };
                            if !inputs.is_empty() {
                                changed = true;
                                self.derive(|wb| wb.with_sheets(|s| s.set(info.index, &inputs)))?;
                            }
                        }
                        None => t.stale = true,
                    }
                }
                self.put_thing(info.index, &all)?;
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
        Ok(self.thing::<SheetDataTables>(sheet)?.tables)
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
