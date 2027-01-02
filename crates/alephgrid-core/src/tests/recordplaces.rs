//! Where records stand, asked for many at once. The places are compared with a sort of the whole
//! Table, never with another answer of the index. The statements are counted from the log the engine
//! keeps, so the tests say nothing of how the one statement is written.

use super::import::log_statements;
use super::roworder::forget;
use super::*;
use crate::changeset::EffectPlace;
use crate::{EdgeDirection, FindHit, FindWithin, Repeats, ViewRows};
use duckdb::Connection;
use serde_json::json;
use std::collections::HashMap;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

/// More rows than three chunks of the index hold.
const ROWS: u64 = 200_000;
/// Most records one request may ask for.
const MOST: usize = crate::area::MAX_PLACES;
/// The fault point just before a Table is read to build its index.
const POINT: &str = "position_index";
/// The longest wait for another thread. A test that waits this long has failed.
const LONGEST: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------- Tables

/// A Table `t` of `n` and `s`, as imported: a place is arithmetic.
fn fresh(rows: u64) -> (TempWb, u64) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", &format!("SELECT i AS n, 'row ' || i AS s FROM range({rows}) r(i)")).unwrap();
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    (t, view)
}

/// The same after work on it: rows deleted here and there and in one stretch, and empty rows put in
/// at the top and in the middle. They stand at 0, 1, 70,002, 70,003 and 70,004.
fn worn() -> (TempWb, u64) {
    let (mut t, view) = fresh(ROWS);
    t.wb.sql_change("DELETE FROM t WHERE n % 1000 = 7", &[]).unwrap();
    t.wb.insert_rows(view, 70_000, 3).unwrap();
    t.wb.insert_rows(view, 0, 2).unwrap();
    t.wb.delete_rows(view, 150_000, 5_000).unwrap();
    (t, view)
}

/// Every record id, in the order of the Table.
fn standing(conn: &Connection) -> Vec<i64> {
    let mut all = conn.prepare("SELECT _rf_id FROM main.t ORDER BY _rf_ord").unwrap();
    let out = all.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    out
}

/// At most [`MOST`] records in no order: from all over the Table, its first and last ones, neighbours,
/// one twice, some that were deleted and some that never were.
fn asked(ids: &[i64]) -> Vec<i64> {
    let spread = (0..150).map(|i| i * ids.len() / 150);
    let places = spread.chain([1, 2, 3, 65_535, 65_536, 65_537, 70_001, 70_002, 70_005, 131_071, 131_072, ids.len().saturating_sub(1)]);
    let mut out: Vec<i64> = places.filter_map(|p| ids.get(p).copied()).collect();
    out.extend([7, 1_007, -1, i64::MAX]);
    out.extend(ids.first());
    out.sort_by_key(|id| id.wrapping_mul(7_919) % 1_009);
    assert!(out.len() <= MOST);
    out
}

/// The right answer for `records` of a Table whose records stand like `ids`.
fn wanted(ids: &[i64], records: &[i64]) -> Vec<Option<u64>> {
    let at: HashMap<i64, u64> = ids.iter().zip(0..).map(|(id, p)| (*id, p)).collect();
    records.iter().map(|id| at.get(id).copied()).collect()
}

/// A new reader places the records of [`asked`] as a sort of the Table does.
#[track_caller]
fn places_are_right(wb: &Workbook, what: &str) {
    let ids = standing(&wb.conn);
    let records = asked(&ids);
    assert_eq!(wb.reader().unwrap().record_places("t", &records).unwrap(), wanted(&ids, &records), "{what}");
}

/// Several changes as one.
fn at_once(wb: &mut Workbook, f: impl FnOnce(&mut Workbook) -> anyhow::Result<()>) {
    wb.mutate(Mutation { id: None, op: "test", actor: None, summary: "several changes".into() }, None, |wb| f(wb).map(|_| Value::Null)).unwrap();
}

// ---------------------------------------------------------------- statements

fn logged(wb: &Workbook) -> Vec<String> {
    let rows = wb.raw_query("SELECT message FROM duckdb_logs WHERE type = 'QueryLog'").unwrap();
    let texts = rows.into_iter().map(|row| match row.into_iter().next() {
        Some(duckdb::types::Value::Text(text)) => text,
        other => panic!("the text of a statement: {other:?}"),
    });
    texts.filter(|text| !text.contains("duckdb_logs")).collect()
}

