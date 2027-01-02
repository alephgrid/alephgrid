//! What Undo brings back after a sheet, cells or a calculated column were taken away (#433).
//!
//! When one person undoes it at once, all is as it was: the text of every formula, and what it shows. When
//! somebody moved, renamed or removed something in between, a formula that comes back reads the same cells as
//! before, wherever these stand now, or Undo is refused, changes nothing, and says what stands in the way. No
//! formula reads an address that means another cell by now. What is right is taken from a second workbook, in
//! which nothing was taken away.
use super::hiddenundo::{area, at, columns, cut, each, flip, latest, put, rows, settle, Change, Made};
use super::*;
use crate::sheets::column_name;
use std::collections::{BTreeMap, BTreeSet};

// ---- What a workbook holds ----

/// The text in each filled cell and what the cell shows, by its place. Names and calculated columns are in it too.
pub(super) type Places = BTreeMap<String, (String, String)>;

pub(super) fn all(wb: &mut Workbook) -> Places {
    settle(wb);
    let mut out = Places::new();
    {
        let sheets = wb.sheets();
        let list = sheets.list();
        for sheet in &list {
            let block = sheets.fetch(sheet.index, 0, 24, 24).unwrap();
            for (row, cells) in (0u32..).zip(&block.rows) {
                for (column, cell) in (0u32..).zip(cells).filter_map(|(column, cell)| Some((column, cell.as_ref()?))) {
                    let waits = if block.stale.contains(&(row, column)) { ", marked as waiting" } else { "" };
                    let text = cell.2.clone().unwrap_or_else(|| cell.0.clone());
                    out.insert(format!("{}!{}{}", sheet.name, column_name(column), row + 1), (text, format!("{}{waits}", cell.0)));
                }
            }
        }
        for name in sheets.names() {
            let home = name.scope.and_then(|index| list.iter().find(|s| s.index == index)).map_or("the workbook", |s| s.name.as_str());
            out.insert(format!("the name {}", name.name), (name.refers_to, format!("a name of {home}")));
        }
    }
    for table in wb.list_tables().unwrap().into_iter().map(|t| t.name) {
        let calculated: Vec<(String, String)> = wb.columns(&table).unwrap().into_iter().filter_map(|c| Some((c.name, c.formula?))).collect();
        if calculated.is_empty() {
            continue;
        }
        let order = wb.sheet_table(&table).unwrap().unwrap().columns;
        let records = all_rows(wb, wb.shared.table_view(&table).id);
        for (name, formula) in calculated {
            let at = order.iter().position(|c| *c == name).unwrap();
            let shows: Vec<String> = records.iter().map(|r| r[at].to_string()).collect();
            out.insert(format!("{table}[{name}]"), (formula, shows.join(", ")));
        }
    }
    out
}

/// What is not as it should be, of the places that start with one of these.
pub(super) fn differ(right: &Places, now: &Places, places: &[&str]) -> Vec<String> {
    let names: BTreeSet<&String> = right.keys().chain(now.keys()).filter(|name| places.iter().any(|start| name.starts_with(start))).collect();
    let told = |held: Option<&(String, String)>| match held {
        None => "nothing".to_string(),
        Some((text, shows)) if text == shows => text.clone(),
        Some((text, shows)) => format!("{text} that shows {shows}"),
    };
    let wrong = names.into_iter().filter(|name| right.get(*name) != now.get(*name));
    wrong.map(|name| format!("{name}: {}, and not {}", told(now.get(name)), told(right.get(name)))).collect()
}

/// Nothing is lost at the start: otherwise a story would compare one error with another.
pub(super) fn sound(places: Places) -> Places {
    let errors: Vec<_> = places.iter().filter(|(_, (text, shows))| text.contains("#REF!") || shows.starts_with('#')).collect();
    assert!(errors.is_empty(), "there are errors at the start: {errors:?}");
    places
}

pub(super) fn index_of(wb: &Workbook, name: &str) -> u32 {
    let list = wb.sheets().list();
    list.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("the sheet {name} is not there")).index
}

