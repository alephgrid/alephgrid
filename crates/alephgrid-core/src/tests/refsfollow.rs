//! Formulas and names follow their cells when rows and columns come and go (#453, #454, #455).
//!
//! What reads some cells reads the same cells after the change, wherever they stand by then. A range loses the
//! rows that are deleted and keeps the others. Undo brings back the text and the result of everything. What is
//! right stands in [`CHANGES`] and [`MOVES`], and was worked out by hand. Each case is played in the rows of one
//! sheet, and on its side in the columns of another.
use super::*;
use crate::sheets::column_name;
use crate::{CellArea, CellShift, CellSpot, Combine, DataTable, SubtotalPlan};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::time::Instant;

// ---- What is right ----

/// The sheets with the numbers. The first holds 1, 2, 4, 8 and 16 in B1:B5, and the second the same on its side, in
/// A2:E2. So each sum says which of them it adds up.
pub(super) const SIDES: [&str; 2] = ["Down", "Across 2"];
pub(super) const NEW_NAME: &str = "New name";

/// What the formulas read, and what they make of it. `{}` is the address.
const READS: [(&str, &str); 8] = [
    ("a cell", "{}"),
    ("a range", "SUM({})"),
    ("a block", "COUNT({})"),
    ("whole rows", "SUM({})"),
    ("a whole column", "SUM({})"),
    ("a range of one cell", "SUM({})"),
    ("two columns", "SUM({})"),
    ("two ranges", "SUM({})"),
];

/// For each of [`READS`] the address, and what the formula shows.
pub(super) type Reads = [(&'static str, &'static str); 8];

pub(super) const GONE: (&str, &str) = ("#REF!", "#REF!");

pub(super) const START: Reads = [("B3", "4"), ("B2:B4", "14"), ("A1:C9", "5"), ("2:4", "14"), ("B:B", "31"), ("B2:B2", "2"), ("B2:C4", "14"), ("B1:B2,B4:B5", "27")];

