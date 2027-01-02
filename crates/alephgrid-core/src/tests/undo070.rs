//! Undo, in this version, of steps that 0.7.0 and 0.6.0 stored (#433, #450). Those versions let a formula over a
//! Table that waits for Undo go along with the cells it read, this one lets it stand. So every formula that comes back
//! reads what it read before the step, or Undo is refused, says why, and changes nothing. What is right is taken from
//! a workbook that is made here. See `tests/fixtures/undo070/README.md`.
use super::hiddenundo::{area, cut, each, flip, latest, put, rows, Change};
use super::sheetcomesback::{all, differ, index_of, sound, Places};
use super::*;

type Make = fn(&mut Workbook) -> anyhow::Result<()>;

/// A workbook that an earlier version closed after one or two steps.
#[derive(Clone, Copy)]
struct Stored {
    name: &'static str,
    state: &'static str,
    /// What it was like before these steps.
    before: Make,
    /// What the second of the two steps did.
    second: Option<Make>,
}

impl std::fmt::Debug for Stored {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

impl Stored {
    fn open(self) -> TempWb {
        let mut t = goods();
        t.wb.conn.execute_batch(self.state).unwrap();
        t.reopen();
        t
    }

    fn steps(self) -> usize {
        1 + self.second.is_some() as usize
    }
}

macro_rules! stored {
    ($name:literal, $before:expr, $second:expr) => {
        Stored { name: $name, state: include_str!(concat!("../../tests/fixtures/undo070/", $name, ".sql")), before: $before, second: $second }
    };
}

fn goods() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("goods", "SELECT range AS id, range * 10 AS x FROM range(1, 4)").unwrap();
    t
}

fn made(makes: &[Make]) -> TempWb {
    let mut t = goods();
    makes.iter().for_each(|make| make(&mut t.wb).unwrap());
    t
}

fn sheet(wb: &mut Workbook, name: &str, cells: &[(&str, &str)]) -> anyhow::Result<()> {
    let new = wb.with_sheets(|s| s.create(name))?;
    put(wb, new.index, cells)
}

const PLAN: &[(&str, &str)] = &[("A1", "1"), ("A2", "2"), ("A3", "3"), ("A4", "4")];

/// `Front` reads `Plan` with a Table, a range and a cell of it, and without one; and a range of its own.
fn front(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Plan", PLAN)?;
    sheet(wb, "Front", &[("C8", "8"), ("C9", "9"), ("A1", "=SUM(goods[x],Plan!A2:A3)"), ("B1", "=Plan!A2*1"), ("C1", "=SUM(goods[x],C8:C9)"), ("D1", "=SUM(goods[x])*Plan!A2")])
}

/// Two sheets read `Plan` cell by cell: the same cell, or two that stand one below the other.
fn same_cell(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Plan", PLAN)?;
    sheet(wb, "Front", &[("D1", "=SUM(goods[x])*Plan!A2")])?;
    sheet(wb, "Third", &[("A1", "=SUM(goods[x])+Plan!A2")])
}

fn next_cell(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Plan", PLAN)?;
    sheet(wb, "Front", &[("D1", "=SUM(goods[x])*Plan!A3")])?;
    sheet(wb, "Third", &[("A1", "=SUM(goods[x])+Plan!A2")])
}

fn cell_above(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Front", &[("B1", "2"), ("B5", "=SUM(goods[x])*B1")])
}

fn cell_below(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Front", &[("B9", "9"), ("B1", "=SUM(goods[x])*B9")])
}

fn name_of_front(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Plan", &[("A2", "2")])?;
    sheet(wb, "Front", &[])?;
    let front = index_of(wb, "Front");
    wb.with_sheets(|s| s.define_name("factor", Some(front), "=Plan!$A$2"))?;
    put(wb, front, &[("A1", "=factor*10")])
}

fn two_numbers(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Report", &[("A1", "7")])?;
    sheet(wb, "Front", &[])?;
    sheet(wb, "Other", &[("A1", "500")])?;
    put(wb, index_of(wb, "Front"), &[("A1", "=Report!A1*2"), ("A2", "=Other!A1*3")])
}

