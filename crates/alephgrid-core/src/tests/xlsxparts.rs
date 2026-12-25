//! Charts, comment threads and long lists in `.xlsx` files, and borders, frozen panes, groups
//! and colour rules in `.ods` files: what is written is a valid package, and comes back.

use super::*;
use crate::chartstyle::{ErrorBars, ErrorKind, Trend, TrendKind};
use crate::sheetcharts::{ChartOptions, ChartSource, LegendPlace, SheetChart, Stacking};
use crate::reports::Measure;
use crate::{Aggregate, CellArea, SheetColorRule, SheetRules, SheetValidation};
use crate::xlsxparts::{parse, Node};

type Parts = Vec<(String, Vec<u8>)>;

fn parts_of(path: &std::path::Path) -> Parts {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    (0..zip.len()).map(|i| {
        let mut f = zip.by_index(i).unwrap();
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes).unwrap();
        let name = f.name().unwrap().to_string();
        (name, bytes)
    }).collect()
}

fn write_parts(path: &std::path::Path, parts: &Parts) {
    use std::io::Write;
    let mut out = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (n, b) in parts {
        out.start_file(n.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(b).unwrap();
    }
    out.finish().unwrap();
}

fn text<'a>(parts: &'a Parts, name: &str) -> &'a str {
    std::str::from_utf8(&parts.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("no part {name}")).1).unwrap()
}

/// Every part is XML that can be read, every relationship leads to a part, every id that a part
/// uses is one of its relationships, and every part has a kind of content.
fn check_package(parts: &Parts) {
    let names: Vec<&str> = parts.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), names.len(), "a part is there twice");
    let types = parse(text(parts, "[Content_Types].xml").as_bytes(), &[]).unwrap();
    let defaults: Vec<&str> = types.all("Default").filter_map(|d| d.attr("Extension")).collect();
    let overrides: Vec<&str> = types.all("Override").filter_map(|d| d.attr("PartName")).collect();
    assert_eq!(overrides.iter().collect::<std::collections::HashSet<_>>().len(), overrides.len(), "{overrides:?}");
    for o in &overrides { assert!(names.contains(&o.trim_start_matches('/')), "{o} has a type and no part"); }
    for (name, bytes) in parts {
        if name.ends_with(".xml") || name.ends_with(".rels") || name.ends_with(".vml") {
            parse(bytes, &[]).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        let ext = name.rsplit('.').next().unwrap();
        assert!(name == "[Content_Types].xml" || overrides.contains(&format!("/{name}").as_str()) || defaults.contains(&ext), "{name} has no type");
        if name.starts_with("xl/charts/") || name.starts_with("xl/drawings/") && ext == "xml" || name.starts_with("xl/persons") || name.starts_with("xl/threaded") {
            assert!(overrides.contains(&format!("/{name}").as_str()), "{name} needs a type of its own");
        }
        let (dir, file) = name.rsplit_once('/').unwrap_or(("", name));
        if let Some(of) = file.strip_suffix(".rels") {
            let home = dir.trim_end_matches("_rels").trim_end_matches('/');
            let rels = parse(bytes, &[]).unwrap();
            let ids: Vec<&str> = rels.all("Relationship").filter_map(|r| r.attr("Id")).collect();
            for r in rels.all("Relationship").filter(|r| r.attr("TargetMode") != Some("External")) {
                let target = r.attr("Target").unwrap();
                let full = match target.strip_prefix('/') {
                    Some(t) => t.to_string(),
                    None => {
                        let mut at: Vec<&str> = home.split('/').filter(|d| !d.is_empty()).collect();
                        for s in target.split('/') { if s == ".." { at.pop(); } else { at.push(s) } }
                        at.join("/")
                    }
                };
                assert!(names.contains(&full.as_str()), "{name} leads to {full}, which is not there");
            }
            if !home.is_empty() {
                let owner = text(parts, &format!("{home}/{of}"));
                for used in owner.split("r:id=\"").skip(1).chain(owner.split("r:embed=\"").skip(1)) {
                    let id = used.split('"').next().unwrap();
                    assert!(ids.contains(&id), "{home}/{of} uses {id}, which it does not have");
                }
            }
        }
    }
}

fn chart(id: &str, kind: &str, row: u32, o: Option<ChartOptions>) -> SheetChart {
    SheetChart {
        chart: id.into(), kind: kind.into(), title: format!("A <{kind}> & more"), data: CellArea { row: 0, column: 0, rows: 5, columns: 3 },
        row, column: 5, width: 480, height: 300, options: o, source: None, data_sheet: None, fill: None,
    }
}

