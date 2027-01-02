//! Formulas in ordinary cells that read a Table by address, by range or by structured
//! reference.
//!
//! The sheet engine holds no cells under a Table, so a formula that points there cannot be
//! left to it: it would read blanks. Such a formula gets a result slot (see `links.rs`), and
//! this module works out what the slot holds:
//!
//! 1. Aggregates, conditional aggregates and lookups over Table ranges become SQL over the
//!    Table's shown rows. No row is fetched. Everything one round needs from one Table is
//!    collected first and read in one scan.
//! 2. A single Table cell becomes its value.
//! 3. Any other function gets the values of a small range (at most [`MAX_BLOCK_CELLS`]) in a
//!    hidden sheet, and the sheet engine computes with those. A larger range is refused with
//!    a message; it never reads as 0 or blank.
//! 4. What is left of the formula is for the sheet engine, which also follows the ordinary
//!    cells it names.
//!
//! An address reads what is shown: it follows the Table's filter and sort, and row 1 is the
//! header. A structured reference (`flights[fare]`) reads every record.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use anyhow::{anyhow, Result};

use crate::catalog::{Materialized, Scratch, Shared, Still};
use crate::reads::{condition_sql, Db, ERROR_PREFIX};
use crate::sheets::MAX_ROWS;
use crate::sheettables::PlacedTable;
use crate::sql::{ident, lit};
use crate::storage::{self, ID, ORD};
use crate::table_formula::{
    column_type, compile_ast, constant_match, exact_match, parse_cell, CellRef, CellValue, ErrorCode, Expr, ExprKind, FormulaError, RangeForm, RangeRef, Reference, Relation, Relations, Span, Ty,
};
use crate::table_formula::{parsed, BinaryOp, UnaryOp, THIS_ROW, TOTALS};
use crate::{Filter, SortKey, TotalKind};

/// Most Table cells one formula may hand to the sheet engine as values.
pub const MAX_BLOCK_CELLS: u64 = 100_000;
/// Most values asked of one Table in one statement.
const MAX_ASKED: usize = 300;
/// Most totals moved in one statement by the difference an edit made, and most that are moved
/// though no formula uses them now.
const MAX_MOVED: usize = 150;
/// Most values looked up for formulas in use within a change whose other results are put off:
/// about a second's work is too long for everyone who waits to write.
const MAX_MOVED_AT_ONCE: usize = 1000;
/// Most sets of rows (views) whose unused totals are moved: each takes a statement.
const MAX_MOVED_VIEWS: usize = 4;
/// Most changed rows whose sums are planned without the optimizer.
const PLAINLY_ADDED: i64 = 100;

/// While it is held, statements of a connection are planned without the optimizer.
pub(crate) struct Plainly<'a>(&'a duckdb::Connection);

impl Plainly<'_> {
    pub(crate) fn begin(conn: &duckdb::Connection) -> Result<Plainly<'_>> {
        // Held first: a stop can hit the statement after it did its work.
        let held = Plainly(conn);
        conn.execute_batch("PRAGMA disable_optimizer")?;
        Ok(held)
    }
}

impl Drop for Plainly<'_> {
    fn drop(&mut self) {
        // In a transaction that failed this fails too; taking it back does it then (see
        // `workbook::take_back`).
        optimize(self.0);
    }
}

/// Plan with the optimizer, as a connection does as a rule. A stop can hit this statement too.
pub(crate) fn optimize(conn: &duckdb::Connection) -> bool {
    (0..20).any(|_| conn.execute_batch("PRAGMA enable_optimizer").is_ok())
}
#[cfg(test)]
thread_local! {
    static PLANS: RefCell<Vec<(bool, bool)>> = const { RefCell::new(Vec::new()) };
}
/// For each statement that moved totals on this thread since the last call: whether it goes by
/// the rows of a grid, and whether it was planned without the optimizer.
#[cfg(test)]
pub(crate) fn plans_taken() -> Vec<(bool, bool)> {
    PLANS.with(|p| std::mem::take(&mut *p.borrow_mut()))
}
/// Results kept between changes, until the Table or its view changes.
const MAX_CACHED: usize = 20_000;

// ------------------------------------------------------------------ where tables are

/// The Tables' places in the sheets, and the names that point into them.
pub(crate) struct Places {
    pub tables: Vec<PlacedTable>,
    names: HashMap<String, RangeRef>,
}

/// A stretch of a range's columns: those of one Table, or ordinary ones between Tables.
struct Stretch<'a> {
    first: u32,
    last: u32,
    table: Option<&'a PlacedTable>,
}

impl Places {
    pub(crate) fn load(db: &Db) -> Result<Places> {
        let (ids, names) = {
            let sheets = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
            (sheets.every_sheet(), sheets.names())
        };
        let mut places = Places { tables: crate::sheettables::placed_tables(db, &ids)?, names: HashMap::new() };
        for n in names {
            let range = match parse_cell(&n.refers_to, None).map(|e| e.kind) {
                Ok(ExprKind::Range(r)) => r,
                Ok(ExprKind::Cell { cell, .. }) => cell_range(&cell),
                _ => continue,
            };
            if places.touches(&range) {
                places.names.insert(n.name.to_lowercase(), range);
            }
        }
        Ok(places)
    }

    /// `(sheet in lower case, first column, last column)` of each Table, from 1.
    pub(crate) fn areas(&self) -> Vec<(String, u32, u32)> {
        self.tables.iter().filter(|t| !t.shown.is_empty()).map(|t| (t.sheet.to_lowercase(), t.column, t.last_column())).collect()
    }

    pub(crate) fn area_names(&self) -> Vec<String> {
        self.names.keys().cloned().collect()
    }

    pub(crate) fn table_at(&self, cell: &CellRef) -> Option<&PlacedTable> {
        self.tables.iter().find(|t| t.on(&cell.sheet) && (t.column..=t.last_column()).contains(&cell.column))
    }

    fn touches(&self, r: &RangeRef) -> bool {
        self.tables.iter().any(|t| t.on(&r.sheet) && t.column <= r.end_column && r.column <= t.last_column())
    }

    fn split(&self, r: &RangeRef) -> Vec<Stretch<'_>> {
        let mut inside: Vec<&PlacedTable> = self.tables.iter().filter(|t| t.on(&r.sheet) && !t.shown.is_empty() && t.column <= r.end_column && r.column <= t.last_column()).collect();
        inside.sort_by_key(|t| t.column);
        let mut out = Vec::new();
        let mut at = r.column;
        for t in inside {
            if t.column > at {
                out.push(Stretch { first: at, last: t.column - 1, table: None });
            }
            let last = t.last_column().min(r.end_column);
            out.push(Stretch { first: at.max(t.column), last, table: Some(t) });
            at = last + 1;
        }
        if at <= r.end_column {
            out.push(Stretch { first: at, last: r.end_column, table: None });
        }
        out
    }

    /// Digest of where every Table is and what its addresses mean.
    pub(crate) fn digest(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.tables.iter().for_each(|t| t.state.hash(&mut h));
        let mut names: Vec<String> = self.names.iter().map(|(n, r)| format!("{n}={}", r.text())).collect();
        names.sort();
        names.hash(&mut h);
        h.finish()
    }

    /// The range an address or a defined name stands for, when it touches a Table.
    fn address(&self, r: &Reference) -> Option<RangeRef> {
        match r {
            Reference::Cell { cell, .. } => self.table_at(cell).map(|_| cell_range(cell)),
            Reference::Range { range, .. } => self.touches(range).then(|| range.clone()),
            Reference::Table { table, .. } if !self.is_table(table) => self.names.get(&table.to_lowercase()).cloned(),
            _ => None,
        }
    }

    fn is_table(&self, name: &str) -> bool {
        self.tables.iter().any(|t| t.table.eq_ignore_ascii_case(name))
    }

    /// A formula typed beside a Table with `[@column]` in it, naming the Table: the one on the
    /// same sheet that has the column, the nearest to the left first. `None` when there is
    /// nothing to name.
    pub(crate) fn name_this_row(&self, formula: &str, sheet: &str, column: u32) -> Option<String> {
        if !formula.contains('[') {
            return None;
        }
        let refs = crate::table_formula::references(formula).ok()?;
        let edits: Vec<(Span, String)> = refs.into_iter().filter_map(|r| {
            let Reference::Own { column: name, span } = r else { return None };
            let mut near: Vec<&PlacedTable> = self.tables.iter().filter(|t| t.on(sheet) && t.columns.iter().any(|c| c.eq_ignore_ascii_case(&name))).collect();
            near.sort_by_key(|t| if t.column <= column { (0, column - t.column) } else { (1, t.column) });
            let t = near.first()?;
            crate::table_formula::valid_table_name(&t.table).then(|| (span, format!("{}[@[{}]]", t.table, crate::table_formula::escape_column(&name))))
        }).collect();
        (!edits.is_empty()).then(|| crate::table_formula::splice(formula, edits))
    }

    /// Whether the formula points into a Table by address.
    pub(crate) fn addressed(&self, refs: &[Reference]) -> bool {
        refs.iter().any(|r| self.address(r).is_some())
    }

    /// What is wrong with an `INDIRECT` of a written-out address inside a Table: the sheet
    /// engine would read an empty cell there. An address put together as the formula runs
    /// cannot be seen here; the sheet engine refuses that one (`Sheets::guard_tables`).
    pub(crate) fn indirect(&self, formula: &str, home: &str) -> Option<String> {
        fn texts<'e>(e: &'e Expr, out: &mut Vec<&'e str>) {
            match &e.kind {
                ExprKind::Unary { expr, .. } => texts(expr, out),
                ExprKind::Binary { left, right, .. } => {
                    texts(left, out);
                    texts(right, out);
                }
                ExprKind::Call { name, args } => {
                    if let (true, Some(ExprKind::Text(t))) = (name == "INDIRECT", args.first().map(|a| &a.kind)) {
                        out.push(t);
                    }
                    args.iter().for_each(|a| texts(a, out));
                }
                _ => {}
            }
        }
        if !formula.to_uppercase().contains("INDIRECT") {
            return None;
        }
        let e = parse_cell(formula, None).ok()?;
        let mut found = Vec::new();
        texts(&e, &mut found);
        found.into_iter().find(|t| {
            let refs = crate::table_formula::qualify_cells(t, home).ok().and_then(|(q, _)| crate::table_formula::references(&q).ok());
            refs.is_some_and(|r| self.addressed(&r))
        }).map(|t| format!("INDIRECT cannot point into a Table; write the address itself: {t}"))
    }

    /// The Tables a formula reads by address, with the columns it can reach.
    pub(crate) fn columns_addressed(&self, refs: &[Reference]) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        for r in refs.iter().filter_map(|r| self.address(r)) {
            for s in self.split(&r) {
                if let Some(t) = s.table {
                    out.push((t.table.clone(), t.shown[(s.first - t.column) as usize..=(s.last - t.column) as usize].to_vec()));
                }
            }
        }
        out
    }

    /// Whether the formula names a range that is part Table, part ordinary cells: its value
    /// can change with any cell of the sheet.
    fn crosses(&self, refs: &[Reference]) -> bool {
        refs.iter().filter_map(|r| self.address(r)).any(|r| self.split(&r).iter().any(|s| s.table.is_none()))
    }

    /// The columns (`None`: any) of Tables the formula reads, both in lower case.
    fn columns_read(&self, refs: &[Reference]) -> Vec<(String, Option<String>)> {
        let mut out: Vec<(String, Option<String>)> = Vec::new();
        for r in refs {
            match r {
                Reference::Column { table, column, .. } => out.push((table.to_lowercase(), Some(column.to_lowercase()))),
                Reference::Table { table, .. } | Reference::Columns { table, .. } => out.push((table.to_lowercase(), None)),
                _ => {}
            }
        }
        for (table, columns) in self.columns_addressed(refs) {
            out.extend(columns.into_iter().map(|c| (table.to_lowercase(), Some(c.to_lowercase()))));
        }
        out
    }

    /// The columns (`None`: any) that the result of a formula goes by, both in lower case. Unlike
    /// [`Self::columns_read`], of a VLOOKUP or an INDEX with a written column number only that column, and the
    /// one with the keys. Where a Table is read by address and is sorted or filtered, or the formula goes by the
    /// records shown, any column can decide which row it gets.
    pub(crate) fn columns_taken(&self, formula: &str) -> Vec<(String, Option<String>)> {
        fn numbered(e: &Expr, out: &mut Vec<(Span, Vec<usize>)>) {
            match &e.kind {
                ExprKind::Unary { expr, .. } => numbered(expr, out),
                ExprKind::Binary { left, right, .. } => {
                    numbered(left, out);
                    numbered(right, out);
                }
                ExprKind::Call { name, args } => {
                    let column = match args.get(2).map(|a| &a.kind) { Some(ExprKind::Number(n)) if *n >= 1.0 => Some(*n as usize), _ => None };
                    // Only for cells named right there, not for what another function makes of them.
                    let plain = |a: &Expr| matches!(a.kind, ExprKind::Table { .. } | ExprKind::Columns { .. } | ExprKind::Range(_));
                    match (name.as_str(), column) {
                        ("VLOOKUP", Some(n)) if plain(&args[1]) => out.push((args[1].span, vec![1, n])),
                        ("INDEX", Some(n)) if plain(&args[0]) => out.push((args[0].span, vec![n])),
                        _ => {}
                    }
                    args.iter().for_each(|a| numbered(a, out));
                }
                _ => {}
            }
        }
        let refs = crate::table_formula::references(formula).unwrap_or_default();
        let mut numbers = Vec::new();
        if let Ok(known) = parsed(formula) {
            numbered(&known.ast, &mut numbers);
        }
        let mut out: Vec<(String, Option<String>)> = Vec::new();
        for r in &refs {
            let (Reference::Own { span, .. } | Reference::Column { span, .. } | Reference::Table { span, .. } | Reference::Cell { span, .. } | Reference::Range { span, .. } | Reference::Columns { span, .. }) = r;
            let wanted = numbers.iter().find(|(s, _)| s.start <= span.start && span.end <= s.end);
            let few = wanted.zip(self.one_table(r)).and_then(|((_, numbers), (table, columns))| {
                numbers.iter().map(|n| Some((table.to_lowercase(), Some(columns.get(n - 1)?.to_lowercase())))).collect::<Option<Vec<_>>>()
            });
            out.extend(few.unwrap_or_else(|| self.columns_read(std::slice::from_ref(r))));
        }
        let read = self.reads(formula, None);
        if read.addressed {
            out.extend(self.tables.iter().filter(|t| !t.view.is_identity()).map(|t| t.table.to_lowercase()).filter(|t| read.tables.contains(t)).map(|t| (t, None)));
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The Table and its columns that a reference stands for, when it is nothing but columns of one Table.
    fn one_table(&self, r: &Reference) -> Option<(&str, &[String])> {
        let called = |name: &str| self.tables.iter().find(|t| t.table.eq_ignore_ascii_case(name));
        match r {
            Reference::Table { table, .. } if self.is_table(table) => called(table).map(|t| (t.table.as_str(), &t.columns[..])),
            Reference::Columns { table, first, last, .. } => {
                let t = called(table)?;
                let place = |name: &str| t.columns.iter().position(|c| c.eq_ignore_ascii_case(name));
                let (a, b) = (place(first)?, place(last)?);
                Some((&t.table, &t.columns[a.min(b)..=a.max(b)]))
            }
            _ => match self.split(&self.address(r)?).as_slice() {
                [Stretch { first, last, table: Some(t) }] => Some((&t.table, &t.shown[(first - t.column) as usize..=(last - t.column) as usize])),
                _ => None,
            },
        }
    }

    /// What the formula of the cell `at` reads, for deciding when to compute it again.
    pub(crate) fn reads(&self, formula: &str, at: Option<&CellRef>) -> Reads {
        let refs = crate::table_formula::references(formula).unwrap_or_default();
        let mut tables = crate::links::tables_read(formula);
        let mut view = DefaultHasher::new();
        for (table, _) in self.columns_addressed(&refs) {
            if let Some(t) = self.tables.iter().find(|t| t.table == table) {
                t.state.hash(&mut view);
            }
            tables.push(table.to_lowercase());
        }
        // The row of totals and `T[@c]` go by the records shown.
        let upper = formula.to_uppercase();
        let (totals, row) = (upper.contains("[#TOTALS]"), of_this_row(formula));
        if totals || row {
            self.tables.iter().filter(|t| tables.contains(&t.table.to_lowercase())).for_each(|t| t.state.hash(&mut view));
        }
        if row || upper.contains("ROW()") || upper.contains("COLUMN()") {
            at.map(|c| c.text((false, false))).hash(&mut view);
        }
        Reads {
            addressed: totals || row || self.addressed(&refs),
            ranges: ranges_of(formula),
            always: self.crosses(&refs),
            columns: self.columns_read(&refs),
            tables,
            cells: crate::links::cells_read(formula),
            view: view.finish(),
        }
    }
}

/// Whether the formula reads the record in its own row, `T[@c]`.
fn of_this_row(formula: &str) -> bool {
    fn walk(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Unary { expr, .. } => walk(expr),
            ExprKind::Binary { left, right, .. } => walk(left) || walk(right),
            ExprKind::Call { name, args } => name == THIS_ROW || args.iter().any(walk),
            _ => false,
        }
    }
    (formula.contains('@') || formula.to_uppercase().contains("#THIS ROW")) && parsed(formula).is_ok_and(|p| walk(&p.ast))
}

