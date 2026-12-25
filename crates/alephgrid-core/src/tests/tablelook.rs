//! How a Table looks: column formats, colour rules, totals, slicers, and ranges made into
//! Tables and back (`tablelook.rs`, `slicers.rs`, `rangetable.rs`).

use super::*;
use serde_json::json;

const ORDERS: &str = "SELECT * FROM (VALUES
    (1, 'north', 10.0, DATE '2026-01-01', 5.0), (2, 'south', 20.0, DATE '2026-01-02', 50.0),
    (3, 'North', 30.0, DATE '2026-01-03', 3.0), (4, 'east', 40.0, DATE '2026-01-04', 90.0)) v(id, region, amount, day, least)";

fn orders() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", ORDERS).unwrap();
    t
}

fn rule(column: &str, condition: ColumnCondition, value: &str) -> ColumnColorRule {
    ColumnColorRule { column: column.into(), condition, value: value.into(), and: None, color: "#C6EFCE".into(), scale: None, bar: None }
}

fn look(wb: &Workbook) -> Presentation {
    wb.presentation("orders").unwrap()
}

fn reader(wb: &Workbook) -> Reader {
    wb.reader().unwrap()
}

fn filter(op: FilterOp, column: &str, value: Value) -> ViewSpec {
    ViewSpec { table: "orders".into(), filters: vec![Filter { column: column.into(), op, value }], ..Default::default() }
}