/// What somebody does to a sheet with numbers. Rows count from 1, and are columns in the sheet on its side.
#[derive(Clone, Copy)]
pub(super) enum Do {
    /// Rows put in before this one, so many, or deleted from this one on.
    Rows(u32, i64),
    Columns(u32, i64),
    Rename,
    /// Cells are cut, and pasted from this cell on.
    Cut(&'static str, &'static str),
    /// A cell is put in here, or taken out, and the cells below move.
    CellIn(&'static str),
    CellOut(&'static str),
}
use Do::*;

pub(super) const CHANGES: &[(Do, Reads)] = &[
    // Deleted: the first row of the range, its last, one in the middle.
    (Rows(2, -1), [("B2", "4"), ("B2:B3", "12"), ("A1:C8", "4"), ("2:3", "12"), ("B:B", "29"), GONE, ("B2:C3", "12"), ("B1:B1,B3:B4", "25")]),
    (Rows(4, -1), [("B3", "4"), ("B2:B3", "6"), ("A1:C8", "4"), ("2:3", "6"), ("B:B", "23"), ("B2:B2", "2"), ("B2:C3", "6"), ("B1:B2,B4:B4", "19")]),
    (Rows(3, -1), [GONE, ("B2:B3", "10"), ("A1:C8", "4"), ("2:3", "10"), ("B:B", "27"), ("B2:B2", "2"), ("B2:C3", "10"), ("B1:B2,B3:B4", "27")]),
    // Above the range, and below it.
    (Rows(1, -1), [("B2", "4"), ("B1:B3", "14"), ("A1:C8", "4"), ("1:3", "14"), ("B:B", "30"), ("B1:B1", "2"), ("B1:C3", "14"), ("B1:B1,B3:B4", "26")]),
    (Rows(5, -1), [("B3", "4"), ("B2:B4", "14"), ("A1:C8", "4"), ("2:4", "14"), ("B:B", "15"), ("B2:B2", "2"), ("B2:C4", "14"), ("B1:B2,B4:B4", "11")]),
    // Across its first row, across its last; all but one; exactly all of it, and more than that.
    (Rows(1, -2), [("B1", "4"), ("B1:B2", "12"), ("A1:C7", "3"), ("1:2", "12"), ("B:B", "28"), GONE, ("B1:C2", "12"), ("#REF!,B2:B3", "#REF!")]),
    (Rows(4, -3), [("B3", "4"), ("B2:B3", "6"), ("A1:C6", "3"), ("2:3", "6"), ("B:B", "7"), ("B2:B2", "2"), ("B2:C3", "6"), ("B1:B2,#REF!", "#REF!")]),
    (Rows(2, -2), [GONE, ("B2:B2", "8"), ("A1:C7", "3"), ("2:2", "8"), ("B:B", "25"), GONE, ("B2:C2", "8"), ("B1:B1,B2:B3", "25")]),
    (Rows(2, -3), [GONE, GONE, ("A1:C6", "2"), GONE, ("B:B", "17"), GONE, GONE, ("B1:B1,B2:B2", "17")]),
    (Rows(1, -6), [GONE, GONE, ("A1:C3", "0"), GONE, ("B:B", "0"), GONE, GONE, ("#REF!,#REF!", "#REF!")]),
    // Put in: above, before the first row of the range, inside it, below it.
    (Rows(1, 2), [("B5", "4"), ("B4:B6", "14"), ("A3:C11", "5"), ("4:6", "14"), ("B:B", "31"), ("B4:B4", "2"), ("B4:C6", "14"), ("B3:B4,B6:B7", "27")]),
    (Rows(2, 1), [("B4", "4"), ("B3:B5", "14"), ("A1:C10", "5"), ("3:5", "14"), ("B:B", "31"), ("B3:B3", "2"), ("B3:C5", "14"), ("B1:B3,B5:B6", "27")]),
    (Rows(3, 1), [("B4", "4"), ("B2:B5", "14"), ("A1:C10", "5"), ("2:5", "14"), ("B:B", "31"), ("B2:B2", "2"), ("B2:C5", "14"), ("B1:B2,B5:B6", "27")]),
    (Rows(5, 1), [("B3", "4"), ("B2:B4", "14"), ("A1:C10", "5"), ("2:4", "14"), ("B:B", "31"), ("B2:B2", "2"), ("B2:C4", "14"), ("B1:B2,B4:B6", "27")]),
    // The column before the numbers is put in, is deleted; their own goes.
    (Columns(1, 1), [("C3", "4"), ("C2:C4", "14"), ("B1:D9", "5"), ("2:4", "14"), ("C:C", "31"), ("C2:C2", "2"), ("C2:D4", "14"), ("C1:C2,C4:C5", "27")]),
    (Columns(1, -1), [("A3", "4"), ("A2:A4", "14"), ("A1:B9", "5"), ("2:4", "14"), ("A:A", "31"), ("A2:A2", "2"), ("A2:B4", "14"), ("A1:A2,A4:A5", "27")]),
    (Columns(2, -1), [GONE, GONE, ("A1:B9", "0"), ("2:4", "0"), GONE, GONE, ("B2:B4", "0"), ("#REF!,#REF!", "#REF!")]),
];

/// What follows already, and has to stay as it is. What reads more than the cells that move stays where it is.
pub(super) const MOVES: &[(Do, Reads)] = &[
    (Rename, START),
    (Cut("B1:B5", "D3"), [("D5", "4"), ("D4:D6", "14"), ("A1:C9", "0"), ("2:4", "3"), ("B:B", "0"), ("D4:D4", "2"), ("B2:C4", "0"), ("D3:D4,D6:D7", "27")]),
    (CellIn("B2"), [("B4", "4"), ("B3:B5", "14"), ("A1:C9", "5"), ("2:4", "6"), ("B:B", "31"), ("B3:B3", "2"), ("B2:C4", "6"), ("B1:B3,B5:B6", "27")]),
    (CellOut("B2"), [("B2", "4"), ("B2:B3", "12"), ("A1:C9", "4"), ("2:4", "28"), ("B:B", "29"), GONE, ("B2:C4", "28"), ("B1:B1,B3:B4", "25")]),
];

impl Do {
    pub(super) fn told(self, side: usize) -> String {
        let lines = |rows: bool, first: u32, count: i64| {
            let line = if rows { format!("row {first}") } else { format!("column {}", column_name(first - 1)) };
            format!("{} {} at {line}", count.abs(), if count > 0 { "put in" } else { "deleted" })
        };
        match self {
            Rows(first, count) => lines(side == 0, first, count),
            Columns(first, count) => lines(side == 1, first, count),
            Rename => "the sheet renamed".into(),
            Cut(..) => "the numbers cut and pasted elsewhere".into(),
            CellIn(_) => "a cell put in".into(),
            CellOut(_) => "a cell taken out".into(),
        }
    }

    pub(super) fn run(self, wb: &mut Workbook, side: usize) -> anyhow::Result<()> {
        let sheet = FRONT + 1 + side as u32;
        let (into, out) = if side == 0 { (CellShift::Down, CellShift::Up) } else { (CellShift::Right, CellShift::Left) };
        match self {
            Rows(first, count) => lines(wb, sheet, side == 0, first, count),
            Columns(first, count) => lines(wb, sheet, side == 1, first, count),
            Rename => wb.with_sheets(|s| s.rename(sheet, NEW_NAME)),
            Cut(from, to) => cut(wb, sheet, &on_side(side, from), &on_side(side, to)),
            CellIn(cell) => wb.shift_sheet_cells(sheet, area(&on_side(side, cell)), into),
            CellOut(cell) => wb.shift_sheet_cells(sheet, area(&on_side(side, cell)), out),
        }
    }

    /// What the sheet is called afterwards.
    pub(super) fn name(self, side: usize) -> &'static str {
        if matches!(self, Rename) { NEW_NAME } else { SIDES[side] }
    }
}

// ---- Addresses ----

/// The letters and the digits of an address. `B:B` and `2:4` have only one of them.
fn parts(corner: &str) -> (&str, &str) {
    corner.split_at(corner.bytes().take_while(u8::is_ascii_uppercase).count())
}

/// `B3` as row and column, counted from 0.
pub(super) fn at(cell: &str) -> (u32, u32) {
    let (letters, digits) = parts(cell);
    (digits.parse::<u32>().unwrap() - 1, letters.bytes().fold(0, |c, b| c * 26 + (b - b'A') as u32 + 1) - 1)
}

/// `A1:B3`, or one cell.
pub(super) fn area(cells: &str) -> CellArea {
    let (first, last) = cells.split_once(':').unwrap_or((cells, cells));
    let ((row, column), (bottom, right)) = (at(first), at(last));
    CellArea { row, column, rows: bottom - row + 1, columns: right - column + 1 }
}

/// Each of several ranges, and each corner of a range, by itself.
fn each_corner(cells: &str, corner: impl Fn(usize, &str) -> String) -> String {
    let range = |range: &str| match range {
        "#REF!" => range.to_string(),
        _ => range.split(':').enumerate().map(|(i, c)| corner(i, c)).collect::<Vec<_>>().join(":"),
    };
    cells.split(',').map(range).collect::<Vec<_>>().join(",")
}

/// The same cells in the sheet on its side, where rows are columns: `B2:C4` is `B2:D3` there.
pub(super) fn on_side(side: usize, cells: &str) -> String {
    if side == 0 {
        return cells.to_string();
    }
    each_corner(cells, |_, corner| {
        let (letters, digits) = parts(corner);
        let column = digits.parse().map_or(String::new(), |row: u32| column_name(row - 1));
        let row = if letters.is_empty() { String::new() } else { (at(&format!("{letters}1")).1 + 1).to_string() };
        column + &row
    })
}

/// Which parts of an address have a `$`: column and row of the first corner, and of the last.
pub(super) type Signs = [(bool, bool); 2];
pub(super) const FREE: Signs = [(false, false); 2];
const FIXED: Signs = [(true, true); 2];
const HALF: Signs = [(false, true), (true, false)];

/// Addresses as a formula writes them. Without a sheet: the formula stands on the same one.
pub(super) fn written(cells: &str, sheet: &str, signs: Signs) -> String {
    let home = if sheet.is_empty() { String::new() } else if sheet.contains(' ') { format!("'{sheet}'!") } else { format!("{sheet}!") };
    let sign = |fixed: bool, part: &str| if fixed && !part.is_empty() { format!("${part}") } else { part.to_string() };
    each_corner(cells, |i, corner| {
        let (letters, digits) = parts(corner);
        format!("{}{}{}", if i == 0 { home.as_str() } else { "" }, sign(signs[i].0, letters), sign(signs[i].1, digits))
    })
}

// ---- What a workbook says ----

/// The text of a cell, and what it shows.
pub(super) type Says = (String, String);
pub(super) type Said = BTreeMap<String, Says>;

struct Seen {
    /// Every filled cell by its place.
    all: Said,
    /// The formulas under test by their labels: each stands to the right of one, and both move together.
    tested: Said,
}

/// Everything that is filled.
fn all(wb: &mut Workbook) -> Said {
    seen(wb).all
}

/// Names and calculated columns are in both parts.
fn seen(wb: &mut Workbook) -> Seen {
    settle(wb);
    let (mut all, mut tested) = (Said::new(), Said::new());
    let mut both: Vec<(String, Says)> = Vec::new();
    {
        let sheets = wb.sheets();
        for sheet in sheets.list() {
            let block = sheets.fetch(sheet.index, 0, 64, 24).unwrap();
            for (row, cells) in (0u32..).zip(&block.rows) {
                let mut label: Option<String> = None;
                for (column, cell) in (0u32..).zip(cells).filter_map(|(column, cell)| Some((column, cell.as_ref()?))) {
                    let waits = if block.stale.contains(&(row, column)) { ", marked as waiting" } else { "" };
                    let says = (cell.2.clone().unwrap_or_else(|| cell.0.clone()), format!("{}{waits}", cell.0));
                    if let Some(label) = label.take() {
                        tested.insert(label, says.clone());
                    }
                    label = cell.0.strip_suffix(':').map(String::from);
                    all.insert(format!("{}!{}{}", sheet.name, column_name(column), row + 1), says);
                }
            }
        }
        for name in sheets.names() {
            let home = name.scope.map_or(String::new(), |index| format!(" of sheet {index}"));
            both.push((format!("the name {}{home}", name.name), (name.refers_to, String::new())));
        }
    }
    for table in wb.list_tables().unwrap().into_iter().map(|t| t.name) {
        let order = wb.sheet_table(&table).unwrap().unwrap().columns;
        let block = wb.fetch(wb.shared.table_view(&table).id, 0, 100).unwrap();
        for (name, formula) in wb.columns(&table).unwrap().into_iter().filter_map(|c| Some((c.name, c.formula?))) {
            let column = order.iter().position(|c| *c == name).unwrap();
            let shown = |(row, cells): (usize, &Vec<Value>)| match block.errors.iter().find(|e| e.row as usize == row && e.column as usize == column) {
                Some(error) => error.code.clone(),
                None => cells[column].as_f64().map_or_else(|| cells[column].to_string(), |n| n.to_string()),
            };
            both.push((format!("{table}[{name}]"), (formula, block.rows.iter().enumerate().map(shown).collect::<Vec<_>>().join(", "))));
        }
    }
    all.extend(both.iter().cloned());
    tested.extend(both);
    Seen { all, tested }
}

pub(super) fn exactly(right: &Says, now: &Says) -> bool {
    right == now
}

/// Any error will do where the cells are gone, and `#REF!` may name the sheet that held them.
pub(super) fn as_good(right: &Says, now: &Says) -> bool {
    let text = ["Down", "'Across 2'", "goods"].iter().fold(now.0.clone(), |text, home| text.replace(&format!("{home}!#REF!"), "#REF!"));
    let errors = right.1.starts_with('#') && now.1.starts_with('#');
    // A result without a formula, as in a data table, is its own text.
    (text == right.0 || errors && right.0 == right.1 && now.0 == now.1) && (now.1 == right.1 || errors)
}

/// What is not as it should be.
pub(super) fn differ(right: &Said, now: &Said, same: fn(&Says, &Says) -> bool) -> Vec<String> {
    let told = |says: Option<&Says>| match says {
        None => "nothing".to_string(),
        Some((text, shows)) if text == shows || shows.is_empty() => text.clone(),
        Some((text, shows)) => format!("{text} that shows {shows}"),
    };
    let names: BTreeSet<&String> = right.keys().chain(now.keys()).collect();
    let wrong = names.into_iter().filter(|name| match (right.get(*name), now.get(*name)) {
        (Some(right), Some(now)) => !same(right, now),
        _ => true,
    });
    wrong.map(|name| format!("{name}: {}, and not {}", told(now.get(name)), told(right.get(name)))).collect()
}

/// Fails with the first of them.
pub(super) fn none(wrong: &[String]) {
    assert!(wrong.is_empty(), "{} wrong, the first of them:\n{}", wrong.len(), wrong[..wrong.len().min(60)].join("\n"));
}

// ---- What people do ----

pub(super) const FRONT: u32 = 0;

/// Type into cells of a sheet, in one step.
pub(super) fn put<T: AsRef<str>>(wb: &mut Workbook, sheet: u32, cells: &[(T, T)]) -> anyhow::Result<()> {
    let inputs: Vec<SheetInput> = cells.iter().map(|(cell, text)| sheet_input(at(cell.as_ref()).0, at(cell.as_ref()).1, text.as_ref())).collect();
    wb.set_sheet_cells(sheet, &inputs)
}

/// Rows, or columns, put in before the one numbered `first`, or deleted from it on.
pub(super) fn lines(wb: &mut Workbook, sheet: u32, rows: bool, first: u32, count: i64) -> anyhow::Result<()> {
    let many = count.unsigned_abs() as u32;
    match (rows, count > 0) {
        (true, true) => wb.with_sheets(|s| s.insert_rows(sheet, first - 1, many)),
        (true, false) => wb.with_sheets(|s| s.delete_rows(sheet, first - 1, many)),
        (false, _) => wb.change_sheet_columns(sheet, first - 1, count),
    }
}

fn cut(wb: &mut Workbook, sheet: u32, from: &str, to: &str) -> anyhow::Result<()> {
    wb.with_sheets(|s| s.move_cells(sheet, area(from), sheet, at(to)).map(|_| ()))
}

/// Work out what waits, as the server's task does.
pub(super) fn settle(wb: &mut Workbook) {
    for _ in 0..10 {
        let Some(results) = wb.reader().unwrap().waiting_results().unwrap() else { return };
        wb.store_results(results).unwrap();
    }
    panic!("something still waits");
}

/// Undo or Redo of a step, or of the next one of this person.
pub(super) fn flip(wb: &mut Workbook, who: &str, step: Option<u64>, redo: bool) -> anyhow::Result<Option<StepOutcome>> {
    wb.acting_as(who, |wb| wb.undo_step(step, redo))
}

/// Ana undoes her last step and redoes it, then both with the workbook opened again before each, and undoes it at
/// last. Tells what is not as it was before the step, or after it. `look` says what the workbook holds.
pub(super) fn back_and_forth(t: &mut TempWb, what: &str, (before, after): (&Said, &Said), look: impl Fn(&mut Workbook) -> Said) -> Vec<String> {
    let mut wrong = Vec::new();
    for (when, redo, opens) in [("undone", false, false), ("redone", true, false), ("undone, opened again", false, true), ("redone, opened again", true, true), ("undone at last", false, false)] {
        if opens {
            let was = look(&mut t.wb);
            t.reopen();
            wrong.extend(differ(&was, &look(&mut t.wb), exactly).iter().map(|d| format!("{what}, before it is {when}: {d}")));
        }
        let done = flip(&mut t.wb, "ana", None, redo);
        if !matches!(done, Ok(Some(_))) {
            wrong.push(format!("{what}, and not {when}: {done:?}"));
            break;
        }
        let right = if redo { after } else { before };
        wrong.extend(differ(right, &look(&mut t.wb), exactly).iter().map(|d| format!("{what}, {when}: {d}")));
    }
    wrong
}

// ---- The workbooks of the cases ----

#[derive(Clone, Copy, PartialEq)]
enum Stands {
    Front,
    /// On the sheet with the numbers that it reads, clear of what is put in, deleted and moved.
    Beside,
    /// A calculated column of the Table `goods`.
    InTable,
}

/// A formula under test.
struct Reader {
    label: String,
    stands: Stands,
    /// The sheet that it reads, of [`SIDES`], and which of [`READS`].
    side: usize,
    what: usize,
    /// Its text. `{}` is the address; a formula that goes by a name has none.
    text: String,
    signs: Signs,
}

impl Reader {
    /// What it says when the cells of its sheet are read like this.
    fn says(&self, reads: &Reads, sheet: &str) -> Says {
        let (cells, shows) = reads[self.what];
        let home = if self.stands == Stands::Beside { "" } else { sheet };
        (self.text.replace("{}", &written(&on_side(self.side, cells), home, self.signs)), shows.to_string())
    }
}

/// A name under test, of the workbook or of the sheet that it points into.
struct Named {
    name: String,
    own: bool,
    side: usize,
    what: usize,
}

struct Book {
    file: Vec<u8>,
    readers: Vec<Reader>,
    names: Vec<Named>,
}

/// What went wrong right after a change, and with Undo, Redo or the workbook opened again.
#[derive(Default)]
struct Wrong {
    after: Vec<String>,
    back: Vec<String>,
}

/// The file of a workbook that nobody uses any more.
fn file_of(mut t: TempWb) -> Vec<u8> {
    settle(&mut t.wb);
    // Once it is closed, all of it is in the file.
    t.wb = Workbook::open_in_memory().unwrap();
    std::fs::read(t.path()).unwrap()
}

/// A workbook of its own with this file.
fn opened(file: &[u8]) -> TempWb {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wb.duckdb");
    std::fs::write(&path, file).unwrap();
    TempWb { wb: Workbook::open(&path).unwrap(), dir }
}

/// `Front`, which is empty, and the two sheets with the numbers.
pub(super) fn numbers() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| ["Front", SIDES[0], SIDES[1]].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    for side in [0, 1] {
        let cells: Vec<(String, String)> = (1..=5u32).map(|row| (on_side(side, &format!("B{row}")), (1 << (row - 1)).to_string())).collect();
        put(&mut t.wb, FRONT + 1 + side as u32, &cells).unwrap();
    }
    t
}

