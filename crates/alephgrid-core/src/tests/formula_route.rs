//! Formulas in ordinary cells that read a Table by address, by range, across its edge and by
//! structured reference. Expected values are worked out by hand from the rows below.
use super::*;
use crate::formula_route::{gather, Places, Router, MAX_BLOCK_CELLS};
use crate::sheets::{CellArea, FillDirection, PasteMode};

/// flights, at A1 of its sheet: columns A to D, records in rows 2 to 6.
///   carrier  fare  distance  day
///   AA       100   1000      2026-01-05
///   DL       250   500       2026-01-06
///   AA       50    700       2026-01-07
///   UA       NULL  900       2026-01-08
///   DL       400   100       NULL
fn flights() -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query(
        "flights",
        "SELECT * FROM (VALUES ('AA', 100.0::DOUBLE, 1000, DATE '2026-01-05'), ('DL', 250.0, 500, DATE '2026-01-06'), ('AA', 50.0, 700, DATE '2026-01-07'), ('UA', NULL, 900, DATE '2026-01-08'), ('DL', 400.0, 100, NULL)) v(carrier, fare, distance, day)",
    )
    .unwrap();
    let sheet = t.wb.sheet_table("flights").unwrap().unwrap().sheet;
    (t, sheet)
}

fn value(wb: &Workbook, sheet: u32, row: u32, column: u32) -> String {
    cell_text(wb, sheet, row, column).unwrap_or_default()
}

/// Type `formula` into a free cell beside the Table and read what it shows.
fn shows(t: &mut TempWb, sheet: u32, formula: &str) -> String {
    t.wb.set_sheet_cells(sheet, &[sheet_input(30, 9, formula)]).unwrap_or_else(|e| panic!("{formula}: {e:#}"));
    value(&t.wb, sheet, 30, 9)
}

fn all(t: &mut TempWb, sheet: u32, cases: &[(&str, &str)]) {
    for (formula, want) in cases {
        assert_eq!(shows(t, sheet, formula), *want, "{formula}");
    }
}

fn set_view(t: &mut TempWb, sort: Option<(&str, bool)>, carrier: Option<&str>) {
    let view = ViewSpec {
        table: "flights".into(),
        sort: sort.into_iter().map(|(c, desc)| SortKey { column: c.into(), desc }).collect(),
        filters: carrier.into_iter().map(|c| Filter { column: "carrier".into(), op: FilterOp::Eq, value: serde_json::json!(c) }).collect(),
        hidden: vec![],
    };
    t.wb.set_table_view("flights", view).unwrap();
}

#[test]
fn one_address_reads_one_cell() {
    let (mut t, s) = flights();
    all(&mut t, s, &[
        ("=B3*2", "500"),
        ("=$B$3", "250"),
        ("=A2&\"-\"&B2", "AA-100"),
        ("=B1", "fare"),
        ("=IF(B3>200,\"high\",\"low\")", "high"),
        // An empty cell is blank, not 0, wherever that shows.
        ("=ISBLANK(B5)", "TRUE"),
        ("=B5+1", "1"),
        ("=ISBLANK(B100)", "TRUE"),
        // Text in a cell is skipped by SUM, as anywhere.
        ("=SUM(A2,B2)", "100"),
    ]);
    let other = t.wb.with_sheets(|w| w.create("Notes")).unwrap().index;
    assert_eq!(shows(&mut t, other, "=flights!B3+1"), "251");
    // The formula stays as typed.
    t.wb.set_sheet_cells(s, &[sheet_input(29, 9, "=(B2:B3)*(C2)")]).unwrap();
    assert_eq!(t.wb.sheets().cell_detail(s, 29, 9).unwrap().input, "=(B2:B3)*(C2)");
    assert_eq!(t.wb.sheets().cell_detail(other, 30, 9).unwrap().input, "=flights!B3+1");
}

