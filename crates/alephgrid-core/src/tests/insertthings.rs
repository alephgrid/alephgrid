//! Shapes, checkboxes, the newer kinds of rules for cells, and people in comments: what they
//! refuse, that they follow their cells, that each change is one undo step, and what a file
//! keeps of them.

use super::*;
use crate::shapes::{ShapeEdit, SheetShape};
use crate::sheetrules::{AlertStyle, SheetRules, SheetValidation};
use crate::sheets::CellArea;
use serde_json::json;

fn book() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t
}

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

fn rule(v: serde_json::Value) -> SheetValidation {
    serde_json::from_value(v).unwrap()
}

fn rules(list: Vec<serde_json::Value>) -> SheetRules {
    SheetRules { colors: vec![], validations: list.into_iter().map(rule).collect() }
}

fn shape(id: &str, kind: &str, row: u32, column: u32) -> SheetShape {
    serde_json::from_value(json!({ "shape": id, "kind": kind, "row": row, "column": column, "dx": 5, "dy": 6, "width": 120, "height": 60, "fill": "#D5EFE4", "outline": "#047857", "thick": 1.5, "text": "note" })).unwrap()
}

/// One change, as one undo step.
fn step(t: &mut TempWb, f: impl FnOnce(&mut Workbook) -> anyhow::Result<()>) -> anyhow::Result<()> {
    t.wb.mutate(Mutation { id: None, op: "sheet_set", actor: None, summary: String::new() }, None, |wb| f(wb).map(|_| Value::Null)).map(|_| ())
}

fn put(list: Vec<SheetShape>) -> ShapeEdit {
    ShapeEdit { put: list, ..Default::default() }
}

#[test]
fn shapes_keep_their_order_follow_their_cells_and_undo() {
    let mut t = book();
    step(&mut t, |wb| wb.edit_shapes(0, put(vec![shape("a", "rectangle", 4, 1), shape("b", "ellipse", 1, 1)])).map(|_| ())).unwrap();
    // A shape that is there is changed in place, a new one lies on top.
    let mut a = shape("a", "rounded", 4, 1);
    a.turn = 30.0;
    step(&mut t, |wb| wb.edit_shapes(0, put(vec![a, shape("c", "arrow", 0, 0)])).map(|_| ())).unwrap();
    let ids = |t: &TempWb| t.wb.reader().unwrap().shapes(0).unwrap().into_iter().map(|s| s.shape).collect::<Vec<_>>();
    assert_eq!(ids(&t), ["a", "b", "c"]);
    step(&mut t, |wb| wb.edit_shapes(0, ShapeEdit { order: vec!["c".into(), "b".into(), "a".into()], ..Default::default() }).map(|_| ())).unwrap();
    assert_eq!(ids(&t), ["c", "b", "a"]);
    step(&mut t, |wb| wb.with_sheets(|s| s.insert_rows(0, 2, 3))).unwrap();
    let rows: Vec<u32> = t.wb.reader().unwrap().shapes(0).unwrap().iter().map(|s| s.row).collect();
    assert_eq!(rows, [0, 1, 7]);
    t.reopen();
    assert_eq!(ids(&t), ["c", "b", "a"]);
    step(&mut t, |wb| wb.edit_shapes(0, ShapeEdit { remove: vec!["b".into()], ..Default::default() }).map(|_| ())).unwrap();
    assert_eq!(ids(&t), ["c", "a"]);
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(ids(&t), ["c", "b", "a"]);
}

#[test]
fn shapes_that_make_no_sense_are_refused() {
    let mut t = book();
    let mut wide = shape("a", "rectangle", 0, 0);
    wide.width = 9_000;
    let mut color = shape("a", "rectangle", 0, 0);
    color.fill = Some("url(https://example.com)".into());
    let odd = shape("../x", "rectangle", 0, 0);
    let mut words = shape("a", "text", 0, 0);
    words.text = "x".repeat(3_000);
    for bad in [wide, color, odd, words] {
        assert!(step(&mut t, |wb| wb.edit_shapes(0, put(vec![bad.clone()])).map(|_| ())).is_err(), "{bad:?}");
    }
    assert!(t.wb.reader().unwrap().shapes(0).unwrap().is_empty());
}

#[test]
fn checkboxes_over_cells_that_all_hold_something_change_nothing() {
    let mut t = book();
    t.wb.with_sheets(|s| s.set(0, &[sheet_input(0, 0, "a"), sheet_input(1, 0, "b")])).unwrap();
    let e = step(&mut t, |wb| wb.set_checkboxes(0, area(0, 0, 2, 1), true).map(|_| ())).unwrap_err().to_string();
    assert_eq!(e, "No checkboxes added. The 2 cells hold something else.");
    assert!(t.wb.sheet_rules(0).unwrap().validations.is_empty());
}

