//! Pivot tables on a sheet: what they show, how they follow their source, and what they refuse.

use super::*;
use crate::analysis::Aggregate;
use crate::sheets::CellArea;
use crate::{ColumnLabel, Label, Mask, PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};

fn field(column: &str) -> PivotField {
    PivotField { column: column.into(), items: None, sort: PivotSort::default() }
}

fn value(aggregate: Aggregate, column: &str) -> PivotValue {
    PivotValue { aggregate, column: (!column.is_empty()).then(|| column.into()), name: None, format: None, show: PivotShow::Plain }
}

fn over(source: PivotSource, rows: &[&str], columns: &[&str], values: Vec<PivotValue>) -> PivotSpec {
    let fields = |names: &[&str]| names.iter().map(|n| field(n)).collect();
    PivotSpec { source, rows: fields(rows), columns: fields(columns), values, filters: vec![], subtotals: true, total_row: true, total_column: true, slicers: true }
}

fn table() -> PivotSource {
    PivotSource::Table { table: "sales".into() }
}

/// A table of sales, and an empty sheet beside it.
fn sales() -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query(
        "sales",
        "SELECT * FROM (VALUES ('East','A',2024,10),('East','B',2024,20),('West','A',2024,30),('East','A',2025,5),('West','B',2025,35),(NULL,'B',2025,0)) v(region, product, year, amount)",
    )
    .unwrap();
    let sheet = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    (t, sheet)
}

/// The cells of an area, a line each.
fn shown(t: &TempWb, sheet: u32, a: &CellArea) -> Vec<String> {
    (a.row..a.row + a.rows).map(|r| (a.column..a.column + a.columns).map(|c| cell_text(&t.wb, sheet, r, c).unwrap_or_default()).collect::<Vec<_>>().join("|")).collect()
}

#[test]
fn rows_columns_subtotals_and_totals() {
    let (mut t, s) = sales();
    let p = t.wb.create_pivot(Some(s), (1, 1), over(table(), &["region", "product"], &["year"], vec![value(Aggregate::Sum, "amount")])).unwrap();
    assert_eq!(shown(&t, s, &p.area), [
        "Sum of amount||year||",
        "region|product|2024|2025|Grand total",
        "East|A|10|5|15",
        "|B|20||20",
        "East total||30|5|35",
        "West|A|30||30",
        "|B||35|35",
        "West total||30|35|65",
        "(blank)|B||0|0",
        "(blank) total|||0|0",
        "Grand total||60|40|100",
    ]);
    let mut spec = p.spec.clone();
    (spec.subtotals, spec.total_row, spec.total_column) = (false, false, false);
    let p = t.wb.set_pivot(s, &p.id, spec).unwrap();
    assert_eq!(shown(&t, s, &p.area).len(), 7);
    assert_eq!(cell_text(&t.wb, s, 11, 1), None, "what the smaller result left is cleared");
    t.reopen();
    assert_eq!(t.wb.sheet_pivots(s).unwrap(), [p]);
}

#[test]
fn labels_keep_their_type() {
    let (mut t, s) = sales();
    t.wb.create_table_from_query("odd", "SELECT * FROM (VALUES ('007'), ('1/2'), ('=1+1'), ('inf'), ('true'), ('East')) v(code)").unwrap();
    let p = t.wb.create_pivot(Some(s), (0, 0), over(PivotSource::Table { table: "odd".into() }, &["code"], &[], vec![value(Aggregate::Count, "")])).unwrap();
    let mut labels: Vec<_> = (1..7).map(|r| cell_text(&t.wb, s, p.area.row + r, 0).unwrap()).collect();
    labels.sort();
    assert_eq!(labels, ["007", "1/2", "=1+1", "East", "inf", "true"]);
}

#[test]
fn averages_and_distinct_counts_are_right_in_totals() {
    let (mut t, s) = sales();
    let spec = over(table(), &["region"], &[], vec![value(Aggregate::Average, "amount"), value(Aggregate::CountDistinct, "product"), value(Aggregate::Count, "")]);
    let p = t.wb.create_pivot(Some(s), (0, 0), spec).unwrap();
    assert_eq!(shown(&t, s, &p.area), [
        "region|Average of amount|Distinct count of product|Count of rows",
        "East|11.67|2|3",
        "West|32.50|2|2",
        "(blank)|0.00|1|1",
        "Grand total|16.67|2|6",
    ]);
}

