//! Chart kinds that read single records, options, templates, and charts on sheets of their own.

use super::*;
use crate::chartstyle::*;
use crate::sheetcharts::{ChartOptions, ChartSource, SheetChart, CHART_KINDS};
use crate::sheets::CellArea;
use crate::{Filter, FilterOp};
use serde_json::json;

fn chart(id: &str, kind: &str) -> SheetChart {
    SheetChart {
        chart: id.into(), kind: kind.into(), title: "".into(), data: CellArea { row: 0, column: 0, rows: 5, columns: 3 }, row: 0, column: 4,
        width: 400, height: 300, options: None, source: None, data_sheet: None, fill: None,
    }
}

#[test]
fn points_of_a_large_table_are_a_steady_sample_with_its_ends() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i AS x, i * 2.0 AS y, i % 7 AS size, CASE WHEN i < 5 THEN NULL ELSE i END AS n, 'a' AS s FROM range(20000) r(i)").unwrap();
    let r = t.wb.reader().unwrap();
    let names = |c: &[&str]| c.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let all = r.table_points("t", &names(&["x", "y"]), &[]).unwrap();
    assert_eq!(all.total, 20_000);
    assert!((1_000..=1_004).contains(&all.points.len()), "{}", all.points.len());
    assert_eq!((all.points[0].clone(), all.points[all.points.len() - 1].clone()), (vec![0.0, 0.0], vec![19_999.0, 39_998.0]), "the ends are there");
    assert_eq!(all, r.table_points("t", &names(&["x", "y"]), &[]).unwrap(), "the same each time");
    assert_eq!(r.table_points("t", &names(&["n", "y", "size"]), &[]).unwrap().total, 19_995, "records with a number in each");
    let few = [Filter { column: "x".into(), op: FilterOp::Lt, value: json!(3) }];
    assert_eq!(r.table_points("t", &names(&["x", "y"]), &few).unwrap().points, vec![vec![0.0, 0.0], vec![1.0, 2.0], vec![2.0, 4.0]]);
    assert!(r.table_points("t", &names(&["x", "s"]), &[]).unwrap_err().to_string().contains("reads numbers"));
    assert!(r.table_points("t", &names(&["x"]), &[]).is_err() && r.table_points("t", &names(&["x", "gone"]), &[]).is_err());
}

#[test]
fn boxes_hold_the_quarters_and_the_far_values() {
    let mut t = TempWb::new();
    // Group a: 1 to 9 and a far 100. Group b: one value. No group: 5, 5, 5.
    t.wb.create_table_from_query("t", "SELECT 'a' AS g, i AS v FROM range(1, 10) r(i) UNION ALL SELECT 'a', 100 UNION ALL SELECT 'b', 3 UNION ALL SELECT NULL, 5 FROM range(3) UNION ALL SELECT 'b', NULL").unwrap();
    let r = t.wb.reader().unwrap();
    let boxes = r.table_boxes("t", "v", Some("g"), &[]).unwrap();
    assert_eq!(boxes.iter().map(|b| (b.name.as_str(), b.count)).collect::<Vec<_>>(), [("a", 10), ("b", 1), ("", 3)]);
    let a = &boxes[0];
    assert_eq!((a.q1, a.median, a.q3, a.mean), (3.25, 5.5, 7.75, 14.5));
    assert_eq!((a.low, a.high, a.outside, a.far.as_slice()), (1.0, 9.0, 1, &[100.0][..]));
    assert_eq!((boxes[1].low, boxes[1].q1, boxes[1].high), (3.0, 3.0, 3.0));
    assert!(boxes[2].far.is_empty());
    let whole = r.table_boxes("t", "v", None, &[]).unwrap();
    assert_eq!((whole.len(), whole[0].count), (1, 14));
    t.wb.create_table_from_query("many", "SELECT i AS g, i AS v FROM range(61) r(i)").unwrap();
    assert!(t.wb.reader().unwrap().table_boxes("many", "v", Some("g"), &[]).unwrap_err().to_string().contains("more than 60 boxes"));
}

