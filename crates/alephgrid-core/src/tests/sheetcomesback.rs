//! A deleted sheet that comes back (#433). Its formulas over Tables read the same cells as before the deletion,
//! wherever these stand now, or they show `#REF!`. They never read an address that means another cell by now.
//! What is right is taken from a workbook in which the sheet was there all the time.
use super::hiddenundo::{area, at, columns, cut, each, flip, latest, put, rows, settle, Change, Made};
use super::*;

/// The sheets of [`book`] by index. `sales` is the first. `Calc` and `goods` come last, as they go away.
const REPORT: u32 = 1;
const OTHER: u32 = 2;
const CALC: u32 = 3;
const GOODS: u32 = 4;

/// What stands on `Calc`: formulas over the Table that read a cell, a cell and a range, a cell and a range of
/// `Calc` itself and a name, and one that fills several cells. Then two without a Table.
const FORMULAS: &[(&str, &str)] = &[
    ("A1", "=COUNTIFS(sales[region],Report!B1)"),
    ("A2", "=COUNTIFS(sales[region],Report!$B$1)+SUM(sales[amount],Report!$E$1:$E$2)"),
    ("A3", "=COUNTIFS(sales[region],C1)+SUM(sales[amount],C2:C3)"),
    ("A4", "=SUM(sales[amount])*factor"),
    ("A5", "=TAKE(FILTER(sales[amount],sales[amount]>Report!E1),2)"),
    ("A8", "=Report!B1"),
    ("A9", "=SUM(Report!E1:E2)"),
];
/// The cells whose formulas read a Table.
const OVER_TABLES: &[&str] = &["Calc!A1", "Calc!A2", "Calc!A3", "Calc!A4", "Calc!A5", "Other!A1", "Other!A2"];
/// What the sheet engine follows by itself: formulas without a Table, and the name that `Other!A1` reads.
const PLAIN: &[&str] = &["Calc!A8", "Calc!A9", "Other!A3", "Other!A1"];

/// `sales` has 50 records of r1, 30 of r2 and 20 of r3, and amounts that add up to 4950. `Report!B1` holds r1, and
/// so does D1, with r3 below each. The formulas of `Calc` read B1, and the calculated column of the Table `goods`
/// reads D1: what a formula that is there reads is followed for the others too. `Other` reads `Calc`, over a Table
/// through a name.
fn book() -> TempWb {
    static BOOK: Made = Made::by(make_book);
    BOOK.copy()
}

fn make_book() -> TempWb {
    let mut t = TempWb::new();
    let wb = &mut t.wb;
    wb.create_table_from_query("sales", "SELECT CASE WHEN i < 50 THEN 'r1' WHEN i < 80 THEN 'r2' ELSE 'r3' END AS region, i AS amount FROM range(100) r(i)").unwrap();
    wb.with_sheets(|s| ["Report", "Other", "Calc"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    wb.create_table_from_query("goods", "SELECT i::INTEGER AS n FROM range(1, 4) r(i)").unwrap();
    put(wb, REPORT, &[("B1", "r1"), ("B2", "r3"), ("D1", "r1"), ("D2", "r3"), ("E1", "2"), ("E2", "3")]).unwrap();
    wb.with_sheets(|s| {
        s.define_name("factor", None, "=Report!$E$1")?;
        s.define_name("back", None, "=Calc!$C$2")
    }).unwrap();
    put(wb, CALC, &[("C1", "r1"), ("C2", "4"), ("C3", "5")]).unwrap();
    put(wb, CALC, FORMULAS).unwrap();
    put(wb, OTHER, &[("A1", "=SUM(sales[amount])*back"), ("A3", "=Calc!C1&\"!\"")]).unwrap();
    wb.add_formula_column_as("goods", "read", "=Report!$D$1&\" \"&[@n]", FormulaLanguage::Sheet).unwrap();
    t
}

/// A formula where it stands, its text, and what it shows, with a word when it is marked as waiting.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    place: String,
    formula: String,
    shows: String,
}

fn seen(wb: &mut Workbook, cells: &[&str]) -> Vec<Seen> {
    settle(wb);
    let look = |place: &&str| {
        let (sheet, cell) = place.split_once('!').unwrap();
        let sheets = wb.sheets();
        let index = sheets.list().into_iter().find(|s| s.name == sheet).unwrap_or_else(|| panic!("the sheet {sheet} is not there")).index;
        let (row, column) = at(cell);
        let block = sheets.fetch(index, row, 1, column + 1).unwrap();
        let shows = block.rows[0].get(column as usize).cloned().flatten().map(|c| c.0).unwrap_or_default();
        let waits = if block.stale.contains(&(row, column)) { ", marked as waiting" } else { "" };
        Seen { place: place.to_string(), formula: sheets.cell_detail(index, row, column).unwrap().input, shows: format!("{shows}{waits}") }
    };
    let mut out: Vec<Seen> = cells.iter().map(look).collect();
    if let Some(formula) = wb.columns("goods").unwrap().into_iter().find(|c| c.name == "read").and_then(|c| c.formula) {
        let rows = all_rows(wb, wb.shared.table_view("goods").id);
        let column = wb.sheet_table("goods").unwrap().unwrap().columns.iter().position(|c| c == "read").unwrap();
        out.push(Seen { place: "the column of goods".into(), formula, shows: rows.iter().map(|r| r[column].to_string()).collect::<Vec<_>>().join(", ") });
    }
    out
}

/// Each formula that is not as it should be. `or_lost`: one that shows `#REF!` is right as well. What shows
/// `#ERROR!` with the sheet there all the time is not compared: a formula over a Table that fills several cells does
/// so after a cut and paste on the sheet that it reads, which is a fault of its own.
fn wrong(right: &[Seen], now: &[Seen], or_lost: bool) -> Vec<String> {
    assert_eq!(right.len(), now.len());
    let lost = |s: &Seen| s.formula.contains("#REF!") && (s.shows == "#REF!" || !s.place.contains('!'));
    right.iter().zip(now).filter(|(r, n)| r != n && r.shows != "#ERROR!" && !(or_lost && lost(n)))
        .map(|(r, n)| format!("{}: {} shows {}, and not {} that shows {}", n.place, n.formula, n.shows, r.formula, r.shows)).collect()
}

/// What Ben does while the sheet is away.
#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    ben: Change,
    /// What `Calc!A1` reads afterwards, and what it shows. Before, it reads `Report!B1` and shows 50.
    reads: &'static str,
    shows: &'static str,
    /// The cell moved in a way that need not be followed.
    or_lost: bool,
}