/// 50 records of r1 with amounts that add up to 1225, 30 of r2 (1935) and 20 of r3 (1790): 4950 in all.
pub(super) fn sales(wb: &mut Workbook) {
    wb.create_table_from_query("sales", "SELECT CASE WHEN i < 50 THEN 'r1' WHEN i < 80 THEN 'r2' ELSE 'r3' END AS region, i AS amount FROM range(100) r(i)").unwrap();
}

/// A Table of three records: n = 1, 2, 3.
pub(super) fn small(wb: &mut Workbook, table: &str) {
    wb.create_table_from_query(table, "SELECT i::INTEGER AS n FROM range(1, 4) r(i)").unwrap();
}

// ---- One person, at once ----

/// The sheets of [`summary`] by index. `sales` is the first.
const SUMMARY: u32 = 1;
const FRONT: u32 = 2;

/// A summary as people make them: labels and numbers, and formulas over the Table that read these. Either the whole
/// sheet goes, or the cells A2:D2 do, and those below move up.
fn summary() -> TempWb {
    static BOOK: Made = Made::by(make_summary);
    BOOK.copy()
}

fn make_summary() -> TempWb {
    let mut t = TempWb::new();
    let wb = &mut t.wb;
    sales(wb);
    wb.with_sheets(|s| ["Summary", "Front"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    put(wb, SUMMARY, &[("A1", "region"), ("A2", "r1"), ("A3", "r2"), ("A4", "r3"), ("D2", "2"), ("D3", "3"), ("D4", "4")]).unwrap();
    wb.with_sheets(|s| {
        s.define_name("share", None, "=Summary!$D$3")?;
        s.define_name("part", Some(SUMMARY), "=Summary!$D$4")
    }).unwrap();
    put(wb, SUMMARY, &[
        // In the cells that go: they read a cell, and a range.
        ("B2", "=SUMIFS(sales[amount],sales[region],A2)"),
        ("C2", "=SUM(sales[amount],D2:D3)"),
        // Below: a cell, a name, and a cell.
        ("B3", "=SUMIFS(sales[amount],sales[region],$A$3)"),
        ("C3", "=SUM(sales[amount])*share"),
        ("B4", "=COUNTIFS(sales[region],A4)"),
        // Beside: one that fills two cells, a cell, and a range.
        ("E1", "=TAKE(FILTER(sales[amount],sales[amount]>D3),2)"),
        ("F1", "=COUNTIFS(sales[region],A3)"),
        ("F2", "=SUM(sales[amount],Summary!$D$3:$D$4)"),
        // Without a Table.
        ("G1", "=A2&A3"),
        ("G2", "=SUM(B2:B3)"),
        ("G3", "=part+1"),
    ]).unwrap();
    put(wb, FRONT, &[("A1", "=SUM(sales[amount])*share"), ("A2", "=Summary!B2+1")]).unwrap();
    t
}

const DELETE_SUMMARY: Change = Change("sheet_delete", |wb| wb.delete_sheet(SUMMARY));
const CELLS_OUT: Change = Change("", |wb| wb.shift_sheet_cells(SUMMARY, area("A2:D2"), CellShift::Up));

/// Ana makes the change, undoes it, redoes it and undoes it once more, and then the same with the workbook opened
/// again before each of these. Tells what is not as it was before the change, or after it.
pub(super) fn there_and_back(way: &str, book: fn() -> TempWb, change: Change) -> Vec<String> {
    let mut wrong = Vec::new();
    for opens in ["", " in the workbook opened again"] {
        let mut t = book();
        let before = sound(all(&mut t.wb));
        change.run(&mut t.wb, "ana").unwrap();
        let after = all(&mut t.wb);
        for (when, redo) in [("undone", false), ("redone", true), ("undone once more", false)] {
            if !opens.is_empty() {
                t.reopen();
            }
            let done = flip(&mut t.wb, "ana", None, redo);
            assert!(matches!(done, Ok(Some(_))), "{way}, and not {when}{opens}: {done:?}");
            let right = if redo { &after } else { &before };
            wrong.extend(differ(right, &all(&mut t.wb), &[""]).iter().map(|d| format!("{way}, {when}{opens}: {d}")));
        }
    }
    wrong
}

/// Delete a sheet, or take cells out so that those below move up, and press Undo: all is as it was. So it is after
/// Redo and Undo again, and when the workbook was opened again in between.
#[test]
fn what_one_person_takes_away_comes_back_at_once_as_it_was() {
    let start = all(&mut summary().wb);
    assert_eq!(["B2", "C2", "C3", "E2", "F2"].map(|cell| start[&format!("Summary!{cell}")].1.clone()), ["1225", "4955", "14850", "5", "4957"]);
    let wrong = [there_and_back("the sheet deleted", summary, DELETE_SUMMARY), there_and_back("cells taken out", summary, CELLS_OUT)].concat();
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// The same for formulas over Tables that read the cells that go, and stay where they are: beside these, on another
/// sheet, and in a calculated column. Without a Table they are right (`Summary!G1`).
#[test]
fn formulas_that_stay_read_the_cells_again_that_were_taken_out() {
    fn with_readers() -> TempWb {
        let mut t = summary();
        let wb = &mut t.wb;
        put(wb, SUMMARY, &[("F3", "=COUNTIFS(sales[region],$A$2)"), ("F4", "=SUM(sales[amount],D2:D4)")]).unwrap();
        put(wb, FRONT, &[("A3", "=COUNTIFS(sales[region],Summary!$A$2)")]).unwrap();
        small(wb, "goods");
        wb.add_formula_column_as("goods", "x", "=[@n]*Summary!$D$2", FormulaLanguage::Sheet).unwrap();
        t
    }
    let wrong = there_and_back("cells taken out", with_readers, CELLS_OUT);
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// A web address on a cell is part of the sheet as well.
#[test]
fn the_links_of_a_deleted_sheet_come_back_with_it() {
    let mut t = summary();
    t.wb.with_sheets(|s| s.set_cell_link(SUMMARY, 6, 0, "https://example.com/", Some("more"))).unwrap();
    let links = |wb: &Workbook| wb.sheets().cell_links(SUMMARY).unwrap();
    let before = links(&t.wb);
    assert_eq!(before.len(), 1);
    DELETE_SUMMARY.run(&mut t.wb, "ana").unwrap();
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    assert_eq!(links(&t.wb), before);
}

// ---- Somebody else, in between ----

/// Sheets of [`book`] by index. `sales` is the first. What is taken away stands to the right of `Other`.
const REPORT: u32 = 1;
const OTHER: u32 = 2;
const NOTES: u32 = 4;

/// What is taken away here reads `Report`, and each formula has cells of its own there: what a formula that is there
/// reads is followed for the others too. They read row 1, and ranges in the rows 3 and 4.
///
/// `Calc` has formulas over the Table that read a cell, a range, cells of `Calc` itself and a name. `Notes` has
/// formulas without a Table, and two names of its own. `Other` reads both. Then there are Tables with a calculated
/// column: n times a cell of `Report` that holds 2.
fn book() -> TempWb {
    static BOOK: Made = Made::by(make_book);
    BOOK.copy()
}

fn make_book() -> TempWb {
    let mut t = TempWb::new();
    let wb = &mut t.wb;
    sales(wb);
    wb.with_sheets(|s| ["Report", "Other", "Calc", "Notes"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    put(wb, REPORT, &[
        ("B1", "r1"), ("C1", "r1"), ("D1", "2"), ("E1", "2"), ("F1", "2"), ("G1", "2"), ("H1", "2"),
        // This comes up when row 1 goes.
        ("B2", "r3"), ("C2", "r3"), ("D2", "50"), ("E2", "50"), ("F2", "50"), ("G2", "50"), ("H2", "50"),
        ("B3", "1"), ("B4", "2"), ("C3", "3"), ("C4", "4"), ("A5", "2"),
    ]).unwrap();
    wb.with_sheets(|s| {
        s.define_name("factor", None, "=Report!$A$5")?;
        s.define_name("back", None, "=Calc!$C$2")?;
        s.define_name("there", Some(NOTES), "=Report!$A$5")?;
        s.define_name("here", Some(NOTES), "=Notes!$C$1")
    }).unwrap();
    let calc = index_of(wb, "Calc");
    put(wb, calc, &[
        ("C1", "r1"), ("C2", "4"), ("C3", "5"),
        ("A1", "=COUNTIFS(sales[region],Report!B1)"),
        ("A2", "=SUM(sales[amount],Report!$B$3:$B$4)"),
        ("A3", "=COUNTIFS(sales[region],C1)+SUM(sales[amount],C2:C3)"),
        ("A4", "=SUM(sales[amount])*factor"),
    ]).unwrap();
    put(wb, NOTES, &[("C1", "own"), ("A1", "=Report!C1"), ("A2", "=SUM(Report!C3:C4)"), ("A3", "=C1&\"!\""), ("A4", "=there*10"), ("A5", "=here&\"?\"")]).unwrap();
    put(wb, OTHER, &[("A1", "=SUM(sales[amount])*back"), ("A3", "=Calc!C1&\"!\""), ("A4", "=Notes!C1&\"!\"")]).unwrap();
    for (table, cell) in [("erased", "D"), ("rewritten", "E"), ("frozen", "F"), ("removed", "G")] {
        small(wb, table);
        wb.add_formula_column_as(table, "x", &format!("=[@n]*Report!${cell}$1"), FormulaLanguage::Sheet).unwrap();
    }
    small(wb, "added");
    t
}

/// Something that Ana takes away, in one step or in two.
#[derive(Clone, Copy)]
struct Taken {
    name: &'static str,
    steps: &'static [Change],
    /// She adds it and undoes that at once: it is Redo that brings it back.
    by_redo: bool,
    /// Where one sees whether it came back right: what the names of these places start with.
    places: &'static [&'static str],
}

const DELETE_CALC: Change = Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "Calc")));

/// A sheet with formulas over a Table, and one with formulas without.
const CALC_SHEET: Taken = Taken { name: "the sheet Calc", steps: &[DELETE_CALC], by_redo: false, places: &["Calc!", "Other!"] };
const NOTES_SHEET: Taken = Taken {
    name: "the sheet Notes",
    steps: &[Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "Notes")))],
    by_redo: false,
    places: &["Notes!", "Other!", "the name "],
};

