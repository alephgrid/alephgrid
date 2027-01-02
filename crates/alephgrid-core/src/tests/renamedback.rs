//! Undo of a sheet's name that formulas said before the sheet had it (#433): a deleted sheet was called that, and
//! its formulas wait for it. Each formula and name says after Undo what it said before the rename, and never the
//! other sheet. Most tests go through a chain of changes, back to its start, forward and back again, and compare what
//! the workbook holds at each place with what it held there the first time.
use super::hiddenundo::{cut, each, flip, latest, put, rows, Change, Made};
use super::keptformulas::{as_earlier, log_as, logged};
use super::sheetcomesback::{all, differ, index_of, small, sound, Places};
use super::*;

/// `Report` and `Other` hold numbers. `Front` reads both: cells, a range, names, and `Other` also with a Table. `Third`
/// reads `Front`, and both of them in one span.
fn book() -> TempWb {
    static BOOK: Made = Made::by(make_book);
    BOOK.copy()
}

fn make_book() -> TempWb {
    let mut t = TempWb::new();
    let wb = &mut t.wb;
    small(wb, "goods");
    wb.with_sheets(|s| ["Report", "Other", "Front", "Third"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    let front = index_of(wb, "Front");
    wb.with_sheets(|s| {
        s.define_name("factor", None, "=Report!$A$1")?;
        s.define_name("part", Some(front), "=Other!$A$1")
    }).unwrap();
    for (sheet, cells) in [
        ("Report", &[("A1", "7"), ("A2", "8"), ("B1", "=A1+1")][..]),
        ("Other", &[("A1", "500"), ("A2", "600"), ("B1", "=Report!A1+A1")]),
        ("Front", &[
            ("A1", "=Report!A1*2"), ("A2", "=Other!A1*3"), ("A3", "=Report!A1+Other!A1"), ("A4", "=SUM(Report!A1:A2)"),
            // One formula in two cells.
            ("B1", "=Report!A1+1"), ("B2", "=Report!A2+1"),
            ("C1", "=factor*10"), ("C2", "=part*10"),
            ("D1", "=SUM(goods[n],Other!A1:A2)"), ("D2", "=SUM(goods[n])*Other!A1"),
        ]),
        ("Third", &[("A1", "=Front!A1*2"), ("A2", "=SUM(Report:Other!A1)")]),
    ] {
        put(wb, index_of(wb, sheet), cells).unwrap();
    }
    t
}

/// All that the workbook holds, and the order of its sheets.
fn here(wb: &mut Workbook) -> Places {
    let mut out = all(wb);
    let tabs: Vec<String> = wb.sheets().list().into_iter().map(|s| s.name).collect();
    out.insert("the tabs".into(), (tabs.join(", "), String::new()));
    out
}

fn rename(wb: &mut Workbook, from: &str, to: &str) -> anyhow::Result<()> {
    let index = index_of(wb, from);
    wb.with_sheets(|s| s.rename(index, to))
}

fn type_in(wb: &mut Workbook, sheet: &str, cells: &[(&str, &str)]) -> anyhow::Result<()> {
    put(wb, index_of(wb, sheet), cells)
}

const REPORT_OUT: Change = Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "Report")));
const FRONT_OUT: Change = Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "Front")));
const OTHER_TO_REPORT: Change = Change("sheet_rename", |wb| rename(wb, "Other", "Report"));
const OTHER_TO_FRONT: Change = Change("sheet_rename", |wb| rename(wb, "Other", "Front"));
const OTHER_TO_AWAY: Change = Change("sheet_rename", |wb| rename(wb, "Other", "Away"));
const REPORT_TO_OTHER: Change = Change("sheet_rename", |wb| rename(wb, "Report", "Other"));
const NEW_SHEET: Change = Change("sheet_create", |wb| wb.with_sheets(|s| s.create("Sheet")).map(|_| ()));
const NEW_REPORT: Change = Change("sheet_create", |wb| wb.with_sheets(|s| s.create("Report")).map(|_| ()));
/// Its formulas are over a Table from then on, those that waited for the sheet too. No step says so.
const TABLE_TO_REPORT: Change = Change("", |wb| wb.rename_table_and_sheet("goods", "Report").map(|_| ()));
/// A row above all others on the sheet that is called that now.
const ROW_IN_REPORT: Change = Change("sheet_insert_rows", |wb| rows(wb, index_of(wb, "Report"), 0, 1));
/// No formula reads several sheets at once any more. Deleting one of these sheets writes such a formula anew, and then
/// Undo is refused more often.
const SPAN_OUT: Change = Change("sheet_set", |wb| type_in(wb, "Third", &[("A2", "typed")]));
/// Nothing with a Table reads `Other` any more, so it can be deleted as well.
const TABLES_OUT: Change = Change("sheet_set", |wb| type_in(wb, "Front", &[("D1", "typed"), ("D2", "typed")]));