impl Book {
    fn of(mut t: TempWb, names: Vec<Named>, readers: Vec<Reader>) -> Book {
        for n in &names {
            let refers_to = format!("={}", written(&on_side(n.side, START[n.what].0), SIDES[n.side], FIXED));
            t.wb.with_sheets(|s| s.define_name(&n.name, n.own.then_some(FRONT + 1 + n.side as u32), &refers_to)).unwrap();
        }
        let mut cells: [Vec<(String, String)>; 3] = Default::default();
        for r in &readers {
            let text = r.says(&START, SIDES[r.side]).0;
            let (sheet, label, formula, first) = match (r.stands, r.side) {
                (Stands::InTable, _) => {
                    let name = r.label.strip_prefix("goods[").and_then(|n| n.strip_suffix(']')).unwrap();
                    t.wb.add_formula_column_as("goods", name, &text, FormulaLanguage::Sheet).unwrap();
                    continue;
                }
                (Stands::Front, _) => (0, 'A', 'B', 1),
                (Stands::Beside, 0) => (1, 'E', 'F', 12),
                (Stands::Beside, _) => (2, 'M', 'N', 5),
            };
            let row = first + cells[sheet].len() / 2;
            cells[sheet].extend([(format!("{label}{row}"), format!("{}:", r.label)), (format!("{formula}{row}"), text)]);
        }
        for (sheet, cells) in (0..).zip(&cells) {
            put(&mut t.wb, sheet, cells).unwrap();
        }
        Book { file: file_of(t), readers, names }
    }

    /// What all of it says when the numbers of one sheet are read like this, and those of the other as at the start.
    fn right(&self, side: usize, reads: &Reads, sheet: &str) -> Said {
        let of = |which: usize| if which == side { (reads, sheet) } else { (&START, SIDES[which]) };
        let readers = self.readers.iter().map(|r| (r.label.clone(), r.says(of(r.side).0, of(r.side).1)));
        let names = self.names.iter().map(|n| {
            let (reads, sheet) = of(n.side);
            let home = if n.own { format!(" of sheet {}", FRONT + 1 + n.side as u32) } else { String::new() };
            (format!("the name {}{home}", n.name), (format!("={}", written(&on_side(n.side, reads[n.what].0), sheet, FIXED)), String::new()))
        });
        readers.chain(names).collect()
    }

    /// Ana makes each change and goes back and forth. The next one is made in the same workbook if it is as it was.
    fn play(&self, cases: &[(Do, Reads)]) -> Wrong {
        let sides = std::thread::scope(|all| [0, 1].map(|side| all.spawn(move || self.play_on(side, cases))).map(|run| run.join().unwrap()));
        let [mut first, second] = sides;
        first.after.extend(second.after);
        first.back.extend(second.back);
        first
    }

    fn play_on(&self, side: usize, cases: &[(Do, Reads)]) -> Wrong {
        let mut wrong = Wrong::default();
        let mut t = opened(&self.file);
        let start = seen(&mut t.wb);
        none(&differ(&self.right(side, &START, SIDES[side]), &start.tested, exactly));
        for (change, reads) in cases {
            let what = format!("{}, {}", SIDES[side], change.told(side));
            if let Err(e) = t.wb.acting_as("ana", |wb| change.run(wb, side)) {
                wrong.after.push(format!("{what}: refused: {e:#}"));
                t = opened(&self.file);
                continue;
            }
            let after = seen(&mut t.wb);
            let right = self.right(side, reads, change.name(side));
            wrong.after.extend(differ(&right, &after.tested, as_good).iter().map(|d| format!("{what}: {d}")));
            let back = back_and_forth(&mut t, &what, (&start.all, &after.all), all);
            if !back.is_empty() {
                wrong.back.extend(back);
                t = opened(&self.file);
            }
        }
        wrong
    }
}

/// Every way of writing an address, for everything in [`READS`], on another sheet and on that of the cells.
fn with_formulas() -> Book {
    let mut readers = Vec::new();
    for (side, sheet) in SIDES.iter().enumerate() {
        for (what, (kind, formula)) in READS.iter().enumerate() {
            for (signs, how) in [(FREE, ""), (FIXED, " with all signs"), (HALF, " with half the signs")] {
                for (stands, place) in [(Stands::Front, "from Front"), (Stands::Beside, "beside it")] {
                    readers.push(Reader { label: format!("{kind} of {sheet}{how}, {place}"), stands, side, what, text: format!("={formula}"), signs });
                }
            }
        }
    }
    Book::of(numbers(), vec![], readers)
}

/// What the names of the cells are called, after the name of their side: all of [`READS`] but the two ranges.
const CALLED: [&str; 7] = ["cell", "range", "block", "rows_2_4", "column", "one", "two_columns"];

/// Names of the workbook, used on `Front`, and the same ones of the sheet with the cells, used on that.
fn with_names() -> Book {
    let (mut names, mut readers) = (Vec::new(), Vec::new());
    for (side, sheet) in SIDES.iter().enumerate() {
        for (what, called) in CALLED.iter().enumerate() {
            for (stands, place) in [(Stands::Front, "from Front"), (Stands::Beside, "beside it")] {
                let name = format!("{}_{called}", ["down", "across"][side]);
                let text = format!("={}", READS[what].1.replace("{}", &name));
                readers.push(Reader { label: format!("{} of {sheet} by name, {place}", READS[what].0), stands, side, what, text, signs: FREE });
                names.push(Named { name, own: stands == Stands::Beside, side, what });
            }
        }
    }
    Book::of(numbers(), names, readers)
}

/// Formulas over the Table `goods`, which holds one record with a 1, that read the same cells by address and by name,
/// and two calculated columns of it.
fn with_table() -> Book {
    let mut t = numbers();
    t.wb.create_table_from_query("goods", "SELECT 1::INTEGER AS n").unwrap();
    let (mut names, mut readers) = (Vec::new(), Vec::new());
    for (side, sheet) in SIDES.iter().enumerate() {
        for (what, (kind, formula)) in READS.iter().enumerate() {
            for (signs, how, stands, place) in [(FIXED, " with all signs", Stands::Front, "from Front"), (HALF, " with half the signs", Stands::Front, "from Front"), (FREE, "", Stands::Beside, "beside it")] {
                readers.push(Reader { label: format!("{kind} of {sheet}{how} and a Table, {place}"), stands, side, what, text: format!("=SUM(goods[n])*0+{formula}"), signs });
            }
        }
        for (what, called) in CALLED.iter().enumerate().take(2) {
            let name = format!("{}_{called}", ["down", "across"][side]);
            let text = format!("=SUM(goods[n])*0+{}", READS[what].1.replace("{}", &name));
            readers.push(Reader { label: format!("{} of {sheet} by name and a Table, from Front", READS[what].0), stands: Stands::Front, side, what, text, signs: FREE });
            names.push(Named { name, own: false, side, what });
        }
        readers.push(Reader { label: format!("goods[{}]", ["x", "y"][side]), stands: Stands::InTable, side, what: 0, text: "=[@n]*{}".into(), signs: FIXED });
    }
    Book::of(t, names, readers)
}

// ---- The cases ----

/// The answers in the tables are right themselves: each formula, as it should read after the change, is typed after
/// the change, and shows what the table says.
#[test]
fn a_formula_typed_after_the_change_shows_the_answer_of_the_table() {
    let mut t = numbers();
    let mut wrong = Vec::new();
    for side in [0, 1] {
        for (change, reads) in CHANGES.iter().chain(MOVES) {
            change.run(&mut t.wb, side).unwrap();
            let there: Vec<(usize, String, &str)> = reads.iter().enumerate().filter(|(_, (cells, _))| !cells.contains("#REF!"))
                .map(|(what, (cells, shows))| (what, format!("={}", READS[what].1.replace("{}", &written(&on_side(side, cells), change.name(side), FREE))), *shows)).collect();
            put(&mut t.wb, FRONT, &there.iter().map(|(what, text, _)| (format!("A{}", what + 1), text.clone())).collect::<Vec<_>>()).unwrap();
            for (what, text, shows) in there {
                let shown = cell_text(&t.wb, FRONT, what as u32, 0).unwrap_or_default();
                if shown != shows {
                    wrong.push(format!("{}, {}: {text} shows {shown}, and the table says {shows}", SIDES[side], change.told(side)));
                }
            }
            for _ in 0..2 {
                t.wb.undo_step(None, false).unwrap().unwrap();
            }
        }
    }
    none(&wrong);
}

