//! What holds an address outside cells follows its cells as a formula does when rows and columns come and go:
//! charts, key figures, links to a place in the workbook, rules, lists, comments.
//!
//! The sheets, the changes and the right answers are those of `refsfollow.rs`. Each test stands by itself.
use super::refsfollow::{
    area, as_good, at, back_and_forth, differ, exactly, lines, none, numbers, on_side, put, settle, written, Do, Reads, Said, Says, CHANGES, FREE, FRONT, GONE, MOVES, SIDES, START,
};
use super::*;
use crate::sheets::column_name;
use crate::{Axis, CellArea, ChartOptions, ErrorBars, ErrorKind, FigureSource, LineRun, PageSetup, Scenario, ScenarioCell, SheetChart, SheetRules, SparkKind, Trend, TrendKind};
use serde_json::json;

/// Something outside cells that holds an address.
struct Holder {
    name: &'static str,
    /// Which of the addresses in [`START`] it holds, and its text around that.
    what: usize,
    text: &'static str,
    /// Its text names the sheet of the cells.
    sheet: bool,
    /// It shows the number that a formula shows, too.
    shows: bool,
    /// It stays, wherever that is, when its cell is deleted.
    stays: bool,
    /// Makes it in the workbook of one of [`SIDES`].
    set: fn(&mut Workbook, usize, &str) -> anyhow::Result<()>,
    /// What it holds and shows now. Nothing when its cells are gone.
    read: fn(&Workbook, usize) -> Option<Says>,
}

const HOLDER: Holder = Holder { name: "", what: 0, text: "{}", sheet: false, shows: false, stays: false, set: |_, _, _| Ok(()), read: |_, _| None };

impl Holder {
    /// What it says when the cells of its sheet are read like this.
    fn says(&self, side: usize, reads: &Reads, sheet: &str) -> Says {
        let (cells, shows) = reads[self.what];
        let cells = written(&on_side(side, cells), if self.sheet { sheet } else { "" }, FREE);
        (self.text.replace("{}", &cells), if self.shows { shows.to_string() } else { String::new() })
    }
}

/// The sheet with the numbers of a side.
fn of(side: usize) -> u32 {
    FRONT + 1 + side as u32
}

/// A cell of that sheet that no change deletes.
fn beside(side: usize) -> &'static str {
    ["L20", "T12"][side]
}

fn plain(text: String) -> Says {
    (text, String::new())
}

fn cell(row: u32, column: u32) -> String {
    format!("{}{}", column_name(column), row + 1)
}

/// Nothing when it has no cells.
fn range(a: &CellArea) -> Option<String> {
    (a.rows > 0 && a.columns > 0).then(|| format!("{}:{}", cell(a.row, a.column), cell(a.row + a.rows - 1, a.column + a.columns - 1)))
}

/// The workbook with the numbers, and all of these in it.
fn with(holders: &[Holder], side: usize) -> TempWb {
    let mut t = numbers();
    for h in holders {
        (h.set)(&mut t.wb, side, &h.says(side, &START, SIDES[side]).0).unwrap_or_else(|e| panic!("{}: {e:#}", h.name));
    }
    t
}

/// Ana makes each change to the cells that they hold, and goes back and forth.
fn play(holders: &[Holder], cases: &[(Do, Reads)]) -> Vec<String> {
    let mut wrong = Vec::new();
    for side in [0, 1] {
        let look = |wb: &mut Workbook| -> Said {
            settle(wb);
            holders.iter().map(|h| (h.name.to_string(), (h.read)(wb, side).unwrap_or_else(|| h.says(side, &[GONE; 8], "")))).collect()
        };
        let right = |reads: &Reads, sheet: &str| -> Said {
            let known = holders.iter().filter(|h| !h.stays || reads[h.what] != GONE);
            known.map(|h| (h.name.to_string(), h.says(side, reads, sheet))).collect()
        };
        let mut t = with(holders, side);
        let start = look(&mut t.wb);
        none(&differ(&right(&START, SIDES[side]), &start, exactly));
        for (change, reads) in cases {
            let what = format!("{}, {}", SIDES[side], change.told(side));
            if let Err(e) = t.wb.acting_as("ana", |wb| change.run(wb, side)) {
                wrong.push(format!("{what}: refused: {e:#}"));
                t = with(holders, side);
                continue;
            }
            let after = look(&mut t.wb);
            let right = right(reads, change.name(side));
            let now = after.clone().into_iter().filter(|(name, _)| right.contains_key(name)).collect();
            wrong.extend(differ(&right, &now, as_good).iter().map(|d| format!("{what}: {d}")));
            let back = back_and_forth(&mut t, &what, (&start, &after), look);
            if !back.is_empty() {
                wrong.extend(back);
                t = with(holders, side);
            }
        }
    }
    wrong
}