/// The ids of the records by the `id` column.
fn records(wb: &Workbook) -> Vec<i64> {
    wb.conn.prepare("SELECT _rf_id FROM orders ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

#[test]
fn a_columns_look_is_one_undo_step_and_follows_it() {
    let mut t = orders();
    let mut p = look(&t.wb);
    p.styles.insert("amount".into(), CellStyle { b: true, fill: Some("#FFEB9C".into()), ..Default::default() });
    p.totals.insert("amount".into(), TotalKind::Sum);
    p.colors = vec![rule("amount", ColumnCondition::Formula, "=[@amount]>[@least]"), rule("region", ColumnCondition::Contains, "nor")];
    t.wb.save_presentation("orders", p.clone()).unwrap();

    t.wb.rename_column("orders", "amount", "total").unwrap();
    let now = look(&t.wb);
    assert!(now.styles["total"].b && now.totals["total"] == TotalKind::Sum);
    assert_eq!((now.colors[0].column.as_str(), now.colors[0].value.as_str()), ("total", "=[@total]>[@least]"));
    t.wb.rename_table("orders", "sales").unwrap();
    assert!(t.wb.presentation("sales").unwrap().styles["total"].b);
    for _ in 0..3 {
        t.wb.undo_step(None, false).unwrap().unwrap();
    }
    let now = look(&t.wb);
    assert!(now.styles.is_empty() && now.colors.is_empty() && now.totals.is_empty(), "{now:?}");
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(look(&t.wb).styles, p.styles);

    // A deleted column's look comes back with it, also when the look was saved in between.
    t.wb.drop_column("orders", "amount").unwrap();
    assert!(look(&t.wb).styles.is_empty() && look(&t.wb).colors.len() == 1);
    let step = t.wb.steps(1).unwrap().undo.unwrap().step;
    let kept = look(&t.wb);
    t.wb.save_presentation("orders", Presentation { bold_first: true, ..kept }).unwrap();
    t.wb.undo_step(Some(step), false).unwrap().unwrap();
    let now = look(&t.wb);
    assert!(now.styles["amount"].b && now.bold_first);
    assert!(now.colors.iter().any(|r| r.value == "=[@amount]>[@least]"), "{:?}", now.colors);
}

#[test]
fn undo_refuses_when_the_look_changed_since() {
    let mut t = orders();
    let bold = |b: bool| Presentation { styles: [("amount".to_string(), CellStyle { b, i: true, ..Default::default() })].into(), ..Default::default() };
    t.wb.save_presentation("orders", bold(true)).unwrap();
    let first = t.wb.steps(1).unwrap().undo.unwrap();
    assert_eq!(first.label, "format");
    t.wb.save_presentation("orders", bold(false)).unwrap();
    assert!(t.wb.undo_step(Some(first.step), false).unwrap_err().to_string().contains("changed since"));
    assert!(!look(&t.wb).styles["amount"].b);
    // Saving what is there is no step.
    let steps = t.wb.steps(10).unwrap().steps.len();
    t.wb.save_presentation("orders", bold(false)).unwrap();
    assert_eq!(t.wb.steps(10).unwrap().steps.len(), steps);
}

#[test]
fn rules_that_cannot_work_are_refused() {
    let mut t = orders();
    use ColumnCondition::*;
    let mut tries = vec![
        rule("region", Greater, "5"), rule("amount", Greater, "much"), rule("day", Less, "soon"), rule("amount", Between, "1"), rule("amount", Top, "0"),
        rule("amount", Top, "120%"), rule("region", AboveAverage, ""), rule("amount", Formula, "[@amount]>1"), rule("amount", Formula, "=[@nothing]>1"),
        rule("amount", Formula, "=[@region]"), rule("amount", Scale, ""), rule("amount", Bar, ""), rule("nothing", Empty, ""), rule("region", Contains, ""),
    ];
    tries.push(ColumnColorRule { color: "red".into(), ..rule("amount", Empty, "") });
    for r in tries {
        assert!(t.wb.save_presentation("orders", Presentation { colors: vec![r.clone()], ..Default::default() }).is_err(), "{r:?}");
    }
    let sized = Presentation { styles: [("amount".to_string(), CellStyle { size: Some(30), ..Default::default() })].into(), ..Default::default() };
    assert!(t.wb.save_presentation("orders", sized).is_err());
    let text_sum = Presentation { totals: [("region".to_string(), TotalKind::Sum)].into(), ..Default::default() };
    assert!(t.wb.save_presentation("orders", text_sum).is_err());
}

#[test]
fn rule_numbers_are_of_every_record_and_follow_the_data() {
    let mut t = orders();
    use ColumnCondition::*;
    let point = |at, value| ScalePoint { at, value, color: "#FFFFFF".into() };
    let scale = ColorScale { low: point(ScaleAt::Lowest, None), mid: Some(point(ScaleAt::Percentile, Some(50.0))), high: point(ScaleAt::Percent, Some(100.0)) };
    let colors = vec![
        rule("amount", Top, "2"), rule("amount", Bottom, "50%"), rule("amount", AboveAverage, ""), rule("day", Top, "1"),
        ColumnColorRule { scale: Some(scale), ..rule("amount", Scale, "") }, ColumnColorRule { bar: Some(DataBar::default()), ..rule("amount", Bar, "") },
        rule("amount", Greater, "5"),
    ];
    t.wb.save_presentation("orders", Presentation { colors, ..Default::default() }).unwrap();
    // The filter leaves two records; the rules go by all four.
    t.wb.set_table_view("orders", filter(FilterOp::Lt, "amount", json!("25"))).unwrap();
    let found = reader(&t.wb).table_rule_values("orders").unwrap();
    assert_eq!(found.iter().map(|v| v.rule).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
    let number = |v: &Option<Value>| v.as_ref().map(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap()).unwrap();
    assert_eq!((number(&found[0].at), number(&found[1].at), number(&found[2].at)), (30.0, 20.0, 25.0));
    assert_eq!(found[3].at, Some(json!("2026-01-04")));
    assert_eq!((found[4].low, found[4].mid, found[4].high), (Some(10.0), Some(25.0), Some(40.0)));
    assert_eq!((found[5].low, found[5].high), (Some(0.0), Some(40.0)));
    t.wb.set_table_view("orders", spec("orders")).unwrap();
    let view = t.wb.open_view(spec("orders")).unwrap().view_id;
    t.wb.edit(view, &[edit(0, "amount", "50")]).unwrap();
    assert_eq!(number(&reader(&t.wb).table_rule_values("orders").unwrap()[0].at), 40.0);
}

#[test]
fn marks_name_repeated_values_and_formula_matches() {
    let mut t = orders();
    use ColumnCondition::*;
    let colors = vec![rule("region", Duplicate, ""), rule("region", Unique, ""), rule("amount", Formula, "=AND([@amount]>[@least],[@amount]<SUM(orders[amount]))"), rule("amount", Greater, "1")];
    t.wb.save_presentation("orders", Presentation { colors, ..Default::default() }).unwrap();
    let ids = records(&t.wb);
    let marked = |wb: &Workbook, ids: &[i64]| reader(wb).table_rule_marks("orders", ids).unwrap().into_iter().map(|m| (m.rule, m.records, m.problem)).collect::<Vec<_>>();
    // Capital letters make no difference; a partner outside the asked records counts.
    assert_eq!(marked(&t.wb, &ids), vec![(0, vec![ids[0], ids[2]], None), (1, vec![ids[1], ids[3]], None), (2, vec![ids[0], ids[2]], None)]);
    assert_eq!(marked(&t.wb, &ids[..1]), vec![(0, vec![ids[0]], None), (1, vec![], None), (2, vec![ids[0]], None)]);
    assert!(marked(&t.wb, &[]).is_empty());
    assert!(reader(&t.wb).table_rule_marks("nothing", &ids).is_err());
}

#[test]
fn totals_follow_the_filter_and_formulas_read_them() {
    let mut t = orders();
    let totals = [("amount", TotalKind::Sum), ("region", TotalKind::Count), ("day", TotalKind::Max), ("id", TotalKind::Average)];
    let p = Presentation { totals: totals.into_iter().map(|(c, k)| (c.to_string(), k)).collect(), ..Default::default() };
    t.wb.save_presentation("orders", p.clone()).unwrap();
    let shown = |wb: &Workbook| reader(wb).table_totals("orders").unwrap().into_iter().map(|t| (t.column, t.value.as_f64().map(|n| json!(n)).unwrap_or(t.value))).collect::<Vec<_>>();
    let sum = |v: &Value| v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap();
    let all = shown(&t.wb);
    assert_eq!((all[0].1.clone(), all[1].1.clone(), sum(&all[2].1), all[3].1.clone()), (json!(2.5), json!(4.0), 100.0, json!("2026-01-04")));

    // Beside the Table (its columns are A to E), and the record of the formula's own row.
    let sheet = t.wb.sheet_table("orders").unwrap().unwrap().sheet;
    let set = |wb: &mut Workbook, row, column, text: &str| wb.set_sheet_cells(sheet, &[sheet_input(row, column, text)]);
    set(&mut t.wb, 1, 6, "=orders[[#Totals],[amount]]*2").unwrap();
    set(&mut t.wb, 2, 6, "=[@amount]+1").unwrap();
    let at = |wb: &Workbook, row| cell_text(wb, sheet, row, 6);
    assert_eq!((at(&t.wb, 1).as_deref(), at(&t.wb, 2).as_deref()), (Some("200"), Some("21")));
    assert!(set(&mut t.wb, 3, 6, "=orders[[#Totals],[least]]").is_err(), "a column with no total");

    t.wb.set_table_view("orders", filter(FilterOp::Gt, "amount", json!("15"))).unwrap();
    assert_eq!(sum(&shown(&t.wb)[2].1), 90.0);
    assert_eq!((at(&t.wb, 1).as_deref(), at(&t.wb, 2).as_deref()), (Some("180"), Some("31")));
    let max = Presentation { totals: [("amount".to_string(), TotalKind::Max)].into(), ..p };
    t.wb.save_presentation("orders", max).unwrap();
    assert_eq!(at(&t.wb, 1).as_deref(), Some("80"));
    t.wb.rename_column("orders", "amount", "net pay").unwrap();
    assert_eq!((at(&t.wb, 1).as_deref(), at(&t.wb, 2).as_deref()), (Some("80"), Some("31")));
}

#[test]
fn slicers_follow_the_sheet_the_table_and_the_column() {
    let mut t = orders();
    t.wb.with_sheets(|s| s.create("Report")).unwrap();
    let sheet = t.wb.sheets().list().into_iter().find(|s| s.name == "Report").unwrap().index;
    let place = SlicerPlace { row: 4, column: 2, width: 200, height: 240 };
    let made = t.wb.add_slicer(sheet, "orders", "region", place).unwrap();
    assert!(t.wb.add_slicer(sheet, "orders", "nothing", place).is_err());
    assert!(t.wb.add_slicer(sheet, "orders", "region", SlicerPlace { width: 5, ..place }).is_err());
    t.wb.rename_column("orders", "region", "area").unwrap();
    t.wb.rename_table("orders", "sales").unwrap();
    let one = |wb: &Workbook| reader(wb).slicers(sheet).unwrap().pop();
    let now = one(&t.wb).unwrap();
    assert_eq!((now.table.as_str(), now.column.as_str(), now.place), ("sales", "area", place));
    t.wb.set_slicer(sheet, &made.slicer, Some(SlicerPlace { row: 9, ..place })).unwrap();
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(one(&t.wb).unwrap().place, place);
    // Undoing what came before a rename works on the slicer as it is called now.
    let step = t.wb.steps(10).unwrap().steps.into_iter().find(|s| s.label == "slicer" && s.done).unwrap().step;
    t.wb.undo_step(Some(step), false).unwrap().unwrap();
    assert!(one(&t.wb).is_none());
    t.wb.undo_step(Some(step), true).unwrap().unwrap();
    assert_eq!(one(&t.wb).unwrap().column, "area");
}

#[test]
fn a_range_becomes_a_table_in_place_and_cells_again() {
    let mut t = TempWb::new();
    let sheet = t.wb.with_sheets(|s| s.create("Data")).unwrap().index;
    let put = |wb: &mut Workbook, cells: &[(u32, u32, &str)]| wb.with_sheets(|s| s.set(sheet, &cells.iter().map(|(r, c, v)| sheet_input(*r, *c, v)).collect::<Vec<_>>())).unwrap();
    put(&mut t.wb, &[(0, 0, "note"), (0, 2, "item"), (0, 3, "price"), (1, 2, "pen"), (1, 3, "$1.50"), (2, 2, "ink"), (2, 3, "=2*4"), (0, 5, "=SUM(D2:D3)")]);
    let area = CellArea { row: 0, column: 2, rows: 3, columns: 2 };
    let made = t.wb.range_to_table(sheet, area, "Things", true).unwrap();
    assert!(made.in_place);
    let home = t.wb.sheet_table(&made.table.name).unwrap().unwrap();
    assert_eq!((home.sheet, home.column, home.columns), (sheet, 2, vec!["item".to_string(), "price".to_string()]));
    let p = t.wb.presentation(&made.table.name).unwrap();
    assert_eq!(p.style, Some(TableStyle::Banded));
    assert!(matches!(p.formats["price"].kind, DisplayKind::Currency));
    // What read the cells reads the Table now.
    assert_eq!(cell_text(&t.wb, sheet, 0, 5).as_deref(), Some("$9.50"));
    assert!(t.wb.range_to_table(sheet, area, "Again", true).is_err(), "it is a Table already");

    let back = t.wb.table_to_range(&made.table.name).unwrap();
    assert_eq!((back.sheet, back.area), (sheet, area));
    assert!(t.wb.sheet_table(&made.table.name).unwrap().is_none());
    assert_eq!(cell_text(&t.wb, sheet, 1, 3).as_deref(), Some("$1.50"));
    assert_eq!(cell_text(&t.wb, sheet, 0, 0).as_deref(), Some("note"));
    assert_eq!(cell_text(&t.wb, sheet, 0, 5).as_deref(), Some("$9.50"));

    // Something under the range: the Table gets a sheet of its own and the cells stay.
    put(&mut t.wb, &[(6, 2, "below")]);
    let apart = t.wb.range_to_table(sheet, area, "Things", true).unwrap();
    assert!(!apart.in_place);
    assert_ne!(t.wb.sheet_table(&apart.table.name).unwrap().unwrap().sheet, sheet);
    assert_eq!(cell_text(&t.wb, sheet, 1, 2).as_deref(), Some("pen"));
}