#[test]
fn checkboxes_hold_true_and_false() {
    let mut t = book();
    t.wb.with_sheets(|s| s.set(0, &[sheet_input(1, 0, "TRUE"), sheet_input(2, 0, "words")])).unwrap();
    let did = t.wb.set_checkboxes(0, area(0, 0, 3, 1), true).unwrap();
    assert_eq!((did.filled, did.others), (1, 1));
    t.wb.with_sheets(|s| s.set(0, &[sheet_input(0, 3, "=IF(A1,1,2)")])).unwrap();
    let shown = |t: &TempWb, r: u32, c: u32| t.wb.sheets().fetch(0, r, 1, c + 1).unwrap().rows[0][c as usize].clone().map(|x| x.0).unwrap_or_default();
    assert_eq!((shown(&t, 0, 0).as_str(), shown(&t, 0, 3).as_str()), ("FALSE", "2"));
    assert!(t.wb.reader().unwrap().sheet_rule_check(0, 0, 0, "maybe").unwrap().is_some());
    assert!(t.wb.reader().unwrap().sheet_rule_check(0, 0, 0, "true").unwrap().is_none());
    // Taken off, the cells keep what they hold.
    step(&mut t, |wb| wb.set_checkboxes(0, area(0, 0, 3, 1), false).map(|_| ())).unwrap();
    assert!(t.wb.sheet_rules(0).unwrap().validations.is_empty());
    assert_eq!(shown(&t, 1, 0), "TRUE");
    // Too many cells at once are refused.
    assert!(step(&mut t, |wb| wb.set_checkboxes(0, area(0, 0, 1_000_000, 1), true).map(|_| ())).is_err());
}

#[test]
fn rules_check_times_several_values_and_formulas() {
    let mut t = book();
    t.wb.with_sheets(|s| s.set(0, &[sheet_input(0, 3, "5"), sheet_input(1, 3, "50")])).unwrap();
    step(&mut t, |wb| {
        wb.set_sheet_rules(0, rules(vec![
            json!({ "area": area(0, 0, 5, 1), "kind": "time", "min": 0.375, "max": 0.75 }),
            json!({ "area": area(0, 1, 5, 1), "kind": "list", "list": ["red", "green", "blue"], "several": true, "chips": true, "chip_colors": [{ "value": "red", "color": "pink" }] }),
            json!({ "area": area(0, 2, 5, 1), "kind": "custom", "formula": "=C1<=D1", "title": "Over the limit", "message": "At most the limit beside it", "warn": true, "alert": "warning" }),
        ]))
    }).unwrap();
    let says = |t: &TempWb, r: u32, c: u32, v: &str| t.wb.reader().unwrap().sheet_rule_check(0, r, c, v).unwrap();
    assert!(says(&t, 0, 0, "10:30").is_none());
    assert_eq!(says(&t, 0, 0, "20:15").unwrap().alert, AlertStyle::Stop);
    assert!(says(&t, 0, 1, "red, blue").is_none());
    assert!(says(&t, 0, 1, "red, mauve").is_some());
    // A time that is in a cell already is read the same way.
    t.wb.with_sheets(|s| s.set(0, &[sheet_input(2, 0, "9:30"), sheet_input(3, 0, "20:15")])).unwrap();
    let late = t.wb.reader().unwrap().sheet_rule_problems(0, area(0, 0, 10, 1)).unwrap();
    assert_eq!(late.iter().map(|p| p.row).collect::<Vec<_>>(), [3]);
    // The formula is read from each cell's own place.
    let broken = says(&t, 0, 2, "20").unwrap();
    assert_eq!((broken.alert, broken.title.as_deref()), (AlertStyle::Warning, Some("Over the limit")));
    assert!(says(&t, 1, 2, "20").is_none());
    // Marked, not refused; and found again later.
    t.wb.with_sheets(|s| s.set(0, &[sheet_input(0, 2, "20"), sheet_input(1, 2, "20")])).unwrap();
    let wrong = t.wb.reader().unwrap().sheet_rule_problems(0, area(0, 0, 10, 10)).unwrap();
    assert_eq!(wrong.iter().map(|p| (p.row, p.column)).collect::<Vec<_>>(), [(0, 2), (3, 0)]);
}