#[test]
fn kinds_and_options_are_kept_and_checked() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i AS n, i * 2 AS m, 'x' AS s FROM range(10) r(i)").unwrap();
    let sheet = t.wb.with_sheets(|s| s.create("Charts")).unwrap().index;
    let options = ChartOptions {
        trends: Some(vec![Trend { series: 0, kind: TrendKind::Polynomial, order: Some(3), period: None, forward: Some(2.0), backward: None, equation: Some(true), r2: Some(true) }]),
        errors: Some(vec![ErrorBars { series: 1, kind: ErrorKind::Custom, amount: None, side: Some(ErrorSide::Plus), plus: Some(CellArea { row: 1, column: 3, rows: 4, columns: 1 }), minus: None }]),
        label_show: Some(vec![LabelPart::Category, LabelPart::Percent]), label_place: Some(LabelPlace::Inside), label_format: Some("0.0%".into()),
        colors: Some(vec!["".into(), "theme:3".into(), "#1A2b3C".into()]), hole: Some(60), log_x: Some(true), totals: Some(vec![0, 4]), ..Default::default()
    };
    let all: Vec<SheetChart> = CHART_KINDS.iter().enumerate().map(|(i, k)| SheetChart { options: Some(options.clone()), ..chart(&format!("c{i}"), k) }).collect();
    t.wb.set_sheet_charts(sheet, all.clone()).unwrap();
    t.reopen();
    assert_eq!(t.wb.sheet_charts(sheet).unwrap(), all);
    let trend = options.trends.clone().unwrap().remove(0);
    let error = options.errors.clone().unwrap().remove(0);
    for bad in [
        ChartOptions { trends: Some(vec![Trend { order: Some(7), ..trend.clone() }]), ..Default::default() },
        ChartOptions { trends: Some(vec![Trend { period: Some(1), ..trend.clone() }]), ..Default::default() },
        ChartOptions { trends: Some(vec![Trend { forward: Some(-1.0), ..trend }]), ..Default::default() },
        ChartOptions { errors: Some(vec![ErrorBars { plus: None, ..error.clone() }]), ..Default::default() },
        ChartOptions { errors: Some(vec![ErrorBars { plus: Some(CellArea { row: 0, column: 0, rows: 2, columns: 2 }), ..error }]), ..Default::default() },
        ChartOptions { colors: Some(vec!["red;x".into()]), ..Default::default() },
        ChartOptions { colors: Some(vec!["theme:20".into()]), ..Default::default() },
        ChartOptions { hole: Some(95), ..Default::default() },
        ChartOptions { levels: Some(0), ..Default::default() },
        ChartOptions { target: Some(f64::NAN), ..Default::default() },
    ] {
        assert!(t.wb.set_sheet_charts(sheet, vec![SheetChart { options: Some(bad.clone()), ..chart("c", "line") }]).is_err(), "{bad:?}");
    }
    // Charts of single records name the columns they read.
    let of = |kind: &str, groups: &[&str]| SheetChart { source: Some(ChartSource { table: "t".into(), groups: groups.iter().map(|g| g.to_string()).collect(), measures: vec![], filters: vec![] }), ..chart("r", kind) };
    for ok in [of("scatter", &["n", "m"]), of("bubble", &["n", "m", "n"]), of("box", &["n"]), of("box", &["s", "n"])] {
        t.wb.set_sheet_charts(sheet, vec![ok]).unwrap();
    }
    for bad in [of("scatter", &["n"]), of("scatter", &["n", "s"]), of("bubble", &["n", "m"]), of("box", &["n", "s"]), of("line", &["n", "m"])] {
        assert!(t.wb.set_sheet_charts(sheet, vec![bad.clone()]).is_err(), "{bad:?}");
    }
}

#[test]
fn a_moved_chart_reads_the_cells_it_read() {
    let mut t = TempWb::new();
    let (a, b) = t.wb.with_sheets(|s| Ok((s.create("A")?.index, s.create("B")?.index))).unwrap();
    let home = t.wb.sheets().sheet_id(a).unwrap();
    t.wb.set_sheet_charts(a, vec![chart("one", "line"), chart("two", "pie")]).unwrap();
    t.wb.move_chart(a, "one", b, true).unwrap();
    assert_eq!(t.wb.sheet_charts(a).unwrap(), vec![chart("two", "pie")]);
    let there = t.wb.sheet_charts(b).unwrap().remove(0);
    assert_eq!((there.data_sheet, there.fill, there.data), (Some(home), Some(true), chart("one", "line").data));
    t.wb.with_sheets(|s| { s.set(a, &[crate::sheets::SheetInput { row: 1, column: 1, value: "7".into(), base: None }])?; s.hide_sheet(a) }).unwrap();
    let cells = t.wb.reader().unwrap().chart_cells(home, &there.data).unwrap();
    assert_eq!((cells.text[1][1].as_str(), cells.numbers[1][1], cells.numbers[2][1]), ("7", Some(7.0), None), "also of a hidden sheet");
    assert!(t.wb.reader().unwrap().chart_cells(9_999, &there.data).is_err());
    t.wb.with_sheets(|s| s.unhide_sheet("A")).unwrap();
    // Back home it reads its own sheet again, under the chart that stands there.
    t.wb.move_chart(b, "one", a, false).unwrap();
    let back = t.wb.sheet_charts(a).unwrap().remove(1);
    assert_eq!((back.data_sheet, back.fill, back.row), (None, None, 14));
    assert!(t.wb.move_chart(a, "gone", b, false).is_err() && t.wb.move_chart(a, "one", a, false).is_err());
}

#[test]
fn templates_are_kept_by_name() {
    let mut t = TempWb::new();
    let of = |name: &str, kind: &str| ChartTemplate { name: name.into(), kind: kind.into(), options: ChartOptions { smooth: Some(true), ..Default::default() } };
    t.wb.save_chart_template(of(" House ", "line")).unwrap();
    t.wb.save_chart_template(of("Bars", "bar")).unwrap();
    t.wb.save_chart_template(of("house", "area")).unwrap();
    t.reopen();
    let names = |t: &TempWb| t.wb.reader().unwrap().chart_templates().unwrap().into_iter().map(|x| (x.name, x.kind)).collect::<Vec<_>>();
    assert_eq!(names(&t), [("Bars".into(), "bar".into()), ("house".to_string(), "area".to_string())]);
    assert!(t.wb.save_chart_template(of("", "bar")).is_err() && t.wb.save_chart_template(of("x", "map")).is_err());
    t.wb.delete_chart_template("Bars").unwrap();
    assert!(t.wb.delete_chart_template("Bars").is_err());
    assert_eq!(names(&t).len(), 1);
}

#[test]
fn a_chart_does_not_read_the_sheets_the_engine_keeps() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT i AS amount FROM range(5) r(i)").unwrap();
    let sheet = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.set_sheet_cells(sheet, &[sheet_input(0, 0, "=SUMIFS(orders[amount], orders[amount], 4)")]).unwrap();
    let own = t.wb.sheets().every_sheet().into_iter().find(|(_, name)| name == crate::sheets::LINK_SHEET).expect("the cell reads a table").0;
    let area = CellArea { row: 0, column: 0, rows: 5, columns: 3 };
    assert!(t.wb.reader().unwrap().chart_cells(own, &area).unwrap_err().to_string().contains("deleted"));
}