#[test]
fn ranges_and_whole_columns_aggregate() {
    let (mut t, s) = flights();
    all(&mut t, s, &[
        ("=SUM(B2:B4)", "400"),
        ("=SUM(B:B)", "800"),
        ("=AVERAGE(B2:B1000001)", "200"),
        ("=COUNT(B:B)", "4"),
        // The header is a text cell of the column.
        ("=COUNTA(A:A)", "6"),
        ("=COUNTA(A2:A6)", "5"),
        ("=COUNTBLANK(B2:B6)", "1"),
        ("=COUNTBLANK(B2:B10)", "5"),
        ("=MIN(B:B)", "50"),
        ("=MAX(B2:C6)", "1000"),
        ("=SUM(B:C)", "4000"),
        ("=MEDIAN(B:B)", "175"),
        ("=SUBTOTAL(9,B2:B4)", "400"),
        ("=SUM(B2:B3,10)/2", "180"),
        ("=ROWS(B2:B500)", "499"),
        ("=COLUMNS(A:C)", "3"),
        // Dates are numbers, as in ordinary cells.
        ("=MAX(D:D)-MIN(D:D)", "3"),
        ("=COUNT(D:D)", "4"),
    ]);
}

#[test]
fn conditional_aggregates_and_lookups_take_table_ranges() {
    let (mut t, s) = flights();
    t.wb.set_sheet_cells(s, &[sheet_input(0, 6, "DL"), sheet_input(1, 6, "600")]).unwrap();
    all(&mut t, s, &[
        ("=SUMIFS(B:B,A:A,\"AA\")", "150"),
        ("=SUMIFS(B2:B6,A2:A6,G1)", "650"),
        ("=COUNTIFS(A:A,\"AA\",C:C,\">\"&G2)", "2"),
        ("=COUNTIF(B2:B10,\"\")", "5"),
        ("=COUNTIF(A:A,\"carrier\")", "1"),
        ("=AVERAGEIFS(B:B,A:A,\"DL\")", "325"),
        ("=AVERAGEIFS(B:B,A:A,\"ZZ\")", "#DIV/0!"),
        ("=MAXIFS(C:C,A:A,\"AA\")", "1000"),
        ("=MINIFS(C:C,A:A,\"AA\")", "700"),
        ("=COUNTIF(D:D,\">=2026-01-07\")", "2"),
        ("=XLOOKUP(\"UA\",A:A,C:C)", "900"),
        ("=XLOOKUP(\"ZZ\",A:A,C:C)", "#N/A"),
        ("=XLOOKUP(\"ZZ\",A:A,C:C,\"none\")", "none"),
        ("=XLOOKUP(\"DL\",A2:A6,B2:B6,,0,-1)", "400"),
        ("=VLOOKUP(\"DL\",A2:C6,3,FALSE)", "500"),
        ("=VLOOKUP(\"DL\",A2:C6,4,FALSE)", "#REF!"),
        ("=MATCH(\"DL\",A2:A6,0)", "2"),
        ("=MATCH(\"DL\",A:A,0)", "3"),
        ("=MATCH(\"carrier\",A:A,0)", "1"),
        ("=INDEX(B:B,MATCH(\"DL\",A:A,0))", "250"),
        ("=INDEX(B:B,1)", "fare"),
        ("=INDEX(A2:C6,2,3)", "500"),
    ]);
}