// ---- Charts ----

fn chart(name: &str, side: usize) -> SheetChart {
    let (row, column) = at(beside(side));
    SheetChart { chart: name.into(), kind: "line".into(), title: String::new(), data: area(&on_side(side, "B2:C4")), row, column, width: 400, height: 300, options: None, source: None, data_sheet: None, fill: None }
}

/// Error bars of the first series that read these cells both ways.
fn error_bars(cells: &str) -> Option<ChartOptions> {
    let sizes = Some(area(cells));
    Some(ChartOptions { errors: Some(vec![ErrorBars { series: 0, kind: ErrorKind::Custom, amount: None, side: None, plus: sizes, minus: sizes }]), ..Default::default() })
}

/// A chart on `Front` reads the sheet with the numbers.
fn add_chart(wb: &mut Workbook, sheet: u32, side: usize, mut chart: SheetChart) -> anyhow::Result<()> {
    if sheet == FRONT {
        chart.data_sheet = Some(wb.sheets().sheet_id(of(side))?);
    }
    let mut all = wb.sheet_charts(sheet)?;
    all.push(chart);
    wb.set_sheet_charts(sheet, all)
}

fn chart_on(wb: &Workbook, sheet: u32, name: &str) -> Option<SheetChart> {
    wb.sheet_charts(sheet).unwrap().into_iter().find(|c| c.chart == name)
}

fn bars_of(chart: SheetChart) -> Option<Says> {
    let bars = chart.options?.errors?.into_iter().next()?;
    let (up, down) = (range(&bars.plus?)?, range(&bars.minus?)?);
    Some(plain(if up == down { up } else { format!("{up} up and {down} down") }))
}

const CHARTS: &[Holder] = &[
    Holder {
        name: "the data of a chart", what: 6,
        set: |wb, side, cells| add_chart(wb, of(side), side, SheetChart { data: area(cells), ..chart("data", side) }),
        read: |wb, side| range(&chart_on(wb, of(side), "data")?.data).map(plain),
        ..HOLDER
    },
    Holder {
        name: "the place of a chart", stays: true,
        set: |wb, side, cells| add_chart(wb, of(side), side, SheetChart { row: at(cells).0, column: at(cells).1, ..chart("place", side) }),
        read: |wb, side| chart_on(wb, of(side), "place").map(|c| plain(cell(c.row, c.column))),
        ..HOLDER
    },
    Holder {
        name: "the error bars of a chart", what: 1,
        set: |wb, side, cells| add_chart(wb, of(side), side, SheetChart { options: error_bars(cells), ..chart("bars", side) }),
        read: |wb, side| bars_of(chart_on(wb, of(side), "bars")?),
        ..HOLDER
    },
    Holder {
        name: "the data of a chart on Front", what: 6,
        set: |wb, side, cells| add_chart(wb, FRONT, side, SheetChart { data: area(cells), ..chart("data", side) }),
        read: |wb, _| range(&chart_on(wb, FRONT, "data")?.data).map(plain),
        ..HOLDER
    },
    Holder {
        name: "the error bars of a chart on Front", what: 1,
        set: |wb, side, cells| add_chart(wb, FRONT, side, SheetChart { options: error_bars(cells), ..chart("bars", side) }),
        read: |wb, _| bars_of(chart_on(wb, FRONT, "bars")?),
        ..HOLDER
    },
];

/// Its data and the cells of its error bars, also those on another sheet, and the cell that it stands at. Without
/// any cells left it shows no others.
#[test]
#[ignore = "#463: a chart keeps its old addresses when rows and columns come and go"]
fn a_chart_follows_its_cells() {
    none(&play(CHARTS, CHANGES));
}