/// The statements `f` runs, on any connection. [`log_statements`] comes first.
#[track_caller]
fn ran(wb: &Workbook, f: impl FnOnce()) -> Vec<String> {
    let before = logged(wb);
    f();
    let mut after = logged(wb);
    for old in before {
        let at = after.iter().position(|s| *s == old).expect("the log keeps what it has");
        after.swap_remove(at);
    }
    assert!(after.iter().any(|s| s.contains("_rf_")), "the log holds the statements of this read: {after:?}");
    after
}

/// The guard of this work. 20 records, 200 and 2,000 take the same number of statements, and at most
/// one more than a single record: with the index known or not, and for the marks on what an agent did.
#[test]
fn places_of_many_records_take_one_query() {
    let (t, _) = worn();
    log_statements(&t.wb);
    let reader = t.wb.reader().unwrap();
    let ids = standing(&t.wb.conn);
    let some = |n: usize| -> Vec<i64> { (0..n).map(|i| ids[i * ids.len() / n + 5]).collect() };
    let place = |n: usize| EffectPlace { sheet: "t".into(), range: None, sheet_id: None, table: Some("t".into()), columns: vec!["n".into()], records: some(n) };
    let places = |n: usize| {
        let records = some(n);
        assert_eq!(reader.record_places("t", &records).unwrap(), wanted(&ids, &records));
    };
    let marks = |n: usize| assert_eq!(reader.places_now(None, &[place(n)]).unwrap().len(), 1);
    let inside = |n: usize| {
        let (records, db) = (some(n), reader.db());
        assert_eq!(db.snapshot(|| db.places("t", &records)).unwrap(), wanted(&ids, &records));
    };
    type Ask<'a> = &'a dyn Fn(usize);
    let ways: [(&str, Ask, [usize; 2]); 3] = [("record_places", &places, [20, MOST]), ("places_now", &marks, [20, MOST]), ("Db::places", &inside, [20, 2_000])];
    for known in [true, false] {
        for (what, ask, [few, many]) in ways {
            let count = |n: usize| {
                ask(1);
                if !known {
                    forget(&t.wb, "t");
                }
                let builds = t.wb.shared().index_builds();
                let statements = ran(&t.wb, || ask(n)).len();
                assert_eq!(t.wb.shared().index_builds() - builds, usize::from(!known), "{what}, {n} records, index known: {known}");
                statements
            };
            let (one, few, many) = (count(1), count(few), count(many));
            assert_eq!(few, many, "{what}, index known: {known}: statements for few records and for many");
            assert!(many <= one + 1, "{what}, index known: {known}: {many} statements for many records, {one} for one");
        }
    }
}

/// A Table as imported needs no count at all.
#[test]
fn places_in_an_untouched_table_are_arithmetic() {
    let (t, _) = fresh(ROWS);
    log_statements(&t.wb);
    let reader = t.wb.reader().unwrap();
    let ids = standing(&t.wb.conn);
    let count = |n: usize| {
        let records: Vec<i64> = (0..n).map(|i| ids[i * 997]).collect();
        ran(&t.wb, || assert_eq!(reader.record_places("t", &records).unwrap(), wanted(&ids, &records))).len()
    };
    // The first question also counts the rows of the Table, for the index.
    count(1);
    assert_eq!(count(1), count(MOST));
    places_are_right(&t.wb, "as imported");
}

// ---------------------------------------------------------------- the places stay equal

/// After each kind of change, with the index known and with none.
#[test]
fn many_places_equal_those_of_a_sorted_table() {
    let (mut t, view) = worn();
    let check = |t: &TempWb, what: &str| {
        places_are_right(&t.wb, what);
        places_are_right(&t.wb, &format!("{what}, asked again"));
        forget(&t.wb, "t");
        places_are_right(&t.wb, &format!("{what}, no index known"));
    };
    check(&t, "rows deleted and put in");
    t.wb.undo_step(None, false).unwrap();
    check(&t, "a delete undone");
    t.wb.undo_step(None, true).unwrap();
    check(&t, "the delete done again");
    // The gap between two neighbours is used up: the keys around are written anew.
    for _ in 0..25 {
        t.wb.insert_rows(view, 65_536, 1).unwrap();
    }
    check(&t, "many rows put in at one place");
    t.reopen();
    check(&t, "the file opened again");
    t.wb.sql_change("DELETE FROM t WHERE n >= 3 OR n IS NULL", &[]).unwrap();
    check(&t, "three rows left");
    t.wb.sql_change("DELETE FROM t WHERE n >= 0", &[]).unwrap();
    assert_eq!(standing(&t.wb.conn), [] as [i64; 0]);
    check(&t, "no row left");
}