/// Ana makes the changes one after the other, goes back to the start with Undo, forward with Redo, and back once more:
/// in one go, and with the workbook opened again before each of these. Tells what is not as it was there before.
fn walk(way: &str, book: fn() -> TempWb, changes: &[Change]) -> Vec<String> {
    let mut wrong = Vec::new();
    'ways: for opens in ["", ", opened again each time"] {
        let mut t = book();
        let mut seen = vec![sound(here(&mut t.wb))];
        for change in changes {
            change.run(&mut t.wb, "ana").unwrap_or_else(|e| panic!("{way}: change {} was refused: {e:#}", seen.len()));
            seen.push(here(&mut t.wb));
        }
        let mut place = changes.len();
        for redo in [false, true, false] {
            for _ in changes {
                if !opens.is_empty() {
                    t.reopen();
                }
                let to = if redo { place + 1 } else { place - 1 };
                let done = flip(&mut t.wb, "ana", None, redo);
                if !matches!(done, Ok(Some(_))) {
                    wrong.push(format!("{way}{opens}, from {place} to {to}: {done:?}"));
                    continue 'ways;
                }
                wrong.extend(differ(&seen[to], &here(&mut t.wb), &[""]).iter().map(|d| format!("{way}{opens}, from {place} to {to}: {d}")));
                place = to;
            }
        }
    }
    wrong
}

#[derive(Clone, Copy)]
struct Chain {
    name: &'static str,
    changes: &'static [Change],
}