/// See [`Places::reads`].
pub(crate) struct Reads {
    /// Tables, in lower case, by name or by address.
    pub tables: Vec<String>,
    /// Their columns, `None` for any of them; both in lower case.
    pub columns: Vec<(String, Option<String>)>,
    pub cells: Vec<CellRef>,
    pub ranges: Vec<RangeRef>,
    /// It points into a Table by address, so it also depends on the Table's view.
    pub addressed: bool,
    /// Compute it again after every change.
    pub always: bool,
    /// Digest of the views and places of the Tables it addresses, and of its own place when
    /// it asks for that.
    pub view: u64,
}

fn cell_range(c: &CellRef) -> RangeRef {
    RangeRef { sheet: c.sheet.clone(), row: c.row, column: c.column, end_row: c.row, end_column: c.column, fixed: [true; 4], form: RangeForm::Cells }
}

/// The formula whose references follow a slot's ranges as rows and columns move: the sheet
/// engine keeps it, `sync_anchors` reads it back. Rows past the last ordinary one are cut.
pub(crate) fn tracker(formula: &str) -> Option<String> {
    let ranges = ranges_of(formula);
    (!ranges.is_empty()).then(|| {
        let parts: Vec<String> = ranges.iter().map(|r| {
            let cut = |row: u32| row.min(MAX_ROWS);
            let bounded = RangeRef { row: cut(r.row), end_row: cut(r.end_row), fixed: [true; 4], form: RangeForm::Cells, ..r.clone() };
            format!("ROWS({})", bounded.text())
        }).collect();
        format!("={}", parts.join("+"))
    })
}

fn ranges_of(formula: &str) -> Vec<RangeRef> {
    crate::table_formula::references(formula).unwrap_or_default().into_iter().filter_map(|r| match r { Reference::Range { range, .. } => Some(range), _ => None }).collect()
}

/// The range in each part of a [`tracker`]. `None` where it is gone, or one of its edges is
/// (`ROWS(#REF!:$B$4)`): what the other edge says is not enough to go by.
fn parts_of(tracker: &str) -> Vec<Option<RangeRef>> {
    let mut quoted = false;
    let parts = tracker.strip_prefix('=').unwrap_or_default().split(|c| {
        quoted ^= c == '\'';
        c == '+' && !quoted
    });
    parts.filter(|part| !part.is_empty()).map(|part| match parse_cell(&format!("={part}"), None).ok()?.kind {
        ExprKind::Call { args, .. } => match &args.first()?.kind {
            ExprKind::Range(r) => Some(r.clone()),
            ExprKind::Cell { cell, .. } => Some(cell_range(cell)),
            _ => None,
        },
        _ => None,
    }).collect()
}

/// Where a formula's ranges are now, from what its [`tracker`] became; `None` when that is
/// not this formula's tracker.
pub(crate) fn tracked(formula: &str, tracker: &str) -> Option<Vec<Option<RangeRef>>> {
    let (was, now) = (ranges_of(formula), parts_of(tracker));
    if now.len() != was.len() {
        return None;
    }
    Some(was.into_iter().zip(now).map(|(was, now)| {
        now.map(|n| {
            let mut out = RangeRef { sheet: n.sheet.clone(), column: n.column, end_column: n.end_column, ..was.clone() };
            if was.form == RangeForm::Rows {
                (out.column, out.end_column) = (was.column, was.end_column);
            }
            if was.form != RangeForm::Columns {
                if was.row < MAX_ROWS { out.row = n.row; }
                if was.end_row < MAX_ROWS { out.end_row = n.end_row.min(MAX_ROWS); }
            }
            out
        })
    }).collect())
}

/// Columns of the hidden sheet of range values that a slot's `content` reads.
pub(crate) fn block_columns(content: &str) -> Vec<u32> {
    content.split(&format!("{BLOCK_SHEET}!$")).skip(1).filter_map(|rest| {
        let letters: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
        (!letters.is_empty()).then(|| letters.chars().fold(0, |n, c| n * 26 + (c.to_ascii_uppercase() as u32 - 64)))
    }).collect()
}

/// Read what several formulas need from their Tables together. A part may depend on another
/// (a lookup of a looked-up value), so this takes a few rounds.
pub(crate) fn gather(router: &Router, formulas: &[(&str, Option<&CellRef>)]) -> Result<()> {
    for _ in 0..4 {
        for (f, at) in formulas {
            router.collect(f, *at)?;
        }
        if !router.flush()? {
            break;
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ results

/// Values of a range in the hidden sheet, at `column` (from 1) below a label row.
#[derive(Clone)]
pub(crate) struct Block {
    pub key: String,
    pub column: u32,
    pub rows: Arc<Vec<Vec<CellValue>>>,
}

/// What a slot's formula needs in hidden cells before it can be computed.
#[derive(Default)]
pub(crate) struct Inputs {
    /// Single Table cells: the slot's row of the link sheet, from [`POINT_COLUMN`] on.
    pub points: Vec<CellValue>,
    pub blocks: Vec<Block>,
}

pub(crate) use crate::sheets::{BLANK_CELL, BLOCK_SHEET, POINT_COLUMN};

/// Why a formula has no value.
pub(crate) struct Refusal {
    pub error: FormulaError,
    /// It reads more cells than the sheet engine is given.
    pub large: bool,
}

enum Stop {
    Refuse(Refusal),
    Fail(anyhow::Error),
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Stop {
        Stop::Fail(e)
    }
}

type Step<T> = std::result::Result<T, Stop>;

fn refuse<T>(message: impl Into<String>, span: Span) -> Step<T> {
    Err(Stop::Refuse(Refusal { error: FormulaError { message: message.into(), span }, large: false }))
}

/// Records of a Table: every one (`all`, structured references) or the shown ones, from
/// position `start` up to `end`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Source {
    table: String,
    all: bool,
    start: u64,
    end: Option<u64>,
}

/// The part of a range inside one Table.
#[derive(Debug, Clone)]
struct TableRange {
    source: Source,
    columns: Vec<String>,
    /// The range starts at the header row.
    header: bool,
    /// Rows asked for, the header included; `None` for whole columns.
    height: Option<u64>,
}

enum Part {
    Table(TableRange),
    Cells(RangeRef),
}

/// A value read by SQL: `num` for numbers, dates (as serials) and logical values.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Found {
    num: Option<f64>,
    text: Option<String>,
    error: Option<String>,
}

/// Values read earlier, valid while the data revisions of the Tables behind them hold. The
/// key names the rows (see [`Rows`]), so another sort or filter is another entry.
#[derive(Default)]
pub(crate) struct RouteCache {
    entries: HashMap<String, Kept>,
}

#[derive(Clone)]
struct Kept {
    revisions: Vec<(String, u64)>,
    found: Found,
    what: What,
    rows: Arc<Rows>,
    /// What rounding left out of `found.num` as it was moved, and the largest number it is known
    /// to have been added up with (see [`moved_by`]).
    low: f64,
    peak: f64,
}

/// Which records of a Table a value was read from, and in which order.
#[derive(Debug, Default)]
struct Rows {
    /// Names them in a key; empty for every record in the stored order.
    digest: String,
    sort: Vec<SortKey>,
    filters: Vec<Filter>,
    /// Which of the filters were read day first (`reads::days_first`).
    days_first: Vec<bool>,
    /// The scratch table of the rows the grid shows, when those may be others than the filters
    /// and sort give now: a row edited out of a filter stays shown until the view is built again.
    shown: Option<String>,
}

/// What a value was read with, to tell whether a change of the Table reaches it.
#[derive(Debug, Clone, PartialEq)]
enum What {
    Ask(Source, Ask),
    /// The cell of a column at a position.
    Cell(Source, String),
}

impl RouteCache {
    fn get(&self, key: &str, revisions: &[(String, u64)]) -> Option<Found> {
        self.entries.get(key).filter(|k| k.revisions == revisions).map(|k| k.found.clone())
    }

    fn put(&mut self, key: String, kept: Kept) {
        if self.entries.len() >= MAX_CACHED {
            self.entries.clear();
        }
        self.entries.insert(key, kept);
    }

    /// Drop the values read from Tables that `of` picks by their revisions.
    pub(crate) fn forget(&mut self, of: impl Fn(&[(String, u64)]) -> bool) {
        self.entries.retain(|_, k| !of(&k.revisions));
    }

    /// Keep what a committed change worked out from earlier values, at the revision it made.
    pub(crate) fn keep_carried(&mut self, carried: &Carried, revision: u64) {
        for c in &carried.values {
            self.put(c.key.clone(), Kept { revisions: vec![(carried.table.clone(), revision)], ..c.kept.clone() });
        }
    }
}

/// Values still right after a change of single cells: those it does not reach, and sums and
/// counts moved by the difference. Known before the change commits (see [`carry`]).
#[derive(Default)]
pub(crate) struct Carried {
    /// In lower case, as in the revisions of what is kept.
    table: String,
    values: Vec<Earlier>,
    /// Sums and counts the change reaches, until [`Carried::adjust`] moves them.
    moving: Vec<Moving>,
    /// The keys of those that formulas use, as far as this change found out.
    pub used: BTreeSet<String>,
    /// The copies of the changed rows before and after the change.
    copies: (String, String),
    /// The numbers `moving` adds up or goes by, as SQL over those copies.
    numbers: Vec<String>,
    /// Which rows of a grid are still those of its filters and sort. Its revisions are the one
    /// before the change until that commits.
    still: Option<Still>,
    /// What the change reached, when it only set cells of one Table's records.
    reached: Option<Reached>,
}

struct Earlier {
    key: String,
    kept: Kept,
}

struct Moving {
    earlier: Earlier,
    /// Its number, as SQL over the changed rows.
    num: String,
    /// Which of the changed rows are among its rows; `None` for all of them.
    among: Option<String>,
    /// It counts, or adds up columns that hold only whole numbers.
    whole: bool,
}

struct Reached {
    /// In lower case, as the columns are: those set, and those calculated from them.
    table: String,
    columns: BTreeSet<String>,
    /// The Table is sorted or filtered by one of them.
    moved: bool,
}

impl Carried {
    /// The Table (in lower case) whose change leaves the formula reading `r` as it was: it
    /// reads other columns.
    pub(crate) fn spares(&self, table: &str, r: &Reads) -> bool {
        self.reached.as_ref().is_some_and(|x| {
            x.table == table && !(x.moved && r.addressed) && r.columns.iter().any(|(t, _)| t == table) && r.columns.iter().filter(|(t, _)| t == table).all(|(_, c)| c.as_ref().is_some_and(|c| !x.columns.contains(c)))
        })
    }

    /// Whether the change leaves the rows of the grid those of its filters and sort.
    pub(crate) fn stands(&self, m: &Materialized) -> bool {
        self.still.as_ref().is_some_and(|s| s.holds(m))
    }

    /// The change was committed as `revision`: what [`Carried::stands`] stays so.
    pub(crate) fn keep_rows(&mut self, shared: &Shared, revision: u64) {
        if let Some(s) = self.still.take() {
            shared.table_view(&s.table).stayed(Still { to: revision, ..s });
        }
    }

    /// Whether [`Carried::adjust`] has anything to do.
    pub(crate) fn adjusts(&self) -> bool {
        !self.moving.is_empty()
    }

    /// Move sums and counts by the difference between the changed rows before and after. Those
    /// [`Carried::used`] by formulas now (see [`Router::needs`]) all are; what no formula uses
    /// gets the places left of [`MAX_MOVED`], and is read again if it is ever asked for.
    /// `plainly`: sums of a few changed rows are planned without the optimizer.
    pub(crate) fn adjust(&mut self, db: &Db, plainly: bool) -> Result<()> {
        let (now, mut old): (Vec<Moving>, Vec<Moving>) = std::mem::take(&mut self.moving).into_iter().partition(|m| self.used.contains(&m.earlier.key));
        let mut left = MAX_MOVED.saturating_sub(now.len());
        // By the rows they are of: each needs a statement of its own.
        let mut lists: BTreeMap<String, Vec<Moving>> = BTreeMap::new();
        for m in now {
            lists.entry(m.earlier.kept.rows.digest.clone()).or_default().push(m);
        }
        // Plain totals first. Preparing very many costs more than the scan put off for them.
        old.sort_by_cached_key(|m| (!lists.contains_key(&m.earlier.kept.rows.digest), m.num.len(), m.earlier.key.clone()));
        for m in old {
            let digest = &m.earlier.kept.rows.digest;
            if left > 0 && (lists.contains_key(digest) || lists.len() < MAX_MOVED_VIEWS) {
                left -= 1;
                lists.entry(digest.clone()).or_default().push(m);
            }
        }
        if lists.is_empty() {
            return Ok(());
        }
        let (before, _) = &self.copies;
        let rows = storage::one::<i64>(db.conn, &format!("SELECT count(*) FROM main.{}", ident(before)), [], |r| r.get(0))?;
        let rough = if rows > 1 { self.roughness(db)? } else { 0.0 };
        // Improving the plan of so many sums takes longer than adding up a few rows.
        let plainly = plainly && rows <= PLAINLY_ADDED;
        for list in lists.into_values() {
            // Whether a row is among those the grid shows is a join with all of them, for which
            // the optimizer finds the short way.
            let of_grid = list.iter().any(|m| m.among.is_some() && m.earlier.kept.rows.shown.is_some());
            let plain = plainly && !of_grid;
            let _held = plain.then(|| Plainly::begin(db.conn)).transpose()?;
            let mut list = list.into_iter().peekable();
            while list.peek().is_some() {
                #[cfg(test)]
                PLANS.with(|p| p.borrow_mut().push((of_grid, plain)));
                self.move_some(db, list.by_ref().take(MAX_MOVED).collect(), rough)?;
            }
        }
        Ok(())
    }

    /// How much is added up for the parts of totals that changed. (When one row changed, its part
    /// is a number as it stands.)
    fn roughness(&self, db: &Db) -> Result<f64> {
        let (before, after) = &self.copies;
        if self.numbers.is_empty() {
            return Ok(0.0);
        }
        let sizes: Vec<String> = self.numbers.iter().map(|n| format!("coalesce(sum(abs({n})), 0)")).collect();
        let sql = format!("SELECT CAST({} AS DOUBLE) FROM (SELECT * FROM main.{} UNION ALL BY NAME SELECT * FROM main.{}) s", sizes.join(" + "), ident(before), ident(after));
        let n: f64 = db.conn.query_row(&sql, [], |r| r.get(0))?;
        Ok(if n.is_nan() { f64::INFINITY } else { n })
    }

    /// Totals of the same rows, in one statement over the changed ones.
    fn move_some(&mut self, db: &Db, list: Vec<Moving>, rough: f64) -> Result<()> {
        let asks: Vec<String> = list.iter().map(|m| format!("CAST({} AS DOUBLE)", m.num)).collect();
        let among = list.first().and_then(|m| m.among.as_ref()).map(|c| format!(" WHERE {c}")).unwrap_or_default();
        crate::faults::check("move_totals")?;
        let (before, after) = &self.copies;
        let sql = format!(
            "SELECT s._rf_side, {} FROM (SELECT * FROM (SELECT 0 AS _rf_side, * FROM main.{} UNION ALL BY NAME SELECT 1 AS _rf_side, * FROM main.{}){among}) s GROUP BY 1",
            asks.join(", "), ident(before), ident(after)
        );
        let mut sides = [vec![None; list.len()], vec![None; list.len()]];
        let mut stmt = db.conn.prepare(&sql)?;
        let mut found = stmt.query([])?;
        while let Some(r) = found.next()? {
            sides[r.get::<_, i32>(0)? as usize & 1] = (0..list.len()).map(|i| r.get(i + 1)).collect::<std::result::Result<Vec<Option<f64>>, _>>()?;
        }
        let [was, is] = sides;
        for ((m, was), is) in list.into_iter().zip(was).zip(is) {
            let Earlier { key, kept } = m.earlier;
            if let Some(kept) = moved_by(&kept, was, is, rough, m.whole) {
                self.values.push(Earlier { key, kept });
            }
        }
        Ok(())
    }
}

/// A change of cells of one Table that kept its records: the copies the undo log holds of the
/// rows before and after it, and the columns it set.
pub(crate) struct CellsSet {
    pub table: String,
    pub before: String,
    pub after: String,
    pub columns: Vec<String>,
    /// The Table's data revision before the change.
    pub revision: u64,
}

/// What the change means for the rows some kept values are of.
enum Change {
    /// They may be others now, or in another order.
    Moved,
    /// They are the same records. `among` tells which of the changed rows are some of them
    /// (`None`: all), unless the copies cannot (`told` is false).
    Same { among: Option<String>, told: bool },
}

/// What earlier values say about the Table after `change`, without reading it again. Each is
/// judged by the rows it is of, whatever the Table is filtered or sorted by now.
pub(crate) fn carry(db: &Db, places: &Places, change: &CellsSet) -> Result<Carried> {
    let table = &change.table;
    // As relations name the tables they read (see `Db::base_select_tracked`).
    let old = [(table.to_lowercase(), change.revision)];
    let kept: Vec<(String, Kept)> = {
        let cache = db.shared.routed.lock().unwrap_or_else(|e| e.into_inner());
        cache.entries.iter().filter(|(_, k)| k.revisions == old).map(|(key, k)| (key.clone(), k.clone())).collect()
    };
    let all = db.columns(table)?;
    let computed: BTreeSet<&str> = all.iter().filter(|c| c.is_computed()).map(|c| c.name.as_str()).collect();
    // The Tables that look this one up, directly or through others: what a column looks up there
    // may be another value now. A Table can be among its own.
    let readers = db.table_readers()?;
    let (mut lookups, mut next) = (BTreeSet::from([table.to_lowercase()]), vec![table.to_lowercase()]);
    while let Some(t) = next.pop() {
        next.extend(readers.get(&t).into_iter().flatten().filter(|r| lookups.insert(r.to_string())).cloned());
    }
    // Calculated columns that may show another value now, one step at a time.
    let mut reached: BTreeSet<String> = change.columns.iter().cloned().collect();
    loop {
        let more: Vec<String> = all.iter().filter(|c| !reached.contains(&c.name) && c.formula.as_deref().is_some_and(|f| {
            match crate::table_formula::references(f) {
                Ok(refs) if c.formula_language == Some(crate::FormulaLanguage::Sheet) => refs.iter().any(|r| match r {
                    Reference::Own { column, .. } => reached.iter().any(|x| x.eq_ignore_ascii_case(column)),
                    Reference::Column { table: t, .. } | Reference::Columns { table: t, .. } | Reference::Table { table: t, .. } => lookups.contains(&t.to_lowercase()),
                    _ => false,
                }),
                _ => reached.iter().any(|x| f.to_lowercase().contains(&x.to_lowercase())),
            }
        })).map(|c| c.name.clone()).collect();
        if more.is_empty() {
            break;
        }
        reached.extend(more);
    }
    let goes_by = |sort: &[SortKey], filters: &[Filter]| sort.iter().map(|k| &k.column).chain(filters.iter().map(|f| &f.column)).any(|c| reached.contains(c));
    // The shown rows, or their order, may be others now.
    let moved = places.tables.iter().find(|t| t.table == *table).is_some_and(|t| goes_by(&t.view.sort, &t.view.filters));
    let gen = storage::table_meta(db.conn, table)?.gen;
    let grid = db.shared.table_view(table).rows().filter(|m| m.gen == gen && m.perm.is_some());
    // How each column stands in SQL, with its errors.
    let spelled: HashMap<&str, [String; 2]> = all.iter().map(|c| (c.name.as_str(), [format!("s.{}", ident(&c.name)), format!("s.{}", ident(&format!("{ERROR_PREFIX}{}", c.name)))])).collect();
    let names = |sql: &str, column: &str| spelled.get(column).is_none_or(|s| s.iter().any(|x| sql.contains(x.as_str())));
    let columns: BTreeSet<String> = reached.iter().map(|c| c.to_lowercase()).collect();
    let still = Still { table: table.clone(), gen, from: change.revision, to: change.revision, columns: columns.clone() };
    let followed = Reached { table: table.to_lowercase(), columns, moved };
    let mut out = Carried { table: table.to_lowercase(), copies: (change.before.clone(), change.after.clone()), still: Some(still), reached: Some(followed), ..Default::default() };
    if kept.is_empty() {
        return Ok(out);
    }
    let judge = |rows: &Rows| -> Result<Change> {
        if let Some(name) = &rows.shown {
            // The grid's rows stay as they are, whatever the change did.
            let Some(p) = grid.as_ref().and_then(|m| m.perm.as_ref()).filter(|p| p.name == *name) else { return Ok(Change::Moved) };
            return Ok(match db.scratch_visible(p)? {
                // Without filters every record is shown.
                true if rows.filters.is_empty() => Change::Same { among: None, told: true },
                true => Change::Same { among: Some(format!("{ID} IN (SELECT {ID} FROM {})", p.qualified())), told: true },
                false => Change::Moved,
            });
        }
        if goes_by(&rows.sort, &rows.filters) {
            return Ok(Change::Moved);
        }
        let mut conditions = Vec::new();
        for (f, day_first) in rows.filters.iter().zip(&rows.days_first) {
            let Some(c) = all.iter().find(|c| c.name == f.column) else { return Ok(Change::Moved) };
            conditions.push(condition_sql(c, f, *day_first)?);
        }
        // The copies hold stored columns only.
        let told = !rows.filters.iter().any(|f| computed.contains(f.column.as_str()));
        Ok(Change::Same { among: (!conditions.is_empty()).then(|| conditions.join(" AND ")), told })
    };
    let mut judged: HashMap<String, Change> = HashMap::new();
    let count = db.count_rows(table)?;
    for (key, kept) in kept {
        if !judged.contains_key(&kept.rows.digest) {
            judged.insert(kept.rows.digest.clone(), judge(&kept.rows)?);
        }
        let Some(Change::Same { among, told }) = judged.get(&kept.rows.digest) else { continue };
        let (source, ask) = match &kept.what {
            What::Cell(_, column) => {
                if !reached.contains(column) {
                    out.values.push(Earlier { key, kept });
                }
                continue;
            }
            What::Ask(s, a) => (s, a),
        };
        let mentions = |column: &str| [&ask.num, &ask.text, &ask.error].iter().any(|q| names(q, column));
        if !reached.iter().any(|c| mentions(c)) {
            out.values.push(Earlier { key, kept });
            continue;
        }
        let plain = *told && !computed.iter().any(|c| mentions(c));
        let whole = source.start == 0 && source.end.is_none_or(|e| e >= count);
        if ask.adds && ask.error == NO_TEXT && plain && whole && kept.found.error.is_none() {
            let whole = !ask.num.contains("sum(") || all.iter().filter(|c| names(&ask.num, &c.name)).all(|c| holds_whole(&c.sql_type));
            let (num, among) = (ask.num.clone(), among.clone());
            out.moving.push(Moving { earlier: Earlier { key, kept }, num, among, whole });
        }
    }
    // All of them, set by the change or not: a row that leaves a sum takes its numbers along.
    out.numbers = all.iter().filter(|c| !c.is_computed() && out.moving.iter().any(|m| names(&m.num, &c.name))).filter_map(|c| {
        let (x, ty) = as_cell(&format!("s.{}", ident(&c.name)), &c.sql_type);
        matches!(ty, Ty::Number | Ty::Date).then(|| ColumnSql { x, error: None, ty }.num())
    }).collect();
    Ok(out)
}

/// The sum of two numbers, and exactly what rounding it left out.
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let t = s - a;
    (s, (a - (s - t)) + (b - t))
}