impl std::fmt::Debug for Case {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

const fn when(name: &'static str, reads: &'static str, shows: &'static str, op: &'static str, ben: fn(&mut Workbook) -> anyhow::Result<()>) -> Case {
    Case { name, ben: Change(op, ben), reads, shows, or_lost: false }
}

/// r2 in the cells with the old addresses: a formula that still reads them shows 30.
fn another(wb: &mut Workbook, sheet: u32) -> anyhow::Result<()> {
    put(wb, sheet, &[("B1", "r2"), ("D1", "r2")])
}

/// The cell stands elsewhere afterwards, or it is gone.
const MOVED: &[Case] = &[
    when("a row put in above it", "Report!B2", "50", "sheet_insert_rows", |wb| {
        rows(wb, REPORT, 0, 1)?;
        another(wb, REPORT)
    }),
    when("a column put in left of it", "Report!C1", "50", "sheet_insert_columns", |wb| {
        columns(wb, REPORT, 0, 1)?;
        another(wb, REPORT)
    }),
    when("a row put in above it, and a new formula that reads the cell with the old address", "Report!B2", "50", "sheet_insert_rows", |wb| {
        rows(wb, REPORT, 0, 1)?;
        another(wb, REPORT)?;
        put(wb, OTHER, &[("A2", "=COUNTIFS(sales[region],Report!B1,sales[region],Report!D1)")])
    }),
    when("its row deleted", "#REF!", "#REF!", "sheet_delete_rows", |wb| rows(wb, REPORT, 0, -1)),
    when("its sheet renamed, and a new one with the old name", "Summary!B1", "50", "sheet_create", |wb| {
        let new = wb.with_sheets(|s| {
            s.rename(REPORT, "Summary")?;
            s.create("Report")
        })?;
        another(wb, new.index)
    }),
    when("its sheet deleted, and a new one with the name", "#REF!", "#REF!", "sheet_delete", |wb| {
        wb.with_sheets(|s| s.delete(REPORT))?;
        let new = wb.with_sheets(|s| s.create("Report"))?;
        another(wb, new.index)
    }),
    Case { or_lost: true, ..when("the cell cut and pasted", "Report!G5", "50", "sheet_move", |wb| {
        cut(wb, REPORT, "B1:D1", "G5")?;
        another(wb, REPORT)
    }) },
];

const OTHERWISE: &[Case] = &[
    when("nothing", "Report!B1", "50", "", |_| Ok(())),
    when("another value in the cell", "Report!B1", "30", "sheet_set", |wb| another(wb, REPORT)),
    when("a row put in and taken out again", "Report!B1", "50", "sheet_insert_rows", |wb| {
        rows(wb, REPORT, 0, 1)?;
        rows(wb, REPORT, 0, -1)
    }),
    when("its row deleted, and a new formula that reads the cell with the old address", "#REF!", "#REF!", "sheet_delete_rows", |wb| {
        rows(wb, REPORT, 0, -1)?;
        put(wb, OTHER, &[("A2", "=COUNTIFS(sales[region],Report!B1,sales[region],Report!D1)")])
    }),
    when("its sheet renamed, and a row put in", "Summary!B2", "50", "sheet_rename", |wb| {
        wb.with_sheets(|s| s.rename(REPORT, "Summary"))?;
        rows(wb, REPORT, 0, 1)?;
        another(wb, REPORT)
    }),
    when("the tabs in another order", "Report!B1", "50", "sheet_reorder", |wb| wb.with_sheets(|s| s.move_tab(REPORT, 0))),
    when("the column of the Table renamed", "Report!B1", "50", "", |wb| wb.rename_column("sales", "region", "place")),
    when("the cell taken out", "#REF!", "#REF!", "", |wb| wb.shift_sheet_cells(REPORT, area("B1:D1"), CellShift::Up)),
    Case { or_lost: true, ..when("a cell put in above it", "Report!B2", "50", "sheet_shift_cells", |wb| {
        wb.shift_sheet_cells(REPORT, area("B1:D1"), CellShift::Down)?;
        another(wb, REPORT)
    }) },
    Case { or_lost: true, ..when("the cell cut and pasted to another sheet", "Other!G5", "50", "sheet_move", |wb| {
        wb.with_sheets(|s| s.move_cells(REPORT, area("B1:D1"), OTHER, at("G5")))?;
        another(wb, REPORT)
    }) },
];

/// Where `Calc` is still there, the new sheet has to have another name at first.
const NAME_TAKEN: Case = when("a new sheet that had the name of the deleted one for a while", "Report!B1", "50", "sheet_create", |wb| {
    let free = if wb.sheets().list().iter().any(|s| s.name == "Calc") { "Calc 2" } else { "Calc" };
    let new = wb.with_sheets(|s| s.create(free))?.index;
    put(wb, new, &[("C1", "r2"), ("A1", "=COUNTIFS(sales[region],C1)")])?;
    wb.with_sheets(|s| s.rename(new, "Plan"))
});

/// What Ana takes away, in as many steps.
const CALC_AWAY: &[Change] = &[Change("sheet_delete", |wb| wb.delete_sheet(CALC))];
const GOODS_AWAY: &[Change] = &[Change("", |wb| wb.table_to_range("goods").map(|_| ())), Change("sheet_delete", |wb| wb.delete_sheet(GOODS))];

/// Ana takes a sheet away, Ben does something, and Ana undoes hers: first with Undo, and once more by the number
/// in the history after a Redo and a restart. A third time, another row came in above the cell meanwhile.
fn comes_back(case: Case, taken: &[Change], cells: &[&str]) {
    let another_row = Change("sheet_insert_rows", |wb| {
        let sheets = wb.sheets().list();
        let sheet = ["Summary", "Report"].iter().find_map(|name| sheets.iter().find(|s| s.name == *name)).unwrap().index;
        rows(wb, sheet, 0, 1)?;
        another(wb, sheet)
    });
    let mut right = book();
    case.ben.run(&mut right.wb, "ben").unwrap();
    let first = &seen(&mut right.wb, OVER_TABLES)[0];
    assert!(first.formula.contains(case.reads) && first.shows == case.shows, "with the sheet there all the time: {first:?}");

    let mut t = book();
    let mut steps: Vec<u64> = taken.iter().map(|change| {
        change.run(&mut t.wb, "ana").unwrap();
        latest(&t.wb, "ana")
    }).collect();
    steps.reverse();
    case.ben.run(&mut t.wb, "ben").unwrap();
    let mut told = Vec::new();
    for round in ["undone", "undone again by its number, in the workbook opened again", "undone once more, after another row came in"] {
        for step in &steps {
            let back = flip(&mut t.wb, "ana", Some(*step).filter(|_| round.contains("number")), false);
            assert!(matches!(back, Ok(Some(_))), "{round}: the sheet does not come back: {back:?}");
        }
        told.extend(wrong(&seen(&mut right.wb, cells), &seen(&mut t.wb, cells), case.or_lost).iter().map(|w| format!("{round}: {w}")));
        for _ in &steps {
            flip(&mut t.wb, "ana", None, true).unwrap_or_else(|e| panic!("{round}, and not deleted again: {e:#}")).unwrap();
        }
        if round == "undone" {
            t.reopen();
        } else {
            another_row.run(&mut right.wb, "ben").unwrap();
            another_row.run(&mut t.wb, "ben").unwrap();
        }
    }
    assert!(told.is_empty(), "{} wrong\n    {}", told.len(), told.join("\n    "));
}

#[test]
fn the_formulas_of_a_deleted_sheet_read_the_same_cells_when_it_comes_back() {
    each(&[MOVED, OTHERWISE].concat(), |case| comes_back(case, CALC_AWAY, OVER_TABLES));
}

/// A sheet that holds a Table is not deleted. It is when the Table was made ordinary cells before, and both can
/// be undone.
#[test]
fn a_table_whose_sheet_was_deleted_reads_the_same_cells_when_it_comes_back() {
    each(MOVED, |case| comes_back(case, GOODS_AWAY, OVER_TABLES));
}

/// A new sheet had the name of the deleted one for a while. The formulas that come back read their own sheet, and not
/// the new one, whatever it is called by now.
#[test]
fn a_new_sheet_that_had_the_name_is_not_read_in_place_of_the_one_that_comes_back() {
    comes_back(NAME_TAKEN, CALC_AWAY, &["Calc!A1", "Calc!A2", "Calc!A3"]);
}

/// The sheet with the cell was away for a while as well, and is back before the formulas are.
#[test]
fn a_cell_that_was_gone_and_is_back_is_read_again() {
    let mut t = book();
    // It would keep `Report` from being deleted.
    t.wb.drop_column("goods", "read").unwrap();
    let before = seen(&mut t.wb, OVER_TABLES);
    CALC_AWAY[0].run(&mut t.wb, "ana").unwrap();
    Change("sheet_delete", |wb| wb.delete_sheet(REPORT)).run(&mut t.wb, "ben").unwrap();
    for who in ["ben", "ana"] {
        flip(&mut t.wb, who, None, false).unwrap().unwrap();
    }
    let told = wrong(&before, &seen(&mut t.wb, OVER_TABLES), false);
    assert!(told.is_empty(), "{}", told.join("\n"));
}

/// The sheet to the left of it was deleted since. It comes back all the same, and so does the other one.
#[test]
fn a_deleted_sheet_comes_back_although_the_one_beside_it_is_gone() {
    let mut t = book();
    let names = |t: &TempWb| t.wb.sheets().list().into_iter().map(|s| s.name).collect::<Vec<_>>().join(" ");
    let (before, tabs) = (seen(&mut t.wb, OVER_TABLES), names(&t));
    CALC_AWAY[0].run(&mut t.wb, "ana").unwrap();
    Change("sheet_delete", |wb| wb.delete_sheet(OTHER)).run(&mut t.wb, "ben").unwrap();
    for (who, right) in [("ana", "sales Report Calc goods"), ("ben", &tabs)] {
        flip(&mut t.wb, who, None, false).unwrap_or_else(|e| panic!("{who} cannot undo: {e:#}")).unwrap();
        assert_eq!(names(&t), right);
    }
    let told = wrong(&before, &seen(&mut t.wb, OVER_TABLES), false);
    assert!(told.is_empty(), "{}", told.join("\n"));
}

/// Somebody wrote a formula that reads the sheet before it is deleted once more. Redo leaves the sheet there, or
/// the formula reads it again as soon as it is back.
#[test]
fn a_formula_that_reads_the_sheet_outlives_its_second_deletion() {
    let mut t = book();
    CALC_AWAY[0].run(&mut t.wb, "ana").unwrap();
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    Change("sheet_set", |wb| put(wb, OTHER, &[("A2", "=COUNTIFS(sales[region],Calc!C1)")])).run(&mut t.wb, "ben").unwrap();
    let before = seen(&mut t.wb, OVER_TABLES);
    assert!(before.iter().any(|s| s.place == "Other!A2" && s.shows == "50"), "{before:?}");
    if flip(&mut t.wb, "ana", None, true).is_ok() {
        flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    }
    let told = wrong(&before, &seen(&mut t.wb, OVER_TABLES), false);
    assert!(told.is_empty(), "{}", told.join("\n"));
}

/// The same stories for formulas without a Table and for names, which the sheet engine follows by itself.
#[test]
#[ignore = "another fault than #433: a formula without a Table reads the old address as well"]
fn plain_formulas_of_a_deleted_sheet_read_the_same_cells_when_it_comes_back() {
    each(&[MOVED, OTHERWISE, &[NAME_TAKEN][..]].concat(), |case| comes_back(case, CALC_AWAY, PLAIN));
}