#[test]
fn a_request_for_places_keeps_its_limits() {
    let (t, _) = worn();
    let reader = t.wb.reader().unwrap();
    assert!(reader.record_places("t", &[]).unwrap().is_empty());
    assert_eq!(reader.record_places("t", &[7, -1, 7]).unwrap(), [None::<u64>; 3], "only records that are gone");
    assert!(reader.record_places("t", &[0; MOST]).is_ok());
    assert!(reader.record_places("t", &[0; MOST + 1]).is_err());
    assert!(reader.record_places("nope", &[0]).is_err());
}

/// A mark stands where its record does, and a record that is gone has no mark.
#[test]
fn marks_follow_the_records() {
    let (t, _) = worn();
    let ids = standing(&t.wb.conn);
    let mark = |records: Vec<i64>| {
        let place = EffectPlace { sheet: "t".into(), range: None, sheet_id: None, table: Some("t".into()), columns: vec!["n".into()], records };
        let now = t.wb.reader().unwrap().places_now(None, &[place]).unwrap();
        now.into_iter().next().map(|p| p.range.unwrap())
    };
    // The header is row 1, so place 0 is row 2.
    assert_eq!(mark(vec![ids[131_072], 7, ids[10], ids[12], ids[11]]).as_deref(), Some("A12:A14,A131074"));
    assert_eq!(mark(vec![7, 1_007]), None);
}

/// Inside a change that is not committed the change sees its own rows, and everybody else the rows as
/// they were. The index is built once at most on each side.
#[test]
fn places_during_a_change_are_those_each_side_sees() {
    for known in [true, false] {
        let (mut t, view) = worn();
        let reader = t.wb.reader().unwrap();
        let before = standing(&t.wb.conn);
        places_are_right(&t.wb, "before the change");
        if !known {
            forget(&t.wb, "t");
        }
        let builds = t.wb.shared().index_builds();
        at_once(&mut t.wb, |wb| {
            wb.insert_rows(view, 100, 4)?;
            wb.sql_change("DELETE FROM t WHERE n % 1000 = 8", &[])?;
            let now = standing(&wb.conn);
            assert_ne!(now, before, "the case this test is about");
            let mut records = asked(&before);
            records.extend([8, now[100], now[101], now[103]]);
            assert_eq!(wb.db().places("t", &records)?, wanted(&now, &records), "inside the change, index known: {known}");
            records.truncate(MOST);
            assert_eq!(reader.record_places("t", &records)?, wanted(&before, &records), "outside it, index known: {known}");
            assert_eq!(wb.db().places("t", &records)?, wanted(&now, &records), "inside it again, index known: {known}");
            Ok(())
        });
        // The insert needs the index as it was, and the delete by SQL leaves none.
        let most = if known { 1 } else { 3 };
        let built = t.wb.shared().index_builds() - builds;
        assert!(built <= most, "{built} builds, index known: {known}");
        places_are_right(&t.wb, "after the commit");
    }
}

/// A reader that began before a change answers for the rows it sees: when it builds the index itself
/// while the change commits, and when a newer index is there already.
#[test]
fn places_in_an_older_snapshot_are_those_of_that_snapshot() {
    let (mut t, view) = worn();
    let before = standing(&t.wb.conn);
    let records = asked(&before);
    forget(&t.wb, "t");
    let reader = t.wb.reader().unwrap();
    let ((at, reached), (go, may)) = (channel(), channel::<()>());
    let asks = records.clone();
    let job = std::thread::spawn(move || {
        crate::faults::run_at(POINT, move || {
            at.send(()).unwrap();
            may.recv_timeout(LONGEST).expect("the test lets the reader go");
        });
        reader.record_places("t", &asks)
    });
    reached.recv_timeout(LONGEST).expect("the reader comes to the point where it reads the Table");
    t.wb.insert_rows(view, 10, 3).unwrap();
    t.wb.sql_change("DELETE FROM t WHERE n % 1000 = 8", &[]).unwrap();
    places_are_right(&t.wb, "a new reader, while the old one waits");
    go.send(()).unwrap();
    assert_eq!(job.join().unwrap().unwrap(), wanted(&before, &records), "the reader that began before");

    let before = standing(&t.wb.conn);
    let records = asked(&before);
    let reader = t.wb.reader().unwrap();
    let db = reader.db();
    let old = db.snapshot(|| {
        // The first statement opens the snapshot.
        db.count_rows("t")?;
        t.wb.delete_rows(view, 5, 70_000)?;
        places_are_right(&t.wb, "a new reader beside an open snapshot");
        db.places("t", &records)
    });
    assert_eq!(old.unwrap(), wanted(&before, &records), "the snapshot that is older than the index");
}