impl std::fmt::Debug for Chain {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

fn walk_each(chains: &[Chain]) {
    each(chains, |chain| {
        let wrong = walk("", book, chain.changes);
        assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
    });
}

const NAME_GIVEN: &[Chain] = &[
    Chain { name: "another sheet gets the name", changes: &[REPORT_OUT, OTHER_TO_REPORT] },
    Chain { name: "through a third name", changes: &[REPORT_OUT, OTHER_TO_AWAY, Change("sheet_rename", |wb| rename(wb, "Away", "Report"))] },
    Chain {
        name: "a new sheet gets it",
        changes: &[
            REPORT_OUT,
            NEW_SHEET,
            Change("sheet_set", |wb| type_in(wb, "Sheet", &[("A1", "40"), ("B1", "=Report!A2")])),
            Change("sheet_rename", |wb| rename(wb, "Sheet", "Report")),
        ],
    },
    Chain { name: "a new sheet has it from the start", changes: &[REPORT_OUT, NEW_REPORT, Change("sheet_set", |wb| type_in(wb, "Report", &[("A1", "40")]))] },
    Chain { name: "in small letters", changes: &[REPORT_OUT, Change("sheet_rename", |wb| rename(wb, "Other", "report"))] },
    Chain { name: "the sheet of a Table gets it", changes: &[REPORT_OUT, TABLE_TO_REPORT] },
    Chain { name: "the sheet of a Table gets it, and its rows move", changes: &[REPORT_OUT, TABLE_TO_REPORT, ROW_IN_REPORT] },
    Chain {
        name: "all in one change",
        changes: &[Change("tidy", |wb| {
            wb.delete_sheet(index_of(wb, "Report"))?;
            rename(wb, "Other", "Report")?;
            type_in(wb, "Front", &[("A6", "=Report!A2*5")])
        })],
    },
    Chain {
        name: "added and renamed in one change",
        changes: &[REPORT_OUT, Change("tidy", |wb| {
            wb.with_sheets(|s| s.create("Sheet"))?;
            type_in(wb, "Sheet", &[("A1", "40")])?;
            rename(wb, "Sheet", "Report")
        })],
    },
];

/// A sheet is deleted, and another one gets its name: one that was there, a new one, or one that had a third name for a
/// time.
#[test]
fn a_name_that_formulas_wait_for_is_given_and_taken_back() {
    walk_each(NAME_GIVEN);
}

const NAME_OF_THE_READER: &[Chain] = &[
    Chain { name: "at once", changes: &[FRONT_OUT, OTHER_TO_FRONT] },
    Chain { name: "through a third name", changes: &[FRONT_OUT, OTHER_TO_AWAY, Change("sheet_rename", |wb| rename(wb, "Away", "Front"))] },
    Chain { name: "and its old one back", changes: &[FRONT_OUT, OTHER_TO_FRONT, Change("sheet_rename", |wb| rename(wb, "Front", "Other"))] },
];

/// The deleted sheet is the one with the formulas, and the sheet that they read gets its name.
#[test]
fn a_sheet_that_a_deleted_one_reads_gets_its_name() {
    walk_each(NAME_OF_THE_READER);
}

const TAKEN_AWAY_FIRST: &[Chain] = &[
    // Not the first row: `Third` reads that one without a Table, and such a formula does not come back yet (#455).
    Chain { name: "a row deleted", changes: &[Change("sheet_delete_rows", |wb| rows(wb, index_of(wb, "Front"), 1, -1)), REPORT_OUT, OTHER_TO_REPORT] },
    Chain {
        name: "cells typed over",
        changes: &[Change("sheet_set", |wb| type_in(wb, "Front", &[("A1", "1"), ("B1", "2"), ("B2", "3"), ("C1", "4")])), REPORT_OUT, OTHER_TO_REPORT],
    },
    Chain {
        name: "formulas over a Table typed over",
        changes: &[
            Change("sheet_set", |wb| type_in(wb, "Front", &[("E1", "=SUM(goods[n],Report!A1:A2)"), ("E2", "=SUM(goods[n])*Report!A1"), ("E3", "=SUM(goods[n],Report!A1,Other!A1)")])),
            Change("sheet_set", |wb| type_in(wb, "Front", &[("E1", "1"), ("E2", "2"), ("E3", "3")])),
            REPORT_OUT,
            OTHER_TO_REPORT,
        ],
    },
    Chain {
        name: "cells typed over while they wait",
        changes: &[REPORT_OUT, Change("sheet_set", |wb| type_in(wb, "Front", &[("A1", "1"), ("A3", "2"), ("B1", "3"), ("C1", "4")])), OTHER_TO_REPORT],
    },
    Chain {
        name: "a calculated column deleted",
        changes: &[
            Change("", |wb| wb.add_formula_column_as("goods", "x", "=[@n]*Report!$A$1+Other!$A$1", FormulaLanguage::Sheet)),
            Change("", |wb| wb.drop_column("goods", "x")),
            REPORT_OUT,
            OTHER_TO_REPORT,
        ],
    },
];

/// Formulas that no cell holds when the sheet gets the name.
#[test]
fn formulas_taken_away_before_the_rename_come_back_as_they_were() {
    walk_each(TAKEN_AWAY_FIRST);
}

const MORE_CHANGES: &[Chain] = &[
    Chain {
        name: "formulas typed while nothing has the name",
        changes: &[REPORT_OUT, Change("sheet_set", |wb| type_in(wb, "Third", &[("B1", "=Report!A1*9"), ("B2", "=Other!A1*9")])), OTHER_TO_REPORT],
    },
    Chain {
        name: "formulas typed while the other sheet has it, and more renames",
        changes: &[
            REPORT_OUT,
            OTHER_TO_REPORT,
            Change("sheet_set", |wb| type_in(wb, "Front", &[("A6", "=Report!A2*5"), ("A1", "typed"), ("B3", "=Report!A3+1")])),
            Change("sheet_rename", |wb| rename(wb, "Front", "Start")),
            Change("sheet_rename", |wb| rename(wb, "Third", "Fourth")),
        ],
    },
    Chain { name: "the name given back by hand", changes: &[REPORT_OUT, OTHER_TO_REPORT, REPORT_TO_OTHER] },
    Chain {
        name: "rows put in on both sheets",
        changes: &[
            // These two say the same once the sheet has the name, and go along with its cells.
            Change("sheet_set", |wb| type_in(wb, "Front", &[("F1", "=Report!$A$1*4"), ("F2", "=Other!$A$1*4")])),
            REPORT_OUT,
            OTHER_TO_REPORT,
            Change("sheet_insert_rows", |wb| rows(wb, index_of(wb, "Report"), 0, 1)),
            Change("sheet_insert_rows", |wb| rows(wb, index_of(wb, "Front"), 0, 1)),
        ],
    },
    Chain {
        name: "two sheets deleted, both called that",
        changes: &[TABLES_OUT, REPORT_OUT, OTHER_TO_REPORT, REPORT_OUT, Change("sheet_rename", |wb| rename(wb, "Third", "Report"))],
    },
    Chain {
        name: "two sheets change names",
        changes: &[Change("sheet_rename", |wb| rename(wb, "Report", "Between")), OTHER_TO_REPORT, Change("sheet_rename", |wb| rename(wb, "Between", "Other"))],
    },
];

/// More happens before the sheet gets the name, and after it.
#[test]
fn other_changes_before_and_after_the_rename() {
    walk_each(MORE_CHANGES);
}

// ---- Two people ----

/// Ben makes this change while `Other` is called `Report`, and Ana undoes the rename then.
#[derive(Clone, Copy)]
struct Between {
    name: &'static str,
    ben: Change,
    /// His change has nothing to do with what waited, so her Undo goes through.
    apart: bool,
    /// What these cells say when it does.
    right: &'static [(&'static str, &'static str)],
}

impl std::fmt::Debug for Between {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

const BETWEEN: &[Between] = &[
    Between {
        name: "a formula that says the new name",
        ben: Change("sheet_set", |wb| type_in(wb, "Third", &[("B1", "=Report!A2*5")])),
        apart: true,
        right: &[("Third!B1", "=Other!A2*5"), ("Front!A1", "=Report!A1*2"), ("Front!A2", "=Other!A1*3"), ("Front!B2", "=Report!A2+1")],
    },
    Between {
        // The engine keeps it as the same formula as the two above it.
        name: "the same formula as one that waited",
        ben: Change("sheet_set", |wb| type_in(wb, "Front", &[("B3", "=Report!A3+1")])),
        apart: true,
        right: &[("Front!B3", "=Other!A3+1"), ("Front!B1", "=Report!A1+1"), ("Front!B2", "=Report!A2+1")],
    },
    Between {
        name: "a formula that waited is typed over",
        ben: Change("sheet_set", |wb| type_in(wb, "Front", &[("B1", "5")])),
        apart: false,
        right: &[("Front!B1", "5"), ("Front!B2", "=Report!A2+1"), ("Front!A1", "=Report!A1*2")],
    },
    Between {
        name: "a row above the formulas",
        ben: Change("sheet_insert_rows", |wb| rows(wb, index_of(wb, "Front"), 0, 1)),
        apart: false,
        right: &[("Front!A2", "=Report!A1*2"), ("Front!A3", "=Other!A1*3"), ("Front!A4", "=Report!A1+Other!A1"), ("Front!B2", "=Report!A1+1"), ("Front!B3", "=Report!A2+1")],
    },
    Between {
        // What waited reads the sheet as well, and went along with its cells.
        name: "a row above the cells that they read",
        ben: ROW_IN_REPORT,
        apart: false,
        right: &[("Front!A1", "=Report!A1*2"), ("Front!A2", "=Other!A2*3"), ("Front!A3", "=Report!A1+Other!A2"), ("Front!B2", "=Report!A2+1")],
    },
    Between {
        name: "a formula that waited is moved",
        ben: Change("sheet_move", |wb| cut(wb, index_of(wb, "Front"), "A1", "F9")),
        apart: false,
        right: &[("Front!F9", "=Report!A1*2"), ("Front!B1", "=Report!A1+1")],
    },
    Between {
        name: "the sheet with the formulas is deleted",
        ben: FRONT_OUT,
        apart: false,
        right: &[],
    },
    Between {
        name: "the sheet with the formulas gets another name",
        ben: Change("sheet_rename", |wb| rename(wb, "Front", "Start")),
        apart: true,
        right: &[("Start!A1", "=Report!A1*2"), ("Start!A2", "=Other!A1*3"), ("Start!A3", "=Report!A1+Other!A1"), ("Third!A1", "=Start!A1*2")],
    },
    Between {
        name: "a name is given another cell",
        ben: Change("sheet_update_name", |wb| wb.with_sheets(|s| s.update_name("factor", None, "factor", None, "=Report!$A$2"))),
        apart: false,
        right: &[("the name factor", "=Other!$A$2"), ("Front!A1", "=Report!A1*2")],
    },
    Between {
        name: "a sheet gets the name that is free",
        ben: Change("sheet_rename", |wb| rename(wb, "Third", "Other")),
        apart: false,
        right: &[],
    },
];

/// Undo or Redo of `who`. Refused, it says why and leaves all as it was.
fn turn(t: &mut TempWb, who: &str, redo: bool) -> Result<(), String> {
    let was = fingerprint(&t.wb);
    match flip(&mut t.wb, who, None, redo) {
        Ok(done) => {
            assert!(done.is_some(), "{who} has nothing to undo or redo");
            Ok(())
        }
        Err(why) => {
            let why = format!("{why:#}");
            assert!(why.contains(if redo { " cannot be redone: " } else { " cannot be undone: " }), "{why}");
            assert!(fingerprint(&t.wb) == was, "something changed: {why}");
            Err(why)
        }
    }
}

#[track_caller]
fn same_as(right: &Places, t: &mut TempWb, when: &str) {
    let wrong = differ(right, &here(&mut t.wb), &[""]);
    assert!(wrong.is_empty(), "{when}: {} wrong\n    {}", wrong.len(), wrong.join("\n    "));
}

/// Ana's Undo of the rename gives every formula the sheet that it meant, or it is refused and changes nothing. What went
/// through can be taken back at once. And when Ben undoes his change first, all comes back as it was.
#[test]
fn somebody_else_changes_something_while_the_sheet_has_the_name() {
    each(BETWEEN, |case| {
        for (opens, span) in [(false, true), (true, true), (false, false)] {
            let made = || {
                let mut t = book();
                if !span {
                    SPAN_OUT.run(&mut t.wb, "ana").unwrap();
                }
                let start = sound(here(&mut t.wb));
                REPORT_OUT.run(&mut t.wb, "ana").unwrap();
                OTHER_TO_REPORT.run(&mut t.wb, "ana").unwrap();
                case.ben.run(&mut t.wb, "ben").unwrap();
                if opens {
                    t.reopen();
                }
                let changed = here(&mut t.wb);
                (t, start, changed)
            };
            // In the order of the changes, back and forward.
            let (mut t, start, changed) = made();
            for (redo, people, right) in [(false, ["ben", "ana", "ana"], &start), (true, ["ana", "ana", "ben"], &changed)] {
                for who in people {
                    turn(&mut t, who, redo).unwrap_or_else(|why| panic!("{who} is refused in the order of the changes: {why}"));
                }
                same_as(right, &mut t, if redo { "all redone" } else { "all undone" });
            }

            // Ana first.
            let (mut t, start, changed) = made();
            if let Err(why) = turn(&mut t, "ana", false) {
                assert!(!case.apart, "{why}");
                continue;
            }
            let once = here(&mut t.wb);
            let wrong: Vec<String> = case.right.iter().filter(|(place, text)| once.get(*place).is_none_or(|held| held.0 != *text)).map(|(place, text)| format!("{place} says {:?}, and not {text}", once.get(*place))).collect();
            assert!(wrong.is_empty(), "{}", wrong.join("\n    "));
            for (redo, right) in [(true, &changed), (false, &once)] {
                turn(&mut t, "ana", redo).unwrap_or_else(|why| panic!("what went through is not taken back: {why}"));
                same_as(right, &mut t, if redo { "redone at once" } else { "undone again" });
            }
            // The rest of it too, as far as it goes. What Ben typed can name the wrong sheet by now: then his Redo is refused.
            let mut done = vec!["ana"];
            done.extend(["ana", "ben"].into_iter().filter(|who| turn(&mut t, who, false).is_ok()));
            if done.len() == 3 {
                same_as(&start, &mut t, "all undone, his change last");
            }
            let again = done.iter().rev().filter(|who| turn(&mut t, who, true).is_ok()).count();
            if again == 3 {
                same_as(&changed, &mut t, "all redone, his change first");
            }
        }
    });
}

/// Ana deletes `Report`. Another sheet has the name for a time, and is gone too when she takes that back. What read
/// `Report` reads the same cells of it again, and what read the other sheet does not read it now. Or Undo is refused.
#[test]
fn a_sheet_comes_back_after_another_one_had_its_name() {
    const BEN: &[Chain] = &[
        Chain { name: "another sheet", changes: &[OTHER_TO_REPORT, REPORT_OUT] },
        Chain { name: "another sheet, and a row put in there", changes: &[OTHER_TO_REPORT, ROW_IN_REPORT, REPORT_OUT] },
        Chain { name: "a new sheet, and a row put in there", changes: &[NEW_REPORT, ROW_IN_REPORT, REPORT_OUT] },
        // Nothing went along, so this has to go through.
        Chain { name: "a new sheet", changes: &[NEW_REPORT, REPORT_OUT] },
    ];
    each(BEN, |case| {
        for (opens, span) in [(false, false), (true, false), (false, true)] {
            let mut t = book();
            TABLES_OUT.run(&mut t.wb, "ana").unwrap();
            if !span {
                SPAN_OUT.run(&mut t.wb, "ana").unwrap();
            }
            let start = sound(here(&mut t.wb));
            REPORT_OUT.run(&mut t.wb, "ana").unwrap();
            for change in case.changes {
                change.run(&mut t.wb, "ben").unwrap();
            }
            if opens {
                t.reopen();
            }
            let done = turn(&mut t, "ana", false);
            if case.name == "a new sheet" {
                done.unwrap();
                same_as(&start, &mut t, "nothing went along");
                continue;
            }
            if done.is_ok() {
                let now = here(&mut t.wb);
                let gone = !now.contains_key("Other!A1");
                let wrong: Vec<String> = start
                    .iter()
                    .filter(|(place, (text, _))| place.starts_with("Front!") && text.contains('!'))
                    .filter(|(place, was)| if gone && was.0.contains("Other") { now[*place].1 != "#REF!" } else { now[*place] != **was })
                    .map(|(place, was)| format!("{place}: {} that shows {}, and it was {}", now[place].0, now[place].1, was.0))
                    .collect();
                assert!(wrong.is_empty(), "{} wrong\n    {}", wrong.len(), wrong.join("\n    "));
                continue;
            }
            // Ben takes his changes back, and then it goes.
            for who in case.changes.iter().map(|_| "ben").chain(["ana"]) {
                turn(&mut t, who, false).unwrap_or_else(|why| panic!("{who}: {why}"));
            }
            same_as(&start, &mut t, "all undone");
        }
    });
}

/// The deleted sheet is back, and another one is to get its name back that it had meanwhile. The words say to redo the
/// deletion. Whoever does that can undo both names then, and the deletion.
#[test]
fn a_sheet_is_back_while_another_one_wants_its_name_again() {
    for opens in [false, true] {
        let mut t = book();
        SPAN_OUT.run(&mut t.wb, "ana").unwrap();
        let start = sound(here(&mut t.wb));
        REPORT_OUT.run(&mut t.wb, "ana").unwrap();
        let deletion = latest(&t.wb, "ana");
        OTHER_TO_REPORT.run(&mut t.wb, "ana").unwrap();
        let first = latest(&t.wb, "ana");
        Change("sheet_rename", |wb| rename(wb, "Report", "Away")).run(&mut t.wb, "ana").unwrap();
        let second = latest(&t.wb, "ana");
        flip(&mut t.wb, "ana", Some(deletion), false).unwrap().unwrap();
        let was = fingerprint(&t.wb);
        let why = format!("{:#}", flip(&mut t.wb, "ana", Some(second), false).unwrap_err());
        assert!(why.starts_with("“rename sheet” cannot be undone: there is a sheet called “Report” again. Redo “delete sheet” first."), "{why}");
        assert!(fingerprint(&t.wb) == was, "something changed");
        for (step, redo) in [(deletion, true), (second, false), (first, false), (deletion, false)] {
            if opens {
                t.reopen();
            }
            flip(&mut t.wb, "ana", Some(step), redo).unwrap().unwrap();
        }
        same_as(&start, &mut t, "all undone");
    }
}

/// Ben adds a sheet with the name of the deleted one, a formula is entered that reads it, and he deletes it too. The
/// formula would read the first sheet when that comes back.
#[test]
fn a_formula_entered_for_another_sheet_of_that_name() {
    let entered = [
        ("a formula", Change("sheet_set", |wb| type_in(wb, "Front", &[("E1", "=Report!A1*100")]))),
        ("a name", Change("sheet_define_name", |wb| wb.with_sheets(|s| s.define_name("first", None, "=Report!$A$1")))),
    ];
    for (what, change) in entered {
        for opens in [false, true] {
            let mut t = book();
            TABLES_OUT.run(&mut t.wb, "ana").unwrap();
            SPAN_OUT.run(&mut t.wb, "ana").unwrap();
            let start = sound(here(&mut t.wb));
            REPORT_OUT.run(&mut t.wb, "ana").unwrap();
            NEW_REPORT.run(&mut t.wb, "ben").unwrap();
            change.run(&mut t.wb, "ben").unwrap();
            REPORT_OUT.run(&mut t.wb, "ben").unwrap();
            if opens {
                t.reopen();
            }
            let why = turn(&mut t, "ana", false).unwrap_err();
            assert!(why.contains("formulas that read “Report” were written since (“") && why.contains("”), when another sheet was called that"), "{what}: {why}");
            for who in ["ben", "ben", "ben", "ana"] {
                turn(&mut t, who, false).unwrap_or_else(|why| panic!("{what}: {who}: {why}"));
            }
            same_as(&start, &mut t, "all undone");
        }
    }
}

/// An earlier version gave the sheet of a Table the name of a deleted one. What waited for that reads the Table since
/// then, and its step says nothing about it.
#[test]
fn an_earlier_version_gave_the_sheet_of_a_table_the_name() {
    let mut t = TempWb::new();
    small(&mut t.wb, "goods");
    t.wb.with_sheets(|s| ["Report", "Front"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    type_in(&mut t.wb, "Report", &[("A1", "7")]).unwrap();
    type_in(&mut t.wb, "Front", &[("A1", "=Report!A1*2")]).unwrap();
    REPORT_OUT.run(&mut t.wb, "ana").unwrap();
    TABLE_TO_REPORT.run(&mut t.wb, "ana").unwrap();
    let step = latest(&t.wb, "ana");
    log_as(&t.wb, step, &as_earlier(&logged(&t.wb, step)));
    let why = turn(&mut t, "ana", false).unwrap_err();
    assert!(why.contains("there was another sheet called “Report” before"), "{why}");
}

/// Two sheets were called `Calc`, one after the other, while a formula waited that had read the first one. It says
/// `Calc` by now, and nothing tells which of the two it means. Once their own names are back, it comes back too.
#[test]
fn a_formula_waits_while_two_sheets_have_one_name_after_the_other() {
    let ben = [
        Change("sheet_rename", |wb| rename(wb, "Report", "Calc")),
        Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "Calc"))),
        Change("sheet_rename", |wb| rename(wb, "Other", "Calc")),
    ];
    for opens in [false, true] {
        let mut t = book();
        let start = sound(here(&mut t.wb));
        Change("sheet_set", |wb| type_in(wb, "Front", &[("A1", "typed"), ("A4", "typed")])).run(&mut t.wb, "ana").unwrap();
        for change in &ben {
            change.run(&mut t.wb, "ben").unwrap();
        }
        if opens {
            t.reopen();
        }
        let why = turn(&mut t, "ana", false).unwrap_err();
        assert!(why.contains("“Report” or “Other”"), "{why}");
        for who in ["ben", "ben", "ben", "ana"] {
            turn(&mut t, who, false).unwrap_or_else(|why| panic!("{who}: {why}"));
        }
        same_as(&start, &mut t, "all undone");
    }
}

/// Only names of `Calc` read `Report` and `Other`. While `Calc` is deleted, these two change names. Undo of the deletion
/// gives each name of `Calc` the sheet that it read, as that is called now.
#[test]
fn names_of_a_deleted_sheet_say_what_the_sheets_are_called_now() {
    fn with_names() -> TempWb {
        let mut t = book();
        let wb = &mut t.wb;
        let calc = wb.with_sheets(|s| s.create("Calc")).unwrap().index;
        wb.with_sheets(|s| {
            s.define_name("one", Some(calc), "=Report!$A$1")?;
            s.define_name("two", Some(calc), "=Other!$A$1:$A$2")
        }).unwrap();
        put(wb, calc, &[("A1", "=one+SUM(two)*10")]).unwrap();
        t
    }
    const SWAPPED: [Change; 3] = [
        Change("sheet_rename", |wb| rename(wb, "Report", "Between")),
        Change("sheet_rename", |wb| rename(wb, "Other", "Report")),
        Change("sheet_rename", |wb| rename(wb, "Between", "Other")),
    ];
    let mut right = with_names();
    let start = sound(here(&mut right.wb));
    for change in &SWAPPED {
        change.run(&mut right.wb, "ben").unwrap();
    }
    let right = sound(here(&mut right.wb));
    assert_eq!(["one", "two"].map(|name| right[&format!("the name {name}")].0.as_str()), ["=Other!$A$1", "=Report!$A$1:$A$2"]);
    for opens in [false, true] {
        let mut t = with_names();
        Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "Calc"))).run(&mut t.wb, "ana").unwrap();
        for change in &SWAPPED {
            change.run(&mut t.wb, "ben").unwrap();
        }
        for redo in [false, true, false] {
            if opens {
                t.reopen();
            }
            turn(&mut t, "ana", redo).unwrap();
            if !redo {
                same_as(&right, &mut t, "the sheet is back");
            }
        }
        for who in ["ben", "ben", "ben"] {
            turn(&mut t, who, false).unwrap();
        }
        same_as(&start, &mut t, "and so are the names");
    }
}