/// `Front` reads a sheet that is deleted later.
fn one_number(wb: &mut Workbook, name: &str) -> anyhow::Result<()> {
    sheet(wb, name, &[("A1", "7")])?;
    sheet(wb, "Front", &[])?;
    sheet(wb, "Other", &[("A1", "500")])?;
    put(wb, index_of(wb, "Front"), &[("A1", &format!("={name}!A1*2"))])
}

/// `Plan!A1` is pasted over `A3` later, which a plain formula and a range read, or a second formula over the Table.
fn read_once(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Plan", PLAN)?;
    sheet(wb, "Front", &[("A1", "=SUM(goods[x])*Plan!A1"), ("B1", "=Plan!A3*1"), ("C1", "=SUM(goods[x],Plan!A3:A4)")])
}

fn read_twice(wb: &mut Workbook) -> anyhow::Result<()> {
    sheet(wb, "Plan", PLAN)?;
    sheet(wb, "Front", &[("A1", "=SUM(goods[x])*Plan!A1"), ("A2", "=SUM(goods[x])*Plan!A3")])
}

fn without_report(wb: &mut Workbook) -> anyhow::Result<()> {
    one_number(wb, "Report")?;
    wb.delete_sheet(index_of(wb, "Report"))
}

const ROW_IN: Option<Make> = Some(|wb| rows(wb, index_of(wb, "Plan"), 0, 1));
const ROW_OUT: Option<Make> = Some(|wb| rows(wb, index_of(wb, "Plan"), 0, -1));
const EDGE_OUT: Option<Make> = Some(|wb| rows(wb, index_of(wb, "Plan"), 1, -1));
const TO_OLD: Option<Make> = Some(|wb| rename(wb, "Plan", "Old"));

fn rename(wb: &mut Workbook, from: &str, to: &str) -> anyhow::Result<()> {
    let index = index_of(wb, from);
    wb.with_sheets(|s| s.rename(index, to))
}

/// The step before the latest one.
fn first_of_two(wb: &Workbook) -> u64 {
    let last = latest(wb, "local");
    let list = wb.reader().unwrap().steps(Some("local"), 10).unwrap();
    list.steps.iter().map(|s| s.step).filter(|step| *step < last).max().unwrap()
}

const COME_BACK: &[Stored] = &[
    stored!("typed_row_in", front, ROW_IN),
    stored!("typed_row_out", front, ROW_OUT),
    stored!("typed_rename", front, TO_OLD),
    stored!("row_row_in", front, ROW_IN),
    stored!("sheet_row_in", front, ROW_IN),
    stored!("sheet_rename", front, TO_OLD),
    stored!("sheet_edge", front, EDGE_OUT),
    stored!("turned", front, ROW_IN),
    stored!("shared_rename", same_cell, TO_OLD),
    stored!("own_above", cell_above, None),
    stored!("pasted", read_once, None),
    stored!("name", name_of_front, TO_OLD),
    // 0.7.0 adds a sheet as `Sheet1`, and renames it in the same step.
    stored!("sheet_again", |wb| one_number(wb, "Report"), Some(|wb| sheet(wb, "Report", &[]))),
    stored!("v060_typed_row_in", front, ROW_IN),
    stored!("v060_row_row_in", front, ROW_IN),
    stored!("v060_sheet_row_in", front, ROW_IN),
];

