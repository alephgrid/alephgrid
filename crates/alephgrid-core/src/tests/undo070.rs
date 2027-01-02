//! Undo, in this version, of steps that 0.7.0 and 0.6.0 stored (#433, #450). Those versions let a formula over a
//! Table that waits for Undo go along with the cells it read, this one lets it stand. So every formula that comes back
//! reads what it read before the step, or Undo is refused, says why, and changes nothing. What is right is taken from
//! a workbook that is made here. See `tests/fixtures/undo070/README.md`.
use super::hiddenundo::{each, flip, latest, put, rows};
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

/// Three columns of numbers, and a formula over the Table and two of them.
fn tens(wb: &mut Workbook) -> anyhow::Result<()> {
    let cells: Vec<(String, String)> = (1..=5).flat_map(|r| [("A", 1), ("B", 10), ("C", 100)].map(|(c, by)| (format!("{c}{r}"), (r * by).to_string()))).collect();
    sheet(wb, "Plan", &cells.iter().map(|(cell, value)| (cell.as_str(), value.as_str())).collect::<Vec<_>>())?;
    sheet(wb, "Front", &[("A1", "=SUM(goods[x],Plan!B2:B3)")])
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
            put(&mut t.wb, index_of(&t.wb, "Front"), &[("F9", "1")]).unwrap();
            assert!(flip(&mut t.wb, "local", Some(deletion), false).is_err(), "typed beside it: {:?}", closed.get("Front!A1"));
            // As the words say.
            let front = index_of(&t.wb, "Front");
            put(&mut t.wb, front, &[("A1", ""), ("F9", "")]).unwrap();
            if opens {
                t.reopen();
            }
            flip(&mut t.wb, "local", Some(deletion), false).unwrap().unwrap();
            put(&mut t.wb, front, &[("A1", "=SUM(goods[x],Plan!B2:B3)")]).unwrap();
            let wrong = differ(&before, &all(&mut t.wb), &[""]);
            assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
        }
    });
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