/// The ways in which a calculated column goes and comes back.
const COLUMNS: &[Taken] = &[
    Taken { name: "a calculated column that was deleted", steps: &[Change("", |wb| wb.drop_column("erased", "x"))], by_redo: false, places: &["erased"] },
    Taken { name: "the formula that a column had before", steps: &[Change("", |wb| wb.update_formula("rewritten", "x", "=[@n]+7"))], by_redo: false, places: &["rewritten"] },
    Taken { name: "a calculated column that was made values", steps: &[Change("", |wb| wb.convert_to_values("frozen", "x"))], by_redo: false, places: &["frozen"] },
    Taken {
        name: "a Table that was made cells, and its sheet was deleted then",
        steps: &[Change("", |wb| wb.table_to_range("removed").map(|_| ())), Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "removed")))],
        by_redo: false,
        places: &["removed"],
    },
    Taken {
        name: "a calculated column that was added and undone",
        steps: &[Change("", |wb| wb.add_formula_column_as("added", "x", "=[@n]*Report!$H$1", FormulaLanguage::Sheet))],
        by_redo: true,
        places: &["added"],
    },
];

impl Taken {
    /// Ana brings it back by this step, or takes it away once more. The error says why she cannot.
    fn turn(&self, wb: &mut Workbook, step: u64, back: bool) -> Result<(), String> {
        flip(wb, "ana", Some(step), back == self.by_redo).map(|_| ()).map_err(|e| format!("{e:#}"))
    }
}