/// Undo brings back the workbook from before the two steps. Redo gives what the file held, and Undo once more the same
/// as before, also when the workbook is opened again each time. After that the formulas go along with the cells as
/// others do.
#[test]
fn what_an_earlier_version_took_away_comes_back_as_it_was() {
    each(COME_BACK, |case| {
        let later: Make = |wb| {
            put(wb, 1, &[("A2", "20")])?;
            rows(wb, 1, 0, 1)
        };
        // All names here belong to a sheet. One that is listed as one of the workbook is that of a deleted sheet, and
        // waits like the formulas of that sheet.
        let there = |wb: &mut Workbook| -> Places { all(wb).into_iter().filter(|(_, (_, shows))| shows != "a name of the workbook").collect() };
        let (before, moved) = (sound(all(&mut made(&[case.before]).wb)), all(&mut made(&[case.before, later]).wb));
        let mut wrong = Vec::new();
        'ways: for opens in ["", ", opened again each time"] {
            let mut t = case.open();
            let closed = there(&mut t.wb);
            for (when, redo, right) in [("undone", false, &before), ("redone", true, &closed), ("undone once more", false, &before)] {
                for _ in 0..case.steps() {
                    if !opens.is_empty() {
                        t.reopen();
                    }
                    let done = flip(&mut t.wb, "local", None, redo);
                    if !matches!(done, Ok(Some(_))) {
                        wrong.push(format!("not {when}{opens}: {done:?}"));
                        continue 'ways;
                    }
                }
                wrong.extend(differ(right, &there(&mut t.wb), &[""]).iter().map(|d| format!("{when}{opens}: {d}")));
            }
            later(&mut t.wb).unwrap();
            wrong.extend(differ(&moved, &all(&mut t.wb), &[""]).iter().map(|d| format!("a number typed and a row put in after that{opens}: {d}")));
        }
        assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
    });
}

/// The second step goes back, forth and back in this version before the first one is undone. What waits for that is the
/// same then as it was.
#[test]
fn a_later_step_is_redone_before_the_first_one_is_undone() {
    let two: Vec<Stored> = COME_BACK.iter().filter(|case| case.second.is_some()).copied().collect();
    each(&two, |case| {
        let before = sound(all(&mut made(&[case.before]).wb));
        for opens in [false, true] {
            let mut t = case.open();
            let closed = all(&mut t.wb);
            let mut turn = |redo: bool| {
                if opens {
                    t.reopen();
                }
                flip(&mut t.wb, "local", None, redo).unwrap().expect("a step");
                all(&mut t.wb)
            };
            let between = turn(false);
            for (when, redo, right) in [("redone", true, &closed), ("undone", false, &between), ("both undone", false, &before)] {
                let wrong = differ(right, &turn(redo), &[""]);
                assert!(wrong.is_empty(), "{when}: {} wrong\n    {}", wrong.len(), wrong.join("\n    "));
            }
        }
    });
}

/// 0.7.0 took the second step back itself before the workbook was closed. What waits had gone along with the new name
/// there, and came back with the old one.
#[test]
fn a_step_that_an_earlier_version_undid_is_redone() {
    let typed: Make = |wb| put(wb, index_of(wb, "Front"), &["A1", "B1", "C1", "D1"].map(|cell| (cell, "typed")));
    let case = stored!("rename_undone", front, None);
    let right = [&[front as Make][..], &[front, typed], &[front, typed, TO_OLD.unwrap()]].map(|makes| all(&mut made(makes).wb));
    for opens in [false, true] {
        let mut t = case.open();
        let wrong = differ(&right[1], &all(&mut t.wb), &[""]);
        assert!(wrong.is_empty(), "as it was closed: {}", wrong.join("\n    "));
        for (redo, to) in [(true, 2), (false, 1), (false, 0), (true, 1), (true, 2), (false, 1), (false, 0)] {
            if opens {
                t.reopen();
            }
            flip(&mut t.wb, "local", None, redo).unwrap().expect("a step");
            let wrong = differ(&right[to], &all(&mut t.wb), &[""]);
            assert!(wrong.is_empty(), "with {to} of the two steps: {} wrong\n    {}", wrong.len(), wrong.join("\n    "));
        }
    }
}