/// The same formulas over the same values typed into plain cells give the same results.
#[test]
fn ranges_across_the_edge_read_like_plain_cells() {
    let (mut t, s) = flights();
    let plain = t.wb.with_sheets(|w| w.create("Plain")).unwrap().index;
    // The Table keeps columns A to C; E and F beside it hold the same on both sheets.
    t.wb.drop_column("flights", "day").unwrap();
    let rows = [["carrier", "fare", "distance"], ["AA", "100", "1000"], ["DL", "250", "500"], ["AA", "50", "700"], ["UA", "", "900"], ["DL", "400", "100"]];
    let beside = vec![sheet_input(1, 4, "7"), sheet_input(2, 4, "x"), sheet_input(8, 5, "11")];
    let mut cells = beside.clone();
    for (r, row) in rows.iter().enumerate() {
        for (c, v) in row.iter().enumerate().filter(|(_, v)| !v.is_empty()) {
            cells.push(sheet_input(r as u32, c as u32, v));
        }
    }
    t.wb.set_sheet_cells(plain, &cells).unwrap();
    t.wb.set_sheet_cells(s, &beside).unwrap();
    for f in [
        "=SUM(A1:F10)", "=COUNT(B2:E6)", "=COUNTA(A1:F10)", "=COUNTA(A:F)", "=COUNTBLANK(A1:F10)", "=AVERAGE(B2:F10)", "=MIN(C2:E6)", "=MAX(B1:F1)", "=SUM(E:F,B:B)", "=SUMPRODUCT(B2:B6,C2:C6)",
        "=SUMPRODUCT(B2:E3,B2:E3)*0+LARGE(B1:F10,2)", "=SUM(A1:B1)", "=COUNTIF(B1:E6,\">=100\")", "=ROWS(A1:F10)*COLUMNS(A1:F10)",
    ] {
        let want = shows(&mut t, plain, f);
        assert_eq!(shows(&mut t, s, f), want, "{f}");
    }
    // An ordinary cell in the range changes the result.
    t.wb.set_sheet_cells(s, &[sheet_input(30, 9, "=SUM(B2:E2)")]).unwrap();
    assert_eq!(value(&t.wb, s, 30, 9), "1107");
    t.wb.set_sheet_cells(s, &[sheet_input(1, 4, "8")]).unwrap();
    assert_eq!(value(&t.wb, s, 30, 9), "1108");
}

#[test]
fn addresses_follow_the_view_and_structured_references_do_not() {
    let (mut t, s) = flights();
    t.wb.set_sheet_cells(s, &[
        sheet_input(0, 6, "=B2"),
        sheet_input(1, 6, "=SUM(B:B)"),
        sheet_input(2, 6, "=SUM(B2:B3)"),
        sheet_input(3, 6, "=SUM(flights[fare])"),
        sheet_input(4, 6, "=COUNTA(flights[[carrier]:[distance]])"),
        sheet_input(5, 6, "=MATCH(\"DL\",A:A,0)"),
        sheet_input(6, 6, "=SUMPRODUCT(B2:B3,C2:C3)"),
    ]).unwrap();
    let now = |t: &TempWb| (0..7).map(|r| value(&t.wb, s, r, 6)).collect::<Vec<_>>();
    let stored = ["100", "800", "350", "800", "14", "3", "225000"];
    assert_eq!(now(&t), stored);
    set_view(&mut t, Some(("fare", true)), None);
    // DL 400, DL 250, AA 100, AA 50, UA empty.
    assert_eq!(now(&t), ["400", "800", "650", "800", "14", "2", "165000"]);
    set_view(&mut t, Some(("fare", true)), Some("AA"));
    // AA 100, AA 50.
    assert_eq!(now(&t), ["100", "150", "150", "800", "14", "#N/A", "135000"]);
    set_view(&mut t, None, None);
    assert_eq!(now(&t), stored);
}

#[test]
fn results_follow_records_and_survive_reopening() {
    let (mut t, s) = flights();
    t.wb.set_sheet_cells(s, &[sheet_input(0, 6, "=B2*2"), sheet_input(1, 6, "=SUM(B:B)"), sheet_input(2, 6, "=G2+1"), sheet_input(3, 6, "=SUMPRODUCT(B2:B6,C2:C6)")]).unwrap();
    let v = t.wb.open_view(spec("flights")).unwrap().view_id;
    t.wb.edit(v, &[edit(0, "fare", "300")]).unwrap();
    assert_eq!(value(&t.wb, s, 0, 6), "600");
    assert_eq!(value(&t.wb, s, 1, 6), "1000");
    assert_eq!(value(&t.wb, s, 2, 6), "1001");
    assert_eq!(value(&t.wb, s, 3, 6), "500000");
    t.wb.close_view(v);
    t.reopen();
    assert_eq!(value(&t.wb, s, 1, 6), "1000");
    set_view(&mut t, None, Some("DL"));
    assert_eq!(value(&t.wb, s, 1, 6), "650", "the first view change after opening is seen");
}