static FORMULAS: OnceLock<Wrong> = OnceLock::new();
static NAMES: OnceLock<Wrong> = OnceLock::new();
static OVER_TABLES: OnceLock<Wrong> = OnceLock::new();

/// #454: a range gets shorter when rows or columns at its edge are deleted, and is `#REF!` when all of them are.
#[test]
fn a_range_loses_the_deleted_rows_and_no_others() {
    none(&FORMULAS.get_or_init(|| with_formulas().play(CHANGES)).after);
}

/// #455: after Undo every formula has its text and its result again, and after Redo those after the change.
#[test]
fn undo_brings_back_what_formulas_read() {
    none(&FORMULAS.get_or_init(|| with_formulas().play(CHANGES)).back);
}

/// #453: a name moves, grows and gets shorter as the address in a formula does.
#[test]
fn a_name_follows_its_cells() {
    none(&NAMES.get_or_init(|| with_names().play(CHANGES)).after);
}

#[test]
fn undo_brings_back_what_names_stand_for() {
    none(&NAMES.get_or_init(|| with_names().play(CHANGES)).back);
}

/// The same for formulas over Tables, and for calculated columns.
#[test]
fn formulas_over_tables_follow_their_cells() {
    none(&OVER_TABLES.get_or_init(|| with_table().play(CHANGES)).after);
}

#[test]
fn undo_brings_back_what_formulas_over_tables_read() {
    none(&OVER_TABLES.get_or_init(|| with_table().play(CHANGES)).back);
}

/// A renamed sheet, cells that are cut and pasted, and cells put in or taken out while those below move.
#[test]
fn what_follows_other_moves_stays_as_it_is() {
    // What formulas over Tables read of cells that are taken out is not decided here.
    let wrong = [with_formulas().play(MOVES), with_names().play(MOVES), with_table().play(&MOVES[..MOVES.len() - 1])];
    none(&wrong.into_iter().flat_map(|w| [w.after, w.back].concat()).collect::<Vec<_>>());
}

// ---- Names, where the program itself moves cells ----

/// Subtotals put rows in and take them out, and a Table that gets a column moves the cells beside it.
#[test]
fn a_name_follows_cells_that_the_program_moves() {
    const SALES: u32 = 1;
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| ["Front", "Sales"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    put(&mut t.wb, SALES, &[("A1", "City"), ("B1", "Sales"), ("A2", "Lima"), ("B2", "1"), ("A3", "Lima"), ("B3", "2"), ("A4", "Oslo"), ("B4", "4"), ("A5", "Oslo"), ("B5", "8"), ("B8", "16")]).unwrap();
    t.wb.create_table_from_query("goods", "SELECT 1::INTEGER AS n").unwrap();
    put(&mut t.wb, 2, &[("B1", "32")]).unwrap();
    for (name, refers_to) in [("below", "=Sales!$B$8"), ("amounts", "=Sales!$B$2:$B$5"), ("beside", "=goods!$B$1")] {
        t.wb.with_sheets(|s| s.define_name(name, None, refers_to)).unwrap();
    }
    // By address and by name.
    put(&mut t.wb, FRONT, &[("A1", "=Sales!$B$8"), ("B1", "=below"), ("A2", "=MAX(Sales!$B$2:$B$5)"), ("B2", "=MAX(amounts)"), ("A3", "=goods!$B$1"), ("B3", "=beside")]).unwrap();
    let plan = SubtotalPlan { area: area("A1:B5"), header: true, by: 0, columns: vec![1], combine: Combine::Sum, sort: false, replace: false };
    let now = |wb: &mut Workbook| {
        let all = all(wb);
        let name = |name: &str| all[&format!("the name {name}")].0.clone();
        let shows = |cell: &str| all[&format!("Front!{cell}")].1.clone();
        let text = |cell: &str| all[&format!("Front!{cell}")].0.clone();
        ([text("A1"), text("A2"), text("A3")], [name("below"), name("amounts"), name("beside")], [shows("B1"), shows("B2"), shows("B3")], [shows("A1"), shows("A2"), shows("A3")])
    };
    let mut wrong = Vec::new();
    let mut check = |t: &mut TempWb, when: &str, right: [&str; 3]| {
        let (by_address, names, shows, by_address_shows) = now(&mut t.wb);
        let addresses = [format!("={}", right[0]), format!("=MAX({})", right[1]), format!("={}", right[2])];
        assert_eq!(by_address, addresses, "{when}: the formulas that go by the address");
        if names != right.map(|r| format!("={r}")) {
            wrong.push(format!("{when}: the names stand for {names:?}, and not {right:?}"));
        }
        if shows != by_address_shows {
            wrong.push(format!("{when}: by name it is {shows:?}, and by address {by_address_shows:?}"));
        }
    };
    let start = ["Sales!$B$8", "Sales!$B$2:$B$5", "goods!$B$1"];
    check(&mut t, "at the start", start);
    // A total after Lima, one after Oslo, and the grand total: the first stands inside the amounts.
    t.wb.acting_as("ana", |wb| wb.add_subtotals(SALES, &plan)).unwrap();
    check(&mut t, "with subtotals", ["Sales!$B$11", "Sales!$B$2:$B$6", "goods!$B$1"]);
    t.wb.acting_as("ana", |wb| wb.remove_subtotals(SALES, &area("A1:B8"))).unwrap();
    check(&mut t, "with the subtotals taken off", start);
    t.wb.acting_as("ana", |wb| wb.add_column("goods", "more", "INTEGER")).unwrap();
    check(&mut t, "with another column in the Table", ["Sales!$B$8", "Sales!$B$2:$B$5", "goods!$C$1"]);
    for (when, right) in [("the column undone", start), ("the taking off undone", ["Sales!$B$11", "Sales!$B$2:$B$6", "goods!$B$1"]), ("the subtotals undone", start)] {
        flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
        check(&mut t, when, right);
    }
    none(&wrong);
}

/// The sheet of the Table `goods`, whose records 1, 2 and 4 stand in A2:A4, with ordinary cells beside it.
fn beside_a_table() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Front").map(|_| ())).unwrap();
    t.wb.create_table_from_query("goods", "SELECT (1 << i)::INTEGER AS n FROM range(3) r(i)").unwrap();
    put(&mut t.wb, 1, &[("C1", "beside"), ("C2", "the Table")]).unwrap();
    t.wb.with_sheets(|s| s.define_name("records", None, "=goods!$A$2:$A$3")).unwrap();
    put(&mut t.wb, FRONT, &[("A1", "=SUM(records)"), ("B1", "=SUM(goods!$A$2:$A$3)")]).unwrap();
    t
}

/// What is done on the sheet of the Table, and where its first two records stand then. Its records keep their rows:
/// only the ordinary cells beside it move.
const BESIDE_A_TABLE: &[(&str, bool, u32, i64, &str)] = &[
    ("a row put in", true, 1, 1, "goods!$A$2:$A$3"),
    ("a row deleted", true, 1, -1, "goods!$A$2:$A$3"),
    ("a column put in before the Table", false, 1, 1, "goods!$B$2:$B$3"),
];

fn reads_the_same_records(cell: &str, says: fn(&Said) -> Says, right: fn(&str) -> String) {
    let mut wrong = Vec::new();
    for (what, rows, first, count, cells) in BESIDE_A_TABLE {
        let mut t = beside_a_table();
        let before = all(&mut t.wb);
        assert_eq!(before[cell].1, "3");
        t.wb.acting_as("ana", |wb| lines(wb, 1, *rows, *first, *count)).unwrap();
        let after = all(&mut t.wb);
        let (text, shows) = says(&after);
        if (text.as_str(), shows.as_str()) != (right(cells).as_str(), "3") {
            wrong.push(format!("{what}: {text} that shows {shows}, and not {} that shows 3", right(cells)));
        }
        wrong.extend(back_and_forth(&mut t, what, (&before, &after), all));
    }
    none(&wrong);
}

/// It has to move with the Table, and not with the ordinary rows beside it.
#[test]
fn a_name_for_records_of_a_table_stays_with_them() {
    reads_the_same_records("Front!A1", |all| (all["the name records"].0.clone(), all["Front!A1"].1.clone()), |cells| format!("={cells}"));
}

/// A formula with the address does the same. When it moved with the rows beside the Table, it read one record less and
/// the next one more, without a mark.
#[test]
fn a_formula_that_reads_records_by_address_stays_with_them() {
    reads_the_same_records("Front!B1", |all| all["Front!B1"].clone(), |cells| format!("=SUM({cells})"));
}

// ---- Undo ----

const DOWN: u32 = 1;
const SPARE: u32 = 2;
const NOTES: u32 = 3;
const GOODS: u32 = 4;

type Does = fn(&mut Workbook) -> anyhow::Result<()>;

/// A range that gets shorter, and stays so when its row comes back, shows a wrong sum without any mark: that is worse
/// than `#REF!`. What a deletion takes from a range and what Undo gives back belong together.
#[test]
fn a_range_that_got_shorter_is_whole_again_after_undo() {
    let formulas = [("A1", "=SUM(Down!B2:B4)"), ("A2", "=SUM(amounts)"), ("A3", "=SUM(goods[n])*0+SUM(Down!B2:B4)")];
    let mut wrong = Vec::new();
    // Its first row, and its last one.
    for (row, sum) in [(2, "12"), (4, "6")] {
        let mut t = numbers();
        t.wb.create_table_from_query("goods", "SELECT 1::INTEGER AS n").unwrap();
        t.wb.with_sheets(|s| s.define_name("amounts", None, "=Down!$B$2:$B$4")).unwrap();
        put(&mut t.wb, FRONT, &formulas).unwrap();
        let say = |sum: &str, last: &str| -> Said { formulas.iter().map(|(cell, text)| (format!("Front!{cell}"), (text.replace("B4", last), sum.to_string()))).collect() };
        let now = |wb: &mut Workbook| -> Said { all(wb).into_iter().filter(|(place, _)| place.starts_with("Front!")).collect() };
        let start = all(&mut t.wb);
        none(&differ(&say("14", "B4"), &now(&mut t.wb), exactly));
        t.wb.acting_as("ana", |wb| lines(wb, DOWN, true, row, -1)).unwrap();
        wrong.extend(differ(&say(sum, "B3"), &now(&mut t.wb), exactly).iter().map(|d| format!("row {row} deleted: {d}")));
        flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
        wrong.extend(differ(&start, &all(&mut t.wb), exactly).iter().map(|d| format!("row {row} deleted and undone: {d}")));
    }
    none(&wrong);
}