/// 0.7.0 added `Report` as `Sheet1` and renamed it then. The sheet that was deleted had that name, so the formula that
/// waited for it went along, and reads the new sheet. Undo of both steps brings all back. Redo leaves the formula
/// waiting for the one that it read.
#[test]
fn a_formula_that_went_along_with_a_new_sheet_goes_back() {
    let case = stored!("first_name", |wb| one_number(wb, "Sheet1"), Some(|wb| sheet(wb, "Report", &[])));
    let before = sound(all(&mut made(&[case.before]).wb));
    for opens in [false, true] {
        let mut t = case.open();
        assert_eq!(all(&mut t.wb)["Front!A1"], ("=Report!A1*2".to_string(), "0".to_string()));
        for redo in [false, true, false] {
            for _ in 0..case.steps() {
                if opens {
                    t.reopen();
                }
                flip(&mut t.wb, "local", None, redo).unwrap().expect("a step");
            }
            let now = all(&mut t.wb);
            if redo {
                assert_eq!(now["Front!A1"], ("=Sheet1!A1*2".to_string(), "#REF!".to_string()));
            } else {
                let wrong = differ(&before, &now, &[""]);
                assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
            }
        }
    }
}

/// The first of the two steps is undone by its number, and the second one still counts. That is refused and changes
/// nothing, or it gives what there is when only the second step is made.
#[test]
fn a_step_of_an_earlier_version_with_a_later_one_in_force() {
    let both: Vec<Stored> = COME_BACK.iter().chain(REFUSED).filter(|case| case.second.is_some()).copied().collect();
    each(&both, |case| {
        // Nothing when the second step cannot be made alone: two sheets would have one name.
        let right = {
            let mut t = made(&[case.before]);
            case.second.unwrap()(&mut t.wb).is_ok().then(|| all(&mut t.wb))
        };
        let mut t = case.open();
        all(&mut t.wb);
        let (first, was) = (first_of_two(&t.wb), fingerprint(&t.wb));
        match flip(&mut t.wb, "local", Some(first), false) {
            Ok(done) => {
                assert!(done.is_some(), "nothing was done");
                let wrong = differ(&right.expect("this is refused"), &all(&mut t.wb), &[""]);
                assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
            }
            Err(why) => {
                assert!(format!("{why:#}").contains(" cannot be undone: "), "it does not say why: {why:#}");
                assert!(fingerprint(&t.wb) == was, "something changed: {why:#}");
            }
        }
    });
}

/// Nothing in these files tells what each formula read, or what Undo brings back cannot be told from it.
const REFUSED: &[Stored] = &[
    // Both files say `Plan!A3` in both places. In the first one the cell was `A2`, and in the second one `A3`.
    stored!("shared_row_in", same_cell, ROW_IN),
    stored!("next_row_in", next_cell, ROW_IN),
    stored!("own_below", cell_below, None),
    // Both formulas say `Plan!A3` since `A1` was pasted there, and one of them read what was there before. Then text was
    // typed over the other one.
    stored!("pasted_over", read_twice, Some(|wb| put(wb, index_of(wb, "Front"), &[("A1", "typed")]))),
    // A range of `Plan` and one of `Front` itself: both say `Front` by now.
    stored!("sheet_taken", front, Some(|wb| rename(wb, "Plan", "Front"))),
    // Both formulas of `Front` say `Report`, and only one of them goes back to `Other`.
    stored!("replaced", two_numbers, Some(|wb| rename(wb, "Other", "Report"))),
    // The formula that was typed over said `Report` when that was deleted. The other sheet had this name then, so the
    // formula says `Other` once that has its own name again.
    stored!("typed_gone", without_report, Some(|wb| rename(wb, "Other", "Report"))),
];