fn filled() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| {
        let i = s.create("It's data")?.index;
        let rows = [["Month", "Sales", "Cost"], ["Jan", "10", "7"], ["Feb", "20", "9"], ["Mar", "15", "8"], ["Apr", "30", "12"]];
        let cells: Vec<_> = rows.iter().enumerate().flat_map(|(r, row)| row.iter().enumerate().map(move |(c, v)| sheet_input(r as u32, c as u32, v))).collect();
        s.set(i, &cells)?;
        s.create("Other").map(|_| ())
    }).unwrap();
    t
}

/// Without what a new workbook numbers anew.
fn plain(mut c: Vec<SheetChart>) -> Vec<SheetChart> {
    for c in &mut c { c.chart = String::new(); }
    c
}

fn import(path: &std::path::Path) -> (Workbook, Vec<String>) {
    let mut wb = Workbook::open_in_memory().unwrap();
    let Imported::Sheets { warnings, .. } = wb.import_any(path, None).unwrap() else { panic!() };
    (wb, warnings)
}

fn index(wb: &Workbook, name: &str) -> u32 {
    wb.sheets().list().into_iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no sheet {name}")).index
}

/// Forget what the parts say about themselves, as another program does when it saves.
fn without_own_words(parts: &mut Parts) {
    for (_, b) in parts.iter_mut().filter(|(n, _)| n.starts_with("xl/charts/")) {
        let s = String::from_utf8(b.clone()).unwrap();
        let (from, to) = (s.find("<c:extLst>").unwrap(), s.find("</c:extLst>").unwrap() + 11);
        *b = format!("{}{}", &s[..from], &s[to..]).into_bytes();
    }
}

fn all_kinds() -> Vec<SheetChart> {
    let o = ChartOptions::default;
    vec![
        chart("a", "column", 0, None),
        chart("b", "column", 20, Some(ChartOptions { stacking: Some(Stacking::Stacked), legend: Some(LegendPlace::Bottom), unit: Some("$".into()), ..o() })),
        chart("c", "bar", 40, Some(ChartOptions { subtitle: Some("By month".into()), names: Some(vec!["Sold".into(), String::new()]), labels: Some(true), ..o() })),
        chart("d", "line", 60, Some(ChartOptions { zero: Some(true), smooth: Some(true), max: Some(40.0), trends: Some(vec![Trend { series: 0, kind: TrendKind::Linear, order: None, period: None, forward: Some(1.0), backward: None, equation: Some(true), r2: None }]), ..o() })),
        chart("e", "area", 80, Some(ChartOptions { colors: Some(vec!["#112233".into(), "theme:4".into()]), ..o() })),
        chart("f", "scatter", 100, Some(ChartOptions { category: Some(1), ..o() })),
        chart("g", "pie", 120, Some(ChartOptions { hole: Some(50), ..o() })),
        chart("h", "combo", 140, Some(ChartOptions { lines: Some(vec![1]), right: Some(vec![1]), right_unit: Some("km".into()), ..o() })),
        chart("i", "histogram", 160, Some(ChartOptions { category: Some(1), bin_size: Some(10.0), ..o() })),
        chart("j", "radar", 180, Some(ChartOptions { errors: None, ..o() })),
        chart("k", "column", 200, Some(ChartOptions { errors: Some(vec![ErrorBars { series: 1, kind: ErrorKind::Percent, amount: Some(10.0), side: None, plus: None, minus: None }]), ..o() })),
    ]
}