#[test]
fn percentages_sorting_and_items() {
    let (mut t, s) = sales();
    let share = |show| PivotValue { show, name: Some("Share".into()), ..value(Aggregate::Sum, "amount") };
    let mut spec = over(table(), &["region"], &["year"], vec![share(PivotShow::PercentOfTotal)]);
    spec.rows[0].sort = PivotSort { descending: true, value: Some(0) };
    let p = t.wb.create_pivot(Some(s), (0, 0), spec.clone()).unwrap();
    assert_eq!(shown(&t, s, &p.area)[2..], ["West|30.0%|35.0%|65.0%", "East|30.0%|5.0%|35.0%", "(blank)||0.0%|0.0%", "Grand total|60.0%|40.0%|100.0%"]);
    spec.values = vec![share(PivotShow::PercentOfColumn)];
    let p = t.wb.set_pivot(s, &p.id, spec.clone()).unwrap();
    assert_eq!(shown(&t, s, &p.area)[2], "West|50.0%|87.5%|65.0%");
    spec.values = vec![share(PivotShow::PercentOfRow)];
    spec.rows[0].items = Some(vec![Some("East".into()), None]);
    spec.filters = vec![PivotField { items: Some(vec![Some("A".into())]), ..field("product") }];
    let p = t.wb.set_pivot(s, &p.id, spec.clone()).unwrap();
    assert_eq!(shown(&t, s, &p.area)[2..], ["East|66.7%|33.3%|100.0%", "Grand total|66.7%|33.3%|100.0%"]);
    // Nothing kept is an empty pivot, not everything.
    spec.filters[0].items = Some(vec![]);
    let p = t.wb.set_pivot(s, &p.id, spec).unwrap();
    assert!(!shown(&t, s, &p.area).join("").contains("East"));
}

#[test]
fn it_follows_its_source_and_every_change_is_one_step() {
    let (mut t, s) = sales();
    let p = t.wb.create_pivot(Some(s), (0, 0), over(table(), &["region"], &[], vec![value(Aggregate::Sum, "amount")])).unwrap();
    let view = t.wb.open_view(spec("sales")).unwrap().view_id;
    t.wb.edit(view, &[edit(0, "amount", "110")]).unwrap();
    assert_eq!(cell_text(&t.wb, s, 1, 1).as_deref(), Some("135"));
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, s, 1, 1).as_deref(), Some("35"));
    let moved = t.wb.move_pivot(s, &p.id, s, (4, 3)).unwrap();
    assert_eq!((moved.area.row, moved.area.column), (4, 3));
    assert_eq!(cell_text(&t.wb, s, 1, 1), None);
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!((cell_text(&t.wb, s, 1, 1).as_deref(), cell_text(&t.wb, s, 5, 4)), (Some("35"), None));
    t.wb.undo_step(None, true).unwrap().unwrap();
    t.wb.delete_pivot(s, &p.id).unwrap();
    assert_eq!(cell_text(&t.wb, s, 5, 4), None);
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, s, 5, 4).as_deref(), Some("35"));
    for _ in 0..2 {
        t.wb.undo_step(None, false).unwrap().unwrap();
    }
    assert!(t.wb.sheet_pivots(s).unwrap().is_empty());
    assert_eq!(cell_text(&t.wb, s, 0, 0), None);
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, s, 1, 1).as_deref(), Some("35"));
}

#[test]
fn a_new_sheet_and_its_pivot_are_one_step() {
    let (mut t, _) = sales();
    let before = t.wb.sheets().list().len();
    let p = t.wb.create_pivot(None, (0, 0), over(table(), &["region"], &[], vec![value(Aggregate::Count, "")])).unwrap();
    assert_eq!(t.wb.sheets().list().len(), before + 1);
    assert_eq!(cell_text(&t.wb, p.sheet, 1, 0).as_deref(), Some("East"));
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(t.wb.sheets().list().len(), before);
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, p.sheet, 1, 0).as_deref(), Some("East"));
}