// ---------------------------------------------------------------- repeated records

/// `t` has 1,000 rows less one in the middle. The last `repeats` of them repeat `n` of the row 500
/// above. Of the pairs 995/495 to 999/499, column `g` marks the rows 497 and 998.
fn with_repeats(repeats: u64) -> TempWb {
    let mut t = TempWb::new();
    let sql = format!("SELECT CASE WHEN i >= {} THEN i - 500 ELSE i END AS n, CASE WHEN i IN (497, 998) THEN 1 ELSE 0 END AS g FROM range(1000) r(i)", 1_000 - repeats);
    t.wb.create_table_from_query("t", &sql).unwrap();
    t.wb.sql_change("DELETE FROM t WHERE n = 300", &[]).unwrap();
    t
}

/// The rows of five pairs take as many statements as those of one pair, in the Table's own order and
/// in a sorted and filtered one. A row the filter hides leaves its own side empty and no other.
#[test]
fn repeated_records_are_placed_together() {
    let place = Repeats::Table { table: "t".into(), columns: vec!["n".into()] };
    for sorted in [false, true] {
        let look = |repeats: u64| {
            let mut t = with_repeats(repeats);
            if sorted {
                let view = ViewSpec {
                    sort: vec![SortKey { column: "n".into(), desc: true }],
                    filters: vec![Filter { column: "g".into(), op: FilterOp::Neq, value: json!(1) }],
                    ..spec("t")
                };
                t.wb.set_table_view("t", view).unwrap();
            }
            log_statements(&t.wb);
            let reader = t.wb.reader().unwrap();
            // What is built once is there after the first time.
            let pairs = reader.count_repeats(&place).unwrap().pairs;
            let statements = ran(&t.wb, || assert_eq!(reader.count_repeats(&place).unwrap().pairs, pairs)).len();
            (statements, pairs.into_iter().map(|p| (p.removed, p.kept)).collect::<Vec<_>>())
        };
        let ((one, _), (five, pairs)) = (look(1), look(5));
        let right: Vec<(Option<u32>, Option<u32>)> = if sorted {
            // Largest `n` first, ties in the Table's order; 497 and 998 are not shown.
            let n = |i: u32| if i >= 995 { i - 500 } else { i };
            let mut shown: Vec<u32> = (0..1_000).filter(|i| ![300, 497, 998].contains(i)).collect();
            shown.sort_by_key(|i| (std::cmp::Reverse(n(*i)), *i));
            let row = |i: u32| shown.iter().position(|x| *x == i).map(|p| p as u32 + 1);
            (995..1_000).map(|i| (row(i), row(i - 500))).collect()
        } else {
            // One row above them is gone, and the header is above them all.
            (995..1_000).map(|i| (Some(i), Some(i - 500))).collect()
        };
        assert_eq!(pairs, right, "sorted: {sorted}");
        if sorted {
            assert_eq!((pairs[2].0.is_some(), pairs[2].1, pairs[3].0, pairs[3].1.is_some()), (true, None, None, true), "the case this test is about");
        }
        assert_eq!(five, one, "statements for five pairs and for one; sorted: {sorted}");
    }
}

// ---------------------------------------------------------------- find, and a jump to the edge