/// A total after the part `was` of it became `is`; `None` when it has to be added up again.
///
/// Moving it loses no digits: what each step rounds off is kept in `low`. Adding it up from the
/// rows did, next to a number much larger than the total is now, and nothing brings those back.
/// `peak` is the largest number known to have been among them. `rough` is how much was added up
/// to get `was` and `is` when that took several rows. `whole`: only whole numbers are added, which
/// are exact up to 2^53.
fn moved_by(kept: &Kept, was: Option<f64>, is: Option<f64>, rough: f64, whole: bool) -> Option<Kept> {
    if was == is && (was.is_none() || rough == 0.0) {
        return Some(kept.clone());
    }
    // The only number may have gone, which leaves no total rather than 0.
    let old = kept.found.num?;
    let (was, is) = (was.unwrap_or(0.0), is.unwrap_or(0.0));
    let peak = kept.peak.max(was.abs()) + rough;
    let (less, lost) = two_sum(old, -was);
    let (more, lost_too) = two_sum(less, is);
    let (num, low) = two_sum(more, kept.low + lost + lost_too);
    if ![num, low, peak].into_iter().all(f64::is_finite) {
        return None;
    }
    let exact = whole && [old, is, num, peak].into_iter().all(|n| n.abs() < 9e15);
    // A number holds 15 to 17 digits. All 15 that can be shown are there while the total is not
    // much smaller than what it was added up with. When nothing was left beside the changed part,
    // there are no digits of others to lose, but for amounts under 1e-12.
    let alone = less == 0.0 && kept.low + lost == 0.0 && peak <= 8192.0 && (num == 0.0 || num.abs() * 1e3 >= peak);
    let holds = num.abs() * 16.0 >= peak || alone;
    (exact || holds).then(|| Kept { found: Found { num: Some(num), ..kept.found.clone() }, low, peak, ..kept.clone() })
}

/// One value to read from a source: SQL for its number, text and error. Conditions are
/// written as `CASE WHEN`, never `FILTER`: DuckDB keeps a filtered copy of every input column
/// for each `FILTER`, which for a few hundred values in one statement is gigabytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Ask {
    num: String,
    text: String,
    error: String,
    /// `num` is the place of a row (MATCH).
    position: bool,
    /// `num` is a sum or a count: that of two sets of rows is the two added together.
    adds: bool,
}

/// Raised in place of a scan by a router that must not read rows (see [`Router::cheaply`]).
#[derive(Debug)]
pub(crate) struct NeedsRows;

impl std::fmt::Display for NeedsRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("this value has to be read from the Table")
    }
}

impl std::error::Error for NeedsRows {}

/// The value of `x` in the first row with `condition`, in row order; blank when there is none.
fn first_where(x: &str, condition: &str) -> String {
    format!("arg_min({x}, CASE WHEN {condition} THEN s.{ORD} END)")
}

const NO_NUM: &str = "CAST(NULL AS DOUBLE)";
const NO_TEXT: &str = "CAST(NULL AS VARCHAR)";
/// The error of a lookup that found nothing.
const MISSING: &str = "#ALEPHGRID_NONE";

/// A Table's relation and what its columns hold.
struct Info {
    base: String,
    columns: Vec<(String, String)>,
    errors: HashMap<String, String>,
    reads: Vec<String>,
    /// Data revisions of `reads`; `None` while one of them is changing.
    revisions: Option<Vec<(String, u64)>>,
}

/// A column inside the source aliased `s`.
struct ColumnSql {
    x: String,
    error: Option<String>,
    ty: Ty,
}

impl ColumnSql {
    fn num(&self) -> String {
        match self.ty {
            Ty::Number => format!("CAST({} AS DOUBLE)", self.x),
            Ty::Date => format!("CAST(date_diff('day', DATE '1899-12-30', {}) AS DOUBLE)", self.x),
            _ => NO_NUM.into(),
        }
    }

    /// Number, text and error of the cell itself.
    fn ask(&self) -> Ask {
        let num = if self.ty == Ty::Bool { format!("CASE WHEN {x} THEN 1.0 WHEN NOT {x} THEN 0.0 END", x = self.x) } else { self.num() };
        let text = if self.ty == Ty::Text { format!("CAST({} AS VARCHAR)", self.x) } else { NO_TEXT.into() };
        Ask { num, text, error: self.error.clone().unwrap_or_else(|| NO_TEXT.into()), position: false, adds: false }
    }

    fn first_error(&self) -> String {
        match &self.error {
            Some(e) => first_where(e, &format!("{e} IS NOT NULL")),
            None => NO_TEXT.into(),
        }
    }
}

fn value_of(f: &Found, ty: Ty) -> CellValue {
    if let Some(e) = &f.error {
        return CellValue::Error(e.clone());
    }
    match (ty, f.num, &f.text) {
        (Ty::Text, _, Some(t)) => CellValue::Text(t.clone()),
        (Ty::Bool, Some(n), _) => CellValue::Bool(n != 0.0),
        (_, Some(n), _) => CellValue::Number(n),
        _ => CellValue::Blank,
    }
}

/// A part of a formula after its Table references were replaced.
struct Out {
    expr: Expr,
    text: String,
    /// Its value, when it is known already.
    value: Option<CellValue>,
}

/// The formula being routed.
struct Formula<'f> {
    chars: Vec<char>,
    slot: u32,
    at: Option<&'f CellRef>,
    points: RefCell<Vec<CellValue>>,
    blocks: RefCell<Vec<Block>>,
    cells: Cell<u64>,
}

/// The call a range is an argument of, for messages.
#[derive(Clone, Default)]
struct Around {
    function: Option<String>,
    /// What stopped the call from running as SQL.
    hint: Option<String>,
}

/// See [`Router::view`].
struct ViewSql {
    /// Empty for the stored order.
    order: Vec<String>,
    filters: Vec<String>,
    rows: Arc<Rows>,
    /// The rows as already built for the grid, and how many they are.
    shown: Option<(Arc<Scratch>, u64)>,
}

/// Computes slot formulas for one round: ask for everything with [`Router::collect`], then
/// [`Router::flush`], then [`Router::route`] each formula.
pub(crate) struct Router<'a, 'b> {
    db: &'a Db<'b>,
    places: &'a Places,
    live: bool,
    collecting: Cell<bool>,
    /// Raise [`NeedsRows`] instead of reading rows.
    cheap: Cell<bool>,
    /// Refuse what one shared scan cannot answer (see [`Router::batched`]).
    shared_only: Cell<bool>,
    /// Write a number that INDEX finds into the formula. Only beside operators where that changes nothing.
    inline_index: Cell<bool>,
    memo: RefCell<HashMap<String, Found>>,
    asked: RefCell<BTreeMap<(Source, bool), BTreeSet<Ask>>>,
    #[allow(clippy::type_complexity)]
    points: RefCell<BTreeMap<(String, bool), BTreeSet<(u64, String)>>>,
    infos: RefCell<HashMap<String, Rc<Info>>>,
    counts: RefCell<HashMap<Source, u64>>,
    /// Views by table, and whether every record is asked for.
    views: RefCell<HashMap<(String, bool), Rc<ViewSql>>>,
    /// See [`Carried::stands`].
    still: RefCell<Option<Still>>,
    generations: RefCell<HashMap<String, String>>,
    /// Block labels by first column, those on the hidden sheet and new ones, with widths.
    layout: RefCell<BTreeMap<u32, (String, u32)>>,
    made: RefCell<HashMap<String, Block>>,
    scans: Cell<usize>,
    /// The saved values of ordinary cells formulas read, loaded once for all of them.
    links: std::cell::OnceCell<Vec<storage::Link>>,
    /// The Tables' relations, built once for all formulas checked.
    checks: crate::reads::Build,
}