#[test]
fn a_range_with_headings_is_a_source_too() {
    let (mut t, s) = sales();
    let cells = [["who", "hours"], ["Ana", "2"], ["Bo", "3"], ["Ana", "4"]];
    let inputs: Vec<_> = cells.iter().enumerate().flat_map(|(r, l)| l.iter().enumerate().map(move |(c, v)| sheet_input(r as u32, c as u32, v))).collect();
    t.wb.set_sheet_cells(s, &inputs).unwrap();
    let sheet_id = t.wb.sheets().info(s).unwrap().id;
    let source = PivotSource::Cells { sheet_id, area: CellArea { row: 0, column: 0, rows: 4, columns: 2 } };
    let on_itself = over(source.clone(), &["who"], &[], vec![value(Aggregate::Sum, "hours")]);
    assert!(t.wb.create_pivot(Some(s), (2, 1), on_itself.clone()).unwrap_err().to_string().contains("over the cells it reads"));
    let p = t.wb.create_pivot(Some(s), (0, 5), on_itself).unwrap();
    assert_eq!(shown(&t, s, &p.area), ["who|Sum of hours", "Ana|6", "Bo|3", "Grand total|9"]);
    t.wb.set_sheet_cells(s, &[sheet_input(2, 1, "10")]).unwrap();
    assert_eq!(cell_text(&t.wb, s, 3, 6).as_deref(), Some("16"));
    // Columns put in before both move the range and the pivot.
    t.wb.with_sheets(|sh| sh.insert_columns(s, 0, 1)).unwrap();
    let p = t.wb.sheet_pivots(s).unwrap().remove(0);
    assert_eq!((p.column, p.source_name.as_str()), (6, "Report!B1:C4"));
    assert_eq!(shown(&t, s, &p.area)[3], "Grand total|16");
    let r = t.wb.reader().unwrap().pivot_rows(s, &p.id, 1, 7).unwrap();
    assert_eq!((r.title.as_str(), r.total, r.rows.len()), ("who: Ana", 2, 2));
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(t.wb.sheet_pivots(s).unwrap()[0].column, 5);
    assert_eq!(cell_text(&t.wb, s, 3, 6).as_deref(), Some("16"));
}

#[test]
fn its_cells_are_read_only_and_it_writes_over_nothing() {
    let (mut t, s) = sales();
    let by_region = || over(table(), &["region"], &[], vec![value(Aggregate::Sum, "amount")]);
    t.wb.set_sheet_cells(s, &[sheet_input(3, 1, "mine")]).unwrap();
    let before = fingerprint(&t.wb);
    let why = t.wb.create_pivot(Some(s), (0, 0), by_region()).unwrap_err().to_string();
    assert!(why.contains("B4 is filled"), "{why}");
    assert_eq!(fingerprint(&t.wb), before);
    let p = t.wb.create_pivot(Some(s), (0, 3), by_region()).unwrap();
    let why = t.wb.set_sheet_cells(s, &[sheet_input(1, 4, "7")]).unwrap_err().to_string();
    assert!(why.contains("belongs to a pivot table"), "{why}");
    assert!(t.wb.with_sheets(|sh| sh.insert_rows(s, 2, 1)).unwrap_err().to_string().contains("go through the pivot table"));
    let e = t.wb.create_pivot(Some(s), (2, 4), by_region()).unwrap_err().to_string();
    assert!(e.starts_with("There is another pivot table in ") && e.ends_with("Nothing was changed."), "{e}");
    assert_eq!(cell_text(&t.wb, s, 1, 4).as_deref(), Some("35"));
    // A refresh that needs a filled cell keeps the last result, says so, and comes back.
    t.wb.set_sheet_cells(s, &[sheet_input(5, 3, "note")]).unwrap();
    let view = t.wb.open_view(spec("sales")).unwrap().view_id;
    t.wb.edit(view, &[edit(0, "region", "North")]).unwrap();
    let now = t.wb.sheet_pivots(s).unwrap().remove(0);
    assert!(now.problem.as_deref().is_some_and(|w| w.contains("D6 is filled")), "{now:?}");
    assert_eq!(now.area, p.area);
    t.wb.set_sheet_cells(s, &[sheet_input(5, 3, "")]).unwrap();
    let now = t.wb.sheet_pivots(s).unwrap().remove(0);
    assert_eq!((now.problem, now.area.rows), (None, p.area.rows + 1));
}