/// Find in a Table in its own order numbers no rows with a window. It gives the same hits and counts
/// as a search through the rows one by one, from any row, both ways, also past the end.
#[test]
fn find_in_the_tables_own_order_has_no_window() {
    let (mut t, _) = worn();
    log_statements(&t.wb);
    let find = "9999";
    for what in ["worn", "no index known", "as imported", "empty"] {
        match what {
            "no index known" => forget(&t.wb, "t"),
            "as imported" => {
                t = fresh(70_000).0;
                log_statements(&t.wb);
            }
            "empty" => { t.wb.sql_change("DELETE FROM t WHERE n >= 0", &[]).unwrap(); }
            _ => {}
        }
        let view = t.wb.open_view(spec("t")).unwrap().view_id;
        let reader = t.wb.reader().unwrap();
        let cells: Vec<[bool; 2]> = {
            let mut all = t.wb.conn.prepare("SELECT CAST(n AS VARCHAR), s FROM main.t ORDER BY _rf_ord").unwrap();
            let has = |v: Option<String>| v.is_some_and(|v| v.contains(find));
            let out = all.query_map([], |r| Ok([has(r.get(0)?), has(r.get(1)?)])).unwrap().map(Result::unwrap).collect();
            out
        };
        let rows = cells.len() as u64;
        let stretches = [None, None, Some((0, 50_000)), Some((40_007, 30_010)), Some((69_000, 2 * ROWS)), Some((rows, 10)), Some((500, 0))];
        for (i, stretch) in stretches.into_iter().enumerate() {
            let only_s = i % 2 == 0;
            let within = FindWithin { columns: only_s.then(|| vec!["s".into()]), rows: stretch.map(|(start, count)| ViewRows { start, count }) };
            let inside = |p: u64| stretch.is_none_or(|(start, count)| p >= start && p < start + count);
            let hit = |p: u64| {
                let columns: Vec<u32> = (0..2).filter(|c| cells[p as usize][*c as usize] && !(only_s && *c == 0)).collect();
                (inside(p) && !columns.is_empty()).then_some(FindHit { row: p, columns })
            };
            for from in [1, 49_999, 69_999, rows, rows + 5] {
                for backwards in [false, true] {
                    let case = format!("{what}: from {from} of {rows}, backwards: {backwards}, rows {stretch:?}, only s: {only_s}");
                    let right: Vec<FindHit> = if backwards { (0..rows.min(from + 1)).rev().filter_map(hit).take(2).collect() } else { (from..rows).filter_map(hit).take(2).collect() };
                    let got = reader.find_in_view(view, find, false, from, backwards, from == 1, &within).unwrap();
                    assert_eq!(got.hits, right, "{case}");
                    if from == 1 {
                        let all: u64 = (0..rows).filter_map(hit).map(|h| h.columns.len() as u64).sum();
                        assert_eq!(got.matches, Some(all), "{case}");
                    }
                }
            }
        }
        for count in [false, true] {
            let within = FindWithin { columns: None, rows: Some(ViewRows { start: 10, count: 60_000 }) };
            let statements = ran(&t.wb, || { reader.find_in_view(view, find, false, 20, false, count, &within).unwrap(); });
            let windows: Vec<&String> = statements.iter().filter(|s| s.to_lowercase().contains("row_number()")).collect();
            assert!(windows.is_empty(), "{what}, with a count: {count}: {windows:?}");
        }
    }
}

/// A jump to the edge of the data does not count the rows from the top of the Table down to where it
/// lands: the index knows how many stand before the chunk.
#[test]
fn a_jump_counts_no_rows_from_the_top() {
    let (t, _) = worn();
    log_statements(&t.wb);
    let reader = t.wb.reader().unwrap();
    let sheet = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    let empty: Vec<u64> = {
        let mut all = t.wb.conn.prepare("SELECT n IS NULL FROM main.t ORDER BY _rf_ord").unwrap();
        let out = all.query_map([], |r| r.get::<_, bool>(0)).unwrap().map(Result::unwrap).zip(0..).filter(|(e, _)| *e).map(|(_, p)| p).collect();
        out
    };
    assert_eq!(empty, [0, 1, 70_002, 70_003, 70_004]);
    let rows = standing(&t.wb.conn).len() as u64;
    use EdgeDirection::{Down, Up};
    // The header is row 0, so place p is row p + 1.
    let jumps = [(11, Down, 70_002), (70_002, Down, 70_006), (70_006, Down, rows), (rows, Up, 70_006), (70_006, Up, 70_002), (70_002, Up, 3), (3, Up, 0)];
    for (from, way, to) in jumps {
        let statements = ran(&t.wb, || {
            let edge = reader.area_edge(sheet, from, 0, way).unwrap();
            assert_eq!((edge.row, edge.end), (to, false), "from row {from}, {way:?}");
        });
        let from_the_top: Vec<&String> = statements.iter().filter(|s| s.contains("count(*)") && s.contains("_rf_ord <") && !s.contains("_rf_ord >")).collect();
        assert!(from_the_top.is_empty(), "from row {from}, {way:?}: {from_the_top:?}");
    }
}