impl<'a, 'b> Router<'a, 'b> {
    pub(crate) fn new(db: &'a Db<'b>, places: &'a Places, live: bool, used: Option<&BTreeSet<u32>>) -> Router<'a, 'b> {
        let mut layout = db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).block_labels();
        // Blocks no formula reads any more give their columns back.
        if let Some(used) = used {
            layout.retain(|c, _| used.contains(c));
        }
        Router {
            db, places, live,
            collecting: Cell::new(false),
            cheap: Cell::new(false),
            shared_only: Cell::new(false),
            inline_index: Cell::new(false),
            memo: Default::default(), asked: Default::default(), points: Default::default(), infos: Default::default(), counts: Default::default(), views: Default::default(), still: Default::default(), generations: Default::default(),
            layout: RefCell::new(layout), made: Default::default(), scans: Cell::new(0), links: Default::default(), checks: crate::reads::Build::new(),
        }
    }

    /// The value of an ordinary cell: the one saved with the formulas that read it, or, while
    /// a formula is being entered, the one on the sheet.
    fn ordinary_cell(&self, cell: &CellRef) -> Result<Option<CellValue>> {
        if self.links.get().is_none() {
            let _ = self.links.set(storage::links(self.db.conn)?);
        }
        if let Some(l) = self.links.get().into_iter().flatten().find(|l| l.cell.same(cell)) {
            return Ok(Some(l.value.clone()));
        }
        Ok(if self.live { self.db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).cell_value(cell) } else { None })
    }

    /// Statements run so far.
    pub(crate) fn scans(&self) -> usize {
        self.scans.get()
    }

    /// Start from values known already (see [`carry`]).
    pub(crate) fn know(&self, carried: &Carried) {
        self.memo.borrow_mut().extend(carried.values.iter().map(|c| (c.key.clone(), c.kept.found.clone())));
        *self.still.borrow_mut() = carried.still.clone();
    }

    /// The keys of the values these formulas need that are not known yet. When `brief`, those of
    /// the first formulas, up to about [`MAX_MOVED_AT_ONCE`].
    pub(crate) fn needs(&self, formulas: &[(&str, Option<&CellRef>)], brief: bool) -> Result<BTreeSet<String>> {
        for (f, at) in formulas {
            if brief && self.asked.borrow().values().map(BTreeSet::len).sum::<usize>() >= MAX_MOVED_AT_ONCE {
                break;
            }
            self.collect(f, *at)?;
        }
        self.points.borrow_mut().clear();
        let mut out = BTreeSet::new();
        for ((s, positions), asks) in std::mem::take(&mut *self.asked.borrow_mut()) {
            for a in &asks {
                out.insert(self.ask_key(&s, positions, a)?);
            }
        }
        Ok(out)
    }

    /// The value of a slot's formula when it takes no scan: from values read earlier and
    /// single cells found by their place. `None` when rows have to be read.
    pub(crate) fn cheaply(&self, formula: &str, slot: u32, at: Option<&CellRef>) -> Result<Option<std::result::Result<(CellValue, Inputs), Refusal>>> {
        self.cheap.set(true);
        let out = self.route(formula, slot, at);
        self.cheap.set(false);
        match out {
            Err(e) if e.is::<NeedsRows>() => Ok(None),
            out => out.map(Some),
        }
    }

    /// Whether a formula is understood, computing nothing: what stands in its way otherwise.
    /// What only shows as it is computed (too many cells, say) is left to that.
    pub(crate) fn check(&self, formula: &str, at: Option<&CellRef>) -> Result<Option<Refusal>> {
        let refs = crate::table_formula::references(formula).unwrap_or_default();
        if !self.places.addressed(&refs) && (self.db.table_cell_spills(formula) || self.db.table_cell_compiles(formula, &self.checks)?) {
            return Ok(None);
        }
        self.collecting.set(true);
        let out = self.run(formula, 1, at);
        self.collecting.set(false);
        match out {
            Err(Stop::Fail(e)) => Err(e),
            Err(Stop::Refuse(r)) => Ok(Some(r)),
            Ok(_) => Ok(None),
        }
    }

    /// Before [`Router::cheaply`]: read the single cells formulas name in Tables shown in
    /// their stored order, together. Which formulas need rows read whatever those cells hold:
    /// they ask for rows and for no such cell.
    pub(crate) fn gather_cells(&self, formulas: &[(&str, Option<&CellRef>)]) -> Result<Vec<bool>> {
        let mut rows = Vec::new();
        let mut points = std::mem::take(&mut *self.points.borrow_mut());
        for (f, at) in formulas {
            self.collect(f, *at)?;
            let asked = !std::mem::take(&mut *self.asked.borrow_mut()).is_empty();
            let cells = std::mem::take(&mut *self.points.borrow_mut());
            rows.push(asked && cells.is_empty());
            for (of, cells) in cells {
                points.entry(of).or_default().extend(cells);
            }
        }
        *self.points.borrow_mut() = points;
        self.points.borrow_mut().retain(|(table, all), _| *all || self.places.tables.iter().any(|t| t.table == *table && t.view.is_identity()));
        self.flush()?;
        Ok(rows)
    }

    fn scan(&self) -> Result<()> {
        if self.cheap.get() {
            return Err(NeedsRows.into());
        }
        self.scans.set(self.scans.get() + 1);
        Ok(())
    }

    /// The value of a formula over whole columns when everything it needs is part of the scan
    /// all formulas share, and only arithmetic is left; `None` otherwise.
    fn batched(&self, formula: &str, slot: u32, at: Option<&CellRef>) -> Result<Option<CellValue>> {
        let Ok(known) = parsed(formula) else { return Ok(None) };
        let f = Formula { chars: formula.chars().collect(), slot, at, points: Default::default(), blocks: Default::default(), cells: Cell::new(0) };
        self.shared_only.set(true);
        self.inline_index.set(!differs_by_engine(&known.ast));
        let out = self.reduce(&f, &known.ast, &Around::default());
        self.shared_only.set(false);
        self.inline_index.set(false);
        match out {
            Err(Stop::Fail(e)) => Err(e),
            Err(Stop::Refuse(_)) => Ok(None),
            Ok(o) if o.value.is_some() => Ok(o.value),
            Ok(o) => Ok((arithmetic(&o.expr) && f.points.borrow().is_empty()).then(|| CellValue::Formula { content: format!("={}", o.text), inputs: 0 })),
        }
    }

    /// Note what `formula` needs from its Tables, reading nothing yet.
    pub(crate) fn collect(&self, formula: &str, at: Option<&CellRef>) -> Result<()> {
        self.collecting.set(true);
        let out = self.run(formula, 1, at);
        self.collecting.set(false);
        match out {
            Err(Stop::Fail(e)) => Err(e),
            _ => Ok(()),
        }
    }

    /// The value of a slot's formula, with what it needs in hidden cells. `at` is the cell
    /// the formula is in.
    pub(crate) fn route(&self, formula: &str, slot: u32, at: Option<&CellRef>) -> Result<std::result::Result<(CellValue, Inputs), Refusal>> {
        // A criterion that is an error matches nothing, so a count over a lost one would be 0, and
        // nobody would see that something is missing (#393).
        if crate::table_formula::lost_reference(formula) {
            return Ok(Ok((CellValue::Error(crate::table_formula::ErrorCode::Ref.code().into()), Inputs::default())));
        }
        let refs = crate::table_formula::references(formula).unwrap_or_default();
        let mut first = None;
        if !self.places.addressed(&refs) {
            // As it is entered the formula is checked whole; later its parts can share a scan.
            if !self.live || self.db.table_cell_compiles(formula, &self.checks)? {
                if let Some(v) = self.batched(formula, slot, at)? {
                    return Ok(Ok((v, Inputs::default())));
                }
            }
            self.scan()?;
            // Only structured references: the whole formula runs as SQL when it can.
            match self.db.table_cell_value(formula, self.live)? {
                Ok(v) => return Ok(Ok((v, Inputs::default()))),
                // Rows of a table: too many for a sheet, or a mistake in them.
                Err(error) if self.db.table_cell_spills(formula) => return Ok(Err(Refusal { error, large: true })),
                Err(e) => first = Some(e),
            }
        }
        match self.run(formula, slot, at) {
            Ok(v) => Ok(Ok(v)),
            Err(Stop::Fail(e)) => Err(e),
            Err(Stop::Refuse(r)) => Ok(Err(match first {
                Some(error) if !r.large => Refusal { error, large: false },
                _ => r,
            })),
        }
    }

    fn run(&self, formula: &str, slot: u32, at: Option<&CellRef>) -> Step<(CellValue, Inputs)> {
        let known = parsed(formula).map_err(|error| Stop::Refuse(Refusal { error, large: false }))?;
        let f = Formula { chars: formula.chars().collect(), slot, at, points: Default::default(), blocks: Default::default(), cells: Cell::new(0) };
        let out = self.reduce(&f, &known.ast, &Around::default())?;
        if let Some(v) = out.value {
            return Ok((v, Inputs::default()));
        }
        let inputs = Inputs { points: f.points.into_inner(), blocks: f.blocks.into_inner() };
        let mut digest = DefaultHasher::new();
        inputs.points.iter().for_each(|v| hash_value(v, &mut digest));
        for b in &inputs.blocks {
            b.key.hash(&mut digest);
            b.rows.iter().flatten().for_each(|v| hash_value(v, &mut digest));
        }
        Ok((CellValue::Formula { content: format!("={}", out.text), inputs: digest.finish() }, inputs))
    }

    // -------------------------------------------------------------- walking the formula

    fn text(&self, f: &Formula, span: Span) -> String {
        f.chars[span.start..span.end].iter().collect()
    }

    /// `span` as typed, with its parts replaced.
    fn stitch(&self, f: &Formula, span: Span, parts: &[(Span, &str)]) -> String {
        let mut out = String::new();
        let mut at = span.start;
        for (s, text) in parts {
            out.extend(&f.chars[at..s.start]);
            out.push_str(text);
            at = s.end;
        }
        out.extend(&f.chars[at..span.end]);
        out
    }

    fn as_typed(&self, f: &Formula, e: &Expr) -> Out {
        Out { expr: e.clone(), text: self.text(f, e.span), value: None }
    }

    /// Stands for a value that is asked for but not read yet.
    fn pending(&self, span: Span) -> Out {
        Out { expr: Expr { kind: ExprKind::Opaque, span }, text: "0".into(), value: None }
    }

    fn known(&self, f: &Formula, v: CellValue, span: Span) -> Out {
        let (kind, text) = match &v {
            CellValue::Number(n) => (ExprKind::Number(*n), number_literal(*n)),
            CellValue::Text(t) => (ExprKind::Text(t.clone()), format!("\"{}\"", t.replace('"', "\"\""))),
            CellValue::Bool(b) => (ExprKind::Bool(*b), if *b { "TRUE".into() } else { "FALSE".into() }),
            CellValue::Error(e) => (ErrorCode::parse(e).map_or(ExprKind::Opaque, ExprKind::Error), e.clone()),
            _ => (ExprKind::Empty, BLANK_CELL.to_string()),
        };
        let _ = f;
        Out { expr: Expr { kind, span }, text, value: Some(v) }
    }

    /// A Table cell's value in a hidden cell of its own, so that functions treat it as the
    /// cell reference it is (`SUM(G3)` skips text, `ISBLANK(G3)` sees a blank).
    fn point(&self, f: &Formula, v: CellValue, span: Span) -> Out {
        let mut points = f.points.borrow_mut();
        points.push(v.clone());
        let column = crate::table_formula::column_letters(POINT_COLUMN + points.len() as u32 - 1);
        let kind = self.known(f, v.clone(), span).expr.kind;
        Out { expr: Expr { kind, span }, text: format!("{}!${column}${}", crate::sheets::LINK_SHEET, f.slot), value: Some(v) }
    }

    fn reduce(&self, f: &Formula, e: &Expr, around: &Around) -> Step<Out> {
        match &e.kind {
            ExprKind::Column { name, .. } => refuse(format!("[@{name}] reads a row of a table, and a sheet cell has no row; use a cell address or a whole column"), e.span),
            ExprKind::Unary { op, expr } => {
                let x = self.reduce(f, expr, around)?;
                let text = self.stitch(f, e.span, &[(expr.span, &x.text)]);
                Ok(Out { expr: Expr { kind: ExprKind::Unary { op: *op, expr: Box::new(x.expr) }, span: e.span }, text, value: None })
            }
            ExprKind::Binary { op, left, right } => {
                let (a, b) = (self.reduce(f, left, around)?, self.reduce(f, right, around)?);
                let text = self.stitch(f, e.span, &[(left.span, &a.text), (right.span, &b.text)]);
                Ok(Out { expr: Expr { kind: ExprKind::Binary { op: *op, left: Box::new(a.expr), right: Box::new(b.expr) }, span: e.span }, text, value: None })
            }
            ExprKind::Call { name, args } => self.call(f, e, name, args),
            _ => match self.parts(e)? {
                None => Ok(self.as_typed(f, e)),
                Some(parts) => match parts.as_slice() {
                    [Part::Table(t)] if t.height == Some(1) && t.columns.len() == 1 => self.single(f, t, e.span),
                    _ => self.block(f, &parts, e, around),
                },
            },
        }
    }

    /// The one cell of `t`.
    fn single(&self, f: &Formula, t: &TableRange, span: Span) -> Step<Out> {
        if t.header {
            return Ok(self.point(f, CellValue::Text(t.columns[0].clone()), span));
        }
        match self.cell(&t.source.table, t.source.all, t.source.start, &t.columns[0])? {
            Some(v) => Ok(self.point(f, v, span)),
            None => Ok(self.pending(span)),
        }
    }

    fn call(&self, f: &Formula, e: &Expr, name: &str, args: &[Expr]) -> Step<Out> {
        let span = e.span;
        let mut around = Around { function: Some(name.to_string()), hint: None };
        match name {
            TOTALS => {
                let Some(Expr { kind: ExprKind::TableColumn { table, column }, .. }) = args.first() else { return Ok(self.as_typed(f, e)) };
                let kind = self.places.tables.iter().find(|t| t.table.eq_ignore_ascii_case(table)).and_then(|t| t.totals.iter().find(|(c, _)| c.eq_ignore_ascii_case(column)));
                let function = match kind.map(|(_, k)| k) {
                    Some(TotalKind::Sum) => "SUM",
                    Some(TotalKind::Average) => "AVERAGE",
                    Some(TotalKind::Count) => "COUNTA",
                    Some(TotalKind::Min) => "MIN",
                    Some(TotalKind::Max) => "MAX",
                    None => return refuse(format!("{table}[{column}] has no total; choose one in the total row of the Table"), span),
                };
                if let Some(out) = self.aggregate(f, function, std::slice::from_ref(e), span)? {
                    return Ok(out);
                }
            }
            THIS_ROW => {
                let [Expr { kind: ExprKind::Text(table), .. }, Expr { kind: ExprKind::Column { name: column, .. }, .. }] = args else { return Ok(self.as_typed(f, e)) };
                let Some(t) = self.places.tables.iter().find(|t| t.table.eq_ignore_ascii_case(table)) else { return refuse(format!("there is no table named {table:?}"), span) };
                let Some(c) = t.columns.iter().find(|c| c.eq_ignore_ascii_case(column)) else { return refuse(format!("table {table:?} has no column named {column:?}"), span) };
                let Some(at) = f.at.filter(|at| t.on(&at.sheet) && at.row > 1) else {
                    return refuse(format!("{table}[@{column}] reads the record in the formula's own row; put it beside the Table, below the column names"), span);
                };
                let source = Source { table: t.table.clone(), all: false, start: at.row as u64 - 2, end: Some(at.row as u64 - 1) };
                return self.single(f, &TableRange { source, columns: vec![c.clone()], header: false, height: Some(1) }, span);
            }
            "ROW" | "COLUMN" if args.is_empty() => {
                if let Some(at) = f.at {
                    return Ok(self.known(f, CellValue::Number(if name == "ROW" { at.row } else { at.column } as f64), span));
                }
            }
            "ROWS" | "COLUMNS" if args.len() == 1 => {
                if let Some(parts) = self.parts(&args[0])? {
                    let mut size = 0;
                    for p in &parts {
                        size = match p {
                            Part::Cells(r) if name == "COLUMNS" => size + (r.end_column - r.column + 1) as u64,
                            Part::Cells(r) => size.max((r.end_row.min(MAX_ROWS) - r.row + 1) as u64),
                            Part::Table(t) if name == "COLUMNS" => size + t.columns.len() as u64,
                            Part::Table(t) => match t.height {
                                Some(h) => h,
                                None if t.source.all => self.count(&t.source)?,
                                None => MAX_ROWS as u64,
                            },
                        };
                    }
                    return Ok(self.known(f, CellValue::Number(size as f64), span));
                }
            }
            // These ask where a cell is, not what it holds.
            "ROW" | "COLUMN" | "AREAS" | "ISREF" | "SHEET" | "ISFORMULA" => return Ok(self.as_typed(f, e)),
            // The numbers are read where they are drawn (see `sparklines.rs`).
            "SPARKLINE" => {
                if let Some(a) = args.first().filter(|a| match &a.kind {
                    ExprKind::Cell { .. } | ExprKind::Range(_) => false,
                    ExprKind::Table { table } => self.places.is_table(table),
                    _ => true,
                }) {
                    return refuse("SPARKLINE draws a range of cells, such as B2:F2", a.span);
                }
                return Ok(self.as_typed(f, e));
            }
            "INDIRECT" if args.first().is_some_and(|a| matches!(&a.kind, ExprKind::Text(_))) => {
                if let Some(why) = f.at.and_then(|at| self.places.indirect(&self.text(f, span), &at.sheet)) {
                    return refuse(why, span);
                }
            }
            "OFFSET" | "FORMULATEXT" | "CELL" => {
                for a in args {
                    if self.parts(a)?.is_some() {
                        return refuse(format!("{name} cannot point into a Table; use INDEX with a Table range instead"), a.span);
                    }
                }
            }
            "SUBTOTAL" if args.len() >= 2 => {
                let function = match args[0].kind {
                    ExprKind::Number(n) => match n as i64 % 100 { 1 => "AVERAGE", 2 => "COUNT", 3 => "COUNTA", 4 => "MAX", 5 => "MIN", 9 => "SUM", _ => "" },
                    _ => "",
                };
                if !function.is_empty() {
                    if let Some(out) = self.aggregate(f, function, &args[1..], span)? {
                        return Ok(out);
                    }
                }
            }
            "SUM" | "COUNT" | "COUNTA" | "COUNTBLANK" | "MIN" | "MAX" | "AVERAGE" => {
                if let Some(out) = self.aggregate(f, name, args, span)? {
                    return Ok(out);
                }
            }
            "MEDIAN" | "PRODUCT" | "STDEV" | "STDEV.S" | "STDEV.P" | "STDEVP" | "VAR" | "VAR.S" | "VAR.P" | "VARP" if args.len() == 1 => {
                if let Some(out) = self.one_column(f, name, &args[0], span)? {
                    return Ok(out);
                }
            }
            "SUMIFS" | "COUNTIFS" | "AVERAGEIFS" | "MINIFS" | "MAXIFS" | "SUMIF" | "COUNTIF" | "AVERAGEIF" => {
                if let Some(out) = self.conditional(f, name, args, span)? {
                    return Ok(out);
                }
                match self.by_sql(f, name, args, span)? {
                    Ok(Some(out)) => return Ok(out),
                    Ok(None) => {}
                    Err(_) => around.hint = Some("the criterion cannot be worked out beside a Table; put it in a cell of its own and point the formula at that cell".into()),
                }
            }
            "XLOOKUP" | "VLOOKUP" | "MATCH" | "XMATCH" | "INDEX" => {
                if let Some(out) = self.lookup(f, name, args, span)? {
                    return Ok(out);
                }
                match self.by_sql(f, name, args, span)? {
                    Ok(Some(out)) => return Ok(out),
                    Ok(None) => {}
                    Err(why) => around.hint = Some(why),
                }
            }
            _ => {}
        }
        let mut done = Vec::new();
        for a in args {
            done.push(self.reduce(f, a, &around)?);
        }
        let texts: Vec<(Span, &str)> = args.iter().zip(&done).map(|(a, o)| (a.span, o.text.as_str())).collect();
        let text = self.stitch(f, span, &texts);
        let args = done.into_iter().map(|o| o.expr).collect();
        Ok(Out { expr: Expr { kind: ExprKind::Call { name: name.to_string(), args }, span }, text, value: None })
    }

    /// The Table ranges and ordinary ranges `e` stands for; `None` when it names no Table
    /// cell.
    fn parts(&self, e: &Expr) -> Step<Option<Vec<Part>>> {
        let whole = |table: &str, columns: Vec<String>| {
            Part::Table(TableRange { source: Source { table: table.to_string(), all: true, start: 0, end: None }, columns, header: false, height: None })
        };
        let find = |name: &str| self.places.tables.iter().find(|t| t.table.eq_ignore_ascii_case(name));
        let range = match &e.kind {
            ExprKind::Cell { cell, .. } => cell_range(cell),
            ExprKind::Range(r) => r.clone(),
            ExprKind::TableColumn { table, column } => {
                let Some(t) = find(table) else { return refuse(format!("there is no table named {table:?}"), e.span) };
                let Some(c) = t.columns.iter().find(|c| c.eq_ignore_ascii_case(column)) else {
                    return refuse(format!("table {table:?} has no column named {column:?}"), e.span);
                };
                return Ok(Some(vec![whole(&t.table, vec![c.clone()])]));
            }
            ExprKind::Columns { table, first, last } => {
                let Some(t) = find(table) else { return refuse(format!("there is no table named {table:?}"), e.span) };
                let place = |name: &str| t.columns.iter().position(|c| c.eq_ignore_ascii_case(name));
                return match (place(first), place(last)) {
                    (Some(a), Some(b)) => Ok(Some(vec![whole(&t.table, t.columns[a.min(b)..=a.max(b)].to_vec())])),
                    (None, _) => refuse(format!("table {table:?} has no column named {first:?}"), e.span),
                    _ => refuse(format!("table {table:?} has no column named {last:?}"), e.span),
                };
            }
            ExprKind::Call { name, args } if name == TOTALS => {
                let Some(Expr { kind: ExprKind::TableColumn { table, column }, .. }) = args.first() else { return Ok(None) };
                let Some(t) = find(table) else { return refuse(format!("there is no table named {table:?}"), e.span) };
                let Some(c) = t.columns.iter().find(|c| c.eq_ignore_ascii_case(column)) else {
                    return refuse(format!("table {table:?} has no column named {column:?}"), e.span);
                };
                // The records shown, as the row of totals itself.
                return Ok(Some(vec![Part::Table(TableRange { source: Source { table: t.table.clone(), all: false, start: 0, end: None }, columns: vec![c.clone()], header: false, height: None })]));
            }
            ExprKind::Table { table } => match (find(table), self.places.names.get(&table.to_lowercase())) {
                (Some(t), _) => return Ok(Some(vec![whole(&t.table, t.columns.clone())])),
                (None, Some(r)) => r.clone(),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        if !self.places.touches(&range) {
            return Ok(None);
        }
        let open = range.form == RangeForm::Columns;
        Ok(Some(self.places.split(&range).into_iter().map(|s| match s.table {
            None => Part::Cells(RangeRef { column: s.first, end_column: s.last, ..range.clone() }),
            // Sheet row 1 is the header, row 2 the first record.
            Some(t) => Part::Table(TableRange {
                source: Source {
                    table: t.table.clone(),
                    all: false,
                    start: range.row.saturating_sub(2) as u64,
                    end: (!open).then(|| range.end_row as u64 - 1),
                },
                columns: t.shown[(s.first - t.column) as usize..=(s.last - t.column) as usize].to_vec(),
                header: range.row == 1,
                height: (!open).then(|| (range.end_row - range.row) as u64 + 1),
            }),
        }).collect()))
    }

    /// `e` as exactly one column of one Table.
    fn one(&self, e: &Expr) -> Step<Option<TableRange>> {
        Ok(match self.parts(e)?.map(|mut p| (p.len(), p.pop())) {
            Some((1, Some(Part::Table(t)))) if t.columns.len() == 1 => Some(t),
            _ => None,
        })
    }

    // -------------------------------------------------------------- aggregates

    /// SUM, COUNT, COUNTA, COUNTBLANK, MIN, MAX or AVERAGE with Table ranges among its
    /// arguments. Ordinary cells stay with the sheet engine, which adds them in.
    fn aggregate(&self, f: &Formula, name: &str, args: &[Expr], span: Span) -> Step<Option<Out>> {
        let mut tables = Vec::new();
        let mut rest = Vec::new();
        for a in args {
            match self.parts(a)? {
                Some(parts) => for p in parts {
                    match p {
                        Part::Table(t) => tables.push(t),
                        Part::Cells(r) => {
                            if f.at.is_some_and(|at| inside(at, &r)) {
                                return refuse("this range contains the cell the formula is in, so the formula would read its own result", a.span);
                            }
                            rest.push(r.text());
                        }
                    }
                },
                None => rest.push(self.reduce(f, a, &Around { function: Some(name.into()), hint: None })?.text),
            }
        }
        if tables.is_empty() {
            return Ok(None);
        }
        let (mut sum, mut count, mut best, mut error) = (0.0, 0.0, None::<f64>, None::<String>);
        let mut waiting = false;
        for t in &tables {
            let present = if name == "COUNTBLANK" { self.length(t)? } else { 0 };
            for c in &t.columns {
                let column = self.column(&t.source.table, c)?;
                let n = column.num();
                let filled = filled(&column, t.source.all);
                let mut asks = Vec::new();
                let first_error = column.first_error();
                let adds = !matches!(name, "MIN" | "MAX");
                let ask = |num: String, error: &str| Ask { num, text: NO_TEXT.into(), error: error.to_string(), position: false, adds };
                match name {
                    "SUM" => asks.push(ask(format!("sum({n})"), &first_error)),
                    "MIN" => asks.push(ask(format!("min({n})"), &first_error)),
                    "MAX" => asks.push(ask(format!("max({n})"), &first_error)),
                    "AVERAGE" => asks.extend([ask(format!("sum({n})"), &first_error), ask(format!("count({n})"), NO_TEXT)]),
                    "COUNT" => asks.push(ask(format!("count({n})"), NO_TEXT)),
                    _ => asks.push(ask(format!("count(CASE WHEN {filled} THEN 1 END)"), NO_TEXT)),
                }
                let mut found = Vec::new();
                for a in asks {
                    match self.get(&t.source, false, a)? {
                        Some(v) => found.push(v),
                        None => waiting = true,
                    }
                }
                let Some(v) = found.first() else { continue };
                error = error.or_else(|| v.error.clone());
                match name {
                    "SUM" => sum += v.num.unwrap_or(0.0),
                    "AVERAGE" => {
                        sum += v.num.unwrap_or(0.0);
                        count += found.get(1).and_then(|v| v.num).unwrap_or(0.0);
                    }
                    "MIN" => best = [best, v.num].into_iter().flatten().reduce(f64::min),
                    "MAX" => best = [best, v.num].into_iter().flatten().reduce(f64::max),
                    "COUNT" => count += v.num.unwrap_or(0.0),
                    "COUNTA" => count += v.num.unwrap_or(0.0) + if t.header { 1.0 } else { 0.0 },
                    _ => count += present as f64 - v.num.unwrap_or(0.0) - if t.header { 1.0 } else { 0.0 },
                }
            }
        }
        if waiting {
            return Ok(Some(self.pending(span)));
        }
        if let Some(e) = error {
            return Ok(Some(self.known(f, CellValue::Error(e), span)));
        }
        if !sum.is_finite() {
            return Ok(Some(self.known(f, CellValue::Error("#NUM!".into()), span)));
        }
        if rest.is_empty() {
            return Ok(Some(self.known(f, match name {
                "SUM" => CellValue::Number(sum),
                "MIN" | "MAX" => CellValue::Number(best.unwrap_or(0.0)),
                "AVERAGE" if count == 0.0 => CellValue::Error("#DIV/0!".into()),
                "AVERAGE" => CellValue::Number(sum / count),
                _ => CellValue::Number(count),
            }, span)));
        }
        let rest = rest.join(",");
        let text = match name {
            "SUM" => format!("SUM({},{rest})", number_literal(sum)),
            // A blank cell, not 0, when the Table part holds no number.
            "MIN" | "MAX" => format!("{name}({},{rest})", best.map_or(BLANK_CELL.to_string(), number_literal)),
            "AVERAGE" => format!("(SUM({},{rest})/({}+COUNT({rest})))", number_literal(sum), number_literal(count)),
            _ => format!("({}+{name}({rest}))", number_literal(count)),
        };
        Ok(Some(Out { expr: Expr { kind: ExprKind::Opaque, span }, text, value: None }))
    }

    /// A statistic of the numbers in one Table column.
    fn one_column(&self, f: &Formula, name: &str, arg: &Expr, span: Span) -> Step<Option<Out>> {
        let Some(t) = self.one(arg)? else { return Ok(None) };
        let column = self.column(&t.source.table, &t.columns[0])?;
        let n = column.num();
        let (function, least, code) = match name {
            "MEDIAN" => ("median", 1, "#NUM!"),
            "PRODUCT" => ("product", 0, ""),
            "STDEV" | "STDEV.S" => ("stddev_samp", 2, "#DIV/0!"),
            "STDEV.P" | "STDEVP" => ("stddev_pop", 1, "#DIV/0!"),
            "VAR" | "VAR.S" => ("var_samp", 2, "#DIV/0!"),
            _ => ("var_pop", 1, "#DIV/0!"),
        };
        let few = format!("CASE WHEN count({n}) < {least} THEN {} END", lit(code));
        let ask = Ask { num: format!("{function}({n})"), text: NO_TEXT.into(), error: format!("COALESCE({}, {few})", column.first_error()), position: false, adds: false };
        Ok(Some(match self.get(&t.source, false, ask)? {
            None => self.pending(span),
            // Without numbers PRODUCT is 0.
            Some(v) => self.known(f, match value_of(&v, Ty::Number) { CellValue::Blank => CellValue::Number(0.0), v => v }, span),
        }))
    }

    /// SUMIFS and its relatives over columns of one Table, all of the same rows, with
    /// criteria whose values are known now.
    fn conditional(&self, f: &Formula, name: &str, args: &[Expr], span: Span) -> Step<Option<Out>> {
        let (total, pairs): (Option<&Expr>, Vec<(&Expr, &Expr)>) = match name {
            "SUMIFS" | "AVERAGEIFS" | "MINIFS" | "MAXIFS" if args.len() >= 3 && args.len() % 2 == 1 => (args.first(), args[1..].chunks(2).map(|p| (&p[0], &p[1])).collect()),
            "COUNTIFS" if args.len() >= 2 && args.len().is_multiple_of(2) => (None, args.chunks(2).map(|p| (&p[0], &p[1])).collect()),
            "SUMIF" | "AVERAGEIF" if (2..=3).contains(&args.len()) => (Some(args.get(2).unwrap_or(&args[0])), vec![(&args[0], &args[1])]),
            "COUNTIF" if args.len() == 2 => (None, vec![(&args[0], &args[1])]),
            _ => return Ok(None),
        };
        let mut ranges = Vec::new();
        for e in total.into_iter().chain(pairs.iter().map(|(r, _)| *r)) {
            match self.one(e)? {
                Some(t) => ranges.push(t),
                None => return Ok(None),
            }
        }
        let first = &ranges[0];
        if ranges.iter().any(|t| t.source != first.source || t.header != first.header) {
            return Ok(None);
        }
        let mut filters = Vec::new();
        let (mut header, mut blank) = (Vec::new(), Vec::new());
        for ((_, criterion), t) in pairs.iter().zip(&ranges[ranges.len() - pairs.len()..]) {
            let c = self.reduce(f, criterion, &Around { function: Some(name.into()), hint: None })?;
            if self.collecting.get() && contains_opaque(&c.expr) {
                return Ok(Some(self.pending(span)));
            }
            let Some(kind) = self.constant(&c)? else { return Ok(None) };
            let column = self.column(&t.source.table, &t.columns[0])?;
            filters.push(constant_match(&kind, &column.x, column.error.as_deref(), column.ty));
            header.push(constant_match(&kind, &lit(&t.columns[0]), None, Ty::Text));
            blank.push(constant_match(&kind, NO_TEXT, None, Ty::Text));
        }
        let filter = filters.join(" AND ");
        let ask = match total {
            None => {
                let mut num = format!("count(CASE WHEN {filter} THEN 1 END)");
                if first.header {
                    num.push_str(&format!(" + CASE WHEN {} THEN 1 ELSE 0 END", header.join(" AND ")));
                }
                // Rows of the range below the last record are blank cells.
                if !first.source.all {
                    let length = self.length(first)? - first.header as u64;
                    num.push_str(&format!(" + CASE WHEN {} THEN greatest({length} - count(*), 0) ELSE 0 END", blank.join(" AND ")));
                }
                Ask { num: format!("CAST({num} AS DOUBLE)"), text: NO_TEXT.into(), error: NO_TEXT.into(), position: false, adds: true }
            }
            Some(_) => {
                let column = self.column(&first.source.table, &first.columns[0])?;
                let n = column.num();
                let error = match &column.error {
                    Some(e) => first_where(e, &format!("{e} IS NOT NULL AND {filter}")),
                    None => NO_TEXT.into(),
                };
                let over = |function: &str| format!("{function}(CASE WHEN {filter} THEN {n} END)");
                let total = Ask { num: format!("COALESCE({}, 0)", over("sum")), text: NO_TEXT.into(), error: error.clone(), position: false, adds: true };
                match name {
                    "SUMIFS" | "SUMIF" => total,
                    "MINIFS" | "MAXIFS" => Ask { num: format!("COALESCE({}, 0)", over(if name == "MINIFS" { "min" } else { "max" })), text: NO_TEXT.into(), error, position: false, adds: false },
                    // A sum and a count, which other formulas may ask for too.
                    _ => {
                        let count = Ask { num: over("count"), text: NO_TEXT.into(), error: NO_TEXT.into(), position: false, adds: true };
                        let (sum, count) = (self.get(&first.source, false, total)?, self.get(&first.source, false, count)?);
                        let (Some(sum), Some(count)) = (sum, count) else { return Ok(Some(self.pending(span))) };
                        let v = match (sum.error, sum.num.unwrap_or(0.0), count.num.unwrap_or(0.0)) {
                            (Some(e), ..) => CellValue::Error(e),
                            (None, _, 0.0) => CellValue::Error("#DIV/0!".into()),
                            (None, sum, count) => CellValue::Number(sum / count),
                        };
                        return Ok(Some(self.known(f, v, span)));
                    }
                }
            }
        };
        Ok(Some(match self.get(&first.source, false, ask)? {
            None => self.pending(span),
            Some(v) => self.known(f, value_of(&v, Ty::Number), span),
        }))
    }

    /// The value of a part that holds no Table reference any more, when it is a constant, an
    /// ordinary cell, or text joined from those.
    fn constant(&self, o: &Out) -> Step<Option<ExprKind>> {
        self.constant_expr(&o.expr)
    }

    fn constant_expr(&self, e: &Expr) -> Step<Option<ExprKind>> {
        Ok(match &e.kind {
            ExprKind::Number(_) | ExprKind::Text(_) | ExprKind::Bool(_) | ExprKind::Error(_) | ExprKind::Empty => Some(e.kind.clone()),
            ExprKind::Unary { op, expr } => match (op, self.constant_expr(expr)?) {
                (UnaryOp::Neg, Some(ExprKind::Number(n))) => Some(ExprKind::Number(-n)),
                (UnaryOp::Percent, Some(ExprKind::Number(n))) => Some(ExprKind::Number(n / 100.0)),
                (UnaryOp::Plus, v) => v,
                _ => None,
            },
            ExprKind::Cell { cell, .. } => match self.ordinary_cell(cell)? {
                None => None,
                Some(CellValue::Number(n)) => Some(ExprKind::Number(n)),
                Some(CellValue::Text(t)) => Some(ExprKind::Text(t)),
                Some(CellValue::Bool(b)) => Some(ExprKind::Bool(b)),
                Some(CellValue::Error(e)) => ErrorCode::parse(&e).map(ExprKind::Error),
                Some(_) => Some(ExprKind::Empty),
            },
            ExprKind::Binary { op: BinaryOp::Concat, left, right } => {
                let text = |k: ExprKind| match k {
                    ExprKind::Text(t) => Some(t),
                    ExprKind::Number(n) if n.fract() == 0.0 && n.abs() < 1e15 => Some(format!("{}", n as i64)),
                    ExprKind::Number(n) => Some(format!("{n}")),
                    ExprKind::Bool(b) => Some(if b { "TRUE".into() } else { "FALSE".into() }),
                    ExprKind::Empty => Some(String::new()),
                    _ => None,
                };
                match (self.constant_expr(left)?.and_then(text), self.constant_expr(right)?.and_then(text)) {
                    (Some(a), Some(b)) => Some(ExprKind::Text(a + &b)),
                    _ => None,
                }
            }
            // `">"&B2*50`. A long fraction is left to the sheet engine, which rounds it its own way.
            ExprKind::Binary { op: op @ (BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div), left, right } => {
                let number = |k: ExprKind| match k {
                    ExprKind::Number(n) => Some(n),
                    ExprKind::Empty => Some(0.0),
                    _ => None,
                };
                let (Some(a), Some(b)) = (self.constant_expr(left)?.and_then(number), self.constant_expr(right)?.and_then(number)) else { return Ok(None) };
                let n = match op {
                    BinaryOp::Add => a + b,
                    BinaryOp::Sub => a - b,
                    BinaryOp::Mul => a * b,
                    _ => a / b,
                };
                let short = format!("{n:.14e}").parse::<f64>().is_ok_and(|x| x == n);
                (n.is_finite() && short).then_some(ExprKind::Number(n))
            }
            _ => None,
        })
    }

    // -------------------------------------------------------------- lookups

    /// Exact lookups of a known value, and INDEX at a known row: one more value of the scan
    /// everything else shares. `None`: another plan has to do it.
    fn lookup(&self, f: &Formula, name: &str, args: &[Expr], span: Span) -> Step<Option<Out>> {
        let mut ranges: Vec<Option<TableRange>> = Vec::new();
        for a in args {
            ranges.push(match self.parts(a)?.map(|mut p| (p.len(), p.pop())) { Some((1, Some(Part::Table(t)))) => Some(t), _ => None });
        }
        let table = |i: usize| ranges.get(i).and_then(|r| r.clone());
        let known = |i: usize| -> Step<Option<ExprKind>> {
            match args.get(i) {
                None => Ok(Some(ExprKind::Empty)),
                Some(a) => self.constant(&self.reduce(f, a, &Around { function: Some(name.into()), hint: None })?),
            }
        };
        let number = |k: Option<ExprKind>, default: f64| match k { Some(ExprKind::Number(n)) => Some(n), Some(ExprKind::Bool(b)) => Some(b as u8 as f64), Some(ExprKind::Empty) => Some(default), _ => None };
        // (the rows, key column, returned column or the position, from the last, wildcards)
        let (keys, returned, last, wildcards) = match name {
            "INDEX" => {
                let Some(t) = table(0) else { return Ok(None) };
                let (Some(n), Some(c)) = (number(known(1)?, 0.0), number(known(2)?, 1.0)) else {
                    return Ok(self.collecting.get().then(|| self.pending(span)));
                };
                if n < 1.0 || c < 1.0 || (args.len() < 3 && t.columns.len() > 1) {
                    return Ok(None);
                }
                let (n, c) = (n as u64, c as usize);
                let Some(column) = t.columns.get(c - 1).cloned() else { return Ok(Some(self.known(f, CellValue::Error("#REF!".into()), span))) };
                if n > t.height.unwrap_or(if t.source.all { self.count(&t.source)? } else { MAX_ROWS as u64 }) {
                    return Ok(Some(self.known(f, CellValue::Error("#REF!".into()), span)));
                }
                if t.header && n == 1 {
                    return Ok(Some(self.point(f, CellValue::Text(column), span)));
                }
                let position = t.source.start + n - 1 - t.header as u64;
                return Ok(Some(match self.cell(&t.source.table, t.source.all, position, &column)? {
                    None => self.pending(span),
                    // Where only arithmetic is left, a number is a number: the cells beside it stay with the
                    // sheet engine, and a data table can try other values in them.
                    Some(v @ CellValue::Number(_)) if self.inline_index.get() => self.known(f, v, span),
                    Some(v) => self.point(f, v, span),
                }));
            }
            "XLOOKUP" => {
                let (Some(k), Some(r)) = (table(1), table(2)) else { return Ok(None) };
                let (Some(mode), Some(search)) = (number(known(4)?, 0.0), number(known(5)?, 1.0)) else { return Ok(None) };
                if k.columns.len() != 1 || r.columns.len() != 1 || k.source != r.source || mode != 0.0 || search.abs() != 1.0 {
                    return Ok(None);
                }
                (k, Some(r.columns[0].clone()), search < 0.0, false)
            }
            "VLOOKUP" => {
                let Some(t) = table(1) else { return Ok(None) };
                let (Some(c), Some(near)) = (number(known(2)?, 0.0), number(known(3)?, if args.len() < 4 { 1.0 } else { 0.0 })) else { return Ok(None) };
                if near != 0.0 {
                    return Ok(None);
                }
                if c < 1.0 || c as usize > t.columns.len() {
                    return Ok(Some(self.known(f, CellValue::Error(if c < 1.0 { "#VALUE!" } else { "#REF!" }.into()), span)));
                }
                let returned = t.columns[c as usize - 1].clone();
                (TableRange { columns: vec![t.columns[0].clone()], ..t }, Some(returned), false, true)
            }
            _ => {
                let Some(t) = table(1) else { return Ok(None) };
                let default = if name == "MATCH" { 1.0 } else { 0.0 };
                let (Some(mode), Some(search)) = (number(known(2)?, default), number(known(3)?, 1.0)) else { return Ok(None) };
                if t.columns.len() != 1 || mode != 0.0 || search.abs() != 1.0 {
                    return Ok(None);
                }
                (t, None, search < 0.0, name == "MATCH")
            }
        };
        let Some(wanted) = known(0)? else {
            return Ok(self.collecting.get().then(|| self.pending(span)));
        };
        if let ExprKind::Error(code) = wanted {
            return Ok(Some(self.known(f, CellValue::Error(code.code().into()), span)));
        }
        let source = &keys.source;
        let key = self.column(&source.table, &keys.columns[0])?;
        // The header is a cell of the range too: text equal to it is found there first.
        if keys.header && !last && matches!(&wanted, ExprKind::Text(t) if t.to_uppercase() == keys.columns[0].to_uppercase()) {
            let v = match &returned { Some(c) => CellValue::Text(c.clone()), None => CellValue::Number(1.0) };
            return Ok(Some(self.known(f, v, span)));
        }
        let Some(matched) = exact_match(&wanted, wildcards, &key.x, key.error.as_deref(), key.ty) else { return Ok(None) };
        let place = format!("CASE WHEN {matched} THEN s.{ORD} END");
        let missing = |none: String, error: String| format!("CASE WHEN {none} IS NULL THEN {} ELSE {error} END", lit(MISSING));
        let (ask, ty) = match &returned {
            Some(c) => {
                let column = self.column(&source.table, c)?;
                let cell = column.ask();
                // In one struct, so that a blank in the first matching row stays a blank. DuckDB
                // computes the three mentions of it once.
                let hit = format!("{}(struct_pack(n := {}, t := {}, e := {}), {place})", if last { "arg_max" } else { "arg_min" }, cell.num, cell.text, cell.error);
                (Ask { num: format!("({hit}).n"), text: format!("({hit}).t"), error: missing(hit.clone(), format!("({hit}).e")), position: false, adds: false }, column.ty)
            }
            None => {
                let at = format!("{}({place})", if last { "max" } else { "min" });
                (Ask { num: format!("CAST({at} AS DOUBLE)"), text: NO_TEXT.into(), error: missing(at, NO_TEXT.into()), position: true, adds: false }, Ty::Number)
            }
        };
        let Some(found) = self.get(source, true, ask)? else { return Ok(Some(self.pending(span))) };
        if found.error.as_deref() == Some(MISSING) {
            return Ok(Some(match args.get(3) {
                Some(a) if name == "XLOOKUP" && a.kind != ExprKind::Empty => self.reduce(f, a, &Around::default())?,
                _ => self.known(f, CellValue::Error("#N/A".into()), span),
            }));
        }
        let v = match (&returned, found.num) {
            (None, Some(position)) => CellValue::Number(position - source.start as f64 + 1.0 + keys.header as u8 as f64),
            _ => value_of(&found, ty),
        };
        Ok(Some(self.known(f, v, span)))
    }

    /// The call as one SQL query of its own, through the table-formula compiler: nearest and
    /// wildcard lookups, and criteria that are expressions. The inner error is what the
    /// compiler could not do; `None` when a range is not wholly inside one Table.
    fn by_sql(&self, f: &Formula, name: &str, args: &[Expr], span: Span) -> Step<std::result::Result<Option<Out>, String>> {
        if self.collecting.get() {
            return Ok(Ok(Some(self.pending(span))));
        }
        if self.shared_only.get() {
            return Ok(Ok(None));
        }
        self.scan()?;
        let relations = RouteRelations { router: self, sources: Default::default() };
        let mut bound = Vec::new();
        let mut header = false;
        let mut tables = 0;
        for a in args {
            bound.push(match self.parts(a)? {
                Some(parts) => match parts.as_slice() {
                    [Part::Table(t)] if t.height != Some(1) => {
                        header = t.header;
                        tables += 1;
                        let all = t.columns.len() == 1 && name != "VLOOKUP";
                        let table = relations.name(&t.source, if all { None } else { Some(&t.columns) });
                        let kind = if all { ExprKind::TableColumn { table, column: t.columns[0].clone() } } else { ExprKind::Table { table } };
                        Expr { kind, span: a.span }
                    }
                    [Part::Table(_)] => self.reduce(f, a, &Around::default())?.expr,
                    _ => return Ok(Ok(None)),
                },
                None => self.reduce(f, a, &Around { function: Some(name.into()), hint: None })?.expr,
            });
        }
        // INDEX past a header counts one row less, which only a known row number can.
        if tables == 0 || (name == "INDEX" && header) {
            return Ok(Ok(None));
        }
        let ast = Expr { kind: ExprKind::Call { name: name.to_string(), args: bound }, span };
        let compiled = match compile_ast(&ast, &[], &[], &relations, "_rf_c_") {
            Ok(c) => c,
            Err(e) => return Ok(Err(e.message)),
        };
        let v = match self.db.compiled_cell(compiled)? {
            CellValue::Number(n) if header && matches!(name, "MATCH" | "XMATCH") => CellValue::Number(n + 1.0),
            v => v,
        };
        Ok(Ok(Some(self.known(f, v, span))))
    }

    // -------------------------------------------------------------- values for the sheet engine

    fn block(&self, f: &Formula, parts: &[Part], e: &Expr, around: &Around) -> Step<Out> {
        if self.collecting.get() {
            return Ok(self.pending(e.span));
        }
        if self.shared_only.get() {
            return refuse("this formula works on the values of a range", e.span);
        }
        let mut width = 0u64;
        let mut asked = None;
        let mut present = 1;
        let mut name = String::new();
        for p in parts {
            match p {
                Part::Table(t) => {
                    width += t.columns.len() as u64;
                    asked = t.height;
                    present = present.max(self.count(&t.source)? + t.header as u64);
                    name = t.source.table.clone();
                }
                Part::Cells(r) => {
                    if f.at.is_some_and(|at| inside(at, r)) {
                        return refuse("this range contains the cell the formula is in, so the formula would read its own result", e.span);
                    }
                    width += (r.end_column - r.column + 1) as u64;
                    let used = self.db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).used_rows(&r.sheet) as u64;
                    present = present.max((used + 1).saturating_sub(r.row as u64));
                }
            }
        }
        // The whole range when it fits, so that ranges beside it keep the same size;
        // otherwise only down to the last filled row.
        let height = asked.filter(|h| h * width <= MAX_BLOCK_CELLS).unwrap_or_else(|| present.min(asked.unwrap_or(u64::MAX)));
        let cells = height * width;
        if f.cells.get() + cells > MAX_BLOCK_CELLS {
            // The limit is for all ranges of the formula: the number is what was compared with it.
            // The ranges after this one are not counted yet.
            let limit = grouped(MAX_BLOCK_CELLS);
            let would = match f.cells.get() {
                0 => format!("{} would read {} cells of {name} at once, more than the {limit} it can", around.function.as_deref().unwrap_or("this formula"), grouped(cells.max(1))),
                before => format!("this formula would read at least {} cells at once in its ranges, more than the {limit} it can", grouped(before + cells)),
            };
            let message = match &around.hint {
                Some(h) => format!("{would}: {h}"),
                None => format!("{would}. Use a shorter range, or a function that reads whole columns, such as SUMIFS, COUNTIFS, AVERAGEIFS or XLOOKUP."),
            };
            return Err(Stop::Refuse(Refusal { error: FormulaError { message, span: e.span }, large: true }));
        }
        f.cells.set(f.cells.get() + cells);
        let key = format!("{height}|{}", parts.iter().map(|p| match p {
            Part::Table(t) => format!("{}|{:?}|{}|{}", t.source.table, t.source, t.header, t.columns.join("\u{1}")),
            Part::Cells(r) => r.text(),
        }).collect::<Vec<_>>().join("|"));
        let made = self.made.borrow().get(&key).cloned();
        let block = match made {
            Some(b) => b,
            None => {
                let mut rows: Vec<Vec<CellValue>> = vec![Vec::with_capacity(width as usize); height as usize];
                for p in parts {
                    match p {
                        Part::Table(t) => self.fill_table(t, &mut rows)?,
                        Part::Cells(r) => {
                            let sheets = self.db.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
                            sheets.append_values(&r.sheet, r.row, r.column, r.end_column, &mut rows);
                        }
                    }
                }
                let Some(column) = self.place(&key, width as u32) else {
                    return refuse("too many formulas read ranges of Tables as values; use SUMIFS, COUNTIFS, AVERAGEIFS or XLOOKUP in some of them", e.span);
                };
                let b = Block { key: key.clone(), column, rows: Arc::new(rows) };
                self.made.borrow_mut().insert(key, b.clone());
                b
            }
        };
        let letters = crate::table_formula::column_letters;
        let text = format!("{BLOCK_SHEET}!${}$2:${}${}", letters(block.column), letters(block.column + width as u32 - 1), height + 1);
        f.blocks.borrow_mut().push(block);
        Ok(Out { expr: Expr { kind: ExprKind::Opaque, span: e.span }, text, value: None })
    }

    /// Free columns of the hidden sheet for a block, or those it has.
    fn place(&self, key: &str, width: u32) -> Option<u32> {
        let mut layout = self.layout.borrow_mut();
        if let Some((c, _)) = layout.iter().find(|(_, (k, w))| k == key && *w == width) {
            return Some(*c);
        }
        let mut at = 1;
        for (c, (_, w)) in layout.iter() {
            if at + width <= *c {
                break;
            }
            at = at.max(c + w);
        }
        if at + width > crate::sheets::MAX_COLUMNS {
            return None;
        }
        layout.insert(at, (key.to_string(), width));
        Some(at)
    }

    fn fill_table(&self, t: &TableRange, rows: &mut [Vec<CellValue>]) -> Step<()> {
        let mut columns = Vec::new();
        for c in &t.columns {
            columns.push(self.column(&t.source.table, c)?);
        }
        let mut at = 0;
        if t.header {
            if let Some(r) = rows.first_mut() {
                r.extend(t.columns.iter().map(|c| CellValue::Text(c.clone())));
            }
            at = 1;
        }
        let list: Vec<String> = columns.iter().map(|c| { let a = c.ask(); format!("{}, {}, {}", a.num, a.text, a.error) }).collect();
        let sql = format!("SELECT {} FROM ({}) s ORDER BY s.{ORD} LIMIT {}", list.join(", "), self.source_sql(&t.source, true)?, rows.len() - at.min(rows.len()));
        self.scan()?;
        let read = || -> Result<Vec<Vec<CellValue>>> {
            let mut stmt = self.db.conn.prepare(&sql)?;
            let mut found = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = found.next()? {
                out.push(columns.iter().enumerate().map(|(i, c)| Ok(value_of(&Found { num: r.get(i * 3)?, text: r.get(i * 3 + 1)?, error: r.get(i * 3 + 2)? }, c.ty))).collect::<Result<_>>()?);
            }
            Ok(out)
        };
        let mut found = read()?.into_iter();
        for r in rows.iter_mut().skip(at) {
            match found.next() {
                Some(values) => r.extend(values),
                None => r.extend(columns.iter().map(|_| CellValue::Blank)),
            }
        }
        Ok(())
    }

    // -------------------------------------------------------------- reading tables

    fn info(&self, table: &str) -> Result<Rc<Info>> {
        if let Some(i) = self.infos.borrow().get(table) {
            return Ok(i.clone());
        }
        let (base, reads) = self.db.table_relation(table)?;
        let described = self.db.describe(&base)?;
        let errors = described.iter().filter_map(|c| c.name.strip_prefix(ERROR_PREFIX).map(|n| (n.to_string(), c.name.clone()))).collect();
        let columns = described.into_iter().filter(|c| !crate::reads::is_internal(&c.name)).map(|c| (c.name, c.sql_type)).collect();
        let all = storage::data_revisions(self.db.conn)?;
        // Revision 0 is a table this very change is writing: nothing about it may be kept.
        let revisions = reads.iter().map(|r| all.iter().find(|(t, _)| t.eq_ignore_ascii_case(r)).map(|(_, v)| (r.clone(), *v)).filter(|(_, v)| *v > 0)).collect();
        let info = Rc::new(Info { base, columns, errors, reads, revisions });
        self.infos.borrow_mut().insert(table.to_string(), info.clone());
        Ok(info)
    }

    fn column(&self, table: &str, name: &str) -> Result<ColumnSql> {
        let info = self.info(table)?;
        let (_, sql_type) = info.columns.iter().find(|(c, _)| c == name).ok_or_else(|| anyhow!("table {table:?} has no column named {name:?}"))?;
        let x = format!("s.{}", ident(name));
        let error = info.errors.get(name).map(|e| format!("s.{}", ident(e)));
        let (x, ty) = as_cell(&x, sql_type);
        Ok(ColumnSql { x, error, ty })
    }

    /// The sort order, the filters and the rows of a source's view, decided once: keys name the
    /// rows that are read, so both must go by the same.
    fn view(&self, s: &Source) -> Result<Rc<ViewSql>> {
        let key = (s.table.clone(), s.all);
        if let Some(v) = self.views.borrow().get(&key) {
            return Ok(v.clone());
        }
        let v = Rc::new(self.read_view(s)?);
        self.views.borrow_mut().insert(key, v.clone());
        Ok(v)
    }

    fn read_view(&self, s: &Source) -> Result<ViewSql> {
        let Some(t) = self.places.tables.iter().find(|t| t.table == s.table && !s.all && !t.view.is_identity()) else {
            return Ok(ViewSql { order: vec![], filters: vec![], rows: Default::default(), shown: None });
        };
        let columns = self.db.columns(&s.table)?;
        let mut filters = Vec::new();
        for (f, day_first) in t.view.filters.iter().zip(&t.days_first) {
            let c = columns.iter().find(|c| c.name == f.column).ok_or_else(|| anyhow!("unknown column {:?}", f.column))?;
            filters.push(condition_sql(c, f, *day_first)?);
        }
        let order = t.view.sort.iter().map(|k| format!("{} {} NULLS LAST", ident(&k.column), if k.desc { "DESC" } else { "ASC" })).collect();
        let mut digest = serde_json::to_string(&(&t.view.sort, &t.view.filters, &t.days_first))?;
        let grid = self.shown_order(t)?;
        let other = grid.as_ref().filter(|(.., same)| !same).map(|(p, ..)| p.name.clone());
        if let Some(name) = &other {
            digest.push_str(&format!("|{name}"));
        }
        let rows = Rows { digest, sort: t.view.sort.clone(), filters: t.view.filters.clone(), days_first: t.days_first.clone(), shown: other };
        Ok(ViewSql { order, filters, rows: Arc::new(rows), shown: grid.map(|(p, n, _)| (p, n)) })
    }

    /// The Table's shown order as already built for the grid, when it is current and this
    /// connection can see it: its rows, how many, and whether they are the ones the filters
    /// and sort give now.
    fn shown_order(&self, t: &PlacedTable) -> Result<Option<(Arc<Scratch>, u64, bool)>> {
        let entry = self.db.shared.table_view(&t.table);
        let Some(m) = entry.try_slot().and_then(|m| m.clone()) else { return Ok(None) };
        let gen = storage::table_meta(self.db.conn, &t.table)?.gen;
        match &m.perm {
            Some(p) if m.gen == gen && m.spec == t.view && m.days_first == t.days_first && self.db.scratch_visible(p)? => {
                self.db.keep.borrow_mut().push(p.clone());
                // Revision 0 is a table this very change is writing.
                let now = storage::data_revisions(self.db.conn)?.get(&t.table).copied().filter(|r| *r > 0);
                let same = now == Some(m.rows_at.load(Ordering::SeqCst)) || self.still.borrow().as_ref().is_some_and(|s| s.holds(&m));
                Ok(Some((p.clone(), m.row_count, same)))
            }
            _ => Ok(None),
        }
    }

    /// The rows of a source with `_rf_ord` in row order. With `positions`, `_rf_ord` of a
    /// sorted or filtered Table is the position itself (from 0).
    fn source_sql(&self, s: &Source, positions: bool) -> Result<String> {
        let base = &self.info(&s.table)?.base;
        let view = self.view(s)?;
        let (order, filters) = (&view.order, &view.filters);
        let bounded = s.start > 0 || s.end.is_some();
        if order.is_empty() && filters.is_empty() {
            let total = self.db.count_rows(&s.table)?;
            if s.start == 0 && s.end.is_none_or(|e| e >= total) {
                return Ok(base.clone());
            }
            let condition = self.db.index(&s.table)?.range_condition(self.db.conn, &s.table, s.start, s.end.unwrap_or(total))?;
            return Ok(format!("SELECT * FROM ({base}) WHERE {condition}"));
        }
        let bounds = |c: &str| match s.end {
            Some(e) => format!("{c} >= {} AND {c} < {e}", s.start),
            None => format!("{c} >= {}", s.start),
        };
        if let Some((p, _)) = &view.shown {
            return Ok(format!("SELECT b.* EXCLUDE ({ORD}), p._rf_pos AS {ORD} FROM ({base}) b JOIN {} p USING ({ID}) WHERE {}", p.qualified(), bounds("p._rf_pos")));
        }
        let kept = if filters.is_empty() { base.clone() } else { format!("SELECT * FROM ({base}) WHERE {}", filters.join(" AND ")) };
        if !positions && !bounded {
            return Ok(kept);
        }
        let keys: Vec<String> = order.iter().cloned().chain([format!("b.{ORD}")]).collect();
        Ok(format!("SELECT * FROM (SELECT b.* EXCLUDE ({ORD}), row_number() OVER (ORDER BY {}) - 1 AS {ORD} FROM ({kept}) b) WHERE {}", keys.join(", "), bounds(ORD)))
    }

    /// Records in a source.
    fn count(&self, s: &Source) -> Result<u64> {
        if let Some(n) = self.counts.borrow().get(s) {
            return Ok(*n);
        }
        let view = self.view(s)?;
        let filters = &view.filters;
        let total = if filters.is_empty() {
            self.db.count_rows(&s.table)?
        } else if let Some((_, n)) = &view.shown {
            *n
        } else {
            self.scan()?;
            let base = &self.info(&s.table)?.base;
            let n: i64 = self.db.conn.query_row(&format!("SELECT count(*) FROM ({base}) WHERE {}", filters.join(" AND ")), [], |r| r.get(0))?;
            n as u64
        };
        let n = total.min(s.end.unwrap_or(total)).saturating_sub(s.start);
        self.counts.borrow_mut().insert(s.clone(), n);
        Ok(n)
    }

    /// Rows a range covers, the header included; whole columns end where ordinary cells do.
    fn length(&self, t: &TableRange) -> Result<u64> {
        Ok(match t.height {
            Some(h) => h,
            None if t.source.all => self.count(&t.source)?,
            None => (MAX_ROWS as u64).max(self.count(&t.source)? + 1),
        })
    }

    fn cache_key(&self, s: &Source, rest: &str) -> Result<String> {
        let known = self.generations.borrow().get(&s.table).cloned();
        let gen = match known {
            Some(g) => g,
            None => {
                let g = storage::table_meta(self.db.conn, &s.table)?.gen.to_string();
                self.generations.borrow_mut().insert(s.table.clone(), g.clone());
                g
            }
        };
        Ok(format!("{s:?}|{gen}|{}|{rest}", self.view(s)?.rows.digest))
    }

    fn ask_key(&self, s: &Source, positions: bool, ask: &Ask) -> Result<String> {
        self.cache_key(s, &format!("{positions}|{}|{}|{}", ask.num, ask.text, ask.error))
    }

    fn cached(&self, table: &str, key: &str) -> Result<Option<Found>> {
        let info = self.info(table)?;
        let Some(revisions) = &info.revisions else { return Ok(None) };
        Ok(self.db.shared.routed.lock().unwrap_or_else(|e| e.into_inner()).get(key, revisions))
    }

    fn keep(&self, s: &Source, key: String, found: Found, what: What) -> Result<()> {
        if let Some(revisions) = self.info(&s.table)?.revisions.clone() {
            let rows = self.view(s)?.rows.clone();
            self.db.shared.routed.lock().unwrap_or_else(|e| e.into_inner()).put(key.clone(), Kept { revisions, peak: found.num.unwrap_or(0.0).abs(), low: 0.0, found: found.clone(), what, rows });
        }
        self.memo.borrow_mut().insert(key, found);
        Ok(())
    }

    /// One value of a source; `None` while collecting, when it is not known yet. A
    /// position asked for with `positions` comes back counted from 0.
    fn get(&self, s: &Source, positions: bool, ask: Ask) -> Result<Option<Found>> {
        // The stored order needs no numbering, so everything can share one scan.
        let positions = positions && !self.view(s)?.rows.digest.is_empty();
        let key = self.ask_key(s, positions, &ask)?;
        let have = match self.memo.borrow().get(&key).cloned() { Some(f) => Some(f), None => self.cached(&s.table, &key)? };
        let found = match have {
            Some(f) => f,
            None if self.collecting.get() => {
                self.asked.borrow_mut().entry((s.clone(), positions)).or_default().insert(ask);
                return Ok(None);
            }
            None => {
                self.read(s, positions, std::slice::from_ref(&ask))?;
                self.memo.borrow().get(&key).cloned().unwrap_or_default()
            }
        };
        Ok(Some(found))
    }

    /// Read several values of one source in one statement.
    fn read(&self, s: &Source, positions: bool, asks: &[Ask]) -> Result<()> {
        self.scan()?;
        let list: Vec<String> = asks.iter().map(|a| format!("CAST({} AS DOUBLE), CAST({} AS VARCHAR), CAST({} AS VARCHAR)", a.num, a.text, a.error)).collect();
        let sql = format!("SELECT {} FROM ({}) s", list.join(", "), self.source_sql(s, positions)?);
        let mut found: Vec<Found> = self.db.conn.query_row(&sql, [], |r| {
            (0..asks.len()).map(|i| Ok(Found { num: r.get(i * 3)?, text: r.get(i * 3 + 1)?, error: r.get(i * 3 + 2)? })).collect()
        })?;
        let view = self.view(s)?;
        let (order, filters) = (&view.order, &view.filters);
        for (a, f) in asks.iter().zip(&mut found) {
            // In a Table shown in its stored order `_rf_ord` is a key, not a position.
            if order.is_empty() && filters.is_empty() && a.position {
                if let Some(ord) = f.num {
                    let before: i64 = self.db.conn.query_row(&format!("SELECT count(*) FROM main.{} WHERE {ORD} < {}", ident(&s.table), ord as i64), [], |r| r.get(0))?;
                    f.num = Some(before as f64);
                }
            }
            let key = self.ask_key(s, positions, a)?;
            self.keep(s, key, f.clone(), What::Ask(s.clone(), a.clone()))?;
        }
        Ok(())
    }

    /// The cell at a position; `None` while collecting. Past the last record it is blank.
    fn cell(&self, table: &str, all: bool, position: u64, column: &str) -> Result<Option<CellValue>> {
        let ty = self.column(table, column)?.ty;
        let s = Source { table: table.to_string(), all, start: 0, end: None };
        let key = self.cache_key(&s, &format!("{position}|{column}"))?;
        let have = match self.memo.borrow().get(&key).cloned() { Some(f) => Some(f), None => self.cached(table, &key)? };
        if let Some(f) = have {
            return Ok(Some(value_of(&f, ty)));
        }
        if self.collecting.get() {
            self.points.borrow_mut().entry((table.to_string(), all)).or_default().insert((position, column.to_string()));
            return Ok(None);
        }
        self.read_cells(&s, &[(position, column.to_string())])?;
        Ok(Some(value_of(&self.memo.borrow().get(&key).cloned().unwrap_or_default(), ty)))
    }

    /// Read single cells of a source in one statement.
    fn read_cells(&self, s: &Source, cells: &[(u64, String)]) -> Result<()> {
        let positions: BTreeSet<u64> = cells.iter().map(|(p, _)| *p).collect();
        let columns: Vec<String> = cells.iter().map(|(_, c)| c.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let view = self.view(s)?;
        let (order, filters) = (&view.order, &view.filters);
        if !(order.is_empty() && filters.is_empty()) {
            self.scan()?;
        }
        let list = |v: &[String]| v.join(", ");
        let source = if order.is_empty() && filters.is_empty() {
            let (total, index) = (self.db.count_rows(&s.table)?, self.db.index(&s.table)?);
            let mut pairs = Vec::new();
            for p in positions.iter().filter(|p| **p < total) {
                pairs.push((index.ord_at(self.db.conn, &s.table, *p)?, *p));
            }
            (!pairs.is_empty()).then(|| Ok::<_, anyhow::Error>(format!(
                "SELECT b.* EXCLUDE ({ORD}), v.p AS {ORD} FROM (SELECT * FROM ({}) WHERE {ORD} IN ({})) b JOIN (VALUES {}) v(o, p) ON b.{ORD} = v.o",
                self.info(&s.table)?.base,
                list(&pairs.iter().map(|(o, _)| o.to_string()).collect::<Vec<_>>()),
                list(&pairs.iter().map(|(o, p)| format!("({o}::BIGINT, {p}::BIGINT)")).collect::<Vec<_>>()),
            ))).transpose()?
        } else {
            let (low, high) = (*positions.first().unwrap_or(&0), *positions.last().unwrap_or(&0));
            let near = Source { start: low, end: Some(high + 1), ..s.clone() };
            let wanted = list(&positions.iter().map(u64::to_string).collect::<Vec<_>>());
            Some(format!("SELECT * FROM ({}) WHERE {ORD} IN ({wanted})", self.source_sql(&near, true)?))
        };
        let mut found: HashMap<(u64, String), Found> = HashMap::new();
        if let Some(source) = source {
            let mut asks = Vec::new();
            for c in &columns {
                let a = self.column(&s.table, c)?.ask();
                asks.push(format!("{}, {}, {}", a.num, a.text, a.error));
            }
            let mut stmt = self.db.conn.prepare(&format!("SELECT s.{ORD}::BIGINT, {} FROM ({source}) s", list(&asks)))?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let position = r.get::<_, i64>(0)? as u64;
                for (i, c) in columns.iter().enumerate() {
                    found.insert((position, c.clone()), Found { num: r.get(1 + i * 3)?, text: r.get(2 + i * 3)?, error: r.get(3 + i * 3)? });
                }
            }
        }
        for (p, c) in cells {
            let key = self.cache_key(s, &format!("{p}|{c}"))?;
            self.keep(s, key, found.get(&(*p, c.clone())).cloned().unwrap_or_default(), What::Cell(s.clone(), c.clone()))?;
        }
        Ok(())
    }

    /// Read everything [`Router::collect`] noted: one statement for each Table range, one
    /// for each Table's single cells.
    /// Returns whether there was anything to read: nested parts may need another round.
    pub(crate) fn flush(&self) -> Result<bool> {
        let mut any = false;
        for ((s, positions), asks) in std::mem::take(&mut *self.asked.borrow_mut()) {
            // The sum and the count of the same values side by side: computed once.
            let mut asks: Vec<Ask> = asks.into_iter().collect();
            asks.sort_by(|a, b| {
                let values = |a: &Ask| a.num.find("CASE WHEN").unwrap_or(0);
                a.num[values(a)..].trim_end_matches(", 0)").cmp(b.num[values(b)..].trim_end_matches(", 0)"))
            });
            for some in asks.chunks(MAX_ASKED) {
                any = true;
                self.read(&s, positions, some)?;
            }
        }
        for ((table, all), cells) in std::mem::take(&mut *self.points.borrow_mut()) {
            let s = Source { table, all, start: 0, end: None };
            for some in cells.into_iter().collect::<Vec<_>>().chunks(1000) {
                any = true;
                self.read_cells(&s, some)?;
            }
        }
        Ok(any)
    }
}