/// 0.7.0 brought these back with other addresses, all but the first, and said nothing.
#[test]
fn what_an_earlier_version_left_open_is_refused_with_the_reason() {
    each(REFUSED, |case| {
        // How many steps are undone before one is refused, and what is said then.
        let (fine, says): (usize, &[&str]) = match case.name {
            "shared_row_in" | "next_row_in" => (1, &["“delete sheet” cannot be undone: ", "“insert rows”", "; nothing was changed"]),
            "own_below" => (0, &["“delete rows” cannot be undone: ", "by the same change", "; nothing was changed"]),
            "pasted_over" => (1, &["“cut and paste” cannot be undone: ", "pasted over Plan!A3", "by hand"]),
            "sheet_taken" => (1, &["“delete sheet” cannot be undone: ", "“Front”", "; nothing was changed"]),
            "typed_gone" => (1, &["“edit” cannot be undone: ", "“Other” or “Report”", "; nothing was changed"]),
            _ => (0, &["“rename sheet” cannot be undone: ", "“Report”", "by hand"]),
        };
        for opens in [false, true] {
            let mut t = case.open();
            let closed = all(&mut t.wb);
            for _ in 0..fine {
                flip(&mut t.wb, "local", None, false).unwrap().expect("a step to undo");
            }
            if opens {
                t.reopen();
            }
            all(&mut t.wb);
            let (was, next) = (fingerprint(&t.wb), latest(&t.wb, "local"));
            let why = flip(&mut t.wb, "local", None, false).map_or_else(|e| format!("{e:#}"), |done| format!("it is done: {done:?}"));
            assert!(says.iter().all(|part| why.contains(part)), "{why}");
            assert!(fingerprint(&t.wb) == was && latest(&t.wb, "local") == next, "something changed: {why}");
            // The way forward is still open.
            for _ in 0..fine {
                flip(&mut t.wb, "local", None, true).unwrap().expect("a step to redo");
            }
            let wrong = differ(&closed, &all(&mut t.wb), &[""]);
            assert!(wrong.is_empty(), "redone: {} wrong\n    {}", wrong.len(), wrong.join("\n    "));
        }
    });
}