#[test]
fn a_rules_formula_follows_the_cells_it_reads() {
    let mut t = book();
    t.wb.with_sheets(|s| s.set(0, &[sheet_input(0, 3, "5")])).unwrap();
    step(&mut t, |wb| wb.set_sheet_rules(0, rules(vec![json!({ "area": area(0, 0, 3, 1), "kind": "custom", "formula": "=A1<=$D$1" })]))).unwrap();
    step(&mut t, |wb| wb.with_sheets(|s| s.insert_rows(0, 0, 2))).unwrap();
    let now = t.wb.sheet_rules(0).unwrap().validations.remove(0);
    assert_eq!(now.area.row, 2);
    assert!(t.wb.reader().unwrap().sheet_rule_check(0, 2, 0, "6").unwrap().is_some(), "{now:?}");
    assert!(t.wb.reader().unwrap().sheet_rule_check(0, 3, 0, "4").unwrap().is_none(), "{now:?}");
    // What it cannot read is refused when the rule is made.
    assert!(step(&mut t, |wb| wb.set_sheet_rules(0, rules(vec![json!({ "area": area(0, 0, 1, 1), "kind": "custom", "formula": "=SUM(" })]))).is_err());
}

#[test]
fn a_file_keeps_shapes_and_rules() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = book();
    t.wb.with_sheets(|s| s.set(0, &[sheet_input(0, 0, "1"), sheet_input(0, 3, "5")])).unwrap();
    step(&mut t, |wb| {
        let mut line = shape("c", "arrow", 8, 0);
        line.text.clear();
        line.fill = None;
        line.flip_y = true;
        wb.edit_shapes(0, put(vec![shape("a", "rounded", 2, 1), shape("b", "callout", 5, 2), line]))?;
        wb.set_sheet_rules(0, rules(vec![
            json!({ "area": area(0, 0, 4, 1), "kind": "custom", "formula": "=A1<=$D$1", "title": "Too much", "message": "No more than D1", "prompt": "At most D1", "prompt_title": "Amount", "warn": true, "alert": "information" }),
            json!({ "area": area(0, 1, 4, 1), "kind": "time", "min": 0.5 }),
        ]))
    }).unwrap();
    let file = dir.path().join("things.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&file, &[], true).unwrap();
    let mut other = Workbook::open_in_memory().unwrap();
    other.import_any(&file, None).unwrap();
    let back = other.reader().unwrap().shapes(0).unwrap();
    assert_eq!(back.iter().map(|s| (s.kind, s.row, s.column)).collect::<Vec<_>>(), t.wb.reader().unwrap().shapes(0).unwrap().iter().map(|s| (s.kind, s.row, s.column)).collect::<Vec<_>>());
    assert_eq!((back[0].text.as_str(), back[0].fill.as_deref(), back[2].flip_y), ("note", Some("#D5EFE4"), true));
    assert!(back[0].width.abs_diff(120) <= 1 && back[0].height.abs_diff(60) <= 1, "{:?}", back[0]);
    let kept = other.sheet_rules(0).unwrap().validations;
    let custom = kept.iter().find(|v| v.formula.is_some()).unwrap();
    assert_eq!((custom.alert, custom.title.as_deref(), custom.prompt.as_deref(), custom.prompt_title.as_deref()), (Some(AlertStyle::Information), Some("Too much"), Some("At most D1"), Some("Amount")));
    assert_eq!(custom.formula.as_deref().map(|f| f.trim_start_matches('=')), Some("A1<=$D$1"));
    assert!(kept.iter().any(|v| v.min == Some(0.5)));
}

#[test]
fn comments_name_and_are_assigned_to_people() {
    let mut t = book();
    let c = t.wb.acting_as("user:ann", |wb| wb.add_comment(0, 1, 1, "Look, @Bob", None)).unwrap();
    let named = t.wb.set_comment_mentions(0, &c.id, &["user:bob".into()]).unwrap();
    assert_eq!(named.mentions, ["user:bob"]);
    // Only people who were not named before are told again.
    let again = t.wb.set_comment_mentions(0, &c.id, &["user:bob".into(), "user:eve".into()]).unwrap();
    assert_eq!(again.mentions, ["user:eve"]);
    t.wb.assign_comment(0, &c.id, Some("user:bob")).unwrap();
    let now = t.wb.comments(0).unwrap().remove(0);
    assert_eq!((now.mentions.len(), now.assignee.as_deref()), (2, Some("user:bob")));
    t.wb.assign_comment(0, &c.id, None).unwrap();
    assert_eq!(t.wb.comments(0).unwrap()[0].assignee, None);
    // Not a comment of this sheet.
    assert!(t.wb.assign_comment(0, "nope", Some("user:bob")).is_err());
}