/// Table ranges as relations for the table-formula compiler, under made-up names.
struct RouteRelations<'r, 'a, 'b> {
    router: &'r Router<'a, 'b>,
    sources: RefCell<Vec<(Source, Option<Vec<String>>)>>,
}

impl RouteRelations<'_, '_, '_> {
    fn name(&self, s: &Source, columns: Option<&Vec<String>>) -> String {
        let mut sources = self.sources.borrow_mut();
        let wanted = (s.clone(), columns.cloned());
        let i = sources.iter().position(|x| *x == wanted).unwrap_or_else(|| {
            sources.push(wanted);
            sources.len() - 1
        });
        format!("\u{1}{i}")
    }
}

impl Relations for RouteRelations<'_, '_, '_> {
    fn relation(&self, table: &str) -> std::result::Result<Option<Relation>, String> {
        let build = || -> Result<Option<Relation>> {
            let Some((s, wanted)) = table.strip_prefix('\u{1}').and_then(|i| i.parse::<usize>().ok()).and_then(|i| self.sources.borrow().get(i).cloned()) else { return Ok(None) };
            let info = self.router.info(&s.table)?;
            let names = wanted.unwrap_or_else(|| info.columns.iter().map(|(c, _)| c.clone()).collect());
            let (mut list, mut columns, mut errors) = (vec![format!("s.{ORD}")], Vec::new(), Vec::new());
            for name in names {
                let c = self.router.column(&s.table, &name)?;
                list.push(format!("{} AS {}", c.x, ident(&name)));
                if let Some(e) = c.error {
                    let hidden = format!("{ERROR_PREFIX}{name}");
                    list.push(format!("{e} AS {}", ident(&hidden)));
                    errors.push((name.clone(), hidden));
                }
                columns.push((name, c.ty.sql_type().to_string()));
            }
            Ok(Some(Relation { sql: format!("SELECT {} FROM ({}) s", list.join(", "), self.router.source_sql(&s, true)?), columns, errors, reads: info.reads.clone() }))
        };
        build().map_err(|e| e.to_string())
    }

    fn cell(&self, cell: &CellRef) -> std::result::Result<Option<CellValue>, String> {
        self.router.ordinary_cell(cell).map_err(|e| e.to_string())
    }
}

