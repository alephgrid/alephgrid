//! F.13: XLSX compatibility notes, and the published sample workbook.
use super::*;

#[test]
fn xlsx_downloads_say_what_they_leave_out_or_replace() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT * FROM (VALUES (1, 100.0), (2, 50.0)) v(id, amount)").unwrap();
    let s = t.wb.with_sheets(|sh| sh.create("Report")).unwrap().index;
    let inputs = vec![sheet_input(0, 1, "=SUM(orders[amount])"), sheet_input(1, 0, "=SORT(A10:A12)"), sheet_input(9, 0, "3"), sheet_input(10, 0, "1"), sheet_input(11, 0, "2"),
        // One name Excel does not have, and ones it has: also as the end of a longer name.
        sheet_input(20, 0, "=JOIN(\"-\",A10:A12)"), sheet_input(21, 0, "=AVERAGE(A10:A12)+SUM(A10:A12)"), sheet_input(22, 0, "=TEXTJOIN(\"-\",TRUE,A10:A12)")];
    t.wb.set_sheet_cells(s, &inputs).unwrap();
    let notes = t.wb.reader().unwrap().xlsx_compatibility().unwrap();
    let has = |needle: &str| notes.iter().any(|n| n.contains(needle));
    assert!(has("Report!B1: the table formula =SUM(orders[amount]) is exported as its value \"150\""), "{notes:?}");
    assert!(has("Report!A2: =SORT(A10:A12) is a dynamic array formula"), "{notes:?}");
    assert!(has("1 table(s) are in the file only when you include tables"), "{notes:?}");
    let unknown: Vec<&String> = notes.iter().filter(|n| n.contains("is not an Excel function")).collect();
    assert!(unknown.len() == 1 && unknown[0].starts_with("Report!A21: JOIN "), "{unknown:?}");
    // Nothing is written where the user would see it.
    assert!(t.wb.sheets().list().iter().all(|i| ["orders", "Report"].contains(&i.name.as_str())));
}

/// The sample workbook (docs/samples/analyst-sample.xlsx): sheets only, so it opens anywhere.
/// Regenerate with `cargo test -p alephgrid-core --lib write_sample_workbook -- --ignored`.
fn sample() -> Vec<SheetInput> {
    let mut v = vec![sheet_input(0, 0, "order"), sheet_input(0, 1, "customer"), sheet_input(0, 2, "amount"), sheet_input(0, 4, "id"), sheet_input(0, 5, "region")];
    for (r, (o, c, a)) in [(1, 10, 120.0), (2, 11, 80.0), (3, 10, 40.5), (4, 12, 15.0)].iter().enumerate() {
        v.extend([sheet_input(r as u32 + 1, 0, &o.to_string()), sheet_input(r as u32 + 1, 1, &c.to_string()), sheet_input(r as u32 + 1, 2, &a.to_string())]);
    }
    for (r, (id, region)) in [(10, "West"), (11, "East"), (12, "West")].iter().enumerate() {
        v.extend([sheet_input(r as u32 + 1, 4, &id.to_string()), sheet_input(r as u32 + 1, 5, region)]);
    }
    v.extend([
        sheet_input(0, 3, "region"),
        sheet_input(1, 3, "=XLOOKUP(B2,$E$2:$E$4,$F$2:$F$4,\"none\")"),
        sheet_input(2, 3, "=XLOOKUP(B3,$E$2:$E$4,$F$2:$F$4,\"none\")"),
        sheet_input(3, 3, "=XLOOKUP(B4,$E$2:$E$4,$F$2:$F$4,\"none\")"),
        sheet_input(4, 3, "=XLOOKUP(B5,$E$2:$E$4,$F$2:$F$4,\"none\")"),
        sheet_input(6, 0, "West total"), sheet_input(6, 1, "=SUMIFS(C2:C5,D2:D5,\"West\")"),
        sheet_input(7, 0, "Average order"), sheet_input(7, 1, "=LET(t,SUM(C2:C5),t/COUNT(C2:C5))"),
    ]);
    v
}

#[test]
#[ignore]
fn write_sample_workbook() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| { s.create("Orders")?; s.set(0, &sample()) }).unwrap();
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/samples/analyst-sample.xlsx");
    t.wb.sheets().export_xlsx(&out).unwrap();
}

/// The committed sample opens with these values, worked out by hand: customers 10, 11, 10, 12
/// are West, East, West, West; West orders 120 + 40.5 + 15 = 175.5; the average of 255.5 over
/// four orders is 63.875.
#[test]
fn the_published_sample_workbook_opens_with_its_documented_values() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/samples/analyst-sample.xlsx");
    let mut t = TempWb::new();
    let Imported::Sheets { .. } = t.wb.import_any(&path, None).unwrap() else { panic!("sheets expected") };
    let cell = |r, c| cell_text(&t.wb, 0, r, c).unwrap_or_default();
    assert_eq!([cell(1, 3), cell(2, 3), cell(3, 3), cell(4, 3)], ["West", "East", "West", "West"]);
    assert_eq!(cell(6, 1), "175.5");
    assert_eq!(cell(7, 1), "63.875");
    // It is reproducible: the generator's inputs are what the file holds.
    for i in sample() {
        let detail = t.wb.sheets().cell_detail(0, i.row, i.column).unwrap();
        assert_eq!(detail.input, i.value, "{}{}", crate::sheets::column_name(i.column), i.row + 1);
    }
}

/// F.14: TEXTJOIN and CONCAT take the arrays that other functions give (fixed in the vendored
/// engine; upstream answers #N/IMPL!). See docs/UPSTREAM.md, proposal 5.
#[test]
fn text_is_joined_from_arrays() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|sh| sh.create("Repro")).unwrap().index;
    t.wb.set_sheet_cells(s, &[sheet_input(0, 0, "3"), sheet_input(1, 0, "1"), sheet_input(2, 0, "2"), sheet_input(0, 2, "=TEXTJOIN(\",\",TRUE,SORT(A1:A3))")]).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 2).as_deref(), Some("1,2,3"));
}