#[test]
fn a_function_without_a_query_gets_values_or_says_why_not() {
    let (mut t, s) = flights();
    all(&mut t, s, &[("=SUMPRODUCT(B2:B3,C2:C3)", "225000"), ("=LARGE(B:B,2)", "250"), ("=TEXTJOIN(\",\",TRUE,A2:A4)", "AA,DL,AA")]);
    t.wb.set_sheet_cells(s, &[sheet_input(0, 6, "=SORT(B2:B4)"), sheet_input(0, 7, "=A1:A3")]).unwrap();
    assert_eq!((0..3).map(|r| value(&t.wb, s, r, 6)).collect::<Vec<_>>(), ["50", "100", "250"]);
    assert_eq!((0..3).map(|r| value(&t.wb, s, r, 7)).collect::<Vec<_>>(), ["carrier", "AA", "DL"]);

    let rows = MAX_BLOCK_CELLS;
    t.wb.create_table_from_query("big", &format!("SELECT i FROM range({rows}) t(i)")).unwrap();
    let home = t.wb.sheet_table("big").unwrap().unwrap();
    let column = crate::sheets::column_name(home.column);
    let formula = format!("=SUMPRODUCT({column}2:{column}{},{column}2:{column}{})", rows + 1, rows + 1);
    let e = t.wb.set_sheet_cells(home.sheet, &[sheet_input(0, home.column + 3, &formula)]).unwrap_err().to_string();
    assert!(e.contains("this formula would read at least 200,000 cells at once in its ranges, more than the 100,000 it can") && e.contains("Use a shorter range"), "{e}");
    let e = t.wb.set_sheet_cells(s, &[sheet_input(0, 8, "=INDIRECT(\"B2\")+1")]).unwrap_err().to_string();
    assert!(e.contains("INDIRECT cannot point into a Table"), "{e}");
    // The same formula as an aggregate has no limit.
    t.wb.set_sheet_cells(home.sheet, &[sheet_input(0, home.column + 3, &format!("=SUM({column}:{column})"))]).unwrap();
    assert_eq!(value(&t.wb, home.sheet, 0, home.column + 3), (rows * (rows - 1) / 2).to_string());
}

/// The number in the refusal is the one that is over the limit, never one below it.
#[test]
fn a_refused_formula_gives_the_number_that_is_over_the_limit() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("big_orders", "SELECT i, if(i % 2 = 0, 'South', 'North') AS region, i AS amount FROM range(60000) t(i)").unwrap();
    let home = t.wb.sheet_table("big_orders").unwrap().unwrap();
    for (formula, number) in [
        ("=SUMPRODUCT((big_orders[region]=\"South\")*(big_orders[amount]))", "at least 120,000 cells at once"),
        ("=SUMPRODUCT(big_orders[i],big_orders[amount])", "at least 120,000 cells at once"),
        ("=SUMPRODUCT(big_orders)", "SUMPRODUCT would read 180,000 cells of big_orders at once"),
    ] {
        let e = t.wb.set_sheet_cells(home.sheet, &[sheet_input(0, home.column + 5, formula)]).unwrap_err().to_string();
        assert!(e.contains(number) && e.contains("more than the 100,000 it can") && !e.contains("60,000"), "{formula}: {e}");
    }
}