/// Whether a formula's result may be more than one cell, so that it needs room to spill.
pub(crate) fn may_spill(formula: &str) -> bool {
    fn many(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Range(r) => r.row != r.end_row || r.column != r.end_column,
            ExprKind::TableColumn { .. } | ExprKind::Columns { .. } => true,
            ExprKind::Unary { expr, .. } => many(expr),
            ExprKind::Binary { left, right, .. } => many(left) || many(right),
            ExprKind::Call { name, args } => match name.as_str() {
                "FILTER" | "SORT" | "SORTBY" | "UNIQUE" | "TAKE" | "DROP" | "TRANSPOSE" | "VSTACK" | "HSTACK" | "CHOOSECOLS" | "CHOOSEROWS" | "EXPAND" | "TOCOL" | "TOROW" | "WRAPROWS" | "WRAPCOLS" | "MAP" | "SCAN"
                | "BYROW" | "BYCOL" | "MMULT" | "FREQUENCY" => true,
                // These work on each value of a range given where one value is expected.
                "IF" | "IFERROR" | "ROUND" | "ABS" | "LEN" | "LEFT" | "RIGHT" | "MID" | "UPPER" | "LOWER" | "TRIM" | "YEAR" | "MONTH" | "DAY" | "INT" | "MOD" | "VALUE" | "TEXT" => args.iter().any(many),
                _ => false,
            },
            _ => false,
        }
    }
    parse_cell(formula, None).is_ok_and(|e| many(&e))
}

