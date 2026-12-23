//! Calculated columns made by typing a formula beside a Table (`calccolumn.rs`).
use super::*;
use serde_json::json;

/// flights at A1: carrier, fare, distance; three records in rows 2 to 4.
fn flights() -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("flights", "SELECT * FROM (VALUES ('AA', 100.0::DOUBLE, 1000), ('DL', 250.0, 500), ('UA', 50.0, 0)) v(carrier, fare, distance)").unwrap();
    let sheet = t.wb.sheet_table("flights").unwrap().unwrap().sheet;
    (t, sheet)
}

fn shown(t: &TempWb, column: usize) -> Vec<Value> {
    let view = t.wb.shared.table_view("flights").id;
    t.wb.fetch(view, 0, 100).unwrap().rows.into_iter().map(|r| r[column].clone()).collect()
}

fn names(t: &TempWb) -> Vec<String> {
    t.wb.sheet_table("flights").unwrap().unwrap().columns
}

fn stored(t: &TempWb, column: &str) -> Option<String> {
    t.wb.columns("flights").unwrap().into_iter().find(|c| c.name == column).and_then(|c| c.formula)
}

#[test]
fn a_formula_beside_the_table_computes_every_record() {
    let (mut t, s) = flights();
    let made = t.wb.set_calculated_column(s, 2, 3, "=B3/$C3").unwrap().unwrap();
    assert_eq!((made.column.as_str(), made.formula.as_str(), made.added, made.rows), ("fare_per_distance", "=[@fare]/[@distance]", true, 3));
    assert_eq!(shown(&t, 3)[..2], [json!(0.1), json!(0.5)]);
    // Any cell of it changes all of it.
    let changed = t.wb.set_calculated_column(s, 3, 3, "=B4*2").unwrap().unwrap();
    assert!(!changed.added);
    assert_eq!(shown(&t, 3), [json!(200.0), json!(500.0), json!(100.0)]);
    // One step each.
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(stored(&t, "fare_per_distance").as_deref(), Some("=[@fare]/[@distance]"));
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(names(&t).len(), 3);
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(names(&t)[3], "fare_per_distance");
}

#[test]
fn addresses_become_references() {
    let (mut t, s) = flights();
    let mut add = |formula: &str| {
        let made = t.wb.set_calculated_column(s, 1, 3, formula).unwrap_or_else(|e| panic!("{formula}: {e:#}")).unwrap_or_else(|| panic!("{formula} stayed a cell"));
        t.wb.undo_step(None, false).unwrap();
        (made.column, made.formula)
    };
    assert_eq!(add("=[@fare]*2").1, "=[@fare]*2");
    assert_eq!(add("=flights[@fare]*2").1, "=[@fare]*2");
    assert_eq!(add("=SUM(B2:C2)").1, "=SUM([@fare],[@distance])");
    assert_eq!(add("=B2/SUM(B:B)").1, "=[@fare]/SUM(flights[fare])");
    assert_eq!(add("=B2/SUM($B$2:$B$4)").1, "=[@fare]/SUM(flights[fare])");
    assert_eq!(add("=B2*$H$1").1, "=[@fare]*flights!$H$1");
    assert_eq!(add("=ROUND(B2,1)").0, "round_fare");
    assert_eq!(add("=IF(B2>100,\"high\",\"low\")").0, "column_4");
}

#[test]
fn other_formulas_stay_in_their_cell() {
    let (mut t, s) = flights();
    let before = fingerprint(&t.wb);
    for (row, column, formula) in [
        (1, 3, "=SUM(flights[fare])"), // a total
        (1, 3, "=1+1"),
        (0, 3, "=B1"),                 // the header's row
        (9, 3, "=B10*2"),              // below the records
        (1, 4, "=B2*2"),               // one column further
        (1, 3, "text"),
        (1, 3, "=B2*("),
    ] {
        assert_eq!(t.wb.set_calculated_column(s, row, column, formula).unwrap(), None, "{formula}");
    }
    assert_eq!(fingerprint(&t.wb), before);
    // Something in that column, on any row.
    t.wb.set_sheet_cells(s, &[sheet_input(40, 3, "note")]).unwrap();
    assert_eq!(t.wb.set_calculated_column(s, 1, 3, "=B2*2").unwrap(), None);
}