#[test]
fn getpivotdata_reads_it_and_follows() {
    let (mut t, s) = sales();
    t.wb.create_pivot(Some(s), (0, 0), over(table(), &["region", "product"], &["year"], vec![value(Aggregate::Sum, "amount")])).unwrap();
    let ask = [
        (r#"=GETPIVOTDATA("amount",A1,"region","East","product","A","year",2025)"#, "5"),
        (r#"=GETPIVOTDATA("Sum of amount",$A$1,"region","west")"#, "65"),
        (r#"=GETPIVOTDATA("amount",B3)"#, "100"),
        (r#"=GETPIVOTDATA("amount",A1,"product","A")"#, "#REF!"),
        (r#"=GETPIVOTDATA("amount",Z90)"#, "#REF!"),
    ];
    for (i, (f, _)) in ask.iter().enumerate() {
        t.wb.set_sheet_cells(s, &[sheet_input(i as u32, 8, f)]).unwrap();
    }
    for (i, (f, want)) in ask.iter().enumerate() {
        assert_eq!(cell_text(&t.wb, s, i as u32, 8).as_deref(), Some(*want), "{f}");
    }
    let view = t.wb.open_view(spec("sales")).unwrap().view_id;
    t.wb.edit(view, &[edit(3, "amount", "6")]).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 8).as_deref(), Some("6"));
    t.reopen();
    assert_eq!(cell_text(&t.wb, s, 0, 8).as_deref(), Some("6"));
}

#[test]
fn renames_drill_down_and_a_source_that_goes() {
    let (mut t, s) = sales();
    let p = t.wb.create_pivot(Some(s), (0, 0), over(table(), &["region"], &["year"], vec![value(Aggregate::Sum, "amount")])).unwrap();
    t.wb.rename_column("sales", "region", "area").unwrap();
    t.wb.rename_table("sales", "orders").unwrap();
    let now = t.wb.sheet_pivots(s).unwrap().remove(0);
    assert_eq!((now.source_name.as_str(), now.spec.rows[0].column.as_str(), now.problem), ("orders", "area", None));
    let rows = t.wb.reader().unwrap().pivot_rows(s, &p.id, 2, 1).unwrap();
    assert_eq!(rows.title, "area: East, year: 2024");
    let view = t.wb.open_view(rows.view.unwrap()).unwrap();
    assert_eq!(view.row_count, 2);
    let uses = t.wb.reader().unwrap().table_uses("orders").unwrap();
    assert_eq!((uses.pivots, uses.formulas.len()), (vec!["Report!A1".to_string()], 0));
    t.wb.drop_table("orders").unwrap();
    // The sheet the Table was on went with it.
    let s = t.wb.sheets().list().into_iter().find(|i| i.name == "Report").unwrap().index;
    let now = t.wb.sheet_pivots(s).unwrap().remove(0);
    assert!(now.problem.is_some_and(|w| w.contains("deleted")));
    assert_eq!(cell_text(&t.wb, s, 2, 1).as_deref(), Some("30"), "the last result stays");
    // Said in words, not as the database says it.
    let r = t.wb.reader().unwrap();
    for said in [r.pivot_columns(&now.spec.source).unwrap_err(), r.pivot_items(&now.spec.source, "area").unwrap_err(), r.pivot_rows(s, &p.id, 2, 1).unwrap_err()] {
        assert_eq!(said.to_string(), "the table \"orders\" it reads was deleted");
    }
}

#[test]
fn too_large_a_result_is_refused_plainly() {
    let (mut t, s) = sales();
    t.wb.create_table_from_query("big", "SELECT i AS k, i % 1200 AS c, 1 AS n FROM range(300000) r(i)").unwrap();
    let big = PivotSource::Table { table: "big".into() };
    let why = t.wb.create_pivot(Some(s), (0, 0), over(big.clone(), &["k"], &[], vec![value(Aggregate::Sum, "n")])).unwrap_err().to_string();
    assert!(why.contains("fewer"), "{why}");
    let why = t.wb.create_pivot(Some(s), (0, 0), over(big, &[], &["c"], vec![value(Aggregate::Sum, "n")])).unwrap_err().to_string();
    assert!(why.contains("1000 columns"), "{why}");
}

#[test]
fn a_pivot_over_masked_values_is_masked() {
    let (mut t, s) = sales();
    let p = t.wb.create_pivot(Some(s), (0, 0), over(table(), &["region"], &[], vec![value(Aggregate::Max, "amount")])).unwrap();
    assert!(t.wb.reader().unwrap().masked_pivots(Label::Internal).unwrap().is_empty());
    let label = ColumnLabel { table: "sales".into(), column: "amount".into(), label: Label::Restricted, mask: Mask::Null, author: String::new(), updated_at: 0 };
    t.wb.set_labels(&[label], "user:test", &"0123456789abcdef".repeat(2)).unwrap();
    let hidden = t.wb.reader().unwrap().masked_pivots(Label::Internal).unwrap();
    assert_eq!(hidden.iter().map(|h| h.1).collect::<Vec<_>>(), [p.area]);
    let name = t.wb.sheets().info(s).unwrap().name;
    assert!(!t.wb.reader().unwrap().sheet_masks(Label::Internal, &name).unwrap().is_empty());
}

#[test]
fn slicers_of_its_table_filter_it() {
    let (mut t, s) = sales();
    let p = t.wb.create_pivot(Some(s), (0, 0), over(table(), &["region"], &[], vec![value(Aggregate::Sum, "amount")])).unwrap();
    let view = |filters: serde_json::Value| -> crate::ViewSpec { serde_json::from_value(serde_json::json!({ "table": "sales", "filters": filters })).unwrap() };
    let east = serde_json::json!([{ "column": "region", "op": "in", "value": ["East"] }]);
    let total = |t: &TempWb| { let p = &t.wb.sheet_pivots(s).unwrap()[0]; shown(t, s, &p.area).last().unwrap().clone() };
    // A filter that no slicer shows is the Table's own.
    t.wb.set_table_view("sales", view(east.clone())).unwrap();
    assert_eq!(total(&t), "Grand total|100");
    let made = t.wb.add_slicer(s, "sales", "region", crate::slicers::SlicerPlace { row: 0, column: 5, width: 200, height: 200 }).unwrap();
    assert_eq!(total(&t), "Grand total|35");
    t.wb.set_table_view("sales", view(serde_json::json!([]))).unwrap();
    assert_eq!(total(&t), "Grand total|100");
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(total(&t), "Grand total|35");
    // The rows behind a value are the sliced ones.
    let now = t.wb.sheet_pivots(s).unwrap()[0].clone();
    let rows = t.wb.reader().unwrap().pivot_rows(s, &p.id, now.area.row + now.area.rows - 1, 1).unwrap();
    assert_eq!(rows.view.unwrap().filters.len(), 1);
    // A pivot can be told to read every row.
    t.wb.set_pivot(s, &p.id, PivotSpec { slicers: false, ..now.spec }).unwrap();
    assert_eq!(total(&t), "Grand total|100");
    t.wb.set_slicer(s, &made.slicer, None).unwrap();
}

#[test]
fn values_have_the_format_of_their_column() {
    let (mut t, s) = sales();
    let look = serde_json::from_value(serde_json::json!({ "hidden": [], "frozen": 0, "rules": [], "formats": { "amount": { "kind": "currency", "decimals": 2, "locale": "en-US", "timezone": "UTC" } } })).unwrap();
    t.wb.save_presentation("sales", look).unwrap();
    let mut own = value(Aggregate::Sum, "amount");
    own.format = Some("0.0".into());
    own.name = Some("Own".into());
    let p = t.wb.create_pivot(Some(s), (0, 0), over(table(), &["region"], &[], vec![value(Aggregate::Sum, "amount"), value(Aggregate::Count, "amount"), own])).unwrap();
    let last = p.area.row + p.area.rows - 1;
    let format = |c: u32| t.wb.sheets().cell_style(s, last, c).unwrap().num_fmt;
    assert_eq!((format(1).as_deref(), format(2).as_deref(), format(3).as_deref()), (Some("\"$\"#,##0.00"), Some("#,##0"), Some("0.0")));
}

#[test]
fn a_format_nobody_chose_hides_no_fraction() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("odd", "SELECT * FROM (VALUES ('a', 735000.25::DOUBLE, 0.0031::DOUBLE, 1200), ('b', 416.25, 0.0004, 34)) v(k, big, small, whole)").unwrap();
    let source = PivotSource::Table { table: "odd".into() };
    let values = || vec![value(Aggregate::Sum, "big"), value(Aggregate::Sum, "small"), value(Aggregate::Sum, "whole"), value(Aggregate::Count, "")];
    let s = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    let p = t.wb.create_pivot(Some(s), (0, 0), over(source.clone(), &["k"], &[], values())).unwrap();
    let last = p.area.row + p.area.rows - 1;
    let format = |t: &TempWb, s: u32, c: u32| t.wb.sheets().cell_style(s, last, c).unwrap().num_fmt;
    assert_eq!((1..5).map(|c| format(&t, s, c)).collect::<Vec<_>>(), [Some("#,##0.00".to_string()), None, Some("#,##0".into()), Some("#,##0".into())]);
    assert_eq!(cell_text(&t.wb, s, last, 1).as_deref(), Some("735,416.50"));
    // A column shown without decimals: its total has a fraction all the same.
    let look = serde_json::from_value(serde_json::json!({ "hidden": [], "frozen": 0, "rules": [], "formats": { "big": { "kind": "currency", "decimals": 0, "locale": "en-US", "timezone": "UTC" } } })).unwrap();
    t.wb.save_presentation("odd", look).unwrap();
    let mut own = value(Aggregate::Sum, "big");
    own.format = Some("#,##0".into());
    own.name = Some("Own".into());
    let s = t.wb.with_sheets(|s| s.create("Again")).unwrap().index;
    t.wb.create_pivot(Some(s), (0, 0), over(source, &["k"], &[], vec![value(Aggregate::Sum, "big"), own])).unwrap();
    assert_eq!(cell_text(&t.wb, s, last, 1).as_deref(), Some("$735,416.50"));
    assert_eq!(cell_text(&t.wb, s, last, 2).as_deref(), Some("735,417"), "a format a person chose stays, and a half is rounded up");
}

/// A sheet made after another was deleted is not taken for it: it had the old one's id, and the
/// cells under the old pivot could not be changed.
#[test]
fn a_new_sheet_never_has_the_id_of_a_deleted_one() {
    let (mut t, s) = sales();
    let pivot = t.wb.create_pivot(Some(s), (0, 0), over(table(), &["region"], &["year"], vec![value(Aggregate::Sum, "amount")])).unwrap();
    let old = t.wb.sheets().info(s).unwrap().id;
    t.wb.delete_sheet(s).unwrap();
    let new = t.wb.with_sheets(|x| x.create("New")).unwrap();
    assert!(new.id > old, "{} after {old}", new.id);
    t.wb.set_sheet_cells(new.index, &[sheet_input(0, 0, "mine"), sheet_input(2, 1, "7")]).unwrap();
    assert_eq!(cell_text(&t.wb, new.index, 2, 1).as_deref(), Some("7"));
    assert!(t.wb.sheet_pivots(new.index).unwrap().is_empty());

    // The same after the file was closed, when the deleted sheet is the last one made.
    t.wb.delete_sheet(new.index).unwrap();
    t.reopen();
    let later = t.wb.with_sheets(|x| x.create("Later")).unwrap();
    assert!(later.id > new.id, "{} after {}", later.id, new.id);

    // A file from before the highest id was kept: what is stored for the old sheet says it.
    t.wb.delete_sheet(later.index).unwrap();
    t.wb.conn.execute("DELETE FROM _rf_meta WHERE key = 'ids_of_sheets'", []).unwrap();
    t.reopen();
    let again = t.wb.with_sheets(|x| x.create("Again")).unwrap();
    assert!(again.id > old, "{} after {old}", again.id);
    t.wb.set_sheet_cells(again.index, &[sheet_input(0, 0, "mine")]).unwrap();

    // Undoing a deletion brings the sheet back with its pivot, under the id it had.
    let s = t.wb.create_pivot(Some(again.index), (4, 0), pivot.spec.clone()).unwrap();
    t.wb.delete_sheet(again.index).unwrap();
    t.wb.undo_sheet_step(false).unwrap();
    let back = t.wb.sheets().list().into_iter().find(|i| i.name == "Again").unwrap();
    assert_eq!((back.id, t.wb.sheet_pivots(back.index).unwrap().remove(0).id), (again.id, s.id));
}