/// A chart on one sheet that reads another moves with the first, and its cells with the second.
#[test]
#[ignore = "#463: a chart does not move with the rows and columns of the sheet that it stands on"]
fn a_chart_stands_on_one_sheet_and_reads_another() {
    let mut t = numbers();
    add_chart(&mut t.wb, FRONT, 0, SheetChart { row: 2, column: 1, options: error_bars("B2:B4"), ..chart("one", 0) }).unwrap();
    let look = |wb: &mut Workbook| -> Said {
        let one = chart_on(wb, FRONT, "one").unwrap();
        let says = [("its place", Some(plain(cell(one.row, one.column)))), ("its data", range(&one.data).map(plain)), ("its error bars", bars_of(one))];
        says.into_iter().map(|(name, says)| (name.to_string(), says.unwrap_or_default())).collect()
    };
    let start = look(&mut t.wb);
    let mut wrong = Vec::new();
    for (what, rows, count, place) in [("two rows put in on Front", true, 2, "B5"), ("a row deleted on Front", true, -1, "B2"), ("a column put in on Front", false, 1, "C3")] {
        t.wb.acting_as("ana", |wb| lines(wb, FRONT, rows, 1, count)).unwrap();
        let after = look(&mut t.wb);
        let mut right = start.clone();
        right.insert("its place".into(), plain(place.into()));
        wrong.extend(differ(&right, &after, exactly).iter().map(|d| format!("{what}: {d}")));
        wrong.extend(back_and_forth(&mut t, what, (&start, &after), look));
    }
    none(&wrong);
}

/// A client sends all charts of a sheet when somebody changes one of them. That works whatever is left of the cells
/// of the others: one row, one column, or nothing.
#[test]
fn charts_can_be_changed_when_another_lost_its_cells() {
    let mut wrong = Vec::new();
    for side in [0, 1] {
        for (change, _) in CHANGES.iter().filter(|(_, reads)| reads[1] == GONE || reads[6] == GONE || reads[1].0 == "B2:B2") {
            let mut t = with(CHARTS, side);
            change.run(&mut t.wb, side).unwrap();
            for sheet in [FRONT, of(side)] {
                let mut charts = t.wb.sheet_charts(sheet).unwrap();
                charts.push(chart("new", side));
                if let Err(e) = t.wb.set_sheet_charts(sheet, charts) {
                    wrong.push(format!("{}, {}, and a chart added on sheet {sheet}: {e:#}", SIDES[side], change.told(side)));
                }
            }
        }
    }
    none(&wrong);
}

/// What a chart says about a series or a category goes by its position in the data. It stays with that one when
/// others come and go: series are the columns from the second on, categories the rows from the second on.
#[test]
#[ignore = "#463: what a chart says about a series passes to its neighbour when a column comes or goes"]
fn what_a_chart_says_about_a_series_stays_with_it() {
    const SAID: [&str; 6] = ["names", "colours", "hidden", "on the right", "error bars and trendline", "totals"];
    let mut t = numbers();
    let chosen = ChartOptions {
        names: Some(["Plan", "Actual", "Rest"].map(String::from).to_vec()),
        colors: Some(["#110000", "#220000", "#330000"].map(String::from).to_vec()),
        hidden: Some(vec![2]),
        right: Some(vec![1]),
        errors: Some(vec![ErrorBars { series: 1, kind: ErrorKind::Percent, amount: None, side: None, plus: None, minus: None }]),
        trends: Some(vec![Trend { series: 1, kind: TrendKind::Linear, order: None, period: None, forward: None, backward: None, equation: None, r2: None }]),
        totals: Some(vec![3]),
        ..Default::default()
    };
    t.wb.set_sheet_charts(FRONT + 1, vec![SheetChart { data: area("A1:D6"), options: Some(chosen), ..chart("one", 0) }]).unwrap();
    let said = |says: [String; 6]| -> Said { SAID.into_iter().zip(says).map(|(name, says)| (name.to_string(), plain(says))).collect() };
    let look = |wb: &mut Workbook| -> Said {
        let o = chart_on(wb, FRONT + 1, "one").unwrap().options.unwrap();
        let marked: Vec<u32> = o.errors.iter().flatten().map(|e| e.series).chain(o.trends.iter().flatten().map(|t| t.series)).collect();
        let places = |places: Option<Vec<u32>>| format!("{:?}", places.unwrap_or_default());
        said([o.names.unwrap_or_default().join(" "), o.colors.unwrap_or_default().join(" "), places(o.hidden), places(o.right), places(Some(marked)), places(o.totals)])
    };
    let start = look(&mut t.wb);
    let mut wrong = Vec::new();
    for (what, rows, first, count, right) in [
        ("the first series deleted", false, 2, -1, ["Actual Rest", "#220000 #330000", "[1]", "[0]", "[0, 0]", "[3]"]),
        ("the second series deleted", false, 3, -1, ["Plan Rest", "#110000 #330000", "[1]", "[]", "[]", "[3]"]),
        ("a column put in after the first series", false, 3, 1, ["Plan  Actual Rest", "#110000  #220000 #330000", "[3]", "[2]", "[2, 2]", "[3]"]),
        ("the first category deleted", true, 2, -1, ["Plan Actual Rest", "#110000 #220000 #330000", "[2]", "[1]", "[1, 1]", "[2]"]),
        ("the total deleted", true, 5, -1, ["Plan Actual Rest", "#110000 #220000 #330000", "[2]", "[1]", "[1, 1]", "[]"]),
        ("a row put in before the total", true, 5, 1, ["Plan Actual Rest", "#110000 #220000 #330000", "[2]", "[1]", "[1, 1]", "[4]"]),
    ] {
        t.wb.acting_as("ana", |wb| lines(wb, FRONT + 1, rows, first, count)).unwrap();
        let after = look(&mut t.wb);
        wrong.extend(differ(&said(right.map(String::from)), &after, exactly).iter().map(|d| format!("{what}: {d}")));
        wrong.extend(back_and_forth(&mut t, what, (&start, &after), look));
    }
    none(&wrong);
}