/// Ana takes the things away, one after the other. Returns what is away by each of her steps, the last one first.
fn taken_away(things: &[Taken]) -> (TempWb, Vec<(Taken, u64)>) {
    let mut t = book();
    let mut away = Vec::new();
    for thing in things {
        for change in thing.steps {
            change.run(&mut t.wb, "ana").unwrap_or_else(|e| panic!("{}: what Ana does is refused: {e:#}", thing.name));
            away.insert(0, (*thing, latest(&t.wb, "ana")));
        }
        if thing.by_redo {
            flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
        }
    }
    (t, away)
}

/// Ana brings back what is away. What she is refused stays in `away`, and is returned with the reason.
fn bring_back(wb: &mut Workbook, away: &mut Vec<(Taken, u64)>) -> Vec<(&'static str, String)> {
    let mut refused = Vec::new();
    away.retain(|(thing, step)| match thing.turn(wb, *step, true) {
        Ok(()) => false,
        Err(why) => {
            refused.push((thing.name, why));
            true
        }
    });
    refused
}

/// What Ben does in between.
#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    ben: Change,
    /// What is done in the workbook that says what is right, where that is not the same.
    right: Option<Change>,
    /// What `Calc!A1` reads and shows there afterwards. Before, it reads `Report!B1` and shows 50.
    reads: &'static str,
    shows: &'static str,
    /// Nothing that comes back reads what he moved, renamed or removed: Undo has to go through.
    clear: bool,
}