/// The way out for one of these: the person renames the sheet by hand, and the deleted one comes back.
#[test]
fn a_deleted_sheet_comes_back_after_the_other_one_is_renamed_by_hand() {
    let case = REFUSED.iter().find(|case| case.name == "replaced").unwrap();
    let mut t = case.open();
    let deletion = first_of_two(&t.wb);
    let why = flip(&mut t.wb, "local", Some(deletion), false).unwrap_err();
    assert!(format!("{why:#}").starts_with("“delete sheet” cannot be undone: there is a new sheet called “Report”."), "{why:#}");
    rename(&mut t.wb, "Report", "Other").unwrap();
    flip(&mut t.wb, "local", Some(deletion), false).unwrap().unwrap();
    let now = all(&mut t.wb);
    let right = sound(all(&mut made(&[case.before]).wb));
    let wrong = differ(&right, &now, &["Report!", "Other!"]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // These went along with the sheet when it was renamed by hand, as the words say.
    assert_eq!(["A1", "A2"].map(|cell| now[&format!("Front!{cell}")].0.as_str()), ["=Other!A1*2", "=Other!A1*3"]);
}

/// Three columns of numbers on one sheet, and formulas over the Table and ranges of them on `Front`.
fn numbers(wb: &mut Workbook, name: &str, formulas: &[(&str, &str)]) -> anyhow::Result<()> {
    let cells: Vec<(String, String)> = (1..=5).flat_map(|r| [("A", 1), ("B", 10), ("C", 100)].map(|(c, by)| (format!("{c}{r}"), (r * by).to_string()))).collect();
    sheet(wb, name, &cells.iter().map(|(cell, value)| (cell.as_str(), value.as_str())).collect::<Vec<_>>())?;
    sheet(wb, "Front", formulas)
}

fn tens(wb: &mut Workbook) -> anyhow::Result<()> {
    numbers(wb, "Plan", &[("A1", "=SUM(goods[x],Plan!B2:B3)")])
}

fn whole_columns(wb: &mut Workbook) -> anyhow::Result<()> {
    numbers(wb, "Plan", &[("A1", "=SUM(goods[x],Plan!B:C)"), ("A2", "=SUM(goods[x],Plan!A:C)")])
}

fn whole_rows(wb: &mut Workbook) -> anyhow::Result<()> {
    numbers(wb, "Plan", &[("A1", "=SUM(goods[x],Plan!2:3)"), ("A2", "=SUM(goods[x],Plan!1:3)")])
}

fn fixed(wb: &mut Workbook) -> anyhow::Result<()> {
    numbers(wb, "Plan", &[("A1", "=SUM(goods[x],Plan!$B$2:$B$3)"), ("A2", "=SUM(goods[x],Plan!$B$1:$B$3)")])
}

fn two(wb: &mut Workbook) -> anyhow::Result<()> {
    numbers(wb, "Plan", &[("A1", "=SUM(goods[x],Plan!B2:B3)"), ("A2", "=SUM(goods[x],Plan!B1:B3)")])
}

fn on_plus(wb: &mut Workbook) -> anyhow::Result<()> {
    numbers(wb, "a+b", &[("A1", "=SUM(goods[x],'a+b'!B2:B3)"), ("A2", "=SUM(goods[x],'a+b'!B1:B3)")])
}

fn on_quote(wb: &mut Workbook) -> anyhow::Result<()> {
    numbers(wb, "it's", &[("A1", "=SUM(goods[x],'it''s'!B2:B3)"), ("A2", "=SUM(goods[x],'it''s'!B1:B3)")])
}

const EDGES: &[Stored] = &[
    stored!("edge_column", tens, None),
    stored!("edge_rows", tens, None),
    stored!("edge_first", tens, None),
    stored!("edge_last", tens, None),
    stored!("v060_edge_column", tens, None),
    stored!("v060_edge_rows", tens, None),
    stored!("v060_edge_first", tens, None),
    stored!("v060_edge_last", tens, None),
    // `A2` got shorter and is right. In the file of `turned` the earlier version also undid and redid the deletion.
    stored!("edge_columns", whole_columns, None),
    stored!("edge_lines", whole_rows, None),
    stored!("edge_fixed", fixed, None),
    stored!("edge_plus", on_plus, None),
    stored!("edge_quote", on_quote, None),
    stored!("edge_turned", two, None),
    stored!("v060_edge_columns", whole_columns, None),
    stored!("v060_edge_lines", whole_rows, None),
    stored!("v060_edge_fixed", fixed, None),
    stored!("v060_edge_turned", two, None),
];

/// The edge of a range was deleted with its row or column, and the formula kept its address. Undo would put that on
/// other cells. It is refused, and the words lead back to the start. What is entered after the deletion is right.
#[test]
fn a_range_that_lost_its_edge_in_an_earlier_version() {
    each(EDGES, |case| {
        let before = sound(all(&mut made(&[case.before]).wb));
        for opens in [false, true] {
            let mut t = case.open();
            let deletion = latest(&t.wb, "local");
            let closed = all(&mut t.wb);
            let was = fingerprint(&t.wb);
            let why = flip(&mut t.wb, "local", None, false).map_or_else(|e| format!("{e:#}"), |done| format!("it is done, and Front!A1 is {done:?}"));
            assert!(why.contains(" cannot be undone: the formula in Front!A1 may have read cells that it took away") && why.contains("Clear that cell"), "{why}");
            assert!(fingerprint(&t.wb) == was, "something changed: {why}");
            // A change beside it does not hide that.
            let front = index_of(&t.wb, "Front");
            put(&mut t.wb, front, &[("F9", "1")]).unwrap();
            assert!(flip(&mut t.wb, "local", Some(deletion), false).is_err(), "typed beside it: {:?}", closed.get("Front!A1"));
            // As the words say.
            put(&mut t.wb, front, &[("A1", ""), ("F9", "")]).unwrap();
            if opens {
                t.reopen();
            }
            flip(&mut t.wb, "local", Some(deletion), false).unwrap().unwrap();
            put(&mut t.wb, front, &[("A1", before["Front!A1"].0.as_str())]).unwrap();
            let wrong = differ(&before, &all(&mut t.wb), &[""]);
            assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
        }
    });
}

/// Two ranges lost an edge with row 2, and two beside them did not: one moved up, one got shorter. Only the first two
/// stand in the way.
#[test]
fn healthy_ranges_beside_one_that_lost_its_edge() {
    for case in [stored!("edge_beside", tens, None), stored!("v060_edge_beside", tens, None)] {
        let mut t = case.open();
        let (deletion, front) = (latest(&t.wb, "local"), index_of(&t.wb, "Front"));
        for cell in ["A1", "A3"] {
            let why = format!("{:#}", flip(&mut t.wb, "local", Some(deletion), false).unwrap_err());
            assert!(why.contains(&format!("the formula in Front!{cell} may have read")), "{case:?}: {why}");
            put(&mut t.wb, front, &[(cell, "")]).unwrap();
        }
        flip(&mut t.wb, "local", Some(deletion), false).unwrap_or_else(|why| panic!("{case:?}: {why:#}")).unwrap();
        let now = all(&mut t.wb);
        for (cell, text, shows) in [("A2", "=SUM(goods[x],Plan!B3:B5)", "180"), ("A4", "=SUM(goods[x],Plan!A1:A3)", "66")] {
            assert_eq!(now[&format!("Front!{cell}")], (text.to_string(), shows.to_string()), "{case:?}");
        }
    }
}

/// The cell of such a formula is moved here. It is the same formula, also while it stands somewhere else, and once it
/// is back.
#[test]
fn a_range_that_lost_its_edge_and_then_its_cell_is_moved() {
    let moves = [
        (Change("sheet_move", |wb| cut(wb, index_of(wb, "Front"), "A1", "F9")), "F9"),
        (Change("sheet_shift_cells", |wb| wb.shift_sheet_cells(index_of(wb, "Front"), area("A1"), crate::CellShift::Down).map(|_| ())), "A2"),
        (
            Change("sheet_sort", |wb| {
                let front = index_of(wb, "Front");
                put(wb, front, &[("A2", "5")])?;
                wb.with_sheets(|s| s.sort_range(front, area("A1:A2"), &[crate::SortBy { column: 0, ..Default::default() }], false))
            }),
            "A2",
        ),
        (Change("sheet_insert_rows", |wb| rows(wb, index_of(wb, "Front"), 0, 1)), "A2"),
    ];
    for case in [EDGES[0], EDGES[2], EDGES[7]] {
        for (change, to) in moves {
            for (opens, back) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut t = case.open();
                let deletion = latest(&t.wb, "local");
                change.run(&mut t.wb, "local").unwrap();
                if back {
                    flip(&mut t.wb, "local", None, false).unwrap().unwrap();
                }
                if opens {
                    t.reopen();
                }
                all(&mut t.wb);
                let (was, place) = (fingerprint(&t.wb), if back { "A1" } else { to });
                let told = format!("{case:?}, {}, back: {back}, opened again: {opens}", change.0);
                let why = match flip(&mut t.wb, "local", Some(deletion), false) {
                    Ok(_) => panic!("{told}: it is done, and {place} is {:?}", all(&mut t.wb)[&format!("Front!{place}")]),
                    Err(why) => format!("{why:#}"),
                };
                assert!(why.contains(&format!("the formula in Front!{place} may have read")), "{told}: {why}");
                assert!(fingerprint(&t.wb) == was, "{told}: something changed");
                let front = index_of(&t.wb, "Front");
                put(&mut t.wb, front, &[(place, "")]).unwrap();
                flip(&mut t.wb, "local", Some(deletion), false).unwrap_or_else(|why| panic!("{told}, cleared: {why:#}")).unwrap();
            }
        }
    }
}