// ---- Key figures, and links to a place ----

const FIGURES: &[Holder] = &[Holder {
    name: "a key figure", sheet: true, shows: true,
    set: |wb, _, cell| wb.save_key_figure(None, "Share", FigureSource::Cell, "", cell, "", "", "ana").map(|_| ()),
    read: |wb, _| {
        let value = wb.reader().unwrap().figure_values().unwrap().remove(0).value?;
        Some((wb.key_figures().unwrap().remove(0).cell, value.to_string()))
    },
    ..HOLDER
}];

/// It shows the same cell, and an error when that is deleted: people approve the changes of agents by what they do
/// to these figures.
#[test]
#[ignore = "#464: a key figure keeps the old address when its cell moves or is deleted, or its sheet is renamed"]
fn a_key_figure_follows_its_cell() {
    none(&[play(FIGURES, CHANGES), play(FIGURES, &MOVES[..1])].concat());
}

fn link(wb: &mut Workbook, row: u32, target: &str) -> anyhow::Result<()> {
    wb.with_sheets(|s| s.set_cell_link(FRONT, row, 0, target, Some("there")))
}

fn linked(wb: &Workbook, row: u32) -> Option<Says> {
    let target = wb.sheets().cell_links(FRONT).unwrap().into_iter().find(|l| l.row == row)?.target;
    (!target.contains("#REF!")).then(|| plain(target))
}

const LINKS: &[Holder] = &[
    Holder { name: "a link to a cell", text: "#{}", sheet: true, set: |wb, _, to| link(wb, 0, to), read: |wb, _| linked(wb, 0), ..HOLDER },
    Holder { name: "a link to a range", what: 1, text: "#{}", sheet: true, set: |wb, _, to| link(wb, 1, to), read: |wb, _| linked(wb, 1), ..HOLDER },
];

/// It leads to the same cells, and to no others when those are deleted.
#[test]
#[ignore = "#465: a link to a place keeps the old address when its cells move or are deleted, or their sheet is renamed"]
fn a_link_follows_the_place_that_it_names() {
    none(&[play(LINKS, CHANGES), play(LINKS, &MOVES[..1])].concat());
}

// ---- Rules ----

fn allow(wb: &mut Workbook, sheet: u32, rule: serde_json::Value) -> anyhow::Result<()> {
    let mut rules: SheetRules = wb.sheet_rules(sheet)?;
    rules.validations.push(serde_json::from_value(rule)?);
    wb.set_sheet_rules(sheet, rules)
}

fn formula_of(wb: &Workbook, sheet: u32) -> Option<Says> {
    wb.sheet_rules(sheet).unwrap().validations.into_iter().next()?.formula.map(plain)
}