#[test]
fn xlsx_charts_are_real_parts_and_come_back() {
    let mut t = filled();
    let charts = all_kinds();
    t.wb.set_sheet_charts(0, charts.clone()).unwrap();
    // One that stands on another sheet than its cells.
    let id = t.wb.sheets().sheet_id(0).unwrap();
    t.wb.set_sheet_charts(1, vec![SheetChart { data_sheet: Some(id), ..chart("z", "column", 1, None) }]).unwrap();
    let path = t.dir.path().join("charts.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    assert_eq!(notes, ["A hidden sheet, _alephgrid_data, holds values that charts and lists in the file read"]);
    let parts = parts_of(&path);
    check_package(&parts);
    if let Ok(keep) = std::env::var("KEEP_XLSX") { std::fs::copy(&path, keep).unwrap(); }

    let trees: Vec<Node> = parts.iter().filter(|(n, _)| n.starts_with("xl/charts/")).map(|(_, b)| parse(b, &[]).unwrap()).collect();
    assert_eq!(trees.len(), charts.len() + 1);
    let of = |tree: &Node, name: &str| tree.find(name).first().map(|f| f.words()).unwrap_or_default();
    let first = &trees[0];
    assert_eq!(first.find("ser").len(), 2);
    assert_eq!(of(first.find("ser")[0].child("tx").unwrap(), "f"), "'It''s data'!$B$1");
    assert_eq!(of(first.find("ser")[0].child("cat").unwrap(), "f"), "'It''s data'!$A$2:$A$5");
    assert_eq!(of(first.find("ser")[0].child("val").unwrap(), "f"), "'It''s data'!$B$2:$B$5");
    assert_eq!(first.find("title")[0].find("t")[0].words(), "A <column> & more");
    // The moved one still reads the first sheet.
    assert!(trees.last().unwrap().find("f").iter().all(|f| f.words().starts_with("'It''s data'!")));

    let (back, notes) = import(&path);
    assert_eq!(plain(back.sheet_charts(0).unwrap()), plain(charts.clone()), "{notes:?}");
    let moved = back.sheet_charts(1).unwrap();
    assert_eq!(moved[0].data_sheet, Some(back.sheets().sheet_id(0).unwrap()));
    assert_eq!(back.sheets().list().len(), 2, "the hidden sheet is not a sheet");

    // The same file from a program that keeps only what the format says.
    let mut other = parts;
    without_own_words(&mut other);
    let path = t.dir.path().join("other.xlsx");
    write_parts(&path, &other);
    let (back, notes) = import(&path);
    let read = back.sheet_charts(0).unwrap();
    assert_eq!(read.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), charts.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), "{notes:?}");
    for (r, c) in read.iter().zip(&charts).filter(|(r, _)| r.kind != "histogram") {
        assert_eq!((&r.title, r.row, r.column, r.width, r.height), (&c.title, c.row, c.column, c.width, c.height));
        // A pie draws one series, so the file names only its cells.
        let data = CellArea { columns: if c.kind == "pie" { 2 } else { c.data.columns }, ..c.data };
        assert_eq!(r.data, data, "{}", c.kind);
    }
    let o = |i: usize| read[i].options.clone().unwrap();
    assert_eq!((o(1).stacking, o(1).legend), (Some(Stacking::Stacked), Some(LegendPlace::Bottom)));
    assert_eq!((o(2).names, o(2).subtitle, o(2).labels), (Some(vec!["Sold".into(), String::new()]), Some("By month".into()), Some(true)));
    assert_eq!((o(3).zero, o(3).smooth, o(3).max, o(3).trends.unwrap().len()), (Some(true), Some(true), Some(40.0), 1));
    assert_eq!(o(4).colors, Some(vec!["#112233".into(), "#168B98".into()]));
    assert_eq!(o(5).category, Some(1));
    assert_eq!(o(6).hole, Some(50));
    assert_eq!((o(7).lines, o(7).right), (Some(vec![1]), Some(vec![1])));
    assert_eq!(o(10).errors.unwrap()[0].amount, Some(10.0));
}

