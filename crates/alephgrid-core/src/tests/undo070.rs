//! Undo, in this version, of steps that 0.7.0 and 0.6.0 stored (#433, #450). Those versions let a formula over a
//! Table that waits for Undo go along with the cells it read, this one lets it stand. So every formula that comes back
//! reads what it read before the step, or Undo is refused, says why, and changes nothing. What is right is taken from
//! a workbook that is made here. See `tests/fixtures/undo070/README.md`.
use super::hiddenundo::{each, flip, latest, put, rows};
use super::sheetcomesback::{all, differ, index_of, sound};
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
    stored!("name", name_of_front, TO_OLD),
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
        let (before, moved) = (sound(all(&mut made(&[case.before]).wb)), all(&mut made(&[case.before, later]).wb));
        let mut wrong = Vec::new();
        'ways: for opens in ["", ", opened again each time"] {
            let mut t = case.open();
            let closed = all(&mut t.wb);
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
                wrong.extend(differ(right, &all(&mut t.wb), &[""]).iter().map(|d| format!("{when}{opens}: {d}")));
            }
            later(&mut t.wb).unwrap();
            wrong.extend(differ(&moved, &all(&mut t.wb), &[""]).iter().map(|d| format!("a number typed and a row put in after that{opens}: {d}")));
        }
        assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
    });
}

/// The first of the two steps is undone by its number, and the second one still counts. That is refused and changes
/// nothing, or it gives what there is when only the second step is made.
#[test]
fn a_step_of_an_earlier_version_with_a_later_one_in_force() {
    let both: Vec<Stored> = COME_BACK.iter().chain(REFUSED).filter(|case| case.second.is_some()).copied().collect();
    each(&both, |case| {
        let right = all(&mut made(&[case.before, case.second.unwrap()]).wb);
        let mut t = case.open();
        all(&mut t.wb);
        let (first, was) = (first_of_two(&t.wb), fingerprint(&t.wb));
        match flip(&mut t.wb, "local", Some(first), false) {
            Ok(done) => {
                assert!(done.is_some(), "nothing was done");
                let wrong = differ(&right, &all(&mut t.wb), &[""]);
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
    // A range of `Plan` and one of `Front` itself: both say `Front` by now.
    stored!("sheet_taken", front, Some(|wb| rename(wb, "Plan", "Front"))),
    // Both formulas of `Front` say `Report`, and only one of them goes back to `Other`.
    stored!("replaced", two_numbers, Some(|wb| rename(wb, "Other", "Report"))),
];

/// 0.7.0 brought these back with other addresses, all but the first, and said nothing.
#[test]
fn what_an_earlier_version_left_open_is_refused_with_the_reason() {
    each(REFUSED, |case| {
        // How many steps are undone before one is refused, and what is said then.
        let (fine, says): (usize, &[&str]) = match case.name {
            "shared_row_in" | "next_row_in" => (1, &["“delete sheet” cannot be undone: ", "“insert rows”", "; nothing was changed"]),
            "own_below" => (0, &["“delete rows” cannot be undone: ", "by the same change", "; nothing was changed"]),
            "sheet_taken" => (1, &["“delete sheet” cannot be undone: ", "“Front”", "; nothing was changed"]),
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

/// The way out of the last of these: the person renames the sheet by hand, and the deleted one comes back.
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