/// A formula over a Table reads a range, and loses all of it or its first row. Then the sheet gets another name, something
/// is typed over the formula and undone, or the Table changes. It was worked out again at each of these, from the cells
/// that stood at the old address by then, and showed a number with no mark. It says `#REF!`, or has the range that is left.
#[test]
fn a_formula_over_a_table_shows_no_other_cells_after_it_lost_some() {
    let after: [(&str, Does, bool); 3] = [
        ("Down gets another name", |wb| wb.with_sheets(|s| s.rename(DOWN, "P2")), false),
        ("something typed over it, and undone", |wb| {
            wb.acting_as("ben", |wb| put(wb, FRONT, &[("A1", "x")]))?;
            flip(wb, "ben", None, false).map(|_| ())
        }, false),
        ("the Table changes", |wb| {
            let view = wb.open_view(spec("goods"))?;
            wb.edit(view.view_id, &[CellEdit { row: 0, column: "x".into(), value: Some("11".into()), record: None, base: None }]).map(|_| ())
        }, true),
    ];
    let mut wrong = Vec::new();
    for (what, does, more) in after {
        for (gone, rows, count, left, sum) in [("column B", false, -1, "#REF!", None), ("rows 2 and 3", true, -2, "#REF!", None), ("row 2", true, -1, "B2:B2", Some(90))] {
            let mut t = TempWb::new();
            t.wb.with_sheets(|s| ["Front", "Down"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
            t.wb.create_table_from_query("goods", "SELECT range AS id, range * 10 AS x FROM range(1, 4)").unwrap();
            let numbers: Vec<(String, String)> = (1..=5u32).flat_map(|row| [("A", 1), ("B", 10), ("C", 100)].map(|(column, by)| (format!("{column}{row}"), (row * by).to_string()))).collect();
            put(&mut t.wb, DOWN, &numbers).unwrap();
            put(&mut t.wb, FRONT, &[("A1", "=SUM(goods[x],Down!B2:B3)")]).unwrap();
            assert_eq!(all(&mut t.wb)["Front!A1"].1, "110");
            t.wb.acting_as("ana", |wb| lines(wb, DOWN, rows, 2, count)).unwrap();
            t.reopen();
            for when in [false, true] {
                if when {
                    does(&mut t.wb).unwrap();
                }
                let (text, shows) = all(&mut t.wb)["Front!A1"].clone();
                let right = sum.map_or("#REF!".to_string(), |sum: i32| (sum + (more && when) as i32).to_string());
                if shows != right || !text.contains(left) {
                    wrong.push(format!("{gone} deleted{}: {text} that shows {shows}, and not {left} that shows {right}", if when { format!(", and then {what}") } else { String::new() }));
                }
            }
        }
    }
    none(&wrong);
}

/// The smallest case: one formula, and the cell that it reads is deleted with its row, its column, or alone. Undo brings
/// back the text as well, and the formula follows what is typed into the cell then.
#[test]
fn a_single_cell_is_read_again_after_undo() {
    let changes: [(&str, Does); 4] = [
        ("its row deleted", |wb| lines(wb, DOWN, true, 1, -1)),
        ("its row and two more deleted", |wb| lines(wb, DOWN, true, 1, -3)),
        ("its column deleted", |wb| lines(wb, DOWN, false, 1, -1)),
        ("the cell deleted, those below move up", |wb| wb.shift_sheet_cells(DOWN, area("A1:A1"), CellShift::Up)),
    ];
    let mut wrong = Vec::new();
    for (what, does) in changes {
        let mut t = TempWb::new();
        t.wb.with_sheets(|s| ["Front", "Down"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
        put(&mut t.wb, DOWN, &[("A1", "3"), ("A2", "5"), ("A3", "7"), ("B1", "11")]).unwrap();
        put(&mut t.wb, FRONT, &[("A1", "=10*Down!A1")]).unwrap();
        wrong.extend(one_after_the_other(&mut t, what, [does]));
        put(&mut t.wb, DOWN, &[("A1", "4")]).unwrap();
        let now = all(&mut t.wb)["Front!A1"].clone();
        if now != ("=10*Down!A1".to_string(), "40".to_string()) {
            wrong.push(format!("{what}, undone, and 4 typed into the cell: {now:?}"));
        }
    }
    none(&wrong);
}

/// Ana puts a row in, and Ben writes formulas and a name that read it. When she undoes that, they lose it. Redo brings
/// the row again, and they read it as Ben wrote it. What he types over one of them in between stays.
#[test]
fn what_was_written_since_reads_the_row_again_that_redo_puts_in() {
    const BEN: &[(&str, &str)] = &[("A1", "=Down!B2+1"), ("A2", "=SUM(Down!B2:B4)"), ("A3", "=SUM(Down!B1:B2)"), ("A4", "=SUM(Down!B2:B2)"), ("A5", "=SUM(fresh)")];
    let mut t = numbers();
    t.wb.acting_as("ana", |wb| lines(wb, DOWN, true, 2, 1)).unwrap();
    t.wb.acting_as("ben", |wb| {
        wb.with_sheets(|s| s.define_name("fresh", None, "=Down!$B$2:$B$3"))?;
        put(wb, FRONT, BEN)
    }).unwrap();
    let with = all(&mut t.wb);
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    let without = all(&mut t.wb);
    let told = |place: &str| without[place].0.as_str();
    assert_eq!(
        ["Front!A1", "Front!A2", "Front!A3", "Front!A4", "the name fresh"].map(told),
        ["=#REF!+1", "=SUM(Down!B2:B3)", "=SUM(Down!B1:B1)", "=SUM(#REF!)", "=Down!$B$2:$B$2"]
    );
    let mut wrong = Vec::new();
    for (when, redo, right) in [("redone", true, &with), ("undone once more", false, &without), ("redone once more", true, &with)] {
        if when.ends_with("more") {
            t.reopen();
        }
        flip(&mut t.wb, "ana", None, redo).unwrap_or_else(|e| panic!("not {when}: {e:#}")).unwrap();
        wrong.extend(differ(right, &all(&mut t.wb), exactly).iter().map(|d| format!("{when}: {d}")));
    }
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    t.wb.acting_as("ben", |wb| put(wb, FRONT, &[("A1", "7")])).unwrap();
    let between = all(&mut t.wb);
    match flip(&mut t.wb, "ana", None, true) {
        Ok(_) => wrong.push("redone over what Ben typed".to_string()),
        Err(e) => {
            assert!(format!("{e:#}").contains("cannot be redone"), "{e:#}");
            wrong.extend(differ(&between, &all(&mut t.wb), exactly).iter().map(|d| format!("refused: {d}")));
        }
    }
    none(&wrong);
}

/// The log as an earlier version leaves it: it says nothing of what that version did not know.
fn as_an_earlier_version_left_it(t: &mut TempWb) {
    let (step, sheets): (i64, String) = t.wb.conn.query_row("SELECT step, sheets FROM _rf_steps WHERE sheets IS NOT NULL ORDER BY step DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&sheets).unwrap();
    const KNOWN: [&str; 8] = ["touched", "moved", "tabs", "settings", "lines", "reordered", "formulas", "names"];
    let old: serde_json::Map<_, _> = all.into_iter().filter(|(key, _)| KNOWN.contains(&key.as_str())).collect();
    t.wb.conn.execute("UPDATE _rf_steps SET sheets = ? WHERE step = ?", duckdb::params![serde_json::to_string(&old).unwrap(), step]).unwrap();
    t.reopen();
}

/// Ana puts a row in beside the Table in an earlier version. In that one names stood still when rows came or went, and
/// an address in a Table moved with the rows beside it.
fn a_row_put_in_by_an_earlier_version() -> TempWb {
    let mut t = beside_a_table();
    t.wb.with_sheets(|s| s.delete_name("records", None)).unwrap();
    put(&mut t.wb, FRONT, &[("A1", ""), ("B1", "")]).unwrap();
    t.wb.acting_as("ana", |wb| lines(wb, 1, true, 1, 1)).unwrap();
    as_an_earlier_version_left_it(&mut t);
    t
}

/// Undo of such a step takes back what that version did, and no more.
#[test]
fn a_row_of_an_earlier_version_is_undone_by_its_rules() {
    let mut t = a_row_put_in_by_an_earlier_version();
    let step: i64 = t.wb.conn.query_row("SELECT max(step) FROM _rf_steps", [], |r| r.get(0)).unwrap();
    // What that version made of `=SUM(goods!A2:A3)`, and of a name for the cell C2. Nobody wrote it since.
    put(&mut t.wb, FRONT, &[("B1", "=SUM(goods!A3:A4)")]).unwrap();
    t.wb.with_sheets(|s| s.define_name("still", None, "=goods!$C$2")).unwrap();
    t.wb.conn.execute("DELETE FROM _rf_steps WHERE step > ?", [step]).unwrap();
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    let now = all(&mut t.wb);
    assert_eq!((now["Front!B1"].0.as_str(), now["the name still"].0.as_str()), ("=SUM(goods!A2:A3)", "=goods!$C$2"));
    // From here on it goes by the rules of this version.
    flip(&mut t.wb, "ana", None, true).unwrap().unwrap();
    let now = all(&mut t.wb);
    assert_eq!((now["Front!B1"].0.as_str(), now["the name still"].0.as_str()), ("=SUM(goods!A2:A3)", "=goods!$C$3"));
}

/// Somebody corrects a name since, or writes an address in a Table. It is right as it stands, and those that stood still
/// or moved in the earlier version are not. Nothing tells them apart, so Undo is refused and says because of what.
#[test]
fn what_was_corrected_since_a_row_of_an_earlier_version_stays_right() {
    let since: [(&str, Does); 2] = [
        ("a name", |wb| wb.with_sheets(|s| s.define_name("corrected", None, "=goods!$C$3"))),
        ("an address in the Table", |wb| put(wb, FRONT, &[("B1", "=SUM(goods!A2:A3)")])),
    ];
    for (what, does) in since {
        let mut t = a_row_put_in_by_an_earlier_version();
        t.wb.acting_as("ben", does).unwrap();
        let between = all(&mut t.wb);
        let said = flip(&mut t.wb, "ana", None, false).map_or_else(|e| format!("{e:#}"), |done| format!("{done:?}"));
        assert!(said.contains("cannot be undone") && said.contains("earlier version") && said.contains('“'), "{what}: {said}");
        none(&differ(&between, &all(&mut t.wb), exactly));
        flip(&mut t.wb, "ben", None, false).unwrap().unwrap();
        flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    }
}

/// A file that 0.6.0 or an earlier version wrote last is looked through when it is opened. The first change after that
/// knows where the Tables are.
#[test]
fn the_first_row_put_in_after_a_file_of_0_6_0_was_opened() {
    let mut t = beside_a_table();
    let right = all(&mut t.wb)["Front!B1"].clone();
    t.wb.conn.execute("DELETE FROM _rf_meta WHERE key = ?", ["shown_rows"]).unwrap();
    t.reopen();
    lines(&mut t.wb, 1, true, 1, 1).unwrap();
    let now = all(&mut t.wb);
    assert_eq!((&now["Front!B1"], now["the name records"].0.as_str()), (&right, "=goods!$A$2:$A$3"));
}

/// An earlier version does not know the text that a step keeps of a formula over a Table. It would put the row back and
/// leave the range one cell short, or a lost cell lost, which `IFERROR` hides there. So it finds something in the step
/// that it cannot undo; this version leaves that out. What comes right by moving the cells back it can undo.
#[test]
fn an_earlier_version_cannot_undo_what_it_would_get_wrong() {
    let refuses = |t: &TempWb| {
        let cells = t.wb.conn.query_row("SELECT cells FROM _rf_steps ORDER BY step DESC LIMIT 1", [], |r| r.get::<_, Vec<u8>>(0)).unwrap();
        cells.ends_with(&crate::steps::not_for_earlier_versions())
    };
    let formulas = [
        ("=SUM(goods[n],Down!B2:B3)", true),
        ("=SUM(goods[n],Down!B2:B3)+IFERROR(Down!B2,0)", true),
        ("=SUM(goods[n])+IFERROR(Down!B2,0)", true),
        ("=SUM(goods[n],Down!B2:B2)", true),
        ("=SUM(goods[n],Down!B1:B5)", false),
        ("=SUM(goods[n])+Down!B3", false),
        ("=SUM(Down!B2:B3)", false),
    ];
    for (formula, guarded) in formulas {
        let mut t = numbers();
        t.wb.create_table_from_query("goods", "SELECT 1::INTEGER AS n").unwrap();
        put(&mut t.wb, FRONT, &[("A1", formula)]).unwrap();
        let before = all(&mut t.wb);
        t.wb.acting_as("ana", |wb| lines(wb, DOWN, true, 2, -1)).unwrap();
        assert_eq!(refuses(&t), guarded, "{formula}");
        for _ in 0..2 {
            t.reopen();
            flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
            none(&differ(&before, &all(&mut t.wb), exactly));
            assert!(!refuses(&t), "{formula}, undone");
            flip(&mut t.wb, "ana", None, true).unwrap().unwrap();
            assert_eq!(refuses(&t), guarded, "{formula}, redone");
        }
    }
}

/// When somebody gives the sheet another name since, or deletes the one with the formula, the message says that. Nobody
/// changed a cell.
#[test]
fn undo_says_what_stands_in_the_way_of_a_formula_that_comes_back() {
    const TYPED: Does = |wb| put(wb, FRONT, &[("A1", "7")]);
    // What Ben does, one after the other, and what the message says.
    let since: [(&str, &[Does], &str); 8] = [
        ("Down gets another name", &[|wb| wb.with_sheets(|s| s.rename(DOWN, "P2"))], "cells of the sheet were changed since (“"),
        ("the other sheet that it reads gets another name", &[|wb| wb.with_sheets(|s| s.rename(2, "P2"))], "got another name since (“"),
        ("a row put in on the other sheet that it reads", &[|wb| lines(wb, 2, true, 3, 1)], "were moved since (“"),
        ("the sheet with the formula is deleted", &[|wb| wb.with_sheets(|s| s.delete(FRONT))], "added or removed"),
        ("the formula is typed over", &[TYPED], "Front!A1 changed since"),
        ("typed over, and a sheet that no formula reads gets another name", &[TYPED, |wb| wb.with_sheets(|s| s.rename(3, "P2"))], "Front!A1 changed since"),
        ("typed over, and the other sheet gets another name", &[TYPED, |wb| wb.with_sheets(|s| s.rename(2, "P2"))], "Front!A1 changed since"),
        ("the name points elsewhere, and a sheet that no formula reads gets another name", &[
            |wb| wb.with_sheets(|s| s.update_name("part", None, "part", None, "=Down!$D$1")),
            |wb| wb.with_sheets(|s| s.rename(3, "P2")),
        ], "the name part changed since"),
    ];
    for (what, does, words) in since {
        let mut t = numbers();
        t.wb.with_sheets(|s| s.create("Aside").map(|_| ())).unwrap();
        t.wb.with_sheets(|s| s.define_name("part", None, "=Down!$B$2:$B$4")).unwrap();
        let other = t.wb.sheets().list()[2].name.clone();
        let formula = format!("=SUM(Down!B2:B4)+{}!B9", if other.contains(' ') { format!("'{other}'") } else { other });
        put(&mut t.wb, FRONT, &[("A1", formula.as_str())]).unwrap();
        t.wb.acting_as("ana", |wb| lines(wb, DOWN, true, 2, -1)).unwrap();
        does.iter().for_each(|does| t.wb.acting_as("ben", does).unwrap());
        let said = format!("{:#}", flip(&mut t.wb, "ana", None, false).unwrap_err());
        assert!(said.contains(words), "{what}: {said}");
        does.iter().for_each(|_| assert!(flip(&mut t.wb, "ben", None, false).unwrap().is_some()));
        flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
        assert_eq!(all(&mut t.wb)["Front!A1"].0, formula, "{what}");
    }
}

/// Every kind of formula that reads row 2 of `Down`: in that row, beside it, on two other sheets, one that reads
/// another formula, one that fills several cells, two by name, two with words in it, one that held `#REF!` before,
/// one that reads `Notes` as well, the formula of a data table, two over the Table `goods` and a calculated column.
/// `Spare` is empty.
fn kinds() -> TempWb {
    let mut t = TempWb::new();
    let wb = &mut t.wb;
    wb.with_sheets(|s| ["Front", "Down", "Spare", "Notes"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    put(wb, DOWN, &[
        ("B1", "1"), ("B2", "2"), ("B3", "4"), ("B4", "8"), ("B5", "16"),
        ("C2", "=B2*10"), ("D2", "=SUM(B1:B5)"),
        ("D1", "=SUM(B2:B4)"), ("C3", "=B2+B3"), ("C4", "=C2+1"),
    ]).unwrap();
    wb.create_table_from_query("goods", "SELECT 1::INTEGER AS n").unwrap();
    wb.add_formula_column_as("goods", "x", "=[@n]*Down!$B$2", FormulaLanguage::Sheet).unwrap();
    wb.with_sheets(|s| s.define_name("tax_share", None, "=Down!$B$2")).unwrap();
    wb.with_sheets(|s| s.define_name("amounts", None, "=Down!$B$2:$B$4")).unwrap();
    put(wb, FRONT, &[
        ("A1", "=Down!B2"), ("A2", "=A1*2"), ("A3", "=Down!B2:B4*10"),
        ("A7", "=IFERROR(#REF!,Down!B2)"), ("A8", "=tax_share*3"), ("A9", "=SUM(Down!$B$2:$B$4)&\" in all\""), ("A10", "=\"Down!B2 is \"&Down!B2"),
        ("A11", "=SUM(amounts)"), ("A12", "=SUM(goods[n])+Down!B2"), ("A13", "=SUM(goods[n])+SUM(Down!B2:B4)"),
        ("A14", "=Down!B2+Notes!C5"),
        ("D22", "1"), ("D23", "2"), ("E21", "=Down!B2*100+G21"),
    ]).unwrap();
    wb.set_data_table(FRONT, DataTable::new(area("D21:E23"), None, Some(CellSpot { row: 20, column: 6 }))).unwrap();
    put(wb, NOTES, &[("A1", "=Down!$B$2+Front!A1"), ("A2", "=SUM(Down!B:B)"), ("C5", "32")]).unwrap();
    t
}

/// What the workbook of [`kinds`] says without row 2 of `Down`, where it is not as before. Nothing: the cell is empty.
const WITHOUT_ROW_2: &[(&str, &str, &str)] = &[
    ("Down!B2", "4", "4"), ("Down!B3", "8", "8"), ("Down!B4", "16", "16"), ("Down!B5", "", ""),
    ("Down!D1", "=SUM(B2:B3)", "12"), ("Down!D2", "", ""),
    ("Down!C2", "=#REF!+B2", "#REF!"), ("Down!C3", "=#REF!+1", "#REF!"), ("Down!C4", "", ""),
    ("Front!A1", "=#REF!", "#REF!"), ("Front!A2", "=A1*2", "#REF!"),
    ("Front!A3", "=Down!B2:B3*10", "40"), ("Front!A4", "80", "80"), ("Front!A5", "", ""),
    ("Front!A7", "=IFERROR(#REF!,#REF!)", "#REF!"), ("Front!A8", "=tax_share*3", "#REF!"), ("the name tax_share", "=#REF!", ""),
    ("Front!A9", "=SUM(Down!$B$2:$B$3)&\" in all\"", "12 in all"), ("Front!A10", "=\"Down!B2 is \"&#REF!", "#REF!"),
    ("the name amounts", "=Down!$B$2:$B$3", ""), ("Front!A11", "=SUM(amounts)", "12"),
    ("Front!A12", "=SUM(goods[n])+#REF!", "#REF!"), ("Front!A13", "=SUM(goods[n])+SUM(Down!B2:B3)", "13"), ("goods[x]", "=[@n]*#REF!", "#REF!"),
    ("Front!A14", "=#REF!+Notes!C5", "#REF!"),
    ("Front!E21", "=#REF!*100+G21", "#REF!"), ("Front!E22", "#REF!", "#REF!"), ("Front!E23", "#REF!", "#REF!"),
    ("Notes!A1", "=#REF!+Front!A1", "#REF!"), ("Notes!A2", "=SUM(Down!B:B)", "29"),
];

fn without_row_2(before: &Said) -> Said {
    let mut right = before.clone();
    for (place, text, shows) in WITHOUT_ROW_2 {
        match *text {
            "" => right.remove(*place),
            _ => right.insert(place.to_string(), (text.to_string(), shows.to_string())),
        };
    }
    right
}

#[test]
fn every_kind_of_formula_comes_back_with_the_row_that_it_read() {
    let mut t = kinds();
    let before = all(&mut t.wb);
    let shows = ["Down!D1", "Down!C4", "Front!A2", "Front!A5", "Front!A7", "Front!A8", "Front!A9", "Front!A10", "Front!A11", "Front!A12", "Front!A13", "Front!A14", "goods[x]", "Front!E23", "Notes!A1"].map(|place| before[place].1.as_str());
    assert_eq!(shows, ["14", "21", "4", "80", "2", "6", "14 in all", "Down!B2 is 2", "14", "3", "15", "34", "2", "202", "4"]);
    delete_row_2(&mut t.wb);
    let after = all(&mut t.wb);
    let mut wrong: Vec<String> = differ(&without_row_2(&before), &after, as_good).iter().map(|d| format!("row 2 deleted: {d}")).collect();
    wrong.extend(back_and_forth(&mut t, "row 2 deleted", (&before, &after), all));
    none(&wrong);
}

/// Formulas in locked cells follow as well, and nobody is refused for that: neither the deletion on the other sheet
/// nor its Undo.
#[test]
fn locked_formulas_follow_and_come_back() {
    let mut t = kinds();
    for (sheet, locks) in [(FRONT, json!({ "ranges": [{ "area": area("A1:A14") }] })), (NOTES, json!({ "sheet": true }))] {
        t.wb.set_sheet_locks(sheet, serde_json::from_value(locks).unwrap()).unwrap();
    }
    assert!(put(&mut t.wb, FRONT, &[("A1", "7")]).is_err(), "it is locked");
    let before = all(&mut t.wb);
    delete_row_2(&mut t.wb);
    let after = all(&mut t.wb);
    let mut wrong: Vec<String> = differ(&without_row_2(&before), &after, as_good).iter().map(|d| format!("row 2 deleted: {d}")).collect();
    wrong.extend(back_and_forth(&mut t, "row 2 deleted", (&before, &after), all));
    none(&wrong);
}

/// A Table on a locked sheet keeps its results as it keeps its records. Its calculated column reads `Down!B2`, so nobody
/// can delete that row or type another number into the cell, and nothing changes when somebody tries.
#[test]
fn a_row_that_a_locked_table_reads_cannot_be_deleted() {
    let changes: [(&str, Does); 2] = [("row 2 deleted", |wb| lines(wb, DOWN, true, 2, -1)), ("3 typed into its cell", |wb| put(wb, DOWN, &[("B2", "3")]))];
    let mut t = kinds();
    t.wb.set_sheet_locks(GOODS, serde_json::from_value(json!({ "sheet": true })).unwrap()).unwrap();
    let (before, was) = (all(&mut t.wb), fingerprint(&t.wb));
    for (what, does) in changes {
        let said = t.wb.acting_as("ana", does).map_or_else(|e| format!("{e:#}"), |()| "it is done".into());
        assert!(said.starts_with("the table goods lies on a locked sheet; nothing was changed"), "{what}: {said}");
        assert!(fingerprint(&t.wb) == was, "{what}: refused, and something changed");
        none(&differ(&before, &all(&mut t.wb), exactly));
    }
}

/// Ana does these one after the other. Each is undone from the last to the first and redone, in the workbook as it is
/// and opened again. Tells what is not as it was at that stage, and whether the sheets are.
fn one_after_the_other<F: Fn(&mut Workbook) -> anyhow::Result<()>>(t: &mut TempWb, what: &str, changes: impl IntoIterator<Item = F>) -> Vec<String> {
    let look = |wb: &mut Workbook| -> Said {
        let mut said = all(wb);
        let sheets: Vec<String> = wb.sheets().list().into_iter().map(|s| s.name).collect();
        said.insert("the sheets".into(), (sheets.join(", "), String::new()));
        said
    };
    let mut stages = vec![look(&mut t.wb)];
    for does in changes {
        t.wb.acting_as("ana", does).unwrap();
        stages.push(look(&mut t.wb));
    }
    let (last, mut wrong) = (stages.len() - 1, Vec::new());
    for (round, redo) in [("undone", false), ("redone", true), ("undone, opened again", false)] {
        for step in 0..last {
            if round.ends_with("again") {
                t.reopen();
            }
            let done = flip(&mut t.wb, "ana", None, redo);
            let stage = if redo { step + 1 } else { last - 1 - step };
            if !matches!(done, Ok(Some(_))) {
                wrong.push(format!("{what}, {round} to {stage}: {done:?}"));
                return wrong;
            }
            wrong.extend(differ(&stages[stage], &look(&mut t.wb), exactly).iter().map(|d| format!("{what}, {round} to {stage}: {d}")));
        }
    }
    wrong
}

/// Deletions on `Down`: every stage comes back as it was.
#[test]
fn several_deletions_come_back_one_after_the_other() {
    const ROWS: bool = true;
    const COLUMNS: bool = false;
    let stories: &[&[(bool, u32, i64)]] = &[
        &[(ROWS, 2, -1), (ROWS, 2, -1), (ROWS, 1, -1)],
        &[(ROWS, 4, -1), (ROWS, 2, -2), (COLUMNS, 2, -1)],
        &[(COLUMNS, 1, -3), (ROWS, 1, -4)],
        &[(ROWS, 1, 2), (ROWS, 4, -1), (ROWS, 2, 1), (ROWS, 1, -6)],
    ];
    let mut wrong = Vec::new();
    for (number, story) in (1..).zip(stories) {
        let changes = story.iter().map(|(rows, first, count)| move |wb: &mut Workbook| lines(wb, DOWN, *rows, *first, *count));
        wrong.extend(one_after_the_other(&mut kinds(), &format!("story {number}"), changes));
    }
    none(&wrong);
}

/// What reads a deleted sheet waits for one with its name, and so it goes over to the next sheet that gets the name: a
/// new one, or one that was there. When that is undone, what waited does not go along to the sheet's earlier name. It
/// waits again, and it reads its own sheet as soon as that is back. What read the other sheet all the time still does.
#[test]
fn what_waits_for_a_deleted_sheet_reads_it_again_and_no_other() {
    const REPORT_DELETED: Does = |wb| wb.delete_sheet(1);
    let stories: [(&str, &[Does]); 2] = [
        ("a new sheet called Report", &[REPORT_DELETED, |wb| wb.with_sheets(|s| s.create("").map(|_| ())), |wb| wb.with_sheets(|s| s.rename(2, "Report"))]),
        ("Other called Report", &[REPORT_DELETED, |wb| wb.with_sheets(|s| s.rename(1, "Report"))]),
    ];
    let mut wrong = Vec::new();
    for (what, story) in stories {
        let mut t = TempWb::new();
        t.wb.with_sheets(|s| ["Front", "Report", "Other"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
        put(&mut t.wb, 1, &[("A1", "7"), ("A2", "5")]).unwrap();
        put(&mut t.wb, 2, &[("A1", "500"), ("A2", "100")]).unwrap();
        t.wb.with_sheets(|s| s.define_name("amount", None, "=Report!$A$1")).unwrap();
        put(&mut t.wb, FRONT, &[("A1", "=Report!A1*2"), ("A2", "=SUM(Report!A1:A2)"), ("A3", "=amount*3"), ("A4", "=Other!A1*2"), ("A5", "=Report!A1+Other!A1")]).unwrap();
        let start = all(&mut t.wb);
        assert_eq!(["A1", "A2", "A3", "A4", "A5"].map(|cell| start[&format!("Front!{cell}")].1.as_str()), ["14", "12", "21", "1000", "507"]);
        wrong.extend(one_after_the_other(&mut t, what, story));
    }
    none(&wrong);
}

/// What Ben does before Ana's deletion is undone, or redone.
struct Between {
    ben: &'static str,
    /// It has nothing to do with what the deletion changes, so it does not stand in the way.
    apart: bool,
    does: Does,
    /// What he wrote himself says this once the row is back above the cells that it reads.
    then: &'static [(&'static str, &'static str, &'static str)],
}

const fn over(ben: &'static str, does: Does) -> Between {
    Between { ben, apart: false, does, then: &[] }
}

const BETWEEN: &[Between] = &[
    Between { ben: "types beside the formulas", apart: true, does: |wb| put(wb, FRONT, &[("J1", "x")]), then: &[] },
    Between { ben: "puts a row in on a sheet that no formula reads", apart: true, does: |wb| lines(wb, SPARE, true, 1, 1), then: &[] },
    Between {
        ben: "writes formulas of his own",
        apart: true,
        does: |wb| put(wb, FRONT, &[("J1", "=Down!B2"), ("J2", "=SUM(Down!B1:B4)"), ("J3", "=SUM(goods[n])+Down!$B$2")]),
        then: &[("Front!J1", "=Down!B3", "4"), ("Front!J2", "=SUM(Down!B1:B5)", "31"), ("Front!J3", "=SUM(goods[n])+Down!$B$3", "5")],
    },
    Between { ben: "gives a cell a name", apart: true, does: |wb| wb.with_sheets(|s| s.define_name("later", None, "=Down!$B$2")), then: &[("the name later", "=Down!$B$3", "")] },
    // Over what the deletion changed: his entry stays.
    over("types over a formula that lost its cell", |wb| put(wb, FRONT, &[("A1", "7")])),
    over("types another formula over it", |wb| put(wb, FRONT, &[("A1", "=1+1")])),
    over("empties its cell", |wb| put(wb, FRONT, &[("A1", "")])),
    over("types over a range that got shorter", |wb| put(wb, FRONT, &[("A9", "7")])),
    over("types over one that fills several cells", |wb| put(wb, FRONT, &[("A3", "7")])),
    over("types into the last cell that it fills", |wb| put(wb, FRONT, &[("A5", "7")])),
    over("types over one on the sheet that loses the row", |wb| put(wb, DOWN, &[("D1", "7")])),
    over("types over one with a Table that lost its cell", |wb| put(wb, FRONT, &[("A12", "7")])),
    over("types over one with a Table whose range got shorter", |wb| put(wb, FRONT, &[("A13", "7")])),
    over("types another one with a Table over it", |wb| put(wb, FRONT, &[("A12", "=SUM(goods[n])*5")])),
    over("empties the cell of one with a Table", |wb| put(wb, FRONT, &[("A13", "")])),
    over("changes the calculated column", |wb| wb.update_formula("goods", "x", "=[@n]*3")),
    over("deletes the calculated column", |wb| wb.drop_column("goods", "x")),
    over("points a name that lost its cell elsewhere", |wb| wb.with_sheets(|s| s.update_name("tax_share", None, "tax_share", None, "=Down!$D$1"))),
    over("points a name whose range got shorter elsewhere", |wb| wb.with_sheets(|s| s.update_name("amounts", None, "amounts", None, "=Down!$D$1"))),
    over("calls it something else", |wb| wb.with_sheets(|s| {
        let refers_to = s.names().into_iter().find(|n| n.name == "amounts").unwrap().refers_to;
        s.update_name("amounts", None, "sums", None, &refers_to)
    })),
    over("deletes a name that lost its cell", |wb| wb.with_sheets(|s| s.delete_name("tax_share", None))),
    // And what moves the formulas, or the cells that they read.
    over("puts a row in above the formulas", |wb| lines(wb, FRONT, true, 1, 1)),
    over("puts a column in before them", |wb| lines(wb, FRONT, false, 1, 1)),
    over("deletes the row of one", |wb| lines(wb, FRONT, true, 1, -1)),
    over("cuts two and pastes them elsewhere", |wb| cut(wb, FRONT, "A1:A2", "F12")),
    over("puts a row in on a third sheet that one of them reads", |wb| lines(wb, NOTES, true, 3, 1)),
    over("puts a row in far below on the sheet that loses the row", |wb| lines(wb, DOWN, true, 40, 1)),
    over("renames the sheet of the formulas", |wb| wb.with_sheets(|s| s.rename(FRONT, "Cover"))),
    over("renames the sheet that loses the row", |wb| wb.with_sheets(|s| s.rename(DOWN, "Under"))),
    over("moves a sheet to the front", |wb| wb.with_sheets(|s| s.move_tab(NOTES, 0))),
    over("deletes a sheet between the two", |wb| wb.delete_sheet(SPARE)),
];

/// Ana deletes row 2 of `Down`. Gives her step as the history knows it.
fn delete_row_2(wb: &mut Workbook) -> u64 {
    // Its tab can have been moved, and it can have another name.
    let down = wb.sheets().list().into_iter().find(|s| ["Down", "Under"].contains(&s.name.as_str())).unwrap().index;
    wb.acting_as("ana", |wb| lines(wb, down, true, 2, -1)).unwrap();
    wb.reader().unwrap().steps(Some("ana"), 1).unwrap().undo.unwrap().step
}

impl Between {
    fn play(&self, file: &[u8]) -> Vec<String> {
        // Ben does it, and then Ana deletes the row. So it has to be when her step is undone, and when it is redone.
        let mut t = opened(file);
        t.wb.acting_as("ben", self.does).unwrap();
        let mut undone = all(&mut t.wb);
        undone.extend(self.then.iter().map(|(place, text, shows)| (place.to_string(), (text.to_string(), shows.to_string()))));
        delete_row_2(&mut t.wb);
        let redone = all(&mut t.wb);
        [self.before(file, false, &undone), self.before(file, true, &redone)].concat()
    }

    /// He does it before the Undo of Ana's step, or before its Redo.
    fn before(&self, file: &[u8], redo: bool, right: &Said) -> Vec<String> {
        let mut wrong = Vec::new();
        let mut say = |how: &str, what: Vec<String>| wrong.extend(what.iter().map(|w| format!("Ben {}, Ana's step {}{how}: {w}", self.ben, if redo { "redone" } else { "undone" })));
        let mut t = opened(file);
        let mut without_ben = all(&mut t.wb);
        let deletion = delete_row_2(&mut t.wb);
        if redo {
            without_ben = all(&mut t.wb);
            flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
        }
        if let Err(e) = t.wb.acting_as("ben", self.does) {
            say("", vec![format!("he is refused before that: {e:#}")]);
            return wrong;
        }
        let between = all(&mut t.wb);
        let mut refused = false;
        for (who, step, how) in [("ana", None, ""), ("ana", Some(deletion), " from the history"), ("ben", Some(deletion), " by Ben from the history")] {
            match flip(&mut t.wb, who, step, redo) {
                Ok(Some(_)) => {
                    say(how, differ(right, &all(&mut t.wb), exactly));
                    let back = flip(&mut t.wb, who, step, !redo);
                    let what = if matches!(back, Ok(Some(_))) { differ(&between, &all(&mut t.wb), exactly) } else { vec![format!("{back:?}")] };
                    say(&format!("{how}, and back"), what);
                }
                Ok(None) => say(how, vec!["there is no such step".into()]),
                Err(e) => {
                    refused = true;
                    let why = format!("{e:#}");
                    // His own formulas read the row that goes again: they may stand in the way of a Redo.
                    if !why.contains("cannot be") || self.apart && (!redo || self.then.is_empty()) {
                        say(how, vec![format!("refused: {why}")]);
                    }
                    say(&format!("{how}, refused"), differ(&between, &all(&mut t.wb), exactly));
                }
            }
        }
        // Then he undoes what he did as well: first, if it stood in the way.
        let (hers, his) = (("ana", Some(deletion), redo), ("ben", None, false));
        for (who, step, redo) in if refused { [his, hers] } else { [hers, his] } {
            match flip(&mut t.wb, who, step, redo) {
                Ok(Some(_)) => {}
                // What he changed, or what his formulas read, has moved since.
                Err(_) if who == "ben" && !refused => {
                    say(" at last, and his refused", differ(right, &all(&mut t.wb), exactly));
                    return wrong;
                }
                other => {
                    say(" at last", vec![format!("{who}: {other:?}")]);
                    return wrong;
                }
            }
        }
        say(" at last, and his undone", differ(&without_ben, &all(&mut t.wb), exactly));
        wrong
    }
}

/// Ana deletes row 2 of `Down`, Ben does something, and Ana undoes her step. Then all is as if only Ben had done
/// something; or she is refused, with a reason, and nothing changes. What he entered is never replaced. It is the same
/// when she redoes the step after him, and when one of them takes it from the history. Once his own step is undone as
/// well, all is as if he had done nothing.
#[test]
fn undo_after_somebody_else_is_right_or_refused() {
    let file = file_of(kinds());
    let wrong: Vec<Vec<String>> = std::thread::scope(|all| {
        let file = &file;
        let runs: Vec<_> = (0..4).map(|n| all.spawn(move || BETWEEN.iter().skip(n).step_by(4).flat_map(|b| b.play(file)).collect())).collect();
        runs.into_iter().map(|run| run.join().unwrap()).collect()
    });
    none(&wrong.concat());
}

// ---- What it costs ----

/// What a row put in and a row deleted cost above 290,000 formulas, ten in each of 29,000 rows, and what their Undo
/// costs (`--ignored --nocapture`). The last row that goes is one that 87,000 of them read.
#[test]
#[ignore = "prints times"]
fn what_a_row_costs_above_many_formulas() {
    const ROWS: u32 = 29_000;
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Data").map(|_| ())).unwrap();
    let mut cells: Vec<SheetInput> = vec![sheet_input(2, 0, "3"), sheet_input(2, 1, "5")];
    for row in 4..4 + ROWS {
        let r = row + 1;
        cells.push(sheet_input(row, 0, &(r % 97).to_string()));
        cells.push(sheet_input(row, 1, &(r % 89).to_string()));
        let formulas = [
            format!("=A{r}*2"), format!("=A{r}+B{r}"), format!("=SUM(A{r}:B{r})"), format!("=$A$3*A{r}"), format!("=IF(A{r}>B{r},A{r},B{r})"),
            format!("=ROUND(A{r}/3,2)+{r}"), format!("=C{r}+D{r}"), format!("=A{r}&\" of {r}\""), format!("=SUM($A$3:$B$3)+A{r}"), format!("=MAX(C{r}:E{r})-$B$3"),
        ];
        cells.extend((2..).zip(&formulas).map(|(column, text)| sheet_input(row, column, text)));
    }
    t.wb.acting_as("ana", |wb| wb.with_sheets(|s| s.set(0, &cells))).unwrap();
    drop(cells);
    t.wb.acting_as("ana", |wb| put(wb, 0, &[("N1", "the step before")])).unwrap();
    let sample = |wb: &Workbook, moved: i64| -> Vec<(String, String)> {
        let sheets = wb.sheets();
        let mut out = Vec::new();
        for row in [4, 4 + ROWS / 2, 3 + ROWS] {
            let block = sheets.fetch(0, (row as i64 + moved) as u32, 1, 12).unwrap();
            out.extend(block.rows[0].iter().flatten().map(|c| (c.2.clone().unwrap_or_default(), c.0.clone())));
        }
        out
    };
    let start = sample(&t.wb, 0);
    assert_eq!(start.len(), 36);
    let shown = |cells: &[(String, String)]| cells.iter().map(|c| c.1.clone()).collect::<Vec<_>>();
    let mut times: BTreeMap<&str, Vec<u128>> = BTreeMap::new();
    for _ in 0..3 {
        for (what, undone, first, count) in [("1 a row put in above", "2 its Undo", 2, 1), ("3 a row deleted above", "4 its Undo", 2, -1), ("5 a row deleted that 87,000 formulas read", "6 its Undo", 3, -1)] {
            let at = Instant::now();
            t.wb.acting_as("ana", |wb| lines(wb, 0, true, first, count)).unwrap();
            times.entry(what).or_default().push(at.elapsed().as_millis());
            if first == 2 {
                assert_eq!(shown(&sample(&t.wb, count)), shown(&start), "{what}");
            }
            let at = Instant::now();
            flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
            times.entry(undone).or_default().push(at.elapsed().as_millis());
            assert!(sample(&t.wb, 0) == start, "{undone}, {what}: not as before");
        }
    }
    for (what, took) in times {
        println!("{what}: {took:?} ms");
    }
    // None of these steps pushed the one before them out of the list.
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, 0, 0, 13), None);
}