#[test]
fn xlsx_charts_the_format_cannot_hold_are_named() {
    let mut t = filled();
    t.wb.set_sheet_charts(0, vec![chart("a", "funnel", 0, None), chart("b", "line", 20, None)]).unwrap();
    let path = t.dir.path().join("kinds.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    assert!(notes.iter().any(|n| n.contains("funnel")), "{notes:?}");
    assert!(export_said(&t.wb.reader().unwrap(), false).iter().any(|n| n.contains("funnel")));
    // On import, a kind that is not known is named, and the other one comes.
    let mut parts = parts_of(&path);
    without_own_words(&mut parts);
    let again = t.dir.path().join("surface.xlsx");
    for (_, b) in parts.iter_mut().filter(|(n, _)| n.starts_with("xl/charts/")) {
        *b = String::from_utf8(b.clone()).unwrap().replace("c:lineChart", "c:surfaceChart").into_bytes();
    }
    write_parts(&again, &parts);
    let (back, notes) = import(&again);
    assert!(back.sheet_charts(0).unwrap().is_empty());
    assert!(notes.iter().any(|n| n.contains("surface")), "{notes:?}");
}

#[test]
fn xlsx_charts_of_tables_read_the_tables_sheet() {
    let mut t = filled();
    let csv = t.dir.path().join("orders.csv");
    std::fs::write(&csv, "region,amount\nNorth,5\nSouth,7\nNorth,8\n").unwrap();
    t.wb.import_any(&csv, Some("orders")).unwrap();
    let source = ChartSource {
        table: "orders".into(), groups: vec!["region".into()], filters: vec![],
        measures: vec![Measure { aggregate: Aggregate::Sum, value: Some("amount".into()), name: "Total".into() }],
    };
    let on_table = SheetChart { source: Some(source), ..chart("t", "column", 0, None) };
    t.wb.set_sheet_charts(0, vec![on_table.clone()]).unwrap();

    let path = t.dir.path().join("with.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], true).unwrap();
    assert!(!notes.iter().any(|n| n.contains("draws the table")), "{notes:?}");
    let parts = parts_of(&path);
    check_package(&parts);
    let hidden = parts.iter().filter(|(n, _)| n.starts_with("xl/worksheets/sheet")).map(|(_, b)| String::from_utf8_lossy(b)).find(|x| x.contains("SUMIFS")).expect("live formulas");
    assert!(hidden.contains("SUMIFS('orders'!$B$2:$B$4,'orders'!$A$2:$A$4,"), "{hidden}");
    assert!(hidden.contains("<v>13</v>"));
    let (back, notes) = import(&path);
    let i = index(&back, "It's data");
    assert_eq!(plain(back.sheet_charts(i).unwrap()), plain(vec![on_table]), "{notes:?}");

    // Without the table the values stay, and that is said.
    let path = t.dir.path().join("without.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    assert!(notes.iter().any(|n| n.contains("draws the table orders, which is not in the file")), "{notes:?}");
    let parts = parts_of(&path);
    check_package(&parts);
    assert!(parts.iter().any(|(n, b)| n.starts_with("xl/worksheets/") && String::from_utf8_lossy(b).contains("<v>13</v>")));
    let notes = export_said(&t.wb.reader().unwrap(), false);
    assert!(notes.iter().any(|n| n.contains("unless the file includes tables")), "{notes:?}");
}

/// A hidden sheet in front moves nothing to another sheet, and lists may read it.
#[test]
fn xlsx_files_with_hidden_sheets_keep_things_in_place() {
    let mut t = filled();
    t.wb.set_sheet_charts(1, vec![chart("a", "line", 0, None)]).unwrap();
    let hidden = t.wb.sheets().sheet_id(0).unwrap();
    let rule: SheetValidation = serde_json::from_value(serde_json::json!({
        "area": { "row": 0, "column": 0, "rows": 2, "columns": 1 }, "kind": "list",
        "from": { "sheet_id": hidden, "area": { "row": 1, "column": 0, "rows": 4, "columns": 1 } },
    })).unwrap();
    t.wb.set_sheet_rules(1, SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
    let path = t.dir.path().join("hidden.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    let mut parts = parts_of(&path);
    let (_, book) = parts.iter_mut().find(|(n, _)| n == "xl/workbook.xml").unwrap();
    let xml = String::from_utf8(book.clone()).unwrap();
    let at = xml.find("<sheet ").unwrap() + 7;
    let end = at + xml[at..].find('>').unwrap();
    let tag = xml[at..end].replace(" state=\"visible\"", "");
    *book = format!("{}state=\"hidden\" {tag}{}", &xml[..at], &xml[end..]).into_bytes();
    let again = t.dir.path().join("again.xlsx");
    write_parts(&again, &parts);
    let (back, notes) = import(&again);
    let other = index(&back, "Other");
    assert_eq!(back.sheet_charts(other).unwrap().len(), 1, "{notes:?}");
    let rules = back.sheet_rules(other).unwrap();
    assert_eq!(rules.validations.len(), 1, "{notes:?}");
    assert_eq!(rules.validations[0].from.as_ref().unwrap().sheet_id, back.sheets().sheet_id(0).unwrap());
}

#[test]
fn xlsx_comments_are_threads_with_notes_beside_them() {
    let mut t = filled();
    let first = t.wb.add_comment(0, 1, 1, "Is this <right>?", None).unwrap();
    t.wb.add_comment(0, 1, 1, "Yes & no", Some(&first.id)).unwrap();
    let done = t.wb.add_comment(0, 2, 1, "Fixed", None).unwrap();
    t.wb.resolve_comment(&done.id, true).unwrap();
    let note = crate::notes::CellNote { row: 3, column: 0, text: "Only a note".into() };
    t.wb.set_cell_notes(0, vec![note.clone()]).unwrap();
    let path = t.dir.path().join("comments.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    let parts = parts_of(&path);
    check_package(&parts);

    let threads = parse(text(&parts, "xl/threadedComments/threadedComment1.xml").as_bytes(), &[]).unwrap();
    let all: Vec<&Node> = threads.all("threadedComment").collect();
    assert_eq!(all.len(), 3);
    assert_eq!((all[0].attr("ref"), all[1].attr("parentId")), (Some("B2"), all[0].attr("id")));
    assert_eq!(all[2].attr("done"), Some("1"));
    let people = parse(text(&parts, "xl/persons/person.xml").as_bytes(), &[]).unwrap();
    assert_eq!(people.all("person").next().unwrap().attr("id"), all[0].attr("personId"));
    // Beside each thread an old comment, for programs that do not know threads.
    let old = parse(text(&parts, "xl/comments1.xml").as_bytes(), &[]).unwrap();
    assert_eq!(old.find("comment").len(), 3);
    assert!(old.find("comment")[0].words().contains("Yes & no"));
    assert_eq!(old.find("author")[1].words(), format!("tc={}", all[0].attr("id").unwrap()));

    let mut wb = Workbook::open_in_memory().unwrap();
    wb.actor = Some("Ada".into());
    wb.import_any(&path, None).unwrap();
    let read = wb.reader().unwrap();
    let back = read.comments(0).unwrap();
    assert_eq!(back.iter().map(|c| (c.row, c.column, c.text.as_str(), c.resolved)).collect::<Vec<_>>(), [
        (1, 1, "Someone: Is this <right>?", false), (1, 1, "Someone: Yes & no", false), (2, 1, "Someone: Fixed", true),
    ]);
    assert!(back.iter().all(|c| c.author == "Ada"));
    assert_eq!(back[1].parent.as_deref(), Some(back[0].id.as_str()));
    assert_eq!(read.cell_notes(0).unwrap(), [note], "a note stays a note, a thread is not one as well");
}

#[test]
fn xlsx_cells_with_several_threads_hold_one() {
    let mut t = filled();
    t.wb.add_comment(0, 1, 1, "One", None).unwrap();
    t.wb.add_comment(0, 1, 1, "Two", None).unwrap();
    t.wb.set_cell_notes(0, vec![crate::notes::CellNote { row: 1, column: 1, text: "Three".into() }]).unwrap();
    let path = t.dir.path().join("joined.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    assert!(notes.iter().any(|n| n.contains("joined")) && notes.iter().any(|n| n.contains("last reply")), "{notes:?}");
    check_package(&parts_of(&path));
    let (back, _) = import(&path);
    assert_eq!(back.comments(0).unwrap().len(), 3);
    assert!(back.reader().unwrap().cell_notes(0).unwrap().is_empty());
}

#[test]
fn xlsx_long_lists_go_to_a_hidden_sheet() {
    let mut t = filled();
    let long: Vec<String> = (0..120).map(|i| format!("Value {i}")).collect();
    let commas = vec!["a, b".to_string(), "12".into(), "<c>".into()];
    let rule = |row: u32, list: Vec<String>| -> SheetValidation { serde_json::from_value(serde_json::json!({ "area": { "row": row, "column": 0, "rows": 1, "columns": 1 }, "list": list })).unwrap() };
    let rules = SheetRules { validations: vec![rule(10, long), rule(11, commas), rule(12, vec!["x".into(), "y".into()])], ..Default::default() };
    t.wb.set_sheet_rules(0, rules.clone()).unwrap();
    let path = t.dir.path().join("lists.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    assert!(!notes.iter().any(|n| n.contains("list of allowed values")), "{notes:?}");
    assert!(notes.iter().any(|n| n.starts_with("A hidden sheet, _alephgrid_data, holds")), "{notes:?}");
    let parts = parts_of(&path);
    check_package(&parts);
    assert!(text(&parts, "xl/workbook.xml").contains(r#"name="_alephgrid_data""#));
    assert!(text(&parts, "xl/worksheets/sheet1.xml").contains("'_alephgrid_data'!$A$2:$A$121"));
    let (back, _) = import(&path);
    let lists: Vec<Vec<String>> = back.sheet_rules(0).unwrap().validations.into_iter().map(|v| v.list).collect();
    assert_eq!(lists, rules.validations.into_iter().map(|v| v.list).collect::<Vec<_>>());
    assert_eq!(back.sheets().list().len(), 2);
}

#[test]
fn ods_keeps_borders_panes_groups_and_color_rules() {
    let mut t = filled();
    let rule = |column: u32, condition: &str, value: &str| SheetColorRule {
        area: CellArea { row: 1, column, rows: 4, columns: 1 }, condition: condition.into(), value: value.into(), color: "#FFCC00".into(), scale: None, bar: None,
    };
    let point = |at, color: &str| crate::ScalePoint { at, value: None, color: color.into() };
    let scale = crate::ColorScale { low: point(crate::ScaleAt::Lowest, "#FFFFFF"), mid: None, high: point(crate::ScaleAt::Highest, "#FFCC00") };
    let colors = vec![
        rule(1, "greater", "15"), rule(0, "contains", "a\"r"), rule(0, "empty", ""), rule(2, "equal", "x y"),
        SheetColorRule { scale: Some(scale), ..rule(2, "scale", "") }, SheetColorRule { bar: Some(crate::DataBar { low: Some(0.0), high: None }), ..rule(1, "bar", "") },
    ];
    t.wb.set_sheet_rules(0, SheetRules { colors: colors.clone(), ..Default::default() }).unwrap();
    t.wb.with_sheets(|s| { s.set_border(0, CellArea { row: 0, column: 0, rows: 1, columns: 3 }, "bottom", "thick")?; s.freeze(0, 1, 2) }).unwrap();
    let group = |start, count, collapsed| crate::LineGroup { start, count, collapsed };
    let outline = crate::SheetOutline { rows: vec![group(1, 3, false), group(2, 1, true), group(8, 4, false)], columns: vec![group(4, 2, false)] };
    t.wb.set_sheet_outline(0, &outline).unwrap();
    let path = t.dir.path().join("all.ods");
    t.wb.reader().unwrap().export_ods(&path, &[], false).unwrap();
    if let Ok(keep) = std::env::var("KEEP_ODS") { std::fs::copy(&path, keep).unwrap(); }
    let parts = parts_of(&path);
    for name in ["content.xml", "styles.xml", "settings.xml", "META-INF/manifest.xml"] { parse(text(&parts, name).as_bytes(), &[]).unwrap(); }
    let content = text(&parts, "content.xml");
    assert_eq!(content.matches("<table:table-row-group").count(), content.matches("</table:table-row-group>").count());
    assert!(content.contains("fo:border-bottom=\"2.49pt solid"), "{content}");

    let (back, notes) = import(&path);
    assert_eq!(back.sheet_rules(0).unwrap().colors, colors, "{notes:?}");
    assert_eq!(back.reader().unwrap().sheet_outline(0).unwrap(), outline);
    let layout = back.sheets().layout(0).unwrap();
    assert_eq!((layout.frozen_rows, layout.frozen_columns), (1, 2));
    let block = back.sheets().fetch(0, 0, 1, 3).unwrap();
    assert!(block.styles.iter().any(|s| s.style.lines.as_ref().and_then(|l| l.b.as_ref()).is_some_and(|l| l.style == "thick")), "{:?}", block.styles);
    assert_eq!(cell_text(&back, 0, 4, 1).as_deref(), Some("30"));
}

#[test]
fn xlsx_bubble_and_stock_charts_and_pie_colors_come_back() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| {
        let i = s.create("Prices")?.index;
        let rows = [["Day", "Open", "High", "Low", "Close"], ["1", "10", "14", "9", "12"], ["2", "12", "13", "8", "9"], ["3", "9", "11", "7", "10"]];
        let cells: Vec<_> = rows.iter().enumerate().flat_map(|(r, row)| row.iter().enumerate().map(move |(c, v)| sheet_input(r as u32, c as u32, v))).collect();
        s.set(i, &cells)
    }).unwrap();
    let wide = |kind: &str, row, o| SheetChart { data: CellArea { row: 0, column: 0, rows: 4, columns: 5 }, ..chart(kind, kind, row, o) };
    let o = ChartOptions::default;
    let pie = SheetChart { data: CellArea { row: 0, column: 0, rows: 4, columns: 2 }, ..chart("pie", "pie", 40, Some(ChartOptions { colors: Some(vec![String::new(), "#112233".into(), "theme:7".into()]), ..o() })) };
    let line = wide("line", 60, Some(ChartOptions { log: Some(true), grid_value: Some(false), grid_category: Some(true), grid_minor: Some(true), markers: Some(true), labels: Some(true), legend: Some(LegendPlace::Left),
        trends: Some(vec![Trend { series: 1, kind: TrendKind::MovingAverage, order: None, period: Some(2), forward: None, backward: None, equation: None, r2: None }]), ..o() }));
    let charts = vec![wide("bubble", 0, None), wide("stock", 20, None), pie, line];
    t.wb.set_sheet_charts(0, charts.clone()).unwrap();
    let path = t.dir.path().join("more.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    let mut parts = parts_of(&path);
    check_package(&parts);
    let (back, notes) = import(&path);
    assert_eq!(plain(back.sheet_charts(0).unwrap()), plain(charts.clone()), "{notes:?}");

    without_own_words(&mut parts);
    let path = t.dir.path().join("more-other.xlsx");
    write_parts(&path, &parts);
    let (back, notes) = import(&path);
    let read = back.sheet_charts(0).unwrap();
    assert_eq!(read.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), ["bubble", "stock", "pie", "line"], "{notes:?}");
    for (r, c) in read.iter().zip(&charts) { assert_eq!(r.data, c.data, "{}", c.kind); }
    let o = |i: usize| read[i].options.clone().unwrap_or_default();
    assert_eq!(o(1).colors, None);
    assert_eq!(o(2).colors.unwrap(), ["", "#112233", "#526A7A"]);
    assert_eq!((o(3).log, o(3).grid_value, o(3).grid_category, o(3).grid_minor, o(3).markers, o(3).labels, o(3).legend), (Some(true), Some(false), Some(true), Some(true), Some(true), Some(true), Some(LegendPlace::Left)));
    assert_eq!(o(3).trends.unwrap()[0].period, Some(2));
}

#[test]
fn xlsx_hidden_sheets_keep_rules_charts_and_scenarios() {
    let mut t = filled();
    let rule: SheetColorRule = serde_json::from_value(serde_json::json!({ "area": { "row": 1, "column": 1, "rows": 4, "columns": 1 }, "condition": "greater", "value": "12", "color": "#FFEEAA" })).unwrap();
    let rules = SheetRules { colors: vec![rule], validations: vec![] };
    t.wb.set_sheet_rules(0, rules.clone()).unwrap();
    t.wb.set_sheet_charts(0, vec![chart("a", "line", 0, None)]).unwrap();
    let scenario: crate::Scenario = serde_json::from_value(serde_json::json!({ "name": "Best & fair", "note": "a guess", "cells": [{ "row": 1, "column": 1, "value": "99" }] })).unwrap();
    t.wb.set_scenario(0, None, scenario.clone()).unwrap();
    t.wb.with_sheets(|s| s.hide_sheet(0)).unwrap();
    let path = t.dir.path().join("hidden-kept.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    check_package(&parts_of(&path));
    let (mut back, notes) = import(&path);
    assert_eq!(back.sheets().hidden_sheets(), ["It's data"], "{notes:?}");
    assert_eq!(back.sheets().list().len(), 1, "the guard is let go");
    back.with_sheets(|s| s.unhide_sheet("It's data")).unwrap();
    let at = index(&back, "It's data");
    assert_eq!(back.sheet_rules(at).unwrap(), rules, "{notes:?}");
    assert_eq!(back.sheet_charts(at).unwrap().len(), 1, "{notes:?}");
    assert_eq!(back.reader().unwrap().scenarios(at).unwrap(), [scenario]);
}

#[test]
fn xlsx_tables_keep_their_look_and_totals() {
    let mut t = TempWb::new();
    let csv = t.dir.path().join("orders.csv");
    std::fs::write(&csv, "region,amount\nnorth,10\nsouth,30\nnorth,20\n").unwrap();
    t.wb.import_file(&csv, Some("orders")).unwrap();
    let look: crate::Presentation = serde_json::from_value(serde_json::json!({
        "hidden": [], "frozen": 0, "rules": [],
        "formats": { "amount": { "kind": "currency", "decimals": 2, "locale": "en-US", "timezone": "UTC" } },
        "styles": { "region": { "b": true, "wrap": true, "color": "#112233" } },
        "colors": [
            { "column": "amount", "condition": "between", "value": "5", "and": "15", "color": "#FFEEAA" },
            { "column": "region", "condition": "formula", "value": "=[@amount]>15", "color": "#CCEEDD" },
            { "column": "amount", "condition": "top", "value": "10%", "color": "#DDEEFF" },
            { "column": "amount", "condition": "greater", "value": "25", "color": "#EEDDAA" },
        ],
        "totals": { "amount": "sum" },
    })).unwrap();
    let look = t.wb.save_presentation("orders", look).unwrap();
    let path = t.dir.path().join("look.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], true).unwrap();
    assert!(!notes.iter().any(|n| n.contains("color rule")), "{notes:?}");
    let parts = parts_of(&path);
    check_package(&parts);
    let sheet = parts.iter().filter(|(n, _)| n.starts_with("xl/worksheets/")).map(|(_, b)| std::str::from_utf8(b).unwrap()).find(|x| x.contains("conditionalFormatting")).expect("no sheet has rules");
    assert!(sheet.contains(r#"operator="between""#) && sheet.contains("<formula>B2&gt;15</formula>") && sheet.contains(r#"percent="1" rank="10""#), "{sheet}");
    assert!(sheet.contains("SUBTOTAL(109,B2:B4)"), "{sheet}");
    assert!(text(&parts, "xl/styles.xml").contains("#,##0.00"));
    let (back, notes) = import(&path);
    let table = back.list_tables().unwrap();
    assert_eq!((table[0].name.as_str(), table[0].row_count), ("orders", 3), "{notes:?}");
    assert_eq!(serde_json::to_value(back.presentation("orders").unwrap()).unwrap(), serde_json::to_value(look).unwrap(), "{notes:?}");
}

/// The format keeps the ids of number formats below 164 for itself, and knows seven errors. A file
/// with other ones may open with a question about repairing it.
#[test]
fn xlsx_files_use_only_format_ids_and_errors_of_the_format() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("trips", "SELECT DATE '2026-12-25' + i::INTEGER AS day, TIMESTAMP '2026-12-25 10:11:12' + i * INTERVAL 1 HOUR AS seen, i AS n FROM range(3) r(i)").unwrap();
    let s = t.wb.with_sheets(|s| {
        let i = s.create("Errors")?.index;
        s.set(i, &[sheet_input(0, 0, "=A1+1"), sheet_input(1, 0, "=SUM()"), sheet_input(2, 0, "=1/0"), sheet_input(3, 0, "25 Dec 2026"), sheet_input(4, 0, "=NA()")])?;
        Ok(i)
    }).unwrap();
    let shown: Vec<String> = (0..3).map(|r| t.wb.sheets().shown_text(s, r, 0).unwrap()).collect();
    assert_eq!(shown, ["#CIRC!", "#ERROR!", "#DIV/0!"]);
    let path = t.dir.path().join("valid.xlsx");
    let reader = t.wb.reader().unwrap();
    let notes = reader.export_xlsx_round_trip(&path, &[], true).unwrap();
    let parts = parts_of(&path);
    check_package(&parts);

    let styles = parse(text(&parts, "xl/styles.xml").as_bytes(), &[]).unwrap();
    let formats: Vec<(u32, &str)> = styles.child("numFmts").unwrap().all("numFmt").map(|f| (f.attr("numFmtId").unwrap().parse().unwrap(), f.attr("formatCode").unwrap())).collect();
    assert!(formats.iter().all(|(id, _)| *id >= 164), "{formats:?}");
    let known = |id: u32| id <= 22 || (37..=49).contains(&id) || formats.iter().any(|(own, _)| *own == id);
    let used: Vec<u32> = styles.child("cellXfs").unwrap().all("xf").map(|x| x.attr("numFmtId").unwrap().parse().unwrap()).collect();
    assert!(used.iter().all(|id| known(*id)), "{used:?} {formats:?}");
    for code in ["yyyy-mm-dd", "yyyy-mm-dd hh:mm:ss"] {
        let id = formats.iter().find(|(_, c)| *c == code).unwrap_or_else(|| panic!("no {code} in {formats:?}")).0;
        assert!(used.contains(&id), "no cell uses {code}");
    }

    let mut errors = Vec::new();
    for (name, _) in parts.iter().filter(|(n, _)| n.starts_with("xl/worksheets/sheet")) {
        let sheet = parse(text(&parts, name).as_bytes(), &[]).unwrap();
        for c in sheet.child("sheetData").unwrap().all("row").flat_map(|r| r.all("c")).filter(|c| c.attr("t") == Some("e")) {
            errors.push(c.child("v").unwrap().text.clone());
        }
    }
    assert_eq!(errors, ["#VALUE!", "#DIV/0!", "#N/A"]);
    assert!(text(&parts, "xl/worksheets/sheet2.xml").contains("=SUM()</t>") || text(&parts, "xl/worksheets/sheet1.xml").contains("=SUM()</t>"));
    let said = |want: &str| assert!(notes.iter().any(|n| n.contains(want)), "{want}: {notes:?}");
    said("1 cell shows #CIRC!, which other programs do not know: written as #VALUE!");
    said("1 formula that cannot be read (#ERROR!): written as text");
    said("a hidden sheet, _alephgrid,");
    // The same before the file is made.
    let before: Vec<String> = reader.export_notes(false).unwrap().notes.into_iter().map(|n| n.text).collect();
    for want in ["1 cell shows #CIRC!", "1 formula that cannot be read", "A hidden sheet, _alephgrid,"] {
        assert!(before.iter().any(|n| n.contains(want)), "{want}: {before:?}");
    }
    // The dates and the table come back.
    let mut back = Workbook::open_in_memory().unwrap();
    back.import_any(&path, None).unwrap();
    assert_eq!(scalar(&back, "SELECT max(day)::VARCHAR || ' ' || count(*)::VARCHAR FROM trips"), serde_json::json!("2026-12-27 3"));
}