/// The sheet of such a formula was deleted there too. The formula waits for that, and is no more right when the lost
/// column is back. In the order of the changes it stands again first.
#[test]
fn a_range_that_lost_its_edge_on_a_sheet_that_went_too() {
    for case in [stored!("edge_gone", tens, None), stored!("v060_edge_gone", tens, None)] {
        for opens in [false, true] {
            let mut t = case.open();
            let (sheet, column) = (latest(&t.wb, "local"), first_of_two(&t.wb));
            let closed = all(&mut t.wb);
            let mut turn = |step: u64, redo: bool| {
                if opens {
                    t.reopen();
                }
                let was = fingerprint(&t.wb);
                let done = flip(&mut t.wb, "local", Some(step), redo).map_err(|why| format!("{why:#}"));
                assert!(done.is_ok() || fingerprint(&t.wb) == was, "something changed: {done:?}");
                done.map(|_| all(&mut t.wb))
            };
            turn(column, false).unwrap();
            let why = match turn(sheet, false) {
                Ok(now) => panic!("{case:?}: it is done, and A1 is {:?}", now["Front!A1"]),
                Err(why) => why,
            };
            assert!(why.contains("“delete sheet” cannot be undone: ") && why.contains("Redo “delete columns” first"), "{case:?}: {why}");
            // As the words say.
            let wrong = differ(&closed, &turn(column, true).unwrap(), &[""]);
            assert!(wrong.is_empty(), "{case:?}: {}", wrong.join("\n    "));
            turn(sheet, false).unwrap();
            let why = turn(column, false).unwrap_err();
            assert!(why.contains("the formula in Front!A1 may have read"), "{case:?}: {why}");
        }
    }
}