impl std::fmt::Debug for Case {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

const fn moves(name: &'static str, reads: &'static str, shows: &'static str, op: &'static str, ben: fn(&mut Workbook) -> anyhow::Result<()>) -> Case {
    Case { name, ben: Change(op, ben), right: None, reads, shows, clear: false }
}

const fn clear(name: &'static str, shows: &'static str, op: &'static str, ben: fn(&mut Workbook) -> anyhow::Result<()>) -> Case {
    Case { clear: true, ..moves(name, "Report!B1", shows, op, ben) }
}

/// Other values in row 1. At the old addresses they tell which formula still reads these: r2 is there 30 times.
fn others(wb: &mut Workbook, sheet: u32) -> anyhow::Result<()> {
    put(wb, sheet, &[("B1", "r2"), ("C1", "r2"), ("D1", "100"), ("E1", "100"), ("F1", "100"), ("G1", "100"), ("H1", "100")])
}

const ROW_ABOVE: Case = moves("a row put in above", "Report!B2", "50", "sheet_insert_rows", |wb| {
    rows(wb, REPORT, 0, 1)?;
    others(wb, REPORT)
});
const RENAMED: Case = moves("their sheet renamed", "Plan!B1", "50", "sheet_rename", |wb| wb.with_sheets(|s| s.rename(REPORT, "Plan")));

const CASES: &[Case] = &[
    clear("nothing", "50", "", |_| Ok(())),
    clear("other values in the cells", "30", "sheet_set", |wb| others(wb, REPORT)),
    clear("another value in the Table", "49", "", |wb| {
        let view = wb.shared.table_view("sales").id;
        wb.edit(view, &[edit(0, "region", "r2")]).map(|_| ())
    }),
    clear("the column of the Table renamed", "50", "", |wb| wb.rename_column("sales", "region", "place")),
    clear("a row put in on a sheet that they do not read", "50", "sheet_insert_rows", |wb| rows(wb, OTHER, 29, 1)),
    clear("the tabs in another order", "50", "sheet_reorder", |wb| wb.with_sheets(|s| s.move_tab(REPORT, 0))),
    clear("frozen and hidden rows and a colour on their sheet", "50", "sheet_freeze", |wb| wb.with_sheets(|s| {
        s.freeze(REPORT, 1, 1)?;
        s.set_hidden(REPORT, Axis::Rows, 0, 1, true)?;
        s.set_tab_color(REPORT, "#112233")
    })),
    clear("their sheet hidden", "50", "sheet_hide", |wb| wb.with_sheets(|s| s.hide_sheet(REPORT))),
    ROW_ABOVE,
    moves("columns put in left of them", "Report!L1", "50", "sheet_insert_columns", |wb| {
        columns(wb, REPORT, 0, 10)?;
        others(wb, REPORT)
    }),
    moves("a row put in above, and a new formula that reads the old addresses", "Report!B2", "50", "sheet_insert_rows", |wb| {
        rows(wb, REPORT, 0, 1)?;
        others(wb, REPORT)?;
        put(wb, OTHER, &[("A2", "=COUNTIFS(sales[region],Report!B1)+Report!$D$1+Report!$E$1+Report!$F$1+Report!$G$1+Report!$H$1")])
    }),
    moves("their row deleted", "#REF!", "#REF!", "sheet_delete_rows", |wb| rows(wb, REPORT, 0, -1)),
    RENAMED,
    moves("their sheet renamed, and a new one with the old name", "Plan!B1", "50", "sheet_rename", |wb| {
        let new = wb.with_sheets(|s| {
            s.rename(REPORT, "Plan")?;
            s.create("Report")
        })?;
        others(wb, new.index)
    }),
    // Not `Workbook::delete_sheet`: it refuses this as long as a formula over a Table reads the sheet, and some stay.
    moves("their sheet deleted", "#REF!", "#REF!", "sheet_delete", |wb| wb.with_sheets(|s| s.delete(REPORT))),
    // No new sheet in the other workbook: there, formulas without a Table would read it by its name.
    Case { right: Some(Change("sheet_delete", |wb| wb.with_sheets(|s| s.delete(REPORT)))), ..moves("their sheet deleted, and a new one with the name", "#REF!", "#REF!", "sheet_delete", |wb| {
        wb.with_sheets(|s| s.delete(REPORT))?;
        let new = wb.with_sheets(|s| s.create("Report"))?;
        others(wb, new.index)
    }) },
    moves("the cells cut and pasted", "Report!B10", "50", "sheet_move", |wb| {
        cut(wb, REPORT, "B1:H1", "B10")?;
        others(wb, REPORT)
    }),
    moves("the cells cut and pasted to another sheet", "Other!B10", "50", "sheet_move", |wb| {
        wb.with_sheets(|s| s.move_cells(REPORT, area("B1:H1"), OTHER, at("B10")))?;
        others(wb, REPORT)
    }),
    moves("cells put in above", "Report!B2", "50", "sheet_shift_cells", |wb| {
        wb.shift_sheet_cells(REPORT, area("B1:H1"), CellShift::Down)?;
        others(wb, REPORT)
    }),
    moves("the cells taken out", "#REF!", "#REF!", "", |wb| wb.shift_sheet_cells(REPORT, area("B1:H1"), CellShift::Up)),
];

/// What a workbook holds in which nothing is taken away, before and after the change of this case.
fn never_taken(case: Case, things: &[Taken]) -> (Places, Places) {
    let mut t = book();
    for change in things.iter().filter(|thing| thing.by_redo).flat_map(|thing| thing.steps) {
        change.run(&mut t.wb, "ana").unwrap();
    }
    let before = sound(all(&mut t.wb));
    case.right.unwrap_or(case.ben).run(&mut t.wb, "ben").unwrap();
    let after = all(&mut t.wb);
    let (text, shows) = &after["Calc!A1"];
    assert!(text.contains(case.reads) && shows == case.shows, "where nothing was taken away, Calc!A1 is {text} and shows {shows}");
    (before, after)
}

/// The reason names the sheet that the formulas read, or the step that stands in the way.
fn says_why(words: &str, since: &str) -> bool {
    let reason = words.split_once(" cannot be ").map_or(words, |(_, reason)| reason);
    reason.contains("Report") || reason.contains("Plan") || reason.contains(&format!("“{since}”"))
}

/// Ana takes things away, Ben changes something, and Ana wants each of them back. It comes back right, or she is
/// refused and told why, also when she tries once more in the workbook opened again. Where nothing stands in the way
/// there is no second try, so it is opened again before the first one. After Ben has undone his change, what she was
/// refused comes back as it was.
fn right_or_refused(case: Case, things: &[Taken]) {
    let (before, right) = never_taken(case, things);
    let (mut t, mut away) = taken_away(things);
    case.ben.run(&mut t.wb, "ben").unwrap_or_else(|e| panic!("what Ben does is refused: {e:#}"));
    let since = t.wb.reader().unwrap().steps(Some("ben"), 1).unwrap().undo.map(|step| step.label).unwrap_or_default();
    let mut wrong = Vec::new();
    for when in ["", "the workbook opened again, "] {
        if away.is_empty() {
            break;
        }
        if case.clear || !when.is_empty() {
            t.reopen();
        }
        settle(&mut t.wb);
        let (was, waiting) = (fingerprint(&t.wb), away.len());
        for (name, why) in bring_back(&mut t.wb, &mut away) {
            if case.clear {
                wrong.push(format!("{when}{name} does not come back, and nothing stands in the way: {why}"));
            } else if !says_why(&why, &since) {
                wrong.push(format!("{when}{name} does not come back, and she is not told what stands in the way: {why}"));
            }
        }
        assert!(away.len() < waiting || fingerprint(&t.wb) == was, "{when}she is refused, and something changed all the same");
    }
    let (back, refused): (Vec<&Taken>, Vec<&Taken>) = things.iter().partition(|thing| away.iter().all(|(a, _)| a.name != thing.name));
    let now = all(&mut t.wb);
    wrong.extend(back.iter().flat_map(|thing| differ(&right, &now, thing.places)));
    if !case.clear && !refused.is_empty() {
        flip(&mut t.wb, "ben", None, false).unwrap_or_else(|e| panic!("Ben cannot undo his own change: {e:#}")).unwrap();
        wrong.extend(bring_back(&mut t.wb, &mut away).iter().map(|(name, why)| format!("Ben undid his change, and {name} does not come back: {why}")));
        let now = all(&mut t.wb);
        wrong.extend(refused.iter().flat_map(|thing| differ(&before, &now, thing.places)).map(|d| format!("Ben undid his change, {d}")));
    }
    assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
}

/// The sheet with the formulas was deleted.
#[test]
fn formulas_over_tables_come_back_right_or_undo_says_what_stands_in_the_way() {
    each(CASES, |case| right_or_refused(case, &[CALC_SHEET]));
}

/// The same for formulas that the sheet engine follows by itself, and for the names of the sheet.
#[test]
fn plain_formulas_come_back_right_or_undo_says_what_stands_in_the_way() {
    each(CASES, |case| right_or_refused(case, &[NOTES_SHEET]));
}

/// No sheet has to be deleted for it: a calculated column brings its formula back as well.
#[test]
fn calculated_columns_come_back_right_or_undo_says_what_stands_in_the_way() {
    each(CASES, |case| right_or_refused(case, COLUMNS));
}

/// All is back after Undo when Ben makes his change, and then Ana takes it away once more with Redo. Undo right after
/// that brings back what there was just before, and not what there was the first time. Redo may be refused too.
#[test]
fn what_changed_between_undo_and_redo_is_not_forgotten() {
    each(&[ROW_ABOVE, RENAMED], |case| {
        let things: Vec<Taken> = [CALC_SHEET, NOTES_SHEET].iter().chain(COLUMNS).filter(|thing| !thing.by_redo).copied().collect();
        let (_, right) = never_taken(case, &things);
        let (mut t, steps) = taken_away(&things);
        let refused = bring_back(&mut t.wb, &mut steps.clone());
        assert!(refused.is_empty(), "it does not come back at once: {refused:?}");
        case.ben.run(&mut t.wb, "ben").unwrap();
        let mut wrong = Vec::new();
        for (thing, step) in &steps {
            if thing.turn(&mut t.wb, *step, false).is_err() {
                continue;
            }
            match thing.turn(&mut t.wb, *step, true) {
                Ok(()) => wrong.extend(differ(&right, &all(&mut t.wb), thing.places)),
                Err(why) => wrong.push(format!("{} was taken away by Redo, and Undo does not bring it back: {why}", thing.name)),
            }
        }
        assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
    });
}

// ---- The sheet and its tab ----

/// Another sheet has the name of the deleted one by now. Undo says so and what to do, and once the name is free the
/// sheet comes back. Its formulas read its own cells then, and the other sheet stays as it is. (What reads the
/// sheet from elsewhere goes with the other one when that is renamed by hand, as the words say. When the step that gave
/// it the name is undone, all is as it was: `renamedback.rs`.)
#[test]
fn a_deleted_sheet_whose_name_is_taken_comes_back_once_the_name_is_free() {
    const TAKEN: &str = "“delete sheet” cannot be undone: there is a new sheet called “Calc”.";
    const BY_HAND: &str = "If you rename the sheet by hand instead, formulas that read “Calc” now go on reading it.";
    const RENAME: Change = Change("sheet_rename", |wb| {
        let index = index_of(wb, "Calc");
        wb.with_sheets(|s| s.rename(index, "Plan"))
    });
    let ways = [
        ("a new sheet", Change("sheet_create", |wb| {
            let new = wb.with_sheets(|s| s.create("Calc"))?;
            put(wb, new.index, &[("C1", "r2"), ("C2", "40"), ("C3", "50"), ("A1", "=COUNTIFS(sales[region],C1)+SUM(sales[amount],C2:C3)")])
        }), RENAME, format!("{TAKEN} Undo “add sheet” first. {BY_HAND}")),
        ("a sheet that was renamed", Change("sheet_rename", |wb| {
            let index = index_of(wb, "Notes");
            wb.with_sheets(|s| s.rename(index, "Calc"))
        }), RENAME, format!("{TAKEN} Undo “rename sheet” first. {BY_HAND}")),
        ("the sheet of a new Table", Change("", |wb| wb.create_table_from_query("Calc", "SELECT 1 AS n").map(|_| ())), Change("", |wb| wb.rename_table_and_sheet("Calc", "Plan").map(|_| ())),
            // That step cannot be undone.
            format!("{TAKEN} Rename it, and try again. Formulas that read “Calc” now go on reading it.")),
    ];
    let mut wrong = Vec::new();
    for (way, take, free, words) in ways {
        let mut t = book();
        let before = sound(all(&mut t.wb));
        DELETE_CALC.run(&mut t.wb, "ana").unwrap();
        let number = latest(&t.wb, "ana");
        take.run(&mut t.wb, "ben").unwrap();
        for (how, step) in [("with Undo", None), ("by its number", Some(number)), ("with Undo, the workbook opened again", None)] {
            if how.ends_with("again") {
                t.reopen();
            }
            settle(&mut t.wb);
            let was = fingerprint(&t.wb);
            let said = flip(&mut t.wb, "ana", step, false).map_or_else(|e| format!("{e:#}"), |done| format!("it is done: {done:?}"));
            if said != words {
                wrong.push(format!("{way}, {how}: {said}"));
            }
            assert!(fingerprint(&t.wb) == was, "{way}, {how}: something changed: {said}");
        }
        free.run(&mut t.wb, "ben").unwrap();
        let other = all(&mut t.wb);
        match flip(&mut t.wb, "ana", None, false) {
            Ok(Some(_)) => {
                let now = all(&mut t.wb);
                let differs = [differ(&before, &now, &["Calc!"]), differ(&other, &now, &["Plan!"])].concat();
                wrong.extend(differs.iter().map(|d| format!("{way}, and the name is free again: {d}")));
            }
            not => wrong.push(format!("{way}, and the name is free again: {not:?}")),
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// The sheet to the left of it was deleted since. It comes back all the same, after the nearest one on its left that
/// is still there, and so does the other one.
#[test]
fn a_deleted_sheet_comes_back_although_the_one_beside_it_is_gone() {
    let mut t = book();
    let tabs = |t: &TempWb| t.wb.sheets().list().into_iter().map(|s| s.name).collect::<Vec<_>>();
    let (before, first) = (sound(all(&mut t.wb)), tabs(&t));
    DELETE_CALC.run(&mut t.wb, "ana").unwrap();
    Change("sheet_delete", |wb| wb.delete_sheet(OTHER)).run(&mut t.wb, "ben").unwrap();
    let without: Vec<String> = first.iter().filter(|name| *name != "Other").cloned().collect();
    for (who, right) in [("ana", without), ("ben", first)] {
        flip(&mut t.wb, who, None, false).unwrap_or_else(|e| panic!("{who} cannot undo: {e:#}")).unwrap();
        assert_eq!(tabs(&t), right);
    }
    let wrong = differ(&before, &all(&mut t.wb), &[""]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Somebody wrote a formula that reads the sheet before it is deleted once more. Redo leaves the sheet there, or
/// the formula reads it again as soon as it is back.
#[test]
fn a_formula_that_reads_the_sheet_outlives_its_second_deletion() {
    let mut t = book();
    let mut right = sound(all(&mut t.wb));
    DELETE_CALC.run(&mut t.wb, "ana").unwrap();
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    Change("sheet_set", |wb| put(wb, OTHER, &[("A2", "=COUNTIFS(sales[region],Calc!C1)")])).run(&mut t.wb, "ben").unwrap();
    if flip(&mut t.wb, "ana", None, true).is_ok() {
        flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    }
    right.insert("Other!A2".into(), ("=COUNTIFS(sales[region],Calc!C1)".into(), "50".into()));
    let wrong = differ(&right, &all(&mut t.wb), &[""]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