#[test]
fn what_cannot_be_computed_is_refused_with_the_reason() {
    let (mut t, s) = flights();
    let before = fingerprint(&t.wb);
    for (formula, says) in [
        ("=SQRT(B2)", "SQRT is not available"),
        ("=B2-B3", "another row"),
        ("=B2*H2", "write H$2"),
        ("=B2+D2", "cannot read itself"),
        ("=B2/SUM(B2:B3)", "whole column"),
        ("=B2+SUM(H1:H5)", "range of cells"),
    ] {
        let e = format!("{:#}", t.wb.set_calculated_column(s, 1, 3, formula).unwrap_err());
        assert!(e.contains(says) && e.contains("beside flights"), "{formula}: {e}");
    }
    assert_eq!(fingerprint(&t.wb), before);
    assert!(t.wb.set_calculated_column(s, 1, 1, "=C2*2").is_err(), "a column of values stays one");
}

#[test]
fn a_new_column_moves_what_is_beside_it() {
    let (mut t, s) = flights();
    t.wb.set_sheet_cells(s, &[sheet_input(0, 3, "7"), sheet_input(1, 3, "=D1+1"), sheet_input(5, 5, "=D1*2")]).unwrap();
    let formula = t.wb.column_formula("flights", "=B2*2", FormulaLanguage::Sheet).unwrap();
    assert_eq!(formula, "=[@fare]*2");
    t.wb.add_formula_column_as("flights", "twice", &formula, FormulaLanguage::Sheet).unwrap();
    let cells = |t: &TempWb| [(0, 3), (0, 4), (1, 4), (5, 5), (5, 6)].map(|(r, c)| cell_text(&t.wb, s, r, c));
    let text = |v: &str| Some(v.to_string());
    let moved = [None, text("7"), text("8"), None, text("14")];
    assert_eq!(cells(&t), moved);
    let after = all_columns(&t);
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(cells(&t), [text("7"), None, None, text("14"), None]);
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(cells(&t), moved);
    assert_eq!(all_columns(&t), after);
}

fn all_columns(t: &TempWb) -> Vec<Vec<Value>> {
    (0..names(t).len()).map(|c| shown(t, c)).collect()
}

#[test]
fn results_become_values_and_back() {
    let (mut t, s) = flights();
    t.wb.set_calculated_column(s, 1, 3, "=B2/C2").unwrap().unwrap();
    // A second one that reads the first, which so must stay before it.
    t.wb.set_calculated_column(s, 1, 4, "=D2*10").unwrap().unwrap();
    t.wb.convert_to_values("flights", "fare_per_distance").unwrap();
    assert_eq!(stored(&t, "fare_per_distance"), None);
    assert_eq!(names(&t)[3], "fare_per_distance", "it keeps its place");
    assert_eq!(shown(&t, 3), [json!(0.1), json!(0.5), Value::Null], "an error is an empty cell");
    assert_eq!(shown(&t, 4)[..2], [json!(1.0), json!(5.0)]);
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(stored(&t, "fare_per_distance").as_deref(), Some("=[@fare]/[@distance]"));
    assert_eq!(shown(&t, 4)[..2], [json!(1.0), json!(5.0)]);
    t.wb.undo_step(None, true).unwrap().unwrap();
    // A value typed since is not thrown away.
    let step = t.wb.steps(1).unwrap().undo.unwrap().step;
    let view = t.wb.shared.table_view("flights").id;
    t.wb.edit(view, &[edit(0, "fare_per_distance", "9")]).unwrap();
    assert!(t.wb.undo_step(Some(step), false).is_err());
    assert_eq!(shown(&t, 3)[0], json!(9.0));
}