/// A formula that grows past the limit later shows an error with its reason, never a number.
#[test]
fn a_formula_that_outgrows_the_limit_shows_why() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("big", "SELECT i, 1 AS k FROM range(120000) t(i)").unwrap();
    let s = t.wb.sheet_table("big").unwrap().unwrap().sheet;
    let few = ViewSpec { filters: vec![Filter { column: "i".into(), op: FilterOp::Lt, value: serde_json::json!(10) }], ..spec("big") };
    t.wb.set_table_view("big", few).unwrap();
    t.wb.set_sheet_cells(s, &[sheet_input(0, 5, "=LARGE(A:A,1)")]).unwrap();
    assert_eq!(value(&t.wb, s, 0, 5), "9");
    t.wb.set_table_view("big", spec("big")).unwrap();
    assert_eq!(value(&t.wb, s, 0, 5), "#CALC!");
    let why = t.wb.sheets().cell_detail(s, 0, 5).unwrap().error.unwrap().message;
    assert!(why.contains("LARGE would read 120,001 cells of big at once"), "{why}");
}

#[test]
fn copies_fills_and_moved_columns_shift_references() {
    let (mut t, s) = flights();
    t.wb.set_sheet_cells(s, &[sheet_input(1, 6, "=B2*2"), sheet_input(1, 7, "=SUM(B2:B3)"), sheet_input(1, 8, "=SUM($B:$B)")]).unwrap();
    t.wb.with_sheets(|w| w.fill(s, CellArea { row: 1, column: 6, rows: 3, columns: 3 }, FillDirection::Down)).unwrap();
    assert_eq!((value(&t.wb, s, 3, 6), value(&t.wb, s, 3, 7), value(&t.wb, s, 3, 8)), ("100".into(), "50".into(), "800".into()));
    assert_eq!(t.wb.sheets().cell_detail(s, 3, 7).unwrap().input, "=SUM(B4:B5)");
    t.wb.with_sheets(|w| w.paste(s, CellArea { row: 1, column: 7, rows: 1, columns: 1 }, s, (10, 8), PasteMode::All, false)).unwrap();
    assert_eq!(t.wb.sheets().cell_detail(s, 10, 8).unwrap().input, "=SUM(C11:C12)");
    // A column before the Table moves it, and what points at it.
    t.wb.change_sheet_columns(s, 0, 1).unwrap();
    assert_eq!(t.wb.sheets().cell_detail(s, 1, 8).unwrap().input, "=SUM(C2:C3)");
    assert_eq!(value(&t.wb, s, 1, 8), "350");
}

/// A plain formula filled sideways can come to point into the Table: it must not read blanks.
#[test]
fn a_fill_that_reaches_the_table_reads_it() {
    let (mut t, s) = flights();
    t.wb.set_sheet_cells(s, &[sheet_input(1, 5, "3"), sheet_input(1, 8, "=F2*2")]).unwrap();
    assert_eq!(value(&t.wb, s, 1, 8), "6");
    let area = |column| CellArea { row: 1, column, rows: 1, columns: 1 };
    // Four columns to the left, F becomes B.
    t.wb.with_sheets(|w| w.paste(s, area(8), s, (20, 4), PasteMode::All, false)).unwrap();
    assert_eq!(t.wb.sheets().cell_detail(s, 20, 4).unwrap().input, "=B21*2");
    assert_eq!(crate::storage::table_cells(&t.wb.conn).unwrap().len(), 1, "it became a table cell");
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(value(&t.wb, s, 20, 4), "");
    t.wb.undo_step(None, true).unwrap();
    assert_eq!(t.wb.sheets().cell_detail(s, 20, 4).unwrap().input, "=B21*2");
}