// ---------------------------------------------------------------- time

/// A Table `t` of `rows` rows from `select`, whose column `n` counts them from 0, less the one in the
/// middle. Then a record's id is its place, and one more below the middle.
fn with_a_hole(t: &mut TempWb, rows: u64, select: &str) {
    t.wb.create_table_from_query("t", select).unwrap();
    t.wb.sql_change(&format!("DELETE FROM t WHERE n = {}", rows / 2), &[]).unwrap();
    assert_eq!(super::import::number(&t.wb, "SELECT count(*) FROM main.t WHERE _rf_id <> n"), 0);
}

/// `n` places of a Table of `rows` rows, beside each other or as far apart as they can be.
fn some_places(rows: u64, n: u64, spread: bool) -> Vec<u64> {
    let step = if spread { (rows - 2_000) / n } else { 1 };
    (0..n).map(|i| 1_000 + i * step).collect()
}

/// Print what `n` records of the Table of [`with_a_hole`] take: to read their keys, to count the rows
/// before each with a statement of its own as it was, to count them together, and all of `Db::places`.
fn time_places(t: &TempWb, rows: u64, n: u64, spread: bool) {
    let median = |times: usize, f: &dyn Fn()| {
        let mut ms: Vec<f64> = (0..times).map(|_| { let at = Instant::now(); f(); at.elapsed().as_secs_f64() * 1e3 }).collect();
        ms.sort_by(f64::total_cmp);
        ms[times / 2]
    };
    let places = some_places(rows, n, spread);
    let records: Vec<i64> = places.iter().map(|p| (p + u64::from(*p >= rows / 2)) as i64).collect();
    let right: Vec<Option<u64>> = places.iter().copied().map(Some).collect();
    let list = records.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
    let reader = t.wb.reader().unwrap();
    let db = reader.db();
    db.snapshot(|| {
        let index = db.index("t")?;
        let read_keys = || -> Vec<i64> {
            let mut keys = db.conn.prepare(&format!("SELECT _rf_ord FROM main.t WHERE _rf_id IN ({list}) ORDER BY _rf_ord")).unwrap();
            let keys = keys.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            keys
        };
        let keys = read_keys();
        let (few, often) = if n > 200 { (1, 3) } else { (7, 7) };
        let read = median(often, &|| assert_eq!(read_keys().len(), records.len()));
        let apart = median(few, &|| {
            let got: Vec<u64> = keys.iter().map(|k| index.position(db.conn, "t", *k).unwrap()).collect();
            assert_eq!(got, places);
        });
        let together = median(often, &|| assert_eq!(index.positions(db.conn, "t", &keys).unwrap(), places));
        let all = median(often, &|| assert_eq!(db.places("t", &records).unwrap(), right));
        let how = if spread { "spread over the Table" } else { "beside each other" };
        println!("{n} records {how}, of {rows} rows: keys {read:.1} ms; counts one by one {apart:.1} ms, together {together:.1} ms; Db::places {all:.1} ms");
        Ok(())
    })
    .unwrap();
}

/// Prints the time to place 1, 200 and 10,000 records of 2 million rows, one by one and together. Run
/// by hand: `cargo test -p alephgrid-core --lib time_to_place_many_records -- --ignored --nocapture`
///
/// With 31 chunks of the index even spread records lie in chunks side by side. For records in chunks
/// far apart see [`time_to_place_records_far_apart`].
#[test]
#[ignore = "a measurement, to run by hand"]
fn time_to_place_many_records() {
    const MANY: u64 = 2_000_000;
    let mut t = TempWb::new();
    with_a_hole(&mut t, MANY, &format!("SELECT i AS n, 'row ' || i AS s FROM range({MANY}) r(i)"));
    for (n, spread) in [(1, false), (200, false), (200, true), (10_000, false), (10_000, true)] {
        time_places(&t, MANY, n, spread);
    }
}