const RULES: &[Holder] = &[
    Holder {
        name: "a rule by formula on the same sheet", what: 1, text: "=SUM({})>0",
        set: |wb, side, formula| allow(wb, of(side), json!({ "area": area(beside(side)), "kind": "custom", "formula": formula })),
        read: |wb, side| formula_of(wb, of(side)),
        ..HOLDER
    },
    Holder {
        name: "a rule by formula on Front", what: 1, text: "=SUM({})>0", sheet: true,
        set: |wb, _, formula| allow(wb, FRONT, json!({ "area": area("A1"), "kind": "custom", "formula": formula })),
        read: |wb, _| formula_of(wb, FRONT),
        ..HOLDER
    },
];

#[test]
fn a_rule_by_formula_follows_as_a_formula_does() {
    none(&play(RULES, CHANGES));
}

/// The numbers that the list offers add up to what the formula shows.
const LISTS: &[Holder] = &[Holder {
    name: "a list of allowed values", what: 1, shows: true,
    set: |wb, side, cells| {
        let sheet_id = wb.sheets().sheet_id(of(side))?;
        allow(wb, FRONT, json!({ "area": area("A1"), "kind": "list", "from": { "sheet_id": sheet_id, "area": area(cells) } }))
    },
    read: |wb, _| {
        let offered: Vec<u32> = wb.reader().unwrap().sheet_rule_list(FRONT, 0, 0).unwrap().values.iter().map(|v| v.parse().unwrap()).collect();
        let from = wb.sheet_rules(FRONT).unwrap().validations.into_iter().next()?.from?;
        if offered.is_empty() { None } else { Some((range(&from.area)?, offered.iter().sum::<u32>().to_string())) }
    },
    ..HOLDER
}];

/// Without any of its cells left it offers nothing, and not what stands in their place by then.
#[test]
fn a_list_of_allowed_values_offers_no_other_cells() {
    none(&play(LISTS, CHANGES));
}

// ---- Comments ----

/// A Table that gets a column pushes the cells beside it to the right. What people said about them goes along.
#[test]
fn comments_go_along_when_a_table_gets_a_column() {
    const GOODS: u32 = 3;
    let mut t = numbers();
    t.wb.create_table_from_query("goods", "SELECT 1::INTEGER AS n").unwrap();
    put(&mut t.wb, GOODS, &[("B2", "beside")]).unwrap();
    t.wb.add_comment(GOODS, 1, 1, "Who wrote this?", None).unwrap();
    t.wb.set_cell_note(GOODS, 1, 1, "From the list of June").unwrap();
    let said = |places: [Option<(u32, u32)>; 3]| -> Said {
        let text = |place: Option<(u32, u32)>| plain(place.map_or("nowhere".into(), |(row, column)| cell(row, column)));
        ["the text", "its comment", "its note"].into_iter().zip(places).map(|(name, place)| (name.to_string(), text(place))).collect()
    };
    let look = |wb: &mut Workbook| -> Said {
        let text = (0..5).find(|column| cell_text(wb, GOODS, 1, *column).as_deref() == Some("beside")).map(|column| (1, column));
        let comment = wb.comments(GOODS).unwrap().first().map(|c| (c.row, c.column));
        let note = wb.reader().unwrap().cell_notes(GOODS).unwrap().first().map(|n| (n.row, n.column));
        said([text, comment, note])
    };
    let start = look(&mut t.wb);
    none(&differ(&said([Some(at("B2")); 3]), &start, exactly));
    t.wb.acting_as("ana", |wb| wb.add_column("goods", "more", "INTEGER")).unwrap();
    let after = look(&mut t.wb);
    let mut wrong: Vec<String> = differ(&said([Some(at("C2")); 3]), &after, exactly).iter().map(|d| format!("a column added: {d}")).collect();
    wrong.extend(back_and_forth(&mut t, "a column added", (&start, &after), look));
    none(&wrong);
}

// ---- What follows already ----

/// `2:4`, or `B:D` on the sheet on its side, as the first and how many.
fn run_of(lines: &str, side: usize) -> LineRun {
    let place = |line: &str| if side == 0 { line.parse::<u32>().unwrap() - 1 } else { at(&format!("{line}1")).1 };
    let (first, last) = lines.split_once(':').unwrap();
    LineRun { start: place(first), count: place(last) - place(first) + 1 }
}