/// A column as the sheet would hold it: its SQL and type. Times become date serials with a
/// fraction; types without a cell form become text.
fn as_cell(x: &str, sql_type: &str) -> (String, Ty) {
    if let Some(ty) = column_type(sql_type) {
        return (x.to_string(), ty);
    }
    if sql_type.to_ascii_uppercase().starts_with("TIMESTAMP") {
        return (format!("(epoch({x}) / 86400.0 + 25569)"), Ty::Number);
    }
    (format!("CAST({x} AS VARCHAR)"), Ty::Text)
}

/// Whether no value of a column adds a fraction to a total.
fn holds_whole(sql_type: &str) -> bool {
    match column_type(sql_type) {
        Some(Ty::Number) => sql_type.to_ascii_uppercase().contains("INT"),
        Some(_) => true,
        None => false,
    }
}

/// Whether a cell counts as filled. Empty text shows nothing in the grid, so by address it
/// is blank; a structured reference counts it, as table formulas do.
fn filled(c: &ColumnSql, all: bool) -> String {
    let x = &c.x;
    let own = if c.ty == Ty::Text && !all { format!("({x} IS NOT NULL AND {x} <> '')") } else { format!("{x} IS NOT NULL") };
    match &c.error { Some(e) => format!("({own} OR {e} IS NOT NULL)"), None => own }
}