/// Ben writes a formula that says `Other` while no sheet is called that. It reads the sheet as soon as Undo gives it
/// that name again, and Redo leaves the formula as he wrote it.
#[test]
fn a_formula_that_waits_for_the_old_name_outlives_redo() {
    let mut t = book();
    REPORT_OUT.run(&mut t.wb, "ana").unwrap();
    OTHER_TO_REPORT.run(&mut t.wb, "ana").unwrap();
    Change("sheet_set", |wb| type_in(wb, "Third", &[("B1", "=Other!A2+1")])).run(&mut t.wb, "ben").unwrap();
    let renamed = here(&mut t.wb);
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    let back = here(&mut t.wb);
    assert_eq!(back["Third!B1"], ("=Other!A2+1".to_string(), "601".to_string()));
    let mut wrong = Vec::new();
    for (redo, right) in [(true, &renamed), (false, &back)] {
        t.reopen();
        flip(&mut t.wb, "ana", None, redo).unwrap().unwrap();
        wrong.extend(differ(right, &here(&mut t.wb), &[""]).iter().map(|d| format!("{}: {d}", if redo { "redone" } else { "undone" })));
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// Undo of the deletion is refused while another sheet has the name. Whoever does what the words say gets the sheet
/// back, and every formula reads what it read before.
#[test]
fn the_words_about_a_taken_name_lead_back_to_the_start() {
    let ways: &[(&str, &[Change], &str)] = &[
        ("a sheet that was there", &[OTHER_TO_REPORT], "rename sheet"),
        ("a new sheet, renamed", &[NEW_SHEET, Change("sheet_rename", |wb| rename(wb, "Sheet", "Report"))], "rename sheet"),
        ("a new sheet with that name", &[NEW_REPORT], "add sheet"),
        ("renamed, and something typed since", &[OTHER_TO_REPORT, Change("sheet_set", |wb| type_in(wb, "Report", &[("A9", "1")]))], "rename sheet"),
    ];
    let mut wrong = Vec::new();
    for (way, taken, label) in ways {
        let mut t = book();
        let start = sound(here(&mut t.wb));
        REPORT_OUT.run(&mut t.wb, "ana").unwrap();
        for change in *taken {
            change.run(&mut t.wb, "ben").unwrap();
        }
        here(&mut t.wb);
        let was = fingerprint(&t.wb);
        let why = flip(&mut t.wb, "ana", None, false).map_or_else(|e| format!("{e:#}"), |done| format!("it is done: {done:?}"));
        assert!(fingerprint(&t.wb) == was, "{way}: something changed: {why}");
        let words = format!("“delete sheet” cannot be undone: there is a new sheet called “Report”. Undo “{label}” first.");
        if !why.starts_with(&words) {
            wrong.push(format!("{way}: {why}"));
        }
        // By its number, as in the list of changes. What was typed since is undone first.
        for _ in *taken {
            let step = latest(&t.wb, "ben");
            flip(&mut t.wb, "ana", Some(step), false).unwrap().unwrap();
        }
        match flip(&mut t.wb, "ana", None, false) {
            Ok(Some(_)) => wrong.extend(differ(&start, &here(&mut t.wb), &[""]).iter().map(|d| format!("{way}: {d}"))),
            not => wrong.push(format!("{way}: the sheet does not come back: {not:?}")),
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

// ---- Copies of a sheet ----

fn copy(wb: &mut Workbook, sheet: &str) -> anyhow::Result<()> {
    let from = index_of(wb, sheet);
    let copy = wb.with_sheets(|s| s.duplicate(from))?.index;
    wb.copy_sheet_things(from, copy)
}

const COPY_REPORT: Change = Change("sheet_duplicate", |wb| copy(wb, "Report"));
const READS_THE_COPY: Change = Change("sheet_set", |wb| type_in(wb, "Third", &[("B1", "='Report (1)'!A1*3"), ("B2", "=SUM(goods[n],'Report (1)'!A1:A2)"), ("B3", "=SUM(goods[n])*'Report (1)'!A2")]));

const COPIES: &[Chain] = &[
    Chain { name: "formulas that read it", changes: &[COPY_REPORT, READS_THE_COPY] },
    Chain {
        name: "another name for it, and another copy",
        changes: &[COPY_REPORT, READS_THE_COPY, Change("sheet_rename", |wb| rename(wb, "Report (1)", "Second")), COPY_REPORT, Change("sheet_set", |wb| type_in(wb, "Third", &[("C1", "='Report (1)'!A1+Second!A1")]))],
    },
    Chain {
        name: "a copy of the copy",
        changes: &[COPY_REPORT, READS_THE_COPY, COPY_REPORT, Change("", |wb| copy(wb, "Report (1)")), Change("sheet_set", |wb| type_in(wb, "Third", &[("C1", "='Report (2)'!A1+'Report (1) (1)'!A1")]))],
    },
    Chain {
        name: "a copy deleted, and a new one with its name",
        changes: &[
            COPY_REPORT,
            Change("sheet_set", |wb| type_in(wb, "Third", &[("B1", "='Report (1)'!A1*3")])),
            Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "Report (1)"))),
            Change("sheet_duplicate", |wb| copy(wb, "Other")),
            Change("sheet_rename", |wb| rename(wb, "Other (1)", "Report (1)")),
        ],
    },
];

/// Redo of the copy gives it the same name again, so what reads it can be redone as well.
#[test]
fn a_copied_sheet_and_the_formulas_that_read_it() {
    walk_each(COPIES);
}

/// Ben undoes his copy. Before he makes it again, another sheet has its name, so the copy gets the next one. The
/// formula that he typed for the copy is not brought back: it would read the other sheet.
#[test]
fn a_copy_that_gets_another_name_when_it_is_redone() {
    let mut t = book();
    Change("sheet_duplicate", |wb| copy(wb, "Other")).run(&mut t.wb, "ana").unwrap();
    Change("sheet_rename", |wb| rename(wb, "Other (1)", "Report (1)")).run(&mut t.wb, "ana").unwrap();
    Change("sheet_delete", |wb| wb.delete_sheet(index_of(wb, "Report (1)"))).run(&mut t.wb, "ana").unwrap();
    COPY_REPORT.run(&mut t.wb, "ben").unwrap();
    READS_THE_COPY.run(&mut t.wb, "ben").unwrap();
    for (who, redo) in [("ben", false), ("ben", false), ("ana", false), ("ben", true)] {
        turn(&mut t, who, redo).unwrap();
    }
    assert!(here(&mut t.wb)["the tabs"].0.contains("Report (2)"));
    let why = turn(&mut t, "ben", true).unwrap_err();
    assert!(why.contains("there is a new sheet called “Report (1)”"), "{why}");
}

// ---- The order of the sheets ----

/// The program keeps a sheet of its own from the first formula over a Table on. A sheet that was moved before goes back
/// to its place all the same.
#[test]
fn a_moved_sheet_goes_back_although_the_first_formula_over_a_table_came_since() {
    fn plain() -> TempWb {
        let mut t = TempWb::new();
        small(&mut t.wb, "goods");
        t.wb.with_sheets(|s| ["Plan", "Front", "Third"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
        type_in(&mut t.wb, "Plan", &[("A1", "1")]).unwrap();
        t
    }
    const TO_THE_END: Change = Change("sheet_reorder", |wb| {
        let (from, to) = (index_of(wb, "Plan"), index_of(wb, "Third"));
        wb.with_sheets(|s| s.move_tab(from, to))
    });
    const TO_THE_START: Change = Change("sheet_reorder", |wb| {
        let from = index_of(wb, "Third");
        wb.with_sheets(|s| s.move_tab(from, 0))
    });
    const FORMULA: Change = Change("sheet_set", |wb| type_in(wb, "Front", &[("A1", "=SUM(goods[n])")]));
    let wrong = [
        walk("moved to the end", plain, &[TO_THE_END, FORMULA]),
        walk("moved to the start", plain, &[TO_THE_START, FORMULA]),
        walk("moved before and after", plain, &[TO_THE_END, FORMULA, TO_THE_START, TO_THE_END]),
        walk("and a sheet added", plain, &[TO_THE_START, FORMULA, NEW_SHEET, TO_THE_END]),
    ].concat();
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}