fn run_text(start: u32, count: u32, side: usize) -> Says {
    let name = |line: u32| if side == 0 { (line + 1).to_string() } else { column_name(line) };
    plain(format!("{}:{}", name(start), name(start + count - 1)))
}

fn set_page(wb: &mut Workbook, side: usize, change: impl FnOnce(&mut PageSetup)) -> anyhow::Result<()> {
    let mut setup = wb.reader()?.sheet_page_setup(of(side))?;
    change(&mut setup);
    wb.set_sheet_page_setup(of(side), setup)
}

const FOLLOW: &[Holder] = &[
    Holder {
        name: "a colour rule", what: 1,
        set: |wb, side, cells| {
            let mut rules: SheetRules = wb.sheet_rules(of(side))?;
            rules.colors.push(serde_json::from_value(json!({ "area": area(cells), "condition": "greater", "value": "1", "color": "#ffeeaa" }))?);
            wb.set_sheet_rules(of(side), rules)
        },
        read: |wb, side| range(&wb.sheet_rules(of(side)).unwrap().colors.first()?.area).map(plain),
        ..HOLDER
    },
    Holder {
        name: "a rule for what cells may hold", what: 6,
        set: |wb, side, cells| allow(wb, of(side), json!({ "area": area(cells), "kind": "number", "min": 0.0 })),
        read: |wb, side| range(&wb.sheet_rules(of(side)).unwrap().validations.first()?.area).map(plain),
        ..HOLDER
    },
    Holder {
        name: "the cells to print", what: 2,
        set: |wb, side, cells| set_page(wb, side, |setup| setup.area = Some(area(cells))),
        read: |wb, side| range(&wb.reader().unwrap().sheet_page_setup(of(side)).unwrap().area?).map(plain),
        ..HOLDER
    },
    Holder {
        name: "the rows on every page", what: 3,
        set: |wb, side, rows| {
            let run = Some(run_of(rows, side));
            set_page(wb, side, |setup| if side == 0 { setup.repeat_rows = run } else { setup.repeat_columns = run })
        },
        read: |wb, side| {
            let setup = wb.reader().unwrap().sheet_page_setup(of(side)).unwrap();
            let run = if side == 0 { setup.repeat_rows } else { setup.repeat_columns };
            run.map(|r| run_text(r.start, r.count, side))
        },
        ..HOLDER
    },
    Holder {
        name: "a group of rows", what: 3,
        set: |wb, side, rows| {
            let run = run_of(rows, side);
            wb.group_lines(of(side), if side == 0 { Axis::Rows } else { Axis::Columns }, run.start, run.count).map(|_| ())
        },
        read: |wb, side| {
            let outline = wb.reader().unwrap().sheet_outline(of(side)).unwrap();
            let groups = if side == 0 { outline.rows } else { outline.columns };
            groups.first().map(|g| run_text(g.start, g.count, side))
        },
        ..HOLDER
    },
    Holder {
        name: "a note",
        set: |wb, side, cells| wb.set_cell_note(of(side), at(cells).0, at(cells).1, "From the list of June"),
        read: |wb, side| wb.reader().unwrap().cell_notes(of(side)).unwrap().first().map(|n| plain(cell(n.row, n.column))),
        ..HOLDER
    },
    Holder {
        name: "a sparkline", what: 1,
        set: |wb, side, cells| wb.set_sparklines(of(side), &area(beside(side)), Some((&area(cells), SparkKind::Line))),
        read: |wb, side| range(&wb.reader().unwrap().sparklines(of(side)).unwrap().first()?.line.data).map(plain),
        ..HOLDER
    },
    Holder {
        name: "a scenario",
        set: |wb, side, cells| {
            let (row, column) = at(cells);
            wb.set_scenario(of(side), None, Scenario { name: "Low".into(), note: String::new(), cells: vec![ScenarioCell { row, column, value: "1".into() }] }).map(|_| ())
        },
        read: |wb, side| wb.reader().unwrap().scenarios(of(side)).unwrap().first().map(|s| plain(cell(s.cells[0].row, s.cells[0].column))),
        ..HOLDER
    },
];

#[test]
fn what_follows_its_cells_already_stays_as_it_is() {
    none(&play(FOLLOW, CHANGES));
}