fn inside(at: &CellRef, r: &RangeRef) -> bool {
    at.sheet.to_lowercase() == r.sheet.to_lowercase() && (r.row..=r.end_row).contains(&at.row) && (r.column..=r.end_column).contains(&at.column)
}

/// Numbers, texts, ordinary cells, operators and the plainest functions: what the sheet
/// engine and SQL surely agree on.
fn arithmetic(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Number(_) | ExprKind::Text(_) | ExprKind::Bool(_) | ExprKind::Error(_) | ExprKind::Cell { .. } => true,
        ExprKind::Call { name, args } => matches!(name.as_str(), "ROUND" | "ROUNDUP" | "ROUNDDOWN" | "ABS" | "INT" | "IF" | "IFERROR" | "AND" | "OR" | "NOT") && args.iter().all(arithmetic),
        ExprKind::Unary { expr, .. } => arithmetic(expr),
        ExprKind::Binary { left, right, .. } => arithmetic(left) && arithmetic(right),
        _ => false,
    }
}

/// Whether a formula has something that the sheet engine and SQL do not do alike: a power that is too large, a
/// very large or small number as text, and OR and AND with an error after the deciding value.
fn differs_by_engine(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Binary { op, left, right } => matches!(op, BinaryOp::Pow | BinaryOp::Concat) || differs_by_engine(left) || differs_by_engine(right),
        ExprKind::Unary { expr, .. } => differs_by_engine(expr),
        ExprKind::Call { name, args } => matches!(name.as_str(), "OR" | "AND") || args.iter().any(differs_by_engine),
        _ => false,
    }
}

fn contains_opaque(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Opaque => true,
        ExprKind::Unary { expr, .. } => contains_opaque(expr),
        ExprKind::Binary { left, right, .. } => contains_opaque(left) || contains_opaque(right),
        ExprKind::Call { args, .. } => args.iter().any(contains_opaque),
        _ => false,
    }
}

/// A number as part of a formula: the shortest text that reads back as the same number.
fn number_literal(n: f64) -> String {
    let text = if n != 0.0 && !(1e-6..1e15).contains(&n.abs()) { format!("{n:E}") } else { format!("{n}") };
    if n < 0.0 { format!("({text})") } else { text }
}

fn hash_value(v: &CellValue, h: &mut DefaultHasher) {
    match v {
        CellValue::Number(n) => (1, n.to_bits()).hash(h),
        CellValue::Text(t) => (2, t).hash(h),
        CellValue::Bool(b) => (3, b).hash(h),
        CellValue::Error(e) => (4, e).hash(h),
        _ => 0.hash(h),
    }
}

/// `1234567` as `1,234,567`.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_follow_their_tracker() {
        const FORMULA: &str = "=SUM(Goods[x],Plan!$A$3:A5)+SUM('a+b'!C1:C4)";
        const LAST: &str = "ROWS('a+b'!$C$1:$C$4)";
        let now = |tracker: &str| -> Option<Vec<String>> {
            let now = tracked(FORMULA, tracker)?;
            Some(now.into_iter().map(|r| r.map_or_else(|| "gone".into(), |r| r.text())).collect())
        };
        assert_eq!(tracker(FORMULA).unwrap(), format!("=ROWS(Plan!$A$3:$A$5)+{LAST}"));
        assert_eq!(now(&format!("=ROWS(Plan!$A$4:$A$6)+{LAST}")).unwrap(), ["Plan!$A$4:A6", "'a+b'!C1:C4"]);
        // All of it was deleted, or one edge. The other one does not say where the range is then.
        for lost in ["ROWS(#REF!)", "ROWS(#REF!:$A$3)", "ROWS(Plan!$A$3:#REF!)"] {
            assert_eq!(now(&format!("={lost}+{LAST}")).unwrap(), ["gone", "'a+b'!C1:C4"], "{lost}");
        }
        // The tracker of another formula.
        assert_eq!(now("=ROWS(Plan!$A$4:$A$6)"), None);
        assert_eq!(now(""), None);
    }
}