/// Run `sql` with its plan, in this form.
fn plan_of(wb: &Workbook, form: &str, sql: &str) -> String {
    let rows = wb.raw_query(&format!("EXPLAIN ({form}) {sql}")).unwrap();
    let Some(duckdb::types::Value::Text(plan)) = rows[0].last() else { panic!("{rows:?}") };
    plan.clone()
}

/// The rows each scan of a Table read when `sql` ran. Every statement asked about here has one.
#[track_caller]
fn scanned(wb: &Workbook, sql: &str) -> Vec<u64> {
    fn walk(part: &Value, out: &mut Vec<u64>) {
        match part {
            Value::Array(parts) => parts.iter().for_each(|p| walk(p, out)),
            Value::Object(fields) => {
                if fields.get("type").and_then(Value::as_str) == Some("TABLE_SCAN") {
                    out.push(fields["rows_scanned"].as_u64().expect("a scan says how many rows it read"));
                }
                fields.values().for_each(|p| walk(p, out));
            }
            _ => {}
        }
    }
    let plan = plan_of(wb, "ANALYZE, FORMAT json", sql);
    let mut out = Vec::new();
    walk(&serde_json::from_str(&plan).unwrap(), &mut out);
    assert!(!out.is_empty(), "no scan found in the plan: {}", plan.chars().take(2_000).collect::<String>());
    out
}

/// The measurement below goes by what this reads from a plan.
#[test]
fn the_scans_of_a_plan_are_found() {
    let (t, _) = fresh(100_000);
    let below = |n: u64| format!("SELECT count(*) FROM main.t WHERE _rf_ord < {}", n as i64 * crate::storage::ORD_GAP);
    let read = scanned(&t.wb, &format!("{} UNION ALL {}", below(10), below(90_000)));
    assert_eq!(read.len(), 2, "one scan for each part: {read:?}");
    assert!(read.iter().all(|n| (10..=100_000).contains(n)) && read.iter().any(|n| *n >= 90_000), "{read:?}");
}

/// The same with 50 million rows. There 20 spread records have some 37 chunks between each two, so each
/// is counted in a part of its own that reads only the rows near it. Of 200 the gaps are small enough to
/// read along. Prints what both statements read, and the plan of the first three parts of the one for 20.
/// Run by hand: `cargo test -p alephgrid-core --lib time_to_place_records_far_apart -- --ignored --nocapture`
///
/// The Table has one column of its own, and the engine gets 1 GB of memory. The three columns are 1.2 GB
/// before they are compressed, and the file is far smaller.
#[test]
#[ignore = "a measurement, to run by hand"]
fn time_to_place_records_far_apart() {
    const MANY: u64 = 50_000_000;
    let mut t = TempWb::new();
    t.wb.configure(&[("memory_limit", "1GB".into())]).unwrap();
    with_a_hole(&mut t, MANY, &format!("SELECT i AS n FROM range({MANY}) r(i)"));
    for (n, spread) in [(1, false), (200, false), (20, true), (200, true), (10_000, true)] {
        time_places(&t, MANY, n, spread);
    }

    let index = t.wb.db().index("t").unwrap();
    log_statements(&t.wb);
    for n in [20, 200] {
        let places = some_places(MANY, n, true);
        let keys: Vec<i64> = places.iter().map(|p| index.ord_at(&t.wb.conn, "t", *p).unwrap()).collect();
        let statements = ran(&t.wb, || assert_eq!(index.positions(&t.wb.conn, "t", &keys).unwrap(), places));
        let sql = statements.iter().max_by_key(|s| s.len()).unwrap();
        let parts: Vec<&str> = sql.split(" UNION ALL ").collect();
        let read = scanned(&t.wb, sql);
        let total: u64 = read.iter().sum();
        println!("{n} records spread over the Table: {} statements; the longest has {} parts, and its {} scans read {total} of {MANY} rows, {:?} to {:?} each", statements.len(), parts.len(), read.len(), read.iter().min().unwrap(), read.iter().max().unwrap());
        assert_eq!(read.len(), parts.len(), "one scan for each part");
        if n == 20 {
            println!("the plan of its first parts:\n{}", plan_of(&t.wb, "ANALYZE", &parts[..parts.len().min(3)].join(" UNION ALL ")));
            // A chunk has at most about 131,000 rows. Rows are read in groups of 122,880, so it can touch
            // three of them.
            assert!(read.iter().all(|r| *r <= 3 * 122_880), "each part reads only its own range: {read:?}");
        }
    }
}