/// The earlier version put the lost lines back itself while the formula was away, with its sheet or with its row. What
/// waited went along to other cells there, and is stored like that.
#[test]
fn a_range_that_lost_its_edge_and_waited_while_an_earlier_version_put_it_back() {
    let cases = [
        (stored!("edge_back_sheet", tens, None), "“delete sheet”", "“delete columns”"),
        (stored!("v060_edge_back_sheet", tens, None), "“delete sheet”", "“delete columns”"),
        (stored!("edge_back_row", tens, None), "“delete rows”", "“delete rows”"),
        (stored!("v060_edge_back_row", tens, None), "“delete rows”", "“delete rows”"),
    ];
    for (case, what, lost) in cases {
        for opens in [false, true] {
            let mut t = case.open();
            let away = latest(&t.wb, "local");
            let lines = t.wb.reader().unwrap().steps(Some("local"), 10).unwrap().redo.expect("the lines are back").step;
            let mut turn = |step: u64, redo: bool| {
                if opens {
                    t.reopen();
                }
                let was = fingerprint(&t.wb);
                let done = flip(&mut t.wb, "local", Some(step), redo).map_err(|why| format!("{why:#}"));
                assert!(done.is_ok() || fingerprint(&t.wb) == was, "something changed: {done:?}");
                done.map(|_| all(&mut t.wb))
            };
            let why = match turn(away, false) {
                Ok(now) => panic!("{case:?}: it is done, and A1 is {:?}", now["Front!A1"]),
                Err(why) => why,
            };
            assert!(why.contains(&format!("{what} cannot be undone: ")) && why.contains(&format!("Redo {lost} first")), "{case:?}: {why}");
            // As the words say. Then it stands, and is seen to be damaged.
            turn(lines, true).unwrap();
            turn(away, false).unwrap();
            let why = turn(lines, false).unwrap_err();
            assert!(why.contains("the formula in Front!A1 may have read"), "{case:?}: {why}");
        }
    }
}

/// The same with two ranges that did not lose an edge, in a file where another one did: one moved and back, one shorter
/// and back. They come back right.
#[test]
fn healthy_ranges_that_waited_while_an_earlier_version_put_lines_back() {
    for opens in [false, true] {
        let mut t = stored!("edge_back_whole", tens, None).open();
        if opens {
            t.reopen();
        }
        flip(&mut t.wb, "local", None, false).unwrap().unwrap();
        let now = all(&mut t.wb);
        for (cell, text, shows) in [("A1", "=SUM(goods[x],Plan!B3:B4)", "130"), ("A2", "=SUM(goods[x],Plan!B1:B3)", "120")] {
            assert_eq!(now[&format!("Front!{cell}")], (text.to_string(), shows.to_string()));
        }
    }
}

/// A formula that was entered after that, over the cells at the same place, goes along with them.
#[test]
fn a_range_entered_after_an_earlier_version_deleted_a_row() {
    let mut t = EDGES[2].open();
    let (deletion, front) = (latest(&t.wb, "local"), index_of(&t.wb, "Front"));
    put(&mut t.wb, front, &[("A1", "=SUM(goods[x],Plan!B2:B3)")]).unwrap();
    assert_eq!(all(&mut t.wb)["Front!A1"], ("=SUM(goods[x],Plan!B2:B3)".to_string(), "130".to_string()));
    flip(&mut t.wb, "local", Some(deletion), false).unwrap().unwrap();
    assert_eq!(all(&mut t.wb)["Front!A1"], ("=SUM(goods[x],Plan!B3:B4)".to_string(), "130".to_string()));
}