#[test]
fn circles_through_a_table_are_refused() {
    let (mut t, s) = flights();
    let e = t.wb.set_sheet_cells(s, &[sheet_input(2, 5, "=SUM(B2:F6)")]).unwrap_err().to_string();
    assert!(e.contains("contains the cell the formula is in"), "{e}");
    let name = t.wb.sheets().info(s).unwrap().name;
    t.wb.set_sheet_cells(s, &[sheet_input(0, 6, "2")]).unwrap();
    t.wb.add_formula_column_as("flights", "double", &format!("=[@fare]*{name}!$H$1"), FormulaLanguage::Sheet).unwrap();
    let before = fingerprint(&t.wb);
    let e = t.wb.set_sheet_cells(s, &[sheet_input(0, 7, "=SUM(E2:E6)")]).unwrap_err().to_string();
    assert!(e.contains("circular reference"), "{e}");
    assert_eq!(fingerprint(&t.wb), before);
}

/// Many formulas over one Table are read together, and not again while nothing changed.
#[test]
fn many_formulas_share_a_scan() {
    let (t, s) = flights();
    let sheet = t.wb.sheets().info(s).unwrap().name;
    let db = t.wb.db();
    let places = Places::load(&db).unwrap();
    let formulas: Vec<String> = (0..50)
        .flat_map(|i| [format!("SUMIFS({sheet}!B:B,{sheet}!C:C,\">{i}\")"), format!("XLOOKUP(\"DL\",{sheet}!A:A,{sheet}!C:C)+{i}"), format!("SUM({sheet}!B:B)*{i}")])
        .collect();
    let list: Vec<_> = formulas.iter().map(|f| (f.as_str(), None)).collect();
    let router = Router::new(&db, &places, true, None);
    gather(&router, &list).unwrap();
    for f in &formulas {
        assert!(router.route(f, 1, None).unwrap().is_ok(), "{f}");
    }
    assert_eq!(router.scans(), 1);
    let again = Router::new(&db, &places, true, None);
    gather(&again, &list).unwrap();
    assert_eq!(again.scans(), 0);
}

#[test]
fn names_may_point_into_a_table() {
    let (mut t, s) = flights();
    let sheet = t.wb.sheets().info(s).unwrap().name;
    t.wb.with_sheets(|w| w.define_name("fares", None, &format!("={sheet}!$B$2:$B$6"))).unwrap();
    assert_eq!(shows(&mut t, s, "=SUM(fares)"), "800");
}

/// An address put together as the formula runs cannot be refused when it is typed. It shows an
/// error with the reason, never an empty value or 0, and follows the Table when that moves.
#[test]
fn a_computed_address_into_a_table_is_an_error_with_a_reason() {
    let (mut t, s) = flights();
    t.wb.set_sheet_cells(s, &[
        sheet_input(0, 8, "B"), sheet_input(1, 8, "42"),
        sheet_input(0, 9, "=INDIRECT(I1&\"2\")"), sheet_input(1, 9, "=SUM(INDIRECT(I1&\"2:\"&I1&\"4\"))"), sheet_input(2, 9, "=OFFSET(I2,0,-7)"),
        sheet_input(3, 9, "=INDIRECT(\"I\"&2)"), sheet_input(4, 9, "=ROWS(INDIRECT(\"1:\"&5))"),
    ]).unwrap();
    for (row, name) in [(0, "INDIRECT"), (1, "INDIRECT"), (2, "OFFSET")] {
        assert_eq!(value(&t.wb, s, row, 9), "#REF!");
        let why = t.wb.sheets().cell_detail(s, row, 9).unwrap().error.unwrap().message;
        assert!(why.contains(&format!("{name} cannot point into a Table")), "{why}");
    }
    assert_eq!(value(&t.wb, s, 3, 9), "42", "beside the Table it reads the cell");
    assert_eq!(value(&t.wb, s, 4, 9), "5", "how many rows an address has reads no cell");
    // Kept over a restart, whatever is evaluated first.
    t.reopen();
    t.wb.set_sheet_cells(s, &[sheet_input(6, 8, "1")]).unwrap();
    assert_eq!((value(&t.wb, s, 0, 9), value(&t.wb, s, 3, 9)), ("#REF!".into(), "42".into()));
}

