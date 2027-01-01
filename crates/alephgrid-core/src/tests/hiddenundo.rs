//! Undo and Redo of a step whose sheet, or whose Table's sheet, is hidden (#435). Most tests play a story
//! twice: in one workbook the sheet in question is hidden, in the other one an empty sheet is, at the same
//! moment and by the same person. Undo must answer the same in both, and both must hold the same afterwards.
use super::steps::{change, workbook, Dice};
use super::*;
use crate::sheets::{column_name, HiddenToo};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::thread::{spawn, JoinHandle};
use std::time::Duration;

/// The sheets of [`book`], by index. `Front` is never hidden.
const STOCK: u32 = 0;
const FRONT: u32 = 1;
const CALC: u32 = 2;
const EXTRA: u32 = 4;
const SALT: &str = "0123456789abcdef0123456789abcdef";

/// `B3` as row and column, counted from 0.
pub(super) fn at(cell: &str) -> (u32, u32) {
    let letters = cell.bytes().take_while(u8::is_ascii_uppercase).count();
    let column = cell[..letters].bytes().fold(0, |c, b| c * 26 + (b - b'A') as u32 + 1);
    (cell[letters..].parse::<u32>().unwrap() - 1, column - 1)
}

/// `A1:B3`, or one cell.
pub(super) fn area(cells: &str) -> CellArea {
    let (first, last) = cells.split_once(':').unwrap_or((cells, cells));
    let ((row, column), (bottom, right)) = (at(first), at(last));
    CellArea { row, column, rows: bottom - row + 1, columns: right - column + 1 }
}

/// Type into cells of a sheet, in one step.
pub(super) fn put(wb: &mut Workbook, sheet: u32, cells: &[(&str, &str)]) -> anyhow::Result<()> {
    let inputs: Vec<SheetInput> = cells.iter().map(|(cell, text)| sheet_input(at(cell).0, at(cell).1, text)).collect();
    wb.set_sheet_cells(sheet, &inputs)
}

fn view(wb: &Workbook, table: &str) -> u64 {
    wb.shared.table_view(table).id
}

/// A workbook that is made once, and copied for each story: making it takes longer than most stories.
pub(super) struct Made(OnceLock<Vec<u8>>, fn() -> TempWb);

impl Made {
    pub(super) const fn by(make: fn() -> TempWb) -> Made {
        Made(OnceLock::new(), make)
    }