/// A sparkline reads the cells of a Table by address, and says so when given the Table by name.
#[test]
fn a_sparkline_draws_cells_of_a_table() {
    let (mut t, s) = flights();
    assert_eq!(shows(&mut t, s, "=SPARKLINE(B2:B6)"), "");
    let drawn = t.wb.reader().unwrap().sparklines(s).unwrap();
    assert_eq!(drawn.len(), 1);
    assert_eq!(drawn[0].values, [Some(100.0), Some(250.0), Some(50.0), None, Some(400.0)]);
    let refused = t.wb.set_sheet_cells(s, &[sheet_input(29, 9, "=SPARKLINE(flights[fare])")]);
    let shown = value(&t.wb, s, 29, 9);
    assert!(refused.is_err() || shown.starts_with('#'), "{shown}");
    assert_eq!(t.wb.reader().unwrap().sparklines(s).unwrap().len(), 1);
}

/// A lost reference (`#REF!`) in a formula over a Table is an error in its cell, in the cells that
/// read it and in a data table over it, never a count of 0. The workbook goes on taking changes,
/// also with the sheet hidden, and after it was opened again (#393).
#[test]
fn a_lost_reference_is_an_error_and_refuses_no_change() {
    use crate::{CellSpot, DataTable};
    let (mut t, s) = flights();
    let other = t.wb.with_sheets(|s| s.create("Other")).unwrap().index;
    // The error at the end, in front, in the middle, as a criterion and as an argument.
    let lost = ["=SUM(flights[fare])*#REF!", "=#REF!+SUM(flights[fare])", "=SUM(flights[fare])*#ref!*2", "=COUNTIFS(flights[carrier],#REF!)", "=SUM(flights[fare],#REF!)"];
    for (row, f) in lost.iter().enumerate() {
        t.wb.set_sheet_cells(other, &[sheet_input(row as u32, 0, f), sheet_input(row as u32, 1, &format!("=A{}+1", row + 1))]).unwrap_or_else(|e| panic!("{f}: {e:#}"));
    }
    // A text with those letters is a text.
    t.wb.set_sheet_cells(other, &[sheet_input(9, 0, "=COUNTIFS(flights[carrier],\"#REF!\")"), sheet_input(0, 4, "=A1+D1"), sheet_input(1, 3, "5")]).unwrap();
    let area = crate::sheets::CellArea { row: 0, column: 3, rows: 2, columns: 2 };
    t.wb.set_data_table(other, DataTable::new(area, None, Some(CellSpot { row: 5, column: 5 }))).unwrap();
    let wrong = |t: &TempWb, when: &str| {
        for row in 0..lost.len() as u32 {
            assert_eq!([0, 1].map(|c| value(&t.wb, other, row, c)), ["#REF!", "#REF!"], "{when}, {}", lost[row as usize]);
            let why = t.wb.sheets().cell_detail(other, row, 0).unwrap().error.unwrap().message;
            assert!(why.contains("enter the reference again"), "{when}: {why}");
        }
        assert_eq!((value(&t.wb, other, 9, 0), value(&t.wb, other, 1, 4)), ("0".into(), "#REF!".into()), "{when}");
    };
    wrong(&t, "typed");
    for round in 0..2 {
        let view = t.wb.shared.table_view("flights").id;
        t.wb.edit(view, &[edit(0, "fare", ["7", "8"][round])]).unwrap();
        wrong(&t, "the Table was edited");
        t.wb.with_sheets(|s| s.hide_sheet(other)).unwrap();
        t.wb.edit(view, &[edit(1, "fare", ["7", "8"][round])]).unwrap();
        t.wb.with_sheets(|s| s.unhide_sheet("Other")).unwrap();
        wrong(&t, "hidden and shown again");
        t.reopen();
        wrong(&t, "opened again");
    }
    assert_eq!(shows(&mut t, s, "=SUM(flights[fare])"), "466");
}