    pub(super) fn copy(&self) -> TempWb {
        let file = self.0.get_or_init(|| {
            let mut t = (self.1)();
            settle(&mut t.wb);
            // Once it is closed, all of it is in the file.
            t.wb = Workbook::open_in_memory().unwrap();
            std::fs::read(t.path()).unwrap()
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wb.duckdb");
        std::fs::write(&path, file).unwrap();
        TempWb { wb: Workbook::open(&path).unwrap(), dir }
    }
}

/// `stock` is a Table of eight records (n, region, amount, and gross, which reads `Calc`) on a sheet of its
/// own, with two ordinary columns left of it. `Front` reads the Table and `Calc`. `Calc` has numbers, formulas
/// over the Table, one of which fills several cells, and a rule, a note, a chart, comments and a label. `Spare`
/// is empty. `Extra` reads the Table and `Calc`.
fn book() -> TempWb {
    static BOOK: Made = Made::by(make_book);
    BOOK.copy()
}

fn make_book() -> TempWb {
    let mut t = TempWb::new();
    let wb = &mut t.wb;
    wb.create_table_from_query("stock", "SELECT i::INTEGER AS n, 'r' || (i % 3) AS region, i * 1.5::DOUBLE AS amount FROM range(8) r(i)").unwrap();
    wb.change_sheet_columns(STOCK, 0, 2).unwrap();
    wb.with_sheets(|s| ["Front", "Calc", "Spare", "Extra"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    put(wb, STOCK, &[("A1", "beside"), ("A2", "=SUM(stock[amount])"), ("B3", "4")]).unwrap();
    put(wb, CALC, &[
        ("A1", "5"), ("A2", "7"), ("A3", "=SUM(A1:A2)"),
        ("B1", "r1"), ("B2", "=SUMIFS(stock[amount],stock[region],B1)"), ("B4", "=stock!$E$2"),
        ("D1", "=SORT(UNIQUE(stock[region]))"),
        ("C2", "9"), ("A6", "below"), ("A7", "=A6&B1"),
        ("H1", "item"), ("I1", "count"), ("H2", "pen"), ("I2", "3"), ("H3", "ink"), ("I3", "4"),
    ]).unwrap();
    put(wb, FRONT, &[("A1", "=SUM(stock[amount])"), ("A2", "=COUNTIFS(stock[region],Calc!B1)"), ("A3", "=Calc!A3*2"), ("A4", "=stock!A2+1")]).unwrap();
    put(wb, CALC, &[("B3", "=Front!A1/2")]).unwrap();
    put(wb, EXTRA, &[("A1", "=SUM(stock[amount])"), ("A2", "=Calc!A1+1")]).unwrap();
    wb.add_formula_column_as("stock", "gross", "=[@amount]+Calc!$A$1", FormulaLanguage::Sheet).unwrap();
    wb.set_sheet_rules(CALC, rules("A1:A3")).unwrap();
    wb.set_cell_note(CALC, 1, 0, "a note").unwrap();
    wb.set_sheet_charts(CALC, vec![chart("c1")]).unwrap();
    wb.add_comment(CALC, 1, 0, "Is this right?", None).unwrap();
    wb.add_comment(CALC, 3, 1, "From the first record", None).unwrap();
    wb.label_sheet_range("Calc", (0, 1, 1, 1), Label::Restricted, Mask::Null, "test", "user:test", SALT).unwrap();
    let amount = crate::ColumnLabel { table: "stock".into(), column: "amount".into(), label: Label::Restricted, mask: Mask::Null, author: String::new(), updated_at: 0 };
    wb.set_labels(&[amount], "user:test", SALT).unwrap();
    t
}

/// [`book`] with the Table `goods` in place of the cells in H1:I3 of `Calc`, sorted and with a calculated column.
fn with_goods() -> TempWb {
    let mut t = book();
    assert!(t.wb.range_to_table(CALC, area("H1:I3"), "goods", true).unwrap().in_place);
    t.wb.add_formula_column_as("goods", "more", "=[@count]+Calc!$A$1", FormulaLanguage::Sheet).unwrap();
    let sort = vec![SortKey { column: "count".into(), desc: true }];
    t.wb.set_table_view("goods", ViewSpec { sort, ..spec("goods") }).unwrap();
    t
}

/// [`book`] with a data table in M1:N3 of `Calc`: ten times `A1`, for 1 and 2.
fn with_data_table() -> TempWb {
    let mut t = book();
    data_table(&mut t.wb).unwrap();
    t
}

/// `orders`, a Table connected to a database, where changes wait to be sent.
fn connected() -> TempWb {
    let mut t = TempWb::new();
    let file = t.dir.path().join("orders.parquet");
    let source = duckdb::Connection::open_in_memory().unwrap();
    source.execute_batch(&format!("COPY (SELECT i::BIGINT AS id, 'c' || i AS city FROM range(1, 11) r(i)) TO {} (FORMAT parquet)", crate::sql::lit(&file.to_string_lossy()))).unwrap();
    let columns = [("id".to_string(), "bigint".to_string(), true), ("city".to_string(), "text".to_string(), false)];
    let link = crate::sources::NewLink { connection: "c1", kind: "postgres", schema: "public", source_table: "orders", view: false, columns: &columns, updated_column: None, snapshot: None, high_water: None, source_rows: 10, query: None };
    let (_, saved) = t.wb.link_source(&file, "orders", link, "user:owner").unwrap();
    t.wb.set_source_writeback(&saved.id, true, "user:owner").unwrap();
    t.wb.with_sheets(|s| ["Front", "Calc", "Spare"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    t
}

fn rules(cells: &str) -> SheetRules {
    SheetRules { colors: vec![SheetColorRule { area: area(cells), condition: "greater".into(), value: "6".into(), color: "#FFC7CE".into(), scale: None, bar: None }], validations: vec![] }
}

fn chart(id: &str) -> SheetChart {
    SheetChart { chart: id.into(), kind: "line".into(), title: "Chart".into(), data: area("A1:B3"), row: 6, column: 1, width: 400, height: 300, options: None, source: None, data_sheet: None, fill: None }
}

fn data_table(wb: &mut Workbook) -> anyhow::Result<()> {
    put(wb, CALC, &[("N1", "=A1*10"), ("M2", "1"), ("M3", "2")])?;
    wb.set_data_table(CALC, DataTable::new(area("M1:N3"), None, Some(CellSpot { row: 0, column: 0 }))).map(|_| ())
}

/// Rows put in, or taken out, as the server does it: comments go along.
pub(super) fn rows(wb: &mut Workbook, sheet: u32, at: u32, count: i64) -> anyhow::Result<()> {
    let before = wb.comments(sheet)?;
    let many = count.unsigned_abs() as u32;
    wb.with_sheets(|s| if count > 0 { s.insert_rows(sheet, at, many) } else { s.delete_rows(sheet, at, many) })?;
    wb.shift_comments(sheet, crate::comments::Axis::Rows, at, count)?;
    wb.note_comment_step(vec![(sheet, before)])
}

pub(super) fn columns(wb: &mut Workbook, sheet: u32, at: u32, count: i64) -> anyhow::Result<()> {
    let before = wb.comments(sheet)?;
    wb.change_sheet_columns(sheet, at, count)?;
    wb.shift_comments(sheet, crate::comments::Axis::Columns, at, count)?;
    wb.note_comment_step(vec![(sheet, before)])
}

pub(super) fn cut(wb: &mut Workbook, sheet: u32, from: &str, to: &str) -> anyhow::Result<()> {
    let before = wb.comments(sheet)?;
    wb.with_sheets(|s| s.move_cells(sheet, area(from), sheet, at(to)))?;
    wb.move_comments(sheet, area(from), sheet, at(to))?;
    wb.note_comment_step(vec![(sheet, before)])
}

// ---- The story ----

/// One change, made in one step: the name the server gives it (none: it names itself), and what it does.
#[derive(Clone, Copy)]
pub(super) struct Change(pub(super) &'static str, pub(super) fn(&mut Workbook) -> anyhow::Result<()>);

impl Change {
    pub(super) fn run(self, wb: &mut Workbook, who: &str) -> anyhow::Result<()> {
        wb.acting_as(who, |wb| if self.0.is_empty() { self.1(wb) } else { wb.mutating(self.0, None, self.1) })
    }
}

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    book: fn() -> TempWb,
    /// The sheet that one of the two workbooks hides. None: the one that the change adds.
    sheet: Option<&'static str>,
    change: Change,
    /// It is hidden before the change, not after it.
    first: bool,
}

impl std::fmt::Debug for Case {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}{}", self.name, if self.first { ", on a sheet that was hidden before" } else { "" })
    }
}

const fn on(sheet: &'static str, name: &'static str, op: &'static str, change: fn(&mut Workbook) -> anyhow::Result<()>) -> Case {
    Case { name, book, sheet: Some(sheet), change: Change(op, change), first: false }
}

/// What a workbook is like at one point of the story.
struct Stage {
    when: String,
    /// What Undo or Redo answered.
    said: String,
    /// The cells that were marked as waiting for their result, before it was worked out.
    marks: Vec<String>,
    sees: Pieces,
    keeps: Pieces,
}

/// Parts of a workbook by name, to say where two differ.
type Pieces = Vec<(String, String)>;

/// Times and ids made at random differ from one run to the next.
fn plain(text: &str) -> String {
    let mut out = String::new();
    for part in text.split_inclusive(|c: char| !c.is_ascii_alphanumeric()) {
        let word = part.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        out.push_str(match word.len() {
            13 if word.bytes().all(|b| b.is_ascii_digit()) => "<time>",
            12 | 16 | 32 | 64 if word.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => "<id>",
            _ => word,
        });
        out.push_str(&part[word.len()..]);
    }
    out
}

fn texts(wb: &Workbook, sql: &str) -> Vec<Vec<String>> {
    let text = |v: duckdb::types::Value| match v {
        duckdb::types::Value::Text(t) => t,
        other => format!("{other:?}"),
    };
    wb.raw_query(sql).unwrap().into_iter().map(|row| row.into_iter().map(text).collect()).collect()
}

/// The sheets of people, hidden or not: index, id and name.
fn tabs(wb: &Workbook) -> Vec<(u32, u32, String)> {
    let all = wb.sheets().tabs();
    all.into_iter().enumerate().filter(|(_, (_, name, _))| !name.starts_with("_rf_")).map(|(i, (id, name, _))| (i as u32, id, name)).collect()
}

/// What people would see of the workbook with every sheet shown. Left out is which ones are hidden, and the locks,
/// as no change here sets one.
fn sees(wb: &Workbook) -> Pieces {
    let _all = HiddenToo::new();
    let mut out: Pieces = Vec::new();
    for table in wb.list_tables().unwrap().into_iter().map(|t| t.name) {
        let mut add = |what: &str, text: String| out.push((format!("{table}, {what}"), plain(&text)));
        let home = wb.sheet_table(&table).unwrap().unwrap();
        let columns = wb.columns(&table).unwrap();
        let about = |name: &String| columns.iter().find(|c| c.name == *name).map(|c| format!("{} {} {:?} {:?}", c.name, c.sql_type, c.formula, c.formula_language));
        add("columns", home.columns.iter().filter_map(about).collect::<Vec<_>>().join("; "));
        add("place and view", format!("sheet {} column {} {:?}", home.sheet_id, home.column, home.view));
        add("look", serde_json::to_string(&wb.presentation(&table).unwrap()).unwrap());
        add("waiting changes", format!("{:?}", wb.source_drafts(&table).ok()));
        let stored: Vec<String> = home.columns.iter().filter(|c| columns.iter().any(|x| x.name == **c && x.formula.is_none())).map(|c| crate::sql::ident(c)).collect();
        for record in texts(wb, &format!("SELECT _rf_id, _rf_ord, {} FROM main.{} ORDER BY _rf_ord", stored.join(", "), crate::sql::ident(&table))) {
            add(&format!("record {}", record[0]), record[1..].join(" | "));
        }
        for (i, row) in all_rows(wb, view(wb, &table)).iter().enumerate() {
            add(&format!("row {i} as shown"), format!("{row:?}"));
        }
    }
    for (index, _, name) in tabs(wb) {
        let mut add = |what: String, text: String| out.push((format!("{name}!{what}"), plain(&text)));
        for c in wb.comments(index).unwrap() {
            add(format!("{}{}, a comment", column_name(c.column), c.row + 1), format!("{} by {}, resolved {}", c.text, c.author, c.resolved));
        }
        let sheets = wb.sheets();
        let info = sheets.info(index).unwrap();
        add("tab".into(), format!("at {index}, frozen {} x {}, colour {:?}", info.frozen_rows, info.frozen_columns, info.color));
        add("layout".into(), format!("{:?}", sheets.layout(index).unwrap()));
        let block = sheets.fetch(index, 0, 24, 20).unwrap();
        for (r, row) in block.rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate().filter_map(|(c, x)| Some((c, x.as_ref()?))) {
                add(format!("{}{}", column_name(c as u32), r + 1), format!("{} {:?} {:?}", cell.0, cell.1, cell.2));
            }
        }
        add("formats".into(), format!("{:?}", block.styles));
        add("numbers".into(), format!("{:?}", block.numbers));
    }
    out.push(("names".into(), format!("{:?}", wb.sheets().names())));
    for kept in texts(wb, "SELECT key, value FROM _rf_meta WHERE regexp_matches(key, ':[0-9]+$') AND NOT starts_with(key, 'sheet_locks:') ORDER BY key") {
        out.push((kept[0].clone(), plain(&kept[1])));
    }
    out
}

/// What the file holds, table by table, and the undo list as each of the two people sees it. Left out are the
/// sheets and the steps as they are stored: both tell which sheet is hidden.
fn keeps(wb: &Workbook) -> Pieces {
    let mut out: Pieces = Vec::new();
    {
        let _all = HiddenToo::new();
        for (index, _, name) in tabs(wb) {
            let info = wb.sheets().info(index).unwrap();
            out.push((format!("size of {name}"), format!("{} x {}", info.rows, info.columns)));
        }
    }
    for name in texts(wb, "SELECT table_name FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' ORDER BY 1").concat() {
        if name != "_rf_sheets" && name != "_rf_steps" {
            let mut rows: Vec<String> = texts(wb, &format!("SELECT CAST(t AS VARCHAR) FROM main.{} t", crate::sql::ident(&name))).concat().iter().map(|r| plain(r)).collect();
            rows.sort();
            out.push((name, rows.join("\n")));
        }
    }
    for who in ["ana", "ben"] {
        let list = wb.reader().unwrap().steps(Some(who), 100).unwrap();
        let told = |step: &Option<StepInfo>| step.as_ref().map(|s| (s.step, s.label.clone()));
        out.push((format!("what {who} undoes and redoes next"), format!("{:?}, {:?}", told(&list.undo), told(&list.redo))));
        out.extend(list.steps.iter().map(|s| (format!("step {}", s.step), plain(&serde_json::to_string(s).unwrap()))));
    }
    out
}

/// The cells marked as waiting for their result.
fn marks(wb: &Workbook) -> Vec<String> {
    let _all = HiddenToo::new();
    let marked = |(index, _, name): (u32, u32, String)| {
        let stale = wb.sheets().fetch(index, 0, 24, 20).unwrap().stale;
        stale.into_iter().map(|(r, c)| format!("{name}!{}{}", column_name(c), r + 1)).collect::<Vec<_>>()
    };
    tabs(wb).into_iter().flat_map(marked).collect()
}

/// Work out what waits, as the server's task does.
pub(super) fn settle(wb: &mut Workbook) {
    for _ in 0..10 {
        let Some(results) = wb.reader().unwrap().waiting_results().unwrap() else { return };
        wb.store_results(results).unwrap();
    }
    panic!("something still waits");
}

/// Only the sheet `hidden` is hidden, and nobody can name or read it by its place, nor the sheets that the
/// program keeps for itself. Whatever Undo needed to reach them is let go again.
fn in_place(wb: &Workbook, hidden: Option<u32>, when: &str) {
    let all = wb.sheets().tabs();
    for (index, (id, name, is_hidden)) in all.into_iter().enumerate() {
        let shows = |is: bool| if is { "hidden" } else { "shown" };
        let right = name.starts_with("_rf_") || hidden == Some(id);
        assert!(is_hidden == right, "{when}: the sheet {name} is {}, and it was {}", shows(is_hidden), shows(right));
        let sheets = wb.sheets();
        let reached = [sheets.name_of(index as u32).is_ok(), sheets.fetch(index as u32, 0, 1, 1).is_ok(), sheets.list().iter().any(|s| s.name == name)];
        assert_eq!(reached, [!is_hidden; 3], "{when}: whether {name} can be named, can be read and is listed");
    }
}

fn stage(wb: &mut Workbook, when: impl Into<String>, said: String, hidden: Option<u32>) -> Stage {
    let when = when.into();
    in_place(wb, hidden, &when);
    let marks = marks(wb);
    settle(wb);
    Stage { when, said, marks, sees: sees(wb), keeps: keeps(wb) }
}

fn id_of(wb: &Workbook, name: &str) -> u32 {
    tabs(wb).into_iter().find(|t| t.2 == name).unwrap_or_else(|| panic!("no sheet {name}")).1
}

/// Ben hides the sheet with this id.
fn hide(wb: &mut Workbook, id: u32) {
    let index = tabs(wb).into_iter().find(|t| t.1 == id).unwrap().0;
    wb.acting_as("ben", |wb| wb.mutating("sheet_hide", None, |wb| wb.with_sheets(|s| s.hide_sheet(index)))).unwrap();
}

/// An owner locks a cell of `Front`, which has nothing to do with any of the changes here.
fn lock_elsewhere(wb: &mut Workbook) {
    let front = tabs(wb).into_iter().find(|t| t.2 == "Front").unwrap().0;
    let cell = SheetLocks { ranges: vec![LockedCells { area: area("T20"), note: None }], ..Default::default() };
    wb.acting_as("owner", |wb| wb.set_sheet_locks(front, cell)).unwrap();
}

/// Undo or Redo as the server runs it: inside a change, whose own checks come after the step. Without a step
/// it is the latest one of `who`.
pub(super) fn flip(wb: &mut Workbook, who: &str, step: Option<u64>, redo: bool) -> anyhow::Result<Option<StepOutcome>> {
    wb.acting_as(who, |wb| wb.mutating(if redo { "step_redo" } else { "step_undo" }, None, |wb| wb.undo_step(step, redo)))
}

fn told(answer: &anyhow::Result<Option<StepOutcome>>) -> String {
    match answer {
        Ok(Some(done)) => serde_json::to_string(done).unwrap(),
        Ok(None) => "there is nothing to do".into(),
        Err(e) => format!("refused: {e:#}"),
    }
}

/// The step `who` would undo next.
pub(super) fn latest(wb: &Workbook, who: &str) -> u64 {
    wb.reader().unwrap().steps(Some(who), 1).unwrap().undo.expect("a step to undo").step
}

/// Ana makes the change. Ben hides the sheet, after it or before. Ana undoes it, redoes it, and both once more
/// by its number after the workbook was closed and opened and a cell of `Front` was locked. Ends at the first
/// refusal.
fn play(case: Case, hides: Option<&'static str>) -> Vec<Stage> {
    let mut t = (case.book)();
    let there: Vec<u32> = tabs(&t.wb).into_iter().map(|t| t.1).collect();
    let mut hidden = None;
    let put_off = |wb: &mut Workbook| wb.put_off_results(case.first.then_some(0));
    put_off(&mut t.wb);
    if case.first {
        hidden = hides.map(|name| id_of(&t.wb, name));
        hide(&mut t.wb, hidden.unwrap());
    }
    let named = hides.map(|name| id_of(&t.wb, name));
    let mut stages = vec![stage(&mut t.wb, "before the change", String::new(), hidden)];
    case.change.run(&mut t.wb, "ana").unwrap_or_else(|e| panic!("the change itself was refused: {e:#}"));
    if !case.first {
        hidden = named.or_else(|| tabs(&t.wb).into_iter().map(|t| t.1).find(|id| !there.contains(id)));
        hide(&mut t.wb, hidden.expect("the change adds a sheet"));
    }
    stages.push(stage(&mut t.wb, "after the change", String::new(), hidden));
    let step = latest(&t.wb, "ana");
    for (when, redo, again) in [("undone", false, false), ("redone", true, false), ("undone by its number, opened again and with a lock on another sheet", false, true), ("redone by its number", true, true)] {
        if again && !redo {
            t.reopen();
            put_off(&mut t.wb);
            lock_elsewhere(&mut t.wb);
        }
        let answer = flip(&mut t.wb, "ana", again.then_some(step), redo);
        stages.push(stage(&mut t.wb, when, told(&answer), hidden));
        if !matches!(answer, Ok(Some(_))) {
            break;
        }
    }
    stages
}

/// The pieces that differ, with the place where they do.
fn apart(a: &Pieces, b: &Pieces) -> Vec<String> {
    let names: BTreeSet<&String> = a.iter().chain(b).map(|(name, _)| name).collect();
    let text = |pieces: &Pieces, name: &String| pieces.iter().filter(|(n, _)| n == name).map(|(_, text)| text.as_str()).collect::<Vec<_>>().join("\n");
    names.into_iter().filter_map(|name| {
        let (x, y) = (text(a, name), text(b, name));
        let same = x.chars().zip(y.chars()).take_while(|(x, y)| x == y).count();
        let part = |s: &str| s.chars().skip(same.saturating_sub(40)).take(160).collect::<String>();
        (x != y).then(|| format!("{name}: [{}] and [{}]", part(&x), part(&y)))
    }).collect()
}

fn first_few(all: Vec<String>) -> String {
    let more = all.len().saturating_sub(6);
    let few = all.into_iter().take(6).collect::<Vec<_>>().join("\n    ");
    if more > 0 { format!("{few}\n    and {more} more") } else { few }
}

/// The two workbooks were told the same at each stage, and held the same.
fn same_story(shown: &[Stage], hidden: &[Stage]) {
    for (s, h) in shown.iter().zip(hidden) {
        assert!(s.said == h.said, "{}\n    with the sheet hidden: {}\n    with it shown: {}", s.when, h.said, s.said);
        assert!(s.marks == h.marks, "{}: marked as waiting are {:?} with the sheet hidden, and {:?} with it shown", s.when, h.marks, s.marks);
        let differ = [apart(&s.sees, &h.sees), apart(&s.keeps, &h.keeps)].concat();
        assert!(differ.is_empty(), "{}: not the same workbook with the sheet shown and with it hidden\n    {}", s.when, first_few(differ));
    }
    assert_eq!(shown.len(), hidden.len());
}

/// What the two workbooks came to, the one with the sheet shown first.
fn both<T>(shown: JoinHandle<T>, hidden: JoinHandle<T>) -> (T, T) {
    let end = |which: &str, run: JoinHandle<T>| run.join().unwrap_or_else(|e| {
        let why = e.downcast_ref::<String>().map(String::as_str).or(e.downcast_ref::<&str>().copied());
        panic!("with the sheet {which}, {}", why.unwrap_or_default())
    });
    (end("shown", shown), end("hidden", hidden))
}

fn alike(case: Case) {
    let shown = spawn(move || play(case, Some("Spare")));
    let hidden = spawn(move || play(case, case.sheet));
    let (shown, hidden) = both(shown, hidden);
    // With the sheet shown, the step does go back and forth: otherwise nothing would be asked here.
    let [before, after, flips @ ..] = &shown[..] else { unreachable!() };
    assert!(flips.len() == 4, "with the sheet shown, {}: {}", flips[flips.len() - 1].when, flips[flips.len() - 1].said);
    assert!(!apart(&before.sees, &after.sees).is_empty(), "the change changes nothing");
    for (i, flip) in flips.iter().enumerate() {
        let differ = apart(if i % 2 == 0 { &before.sees } else { &after.sees }, &flip.sees);
        assert!(differ.is_empty(), "with the sheet shown, {}: not as it was\n    {}", flip.when, first_few(differ));
    }
    same_story(&shown, &hidden);
}

/// Run `check` for every case, a few at a time, and tell all that went wrong together.
pub(super) fn each<T: std::fmt::Debug + Copy + Send + 'static>(cases: &[T], check: fn(T)) {
    let mut wrong = Vec::new();
    for some in cases.chunks(3) {
        let running: Vec<_> = some.iter().map(|&case| (case, spawn(move || super::watch::within(Duration::from_secs(120), case, check)))).collect();
        wrong.extend(running.into_iter().filter_map(|(case, run)| run.join().unwrap().err().map(|why| format!("{case:?}: {why}"))));
    }
    assert!(wrong.is_empty(), "{} of {} went wrong\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

// ---- Every kind of step ----

/// Changes of a Table itself. They can be made while its sheet is hidden.
const OF_A_TABLE: &[Case] = &[
    on("stock", "values", "", |wb| wb.edit(view(wb, "stock"), &[edit(0, "amount", "50"), edit(4, "region", "r9")]).map(|_| ())),
    on("stock", "rows put in", "", |wb| wb.insert_rows(view(wb, "stock"), 2, 2).map(|_| ())),
    on("stock", "rows deleted", "", |wb| wb.delete_rows(view(wb, "stock"), 1, 2).map(|_| ())),
    on("stock", "a column added", "", |wb| wb.add_column("stock", "remark", "VARCHAR")),
    on("stock", "a column renamed", "", |wb| wb.rename_column("stock", "region", "place")),
    on("stock", "a column moved", "", |wb| wb.set_table_column_order("stock", &["amount", "n", "gross", "region"].map(String::from)).map(|_| ())),
    on("stock", "a column deleted", "", |wb| wb.drop_column("stock", "n")),
    on("stock", "a calculated column added", "", |wb| wb.add_formula_column_as("stock", "twice", "=[@amount]*2", FormulaLanguage::Sheet)),
    on("stock", "another formula", "", |wb| wb.update_formula("stock", "gross", "=[@amount]*3+Calc!$A$2")),
    on("stock", "a calculated column deleted", "", |wb| wb.drop_column("stock", "gross")),
    on("stock", "a calculated column made values", "", |wb| wb.convert_to_values("stock", "gross")),
    on("stock", "the Table renamed", "", |wb| wb.rename_table("stock", "depot").map(|_| ())),
    on("stock", "formats and a row of totals", "", |wb| {
        let bold = CellStyle { b: true, ..Default::default() };
        wb.save_presentation("stock", Presentation { styles: [("amount".to_string(), bold)].into(), totals: [("amount".to_string(), TotalKind::Sum)].into(), ..Default::default() }).map(|_| ())
    }),
];

/// Changes that are made on a shown sheet, which is hidden afterwards. No formula reads the row and the column that
/// go: Undo brings them back, but not the references to them.
const ON_A_SHEET: &[Case] = &[
    on("stock", "sort, filter and a hidden column", "", |wb| {
        let sort = vec![SortKey { column: "amount".into(), desc: true }];
        let filters = vec![Filter { column: "n".into(), op: FilterOp::Gt, value: json!(2) }];
        wb.set_table_view("stock", ViewSpec { sort, filters, hidden: vec!["region".into()], ..spec("stock") }).map(|_| ())
    }),
    Case { book: connected, ..on("orders", "a value that waits for its source", "edit", |wb| wb.guarding_sources(|wb| wb.edit(view(wb, "orders"), &[CellEdit { record: Some(0), ..edit(0, "city", "Oslo") }])).map(|_| ())) },
    on("Calc", "cells", "sheet_set", |wb| put(wb, CALC, &[("A1", "50"), ("B1", "r2"), ("F1", "=COUNTIFS(stock[region],B1)")])),
    on("Calc", "formats of cells", "sheet_style", |wb| wb.with_sheets(|s| s.set_style(CALC, area("A1:B3"), &StylePatch { b: Some(true), num_fmt: Some("0.00".into()), ..Default::default() }))),
    on("Calc", "rows put in on the sheet", "sheet_insert_rows", |wb| rows(wb, CALC, 1, 2)),
    on("Calc", "a row of the sheet deleted", "sheet_delete_rows", |wb| rows(wb, CALC, 3, -1)),
    on("Calc", "a column put in on the sheet", "sheet_insert_columns", |wb| columns(wb, CALC, 1, 1)),
    on("Calc", "a column of the sheet deleted", "sheet_delete_columns", |wb| columns(wb, CALC, 2, -1)),
    on("Calc", "a cell put in", "", |wb| wb.shift_sheet_cells(CALC, area("A2"), CellShift::Down)),
    on("Calc", "cells cut and pasted", "sheet_move", |wb| cut(wb, CALC, "A2:B2", "F5")),
    on("Calc", "a named range", "sheet_define_name", |wb| wb.with_sheets(|s| s.define_name("total", None, "=Calc!$A$3"))),
    on("Calc", "frozen rows, a width, a hidden row and merged cells", "sheet_freeze", |wb| wb.with_sheets(|s| {
        s.freeze(CALC, 1, 1)?;
        s.resize(CALC, Axis::Columns, 1, 1, 200)?;
        s.set_hidden(CALC, Axis::Rows, 7, 1, true)?;
        s.merge(CALC, &area("A9:B9"), MergeMode::Merge)
    })),
    on("Calc", "the colour of the tab", "sheet_color", |wb| wb.with_sheets(|s| s.set_tab_color(CALC, "#112233"))),
    on("Calc", "the sheet renamed", "sheet_rename", |wb| wb.with_sheets(|s| s.rename(CALC, "Plan"))),
    on("Calc", "the tab moved", "sheet_reorder", |wb| wb.with_sheets(|s| s.move_tab(CALC, 0))),
    on("Calc", "a rule, a note and a chart", "set_sheet_rules", |wb| {
        wb.set_sheet_rules(CALC, rules("A1:B9"))?;
        wb.set_cell_note(CALC, 1, 0, "another note")?;
        wb.set_sheet_charts(CALC, vec![chart("c1"), chart("c2")])
    }),
    on("Calc", "a group of rows that is folded", "sheet_outline", |wb| {
        wb.group_lines(CALC, Axis::Rows, 5, 2)?;
        wb.fold_group(CALC, Axis::Rows, 5, 2, true).map(|_| ())
    }),
    on("Calc", "a pivot table", "", |wb| wb.create_pivot(Some(CALC), at("P1"), super::hiddensheets::pivot(PivotSource::Table { table: "stock".into() }, "region", "amount")).map(|_| ())),
    on("Calc", "a data table", "sheet_data_table_set", data_table),
    Case { book: with_data_table, ..on("Calc", "the value that a data table goes by", "sheet_set", |wb| put(wb, CALC, &[("A1", "50"), ("N1", "=A1*20")])) },
    on("Calc", "cells made a Table", "", |wb| wb.range_to_table(CALC, area("H1:I3"), "goods", true).map(|_| ())),
    Case { book: with_goods, ..on("Calc", "a Table made cells", "", |wb| wb.table_to_range("goods").map(|_| ())) },
    on("stock", "a column put in beside the Table", "sheet_insert_columns", |wb| columns(wb, STOCK, 0, 1)),
    on("stock", "the Table and the cells beside it at once", "", |wb| {
        let record = wb.reader()?.view_records(view(wb, "stock"), 0, 1)?.ids[0];
        wb.area_write(STOCK, view(wb, "stock"), &[CellEdit { record: Some(record), ..edit(0, "n", "77") }], &[sheet_input(0, 1, "78")]).map(|_| ())
    }),
    on("stock", "the Table renamed with its sheet", "", |wb| wb.rename_table_and_sheet("stock", "depot").map(|_| ())),
    on("Calc", "the sheet copied", "sheet_duplicate", |wb| {
        let copy = wb.with_sheets(|s| s.duplicate(CALC))?.index;
        wb.copy_sheet_things(CALC, copy)
    }),
    on("stock", "another sheet deleted that reads the Table", "sheet_delete", |wb| wb.delete_sheet(EXTRA)),
];

/// A Table whose sheet is hidden is undone and redone as any other. Its sheet was hidden after the change, and for
/// every second one also before it.
#[test]
fn a_change_of_a_table_is_undone_alike_on_a_hidden_and_on_a_shown_sheet() {
    let hidden_before: Vec<Case> = OF_A_TABLE.iter().step_by(2).map(|c| Case { first: true, ..*c }).collect();
    each(&[OF_A_TABLE, &hidden_before[..]].concat(), alike);
}

/// A sheet that was hidden after a change is no reason to refuse its Undo, and Undo does not show it.
#[test]
fn a_change_on_a_sheet_is_undone_alike_after_it_was_hidden() {
    each(ON_A_SHEET, alike);
}

/// A step that added a sheet takes it away again although somebody hid it. When Redo brings it back, it is
/// hidden as it was: only the step that hid it shows it.
#[test]
fn a_sheet_that_was_added_and_then_hidden_goes_and_comes_back_hidden() {
    fn adds(name: &'static str, op: &'static str, change: fn(&mut Workbook) -> anyhow::Result<()>) -> Case {
        Case { sheet: None, ..on("", name, op, change) }
    }
    each(&[
        adds("a sheet added", "sheet_create", |wb| wb.with_sheets(|s| s.create("New")).map(|_| ())),
        adds("a sheet copied", "sheet_duplicate", |wb| {
            let copy = wb.with_sheets(|s| s.duplicate(CALC))?.index;
            wb.copy_sheet_things(CALC, copy)
        }),
        adds("cells made a Table on a sheet of its own", "", |wb| {
            let made = wb.range_to_table(CALC, area("A1:B2"), "goods", false)?;
            assert!(!made.in_place);
            Ok(())
        }),
    ], alike);
}

/// Changes of every kind to a Table and the cells beside it, undone one after the other to the start and
/// redone to the end. The sheet is hidden before the first Undo, or after some of them.
#[test]
fn many_steps_in_a_row_are_undone_and_redone_on_a_hidden_sheet() {
    fn walk(seed: u64, hide_table: bool, later: usize) -> Vec<Stage> {
        let (mut t, sheet) = workbook();
        let spare = t.wb.with_sheets(|s| s.create("Spare")).unwrap().id;
        let id = if hide_table { t.wb.sheets().sheet_id(sheet).unwrap() } else { spare };
        let mut dice = Dice(seed);
        for k in 0..16 {
            t.wb.acting_as("ana", |wb| Ok(change(wb, sheet, &mut dice, k))).unwrap();
        }
        let made = t.wb.steps(500).unwrap().steps.iter().filter(|s| s.actor.as_deref() == Some("ana")).count();
        assert!(made > later + 3, "seed {seed} makes {made} steps");
        let (mut stages, mut hidden) = (Vec::new(), None);
        for i in 0..2 * made {
            if i == later {
                hide(&mut t.wb, id);
                hidden = Some(id);
            }
            if i == made {
                t.reopen();
            }
            let redo = i >= made;
            let answer = flip(&mut t.wb, "ana", None, redo);
            stages.push(stage(&mut t.wb, format!("{} {} of {made}", if redo { "redone" } else { "undone" }, i % made + 1), told(&answer), hidden));
            if !matches!(answer, Ok(Some(_))) {
                break;
            }
        }
        assert!(hide_table || stages.len() == 2 * made, "with the sheet shown, {}: {}", stages[stages.len() - 1].when, stages[stages.len() - 1].said);
        stages
    }
    each(&[(1, 0), (2, 0), (3, 4)], |(seed, later)| {
        let shown = spawn(move || walk(seed, false, later));
        let hidden = spawn(move || walk(seed, true, later));
        let (shown, hidden) = both(shown, hidden);
        same_story(&shown, &hidden);
    });
}

/// A change of rows is also undone by its revision, and a change of cells by the Undo that only knows cells.
#[test]
fn the_older_ways_to_undo_reach_a_hidden_sheet() {
    let mut t = book();
    Change("", |wb| wb.edit(view(wb, "stock"), &[edit(0, "amount", "50")]).map(|_| ())).run(&mut t.wb, "ana").unwrap();
    let edited = t.wb.revision().unwrap();
    Change("sheet_set", |wb| put(wb, CALC, &[("A1", "50")])).run(&mut t.wb, "ana").unwrap();
    for name in ["stock", "Calc"] {
        let id = id_of(&t.wb, name);
        hide(&mut t.wb, id);
    }
    // `Front` adds the amounts up: 42, or 92 with the change. It doubles a sum of `Calc`: 24, or 114 with it.
    type Way<'a> = (&'a str, &'a dyn Fn(&mut Workbook) -> anyhow::Result<bool>, &'a str, &'a str);
    let ways: [Way; 5] = [
        ("undo of rows by their revision", &|wb| Ok(wb.undo_change(Some(edited), false)?.is_some()), "A1", "42"),
        ("redo of rows", &|wb| Ok(wb.undo_change(None, true)?.is_some()), "A1", "92"),
        ("undo of rows", &|wb| Ok(wb.undo_change(None, false)?.is_some()), "A1", "42"),
        ("undo of cells", &|wb| Ok(wb.undo_sheet_step(false)?.changed), "A3", "24"),
        ("redo of cells", &|wb| Ok(wb.undo_sheet_step(true)?.changed), "A3", "114"),
    ];
    let wrong: Vec<String> = ways.iter().filter_map(|(name, way, cell, right)| {
        let done = t.wb.acting_as("ana", way).map_err(|e| format!("{e:#}"));
        let shows = cell_text(&t.wb, FRONT, at(cell).0, at(cell).1).unwrap_or_default();
        (done != Ok(true) || shows != *right).then(|| format!("{name}: {done:?}, {cell} shows {shows} and not {right}"))
    }).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// ---- What is refused ----

/// Ana does something, Ben something else since, and then Ana wants to undo hers (or, having undone it before
/// Ben came, to redo it).
#[derive(Clone, Copy)]
struct Refusal {
    name: &'static str,
    sheet: &'static str,
    ana: Change,
    ben: Change,
    redo: bool,
    /// What she is told, in part.
    words: &'static str,
}

impl std::fmt::Debug for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}{}", if self.redo { "Redo: " } else { "" }, self.name)
    }
}

const fn stops(sheet: &'static str, name: &'static str, words: &'static str, ana: Change, ben: Change) -> Refusal {
    Refusal { name, sheet, ana, ben, redo: false, words }
}

const AMOUNT: Change = Change("", |wb| wb.edit(view(wb, "stock"), &[edit(0, "amount", "50")]).map(|_| ()));
const SORT: Change = Change("", |wb| wb.set_table_view("stock", ViewSpec { sort: vec![SortKey { column: "amount".into(), desc: true }], ..spec("stock") }).map(|_| ()));
const CELL: Change = Change("sheet_set", |wb| put(wb, CALC, &[("A1", "50")]));
const RULE: Change = Change("", |wb| wb.set_sheet_rules(CALC, rules("A1:B9")));
const NOTHING: Change = Change("", |_| Ok(()));

fn lock(wb: &mut Workbook, sheet: u32, locks: SheetLocks) -> anyhow::Result<()> {
    wb.set_sheet_locks(sheet, locks)
}

fn whole() -> SheetLocks {
    SheetLocks { sheet: true, ..Default::default() }
}

const REFUSALS: &[Refusal] = &[
    stops("stock", "a value that somebody else changed", "it set was changed or deleted", AMOUNT, Change("", |wb| wb.edit(view(wb, "stock"), &[edit(0, "amount", "7")]).map(|_| ()))),
    stops("stock", "a record that is gone", "deleted with the row", AMOUNT, Change("", |wb| wb.delete_rows(view(wb, "stock"), 0, 1).map(|_| ()))),
    stops("stock", "a column that is gone", "was deleted since", Change("", |wb| wb.edit(view(wb, "stock"), &[edit(0, "n", "50")]).map(|_| ())), Change("", |wb| wb.drop_column("stock", "n"))),
    stops("stock", "a column with yet another name", "undo that rename first", Change("", |wb| wb.rename_column("stock", "n", "number")), Change("", |wb| wb.rename_column("stock", "number", "count"))),
    stops("stock", "another sort", "the sort of", SORT, Change("", |wb| wb.set_table_view("stock", ViewSpec { sort: vec![SortKey { column: "n".into(), desc: true }], ..spec("stock") }).map(|_| ()))),
    stops("stock", "another order of the columns", "another order since", Change("", |wb| wb.set_table_column_order("stock", &["amount", "n", "gross", "region"].map(String::from)).map(|_| ())), Change("", |wb| wb.set_table_column_order("stock", &["region", "n", "gross", "amount"].map(String::from)).map(|_| ()))),
    stops("stock", "another formula since", "the formula of", Change("", |wb| wb.update_formula("stock", "gross", "=[@amount]*3")), Change("", |wb| wb.update_formula("stock", "gross", "=[@amount]*4"))),
    stops("stock", "another look since", "looks changed since", Change("", |wb| wb.save_presentation("stock", Presentation { frozen: 1, ..Default::default() }).map(|_| ())), Change("", |wb| wb.save_presentation("stock", Presentation { frozen: 2, ..Default::default() }).map(|_| ()))),
    stops("Calc", "a cell that somebody else changed", "A1 changed since", CELL, Change("sheet_set", |wb| put(wb, CALC, &[("A1", "6")]))),
    stops("Calc", "cells that moved", "were moved since (“insert rows”)", CELL, Change("sheet_insert_rows", |wb| rows(wb, CALC, 0, 1))),
    stops("Calc", "other frozen rows", "layout or settings were changed since (“freeze”)", Change("sheet_freeze", |wb| wb.with_sheets(|s| s.freeze(CALC, 1, 0))), Change("sheet_freeze", |wb| wb.with_sheets(|s| s.freeze(CALC, 2, 0)))),
    stops("Calc", "cells typed below rows that were put in", "cells of the sheet were changed since (“edit”)", Change("sheet_insert_rows", |wb| rows(wb, CALC, 1, 1)), Change("sheet_set", |wb| put(wb, CALC, &[("F9", "6")]))),
    stops("Calc", "another rule", "changed since", RULE, Change("", |wb| wb.set_sheet_rules(CALC, rules("A1:A2")))),
    // Locks.
    stops("stock", "a value on a locked sheet", "the table stock lies on a locked sheet", AMOUNT, Change("", |wb| lock(wb, STOCK, whole()))),
    stops("stock", "a sort on a locked sheet that allows none", "sorting is not allowed there", SORT, Change("", |wb| lock(wb, STOCK, SheetLocks { allow: crate::SheetAllowed { sort: false, ..Default::default() }, ..whole() }))),
    stops("Calc", "a cell on a locked sheet", "Calc", CELL, Change("", |wb| lock(wb, CALC, whole()))),
    stops("Calc", "a locked cell", "Calc", CELL, Change("", |wb| lock(wb, CALC, SheetLocks { ranges: vec![LockedCells { area: area("A1:A2"), note: None }], ..Default::default() }))),
    stops("Calc", "rows put in on a locked sheet", "Calc", Change("sheet_insert_rows", |wb| rows(wb, CALC, 1, 1)), Change("", |wb| lock(wb, CALC, whole()))),
    stops("Calc", "a rule of a locked sheet", "the sheet is locked", RULE, Change("", |wb| lock(wb, CALC, whole()))),
    stops("Calc", "a note of a locked sheet", "the sheet is locked", Change("", |wb| wb.set_cell_note(CALC, 1, 0, "another note")), Change("", |wb| lock(wb, CALC, whole()))),
    stops("Calc", "cells made a Table on a locked sheet", "the sheet is locked", Change("", |wb| wb.range_to_table(CALC, area("H1:I3"), "goods", true).map(|_| ())), Change("", |wb| lock(wb, CALC, whole()))),
    stops("Calc", "the lock itself", "locks are set and taken off in Locked cells", Change("", |wb| lock(wb, CALC, whole())), NOTHING),
    // Redo.
    Refusal { redo: true, ..stops("stock", "a value that somebody else changed", "it set was changed or deleted", AMOUNT, Change("", |wb| wb.edit(view(wb, "stock"), &[edit(0, "amount", "7")]).map(|_| ()))) },
    Refusal { redo: true, ..stops("stock", "a value on a locked sheet", "the table stock lies on a locked sheet", AMOUNT, Change("", |wb| lock(wb, STOCK, whole()))) },
    Refusal { redo: true, ..stops("Calc", "cells that moved", "were moved since (“insert rows”)", CELL, Change("sheet_insert_rows", |wb| rows(wb, CALC, 0, 1))) },
    Refusal { redo: true, ..stops("Calc", "a rule of a locked sheet", "the sheet is locked", RULE, Change("", |wb| lock(wb, CALC, whole()))) },
    Refusal { redo: true, ..stops("Calc", "cells made a Table on a locked sheet", "the sheet is locked", Change("", |wb| wb.range_to_table(CALC, area("H1:I3"), "goods", true).map(|_| ())), Change("", |wb| lock(wb, CALC, whole()))) },
];

/// What Ana is told when she is refused, and whether it is a conflict with cells that moved (none: no conflict).
fn refused(case: Refusal, hides: &'static str) -> Option<(String, Option<bool>)> {
    let mut t = book();
    case.ana.run(&mut t.wb, "ana").unwrap_or_else(|e| panic!("what Ana does was refused: {e:#}"));
    let step = t.wb.revision().unwrap();
    if case.redo {
        flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    }
    case.ben.run(&mut t.wb, "ben").unwrap_or_else(|e| panic!("what Ben does was refused: {e:#}"));
    let id = id_of(&t.wb, hides);
    hide(&mut t.wb, id);
    settle(&mut t.wb);
    let before = fingerprint(&t.wb);
    let by_number = flip(&mut t.wb, "ana", Some(step), case.redo).err()?;
    assert_eq!(fingerprint(&t.wb), before, "a refusal changes nothing");
    in_place(&t.wb, Some(id), "after the refusal");
    let next = flip(&mut t.wb, "ana", None, case.redo).expect_err("refused by its number, done without it");
    assert_eq!(format!("{next:#}"), format!("{by_number:#}"));
    t.reopen();
    let again = flip(&mut t.wb, "ana", Some(step), case.redo).expect_err("refused, and done after opening the workbook");
    assert_eq!(format!("{again:#}"), format!("{by_number:#}"));
    Some((format!("{by_number:#}"), by_number.downcast_ref::<Conflict>().map(|c| c.moved)))
}

/// The sheet with the data is hidden, as in many workbooks, and there is a lock on some other sheet. A change of
/// the Table, or of what its calculated column reads, has nothing to do with that lock. It is made, undone and
/// redone as with the sheet shown.
#[test]
fn a_lock_elsewhere_does_not_stop_work_that_reaches_a_hidden_table() {
    fn there_and_back(case: Case, hides: &str) -> (String, Pieces) {
        let mut t = book();
        lock_elsewhere(&mut t.wb);
        let id = id_of(&t.wb, hides);
        hide(&mut t.wb, id);
        let said = match case.change.run(&mut t.wb, "ana") {
            Err(e) => format!("the change itself is refused: {e:#}"),
            Ok(()) => [false, true].map(|redo| told(&flip(&mut t.wb, "ana", None, redo))).join(", and "),
        };
        (said, sees(&t.wb))
    }
    let reaches = |name: &'static str, change: Change| Case { change, ..on("stock", name, "", |_| Ok(())) };
    let cases = [
        reaches("a value of the Table", AMOUNT),
        reaches("the value that its column reads", CELL),
        reaches("a row put in above that value", Change("sheet_insert_rows", |wb| rows(wb, CALC, 0, 1))),
        reaches("the sheet of that value renamed", Change("sheet_rename", |wb| wb.with_sheets(|s| s.rename(CALC, "Plan")))),
    ];
    each(&cases, |case| {
        let (shown, hidden) = both(spawn(move || there_and_back(case, "Spare")), spawn(move || there_and_back(case, "stock")));
        assert!(!shown.0.contains("refused"), "with the sheet shown: {}", shown.0);
        assert_eq!(hidden.0, shown.0);
        let differ = apart(&shown.1, &hidden.1);
        assert!(differ.is_empty(), "not the same workbook\n    {}", first_few(differ));
    });
}

/// Later work and locks stand in the way of Undo on a hidden sheet as on a shown one, and it says so in the
/// same words.
#[test]
fn what_undo_refuses_on_a_shown_sheet_it_refuses_alike_on_a_hidden_one() {
    each(REFUSALS, |case| {
        let shown = spawn(move || refused(case, "Spare"));
        let hidden = spawn(move || refused(case, case.sheet));
        let (shown, hidden) = both(shown, hidden);
        let shown = shown.expect("nothing is refused with the sheet shown");
        assert!(shown.0.contains(case.words), "with the sheet shown it says: {}", shown.0);
        let Some(hidden) = hidden else { panic!("it is done with the sheet hidden; with it shown it is refused: {}", shown.0) };
        assert!(hidden == shown, "\n    with the sheet hidden: {hidden:?}\n    with it shown: {shown:?}");
    });
}

/// Locked cells of a sheet keep it there: the step that added it cannot take it away, hidden or not.
#[test]
fn a_hidden_sheet_with_locked_cells_is_not_taken_away_by_undo() {
    let mut said = Vec::new();
    for hides in [false, true] {
        let mut t = book();
        Change("sheet_create", |wb| wb.with_sheets(|s| s.create("New")).map(|_| ())).run(&mut t.wb, "ana").unwrap();
        let (index, new, _) = tabs(&t.wb).into_iter().find(|t| t.2 == "New").unwrap();
        t.wb.acting_as("ben", |wb| lock(wb, index, SheetLocks { ranges: vec![LockedCells { area: area("A1"), note: None }], ..Default::default() })).unwrap();
        let id = if hides { new } else { id_of(&t.wb, "Spare") };
        hide(&mut t.wb, id);
        said.push(told(&flip(&mut t.wb, "ana", None, false)));
        assert!(tabs(&t.wb).iter().any(|t| t.1 == new), "hidden {hides}: the sheet is gone");
    }
    assert!(said[0].contains("the sheet holds locked cells and cannot be deleted"), "{}", said[0]);
    assert_eq!(said[1], said[0]);
}

/// Everyone who edits may hide a sheet, but only an owner, or who knows its password, takes its lock off. So a
/// lock holds as well once the sheet is hidden: for the person who made the step, for somebody else who takes it
/// from the history by its number, and for the agent that made it.
#[test]
fn hiding_a_locked_sheet_is_no_way_around_its_lock() {
    let ana = [
        ("a rule", RULE),
        ("a note", Change("sheet_note_set", |wb| wb.set_cell_note(CALC, 1, 0, "another note"))),
        ("a page setup", Change("set_sheet_page_setup", |wb| wb.set_sheet_page_setup(CALC, crate::PageSetup { landscape: true, ..Default::default() }))),
        ("a group of rows", Change("sheet_group", |wb| wb.group_lines(CALC, Axis::Rows, 5, 2).map(|_| ()))),
    ];
    let bot = ("a chart", Change("create_chart", |wb| wb.set_sheet_charts(CALC, vec![chart("c1"), chart("c2")])));
    let beside = |wb: &Workbook| texts(wb, "SELECT key, value FROM _rf_meta WHERE regexp_matches(key, ':[0-9]+$') ORDER BY key");
    let mut wrong = Vec::new();
    for (redo, hides) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut t = book();
        let mut steps = Vec::new();
        for (what, change) in ana {
            change.run(&mut t.wb, "ana").unwrap();
            steps.push((what, latest(&t.wb, "ana"), ["ana", "ben"]));
        }
        t.wb.by_agent("agent:bot", Some("run"), |wb| bot.1.run(wb, "agent:bot")).unwrap();
        steps.push((bot.0, latest(&t.wb, "agent:bot"), ["agent:bot", "ben"]));
        if redo {
            for (_, step, _) in &steps {
                flip(&mut t.wb, "ana", Some(*step), false).unwrap().unwrap();
            }
        }
        t.wb.acting_as("owner", |wb| lock(wb, CALC, whole())).unwrap();
        if hides {
            let id = id_of(&t.wb, "Calc");
            hide(&mut t.wb, id);
        }
        let locked = beside(&t.wb);
        for (what, step, people) in steps {
            for who in people {
                let answer = told(&flip(&mut t.wb, who, Some(step), redo));
                let refused = answer.starts_with("refused: ") && answer.contains("Calc: the sheet is locked; nothing was changed.");
                if !refused || beside(&t.wb) != locked {
                    let (did, sheet) = (if redo { "redid" } else { "undid" }, if hides { "hidden" } else { "shown" });
                    wrong.push(format!("{who} {did} {what} of the locked sheet, which is {sheet}: {answer}"));
                    // For the next one all is as it was.
                    let _ = flip(&mut t.wb, who, Some(step), !redo);
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} times\n{}", wrong.len(), wrong.join("\n"));
}

// ---- Hiding and showing are steps too ----

/// Undo of the step that hid a sheet shows it, and Redo hides it again. Nothing else does, in whatever order
/// the steps are taken back.
#[test]
fn only_the_step_that_hid_a_sheet_shows_it_again() {
    let hides = |wb: &mut Workbook, who: &str| {
        let index = tabs(wb).into_iter().find(|t| t.2 == "Calc").unwrap().0;
        wb.acting_as(who, |wb| wb.mutating("sheet_hide", None, |wb| wb.with_sheets(|s| s.hide_sheet(index)))).unwrap();
        latest(wb, who)
    };
    let shows = |wb: &mut Workbook, who: &str| wb.acting_as(who, |wb| wb.mutating("sheet_unhide", None, |wb| wb.with_sheets(|s| s.unhide_sheet("Calc")))).unwrap();
    // The cell, and whether the sheet is hidden.
    let now = |t: &TempWb| {
        let _all = HiddenToo::new();
        let cell = cell_text(&t.wb, CALC, 0, 0).unwrap();
        (cell, t.wb.sheets().tabs()[CALC as usize].2)
    };
    let is = |cell: &str, hidden: bool| (cell.to_string(), hidden);
    let mut t = book();
    Change("sheet_set", |wb| put(wb, CALC, &[("A1", "50")])).run(&mut t.wb, "ana").unwrap();
    let typed = latest(&t.wb, "ana");
    let hid = hides(&mut t.wb, "ana");
    assert_eq!(now(&t), is("50", true));
    // One after the other.
    for (redo, right) in [(false, is("50", false)), (false, is("5", false)), (true, is("50", false)), (true, is("50", true))] {
        flip(&mut t.wb, "ana", None, redo).unwrap().unwrap();
        assert_eq!(now(&t), right, "redo {redo}");
    }
    // The cell first, from the list: the sheet stays hidden until its own step is undone.
    for (step, redo, right) in [(typed, false, is("5", true)), (hid, false, is("5", false)), (typed, true, is("50", false)), (hid, true, is("50", true))] {
        flip(&mut t.wb, "ana", Some(step), redo).unwrap_or_else(|e| panic!("step {step}, redo {redo}: {e:#}")).unwrap();
        assert_eq!(now(&t), right, "step {step}, redo {redo}");
    }
    // Ben showed it since and hid it once more: what Ana's step did is not hers to take back any more.
    shows(&mut t.wb, "ben");
    let before = fingerprint(&t.wb);
    let e = format!("{:#}", flip(&mut t.wb, "ana", Some(hid), false).unwrap_err());
    assert!(e.contains("(“show sheet”); nothing was changed"), "{e}");
    assert_eq!(fingerprint(&t.wb), before);
    hides(&mut t.wb, "ben");
    assert!(flip(&mut t.wb, "ana", Some(hid), false).is_err());
    assert_eq!(now(&t), is("50", true));
}
