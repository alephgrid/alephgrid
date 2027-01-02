//! The position index of a Table: which row stands at which place. It is counted, not sorted; readers
//! that ask at once share one build; a plain edit and an append build none. Every answer is compared
//! with the sorted keys of the Table.

use super::*;
use crate::roworder::{count_statement, statements_run, PosIndex};
use crate::storage::{self, ORD_GAP};
use duckdb::Connection;
use proptest::prelude::*;
use serde_json::json;
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Rows a chunk of the index aims at.
const CHUNK: u64 = 1 << 16;
/// The fault point just before a Table is read to build its index.
const POINT: &str = "position_index";
/// The fault point just after a change is committed, before what it took away is forgotten.
const COMMITTED: &str = "committed";
/// The longest wait for another thread. A test that waits this long has failed.
const LONGEST: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------- Tables and pages

fn make(wb: &mut Workbook, table: &str, rows: u64) {
    wb.create_table_from_query(table, &format!("SELECT i AS n, 'row ' || i AS s FROM range({rows}) r(i)")).unwrap();
}

/// Delete by a condition on `n`. This gives no index to keep, and the Table is not dense after it.
fn cut(wb: &mut Workbook, table: &str, which: &str) {
    wb.sql_change(&format!("DELETE FROM {table} WHERE {which}"), &[]).unwrap();
}

/// A Table `t` with a hole, just opened: nothing has asked for its index. And a view of it.
fn holed(rows: u64, gone: &str) -> (TempWb, u64) {
    let mut t = TempWb::new();
    make(&mut t.wb, "t", rows);
    cut(&mut t.wb, "t", gone);
    t.reopen();
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    (t, view)
}

/// Take the index of `table` away, as a rename of a column does.
pub(super) fn forget(wb: &Workbook, table: &str) {
    wb.shared().rewrite_specs(table, |_| {});
}

/// Record ids at places `start..start + count`, by a sort of the whole Table.
fn ids(wb: &Workbook, table: &str, start: u64, count: u64) -> Vec<i64> {
    let mut all = wb.conn.prepare(&format!("SELECT _rf_id FROM main.{table} ORDER BY _rf_ord LIMIT {count} OFFSET {start}")).unwrap();
    let out = all.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    out
}

/// Every record id with its order key, in order.
fn keys(wb: &Workbook) -> Vec<(i64, i64)> {
    let mut all = wb.conn.prepare("SELECT _rf_id, _rf_ord FROM main.t ORDER BY _rf_ord").unwrap();
    let out = all.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    out
}

/// Pages around the edges of chunks hold the right records, and every count of the index is right.
#[track_caller]
fn pages_are_right(wb: &Workbook, view: u64, table: &str) {
    let rows = wb.view_info(view).unwrap().row_count;
    for start in [0, CHUNK - 50, 2 * CHUNK - 50, rows / 2, rows.saturating_sub(20)] {
        if start < rows {
            assert_eq!(wb.fetch(view, start, 100).unwrap().ids, ids(wb, table, start, 100), "the page at {start} of {rows}");
        }
    }
    wb.verify_index(table).unwrap();
}

/// How many times `f` had a Table read to build an index.
fn builds(t: &mut TempWb, f: impl FnOnce(&mut TempWb)) -> usize {
    let before = t.wb.shared().index_builds();
    f(t);
    t.wb.shared().index_builds() - before
}

fn page(t: &mut TempWb, view: u64) {
    t.wb.fetch(view, 0, 50).unwrap();
}

fn by_record(id: i64, value: &str) -> CellEdit {
    CellEdit { row: 0, column: "n".into(), value: Some(value.into()), record: Some(id), base: None }
}

/// Several changes as one.
fn at_once(wb: &mut Workbook, f: impl FnOnce(&mut Workbook) -> anyhow::Result<()>) -> anyhow::Result<()> {
    wb.mutate(Mutation { id: None, op: "test", actor: None, summary: "several changes".into() }, None, |wb| f(wb).map(|_| Value::Null)).map(|_| ())
}

fn by_agent(t: &mut TempWb, ops: &[SheetOp]) {
    let change = AgentChange { ops, id: None, actor: "user:a", writer: "agent:1", agent: "bot", run: None, label: "a change", summary: "a change".into(), taint: &[] };
    let (_, done) = t.wb.change_by_agent(change, |_, _, _| Ok(true)).unwrap();
    assert!(done.is_some());
}

/// The agent's write of `value` in column `n` at these places of `t`.
fn writes(t: &TempWb, places: &[u64], value: &str) -> Vec<SheetOp> {
    let home = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    let sheet = t.wb.sheets().info(home).unwrap().name;
    vec![SheetOp::WriteCells { sheet, cells: places.iter().map(|p| CellWrite { row: p + 1, column: 0, value: value.into() }).collect() }]
}

// ---------------------------------------------------------------- readers on other threads

type Page = anyhow::Result<Vec<i64>>;

/// How a reader that is held goes on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Then {
    Reads,
    Fails,
    Panics,
}

/// A reader that stands just before it reads the Table to build the index.
struct Held {
    go: Sender<()>,
    job: JoinHandle<Page>,
}

impl Held {
    fn let_go(self) -> JoinHandle<Page> {
        self.go.send(()).unwrap();
        self.job
    }
}

fn hold(t: &TempWb, view: u64, start: u64, then: Then) -> Held {
    let reader = t.wb.reader().unwrap();
    let ((at, reached), (go, may)) = (channel(), channel::<()>());
    let job = std::thread::spawn(move || {
        crate::faults::run_at(POINT, move || {
            at.send(()).unwrap();
            may.recv_timeout(LONGEST).expect("the test lets the reader go");
            if then == Then::Panics {
                panic!("a panic made by the test");
            }
        });
        if then == Then::Fails {
            crate::faults::fail_next(POINT);
        }
        Ok(reader.fetch(view, start, 50, 0, None)?.ids)
    });
    reached.recv_timeout(LONGEST).expect("the reader comes to the point where it reads the Table");
    Held { go, job }
}

/// A reader that asks for a page now.
fn ask(t: &TempWb, view: u64, start: u64) -> JoinHandle<Page> {
    let reader = t.wb.reader().unwrap();
    std::thread::spawn(move || Ok(reader.fetch(view, start, 50, 0, None)?.ids))
}

/// Go on when each of `jobs` waits for the index, or has its page without it.
fn all_wait_or_end(t: &TempWb, jobs: &[JoinHandle<Page>]) {
    let end = Instant::now() + LONGEST;
    while t.wb.shared().index_waiters() + jobs.iter().filter(|j| j.is_finished()).count() < jobs.len() {
        assert!(Instant::now() < end, "the readers neither wait nor end");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A reader whose snapshot of `table` is open now. It asks for the index when told to, checks it
/// against the rows it sees, and ends.
fn from_before(t: &TempWb, table: &'static str) -> (Sender<()>, JoinHandle<anyhow::Result<()>>) {
    let reader = t.wb.reader().unwrap();
    let ((opened, open), (go, may)) = (channel(), channel::<()>());
    let job = std::thread::spawn(move || {
        let db = reader.db();
        db.snapshot(|| {
            // The first statement opens the snapshot.
            let meta = storage::table_meta(db.conn, table)?;
            opened.send(()).unwrap();
            may.recv_timeout(LONGEST).expect("the test lets the reader go");
            let index = db.index(table)?;
            anyhow::ensure!(index.gen() == meta.gen, "the index is of another generation");
            anyhow::ensure!(index.rows() == db.count_rows(table)?, "the index counts {} rows", index.rows());
            index.verify(db.conn, table)
        })
    });
    open.recv_timeout(LONGEST).expect("the snapshot opens");
    (go, job)
}

// ---------------------------------------------------------------- counted equals sorted

/// A small chunk, so that few rows make many.
const SMALL: u64 = 8;
/// The keys one chunk of that size stands for when the rows were only appended.
const WIDTH: i64 = SMALL as i64 * ORD_GAP;

/// Order keys of a Table, in any order, some of them equal.
fn some_keys() -> impl Strategy<Value = Vec<i64>> {
    prop_oneof![
        1 => Just(Vec::new()),
        1 => any::<i64>().prop_map(|k| vec![k]),
        // Appended, and some deleted.
        3 => prop::collection::vec(any::<bool>(), 0..200).prop_map(|kept| (0..).zip(kept).filter(|(_, k)| *k).map(|(i, _)| i * ORD_GAP).collect()),
        // The gaps between neighbours are used up.
        3 => (-(1i64 << 40)..(1i64 << 40), prop::collection::vec(1i64..4, 0..200)).prop_map(|(first, steps)| {
            steps.into_iter().scan(first, |at, s| { *at += s; Some(*at) }).collect()
        }),
        // Exactly at a multiple of the bucket, and one beside it; below zero too.
        3 => prop::collection::vec((-6i64..6, -1i64..=1), 0..60).prop_map(|at| at.into_iter().map(|(m, d)| m * WIDTH + d).collect()),
        // Many rows put between two neighbours of an appended Table.
        3 => (0i64..40, 1i64..150, 1i64..40).prop_map(|(at, n, rows)| {
            (0..rows).map(|i| i * ORD_GAP).chain((0..n).map(|i| at * ORD_GAP + (i + 1) * (ORD_GAP / (n + 1)))).collect()
        }),
        2 => prop::collection::vec(any::<i64>(), 0..100),
        // Nothing in the product makes equal keys; nothing in the file forbids them.
        1 => prop::collection::vec(-2i64..3, 0..100).prop_map(|k| k.into_iter().map(|k| k * WIDTH).collect()),
    ]
}

#[derive(Debug, Clone)]
enum Moved {
    Appended(u64),
    /// Keys beside that of the row at this place (modulo the rows), at these distances.
    Inserted(usize, Vec<i64>),
    Deleted(usize, usize),
}

fn some_moves() -> impl Strategy<Value = Vec<Moved>> {
    let one = prop_oneof![
        1 => (0u64..60).prop_map(Moved::Appended),
        2 => (any::<usize>(), prop::collection::vec(-40i64..40, 0..60)).prop_map(|(at, by)| Moved::Inserted(at, by)),
        2 => (0usize..200, 0usize..80).prop_map(|(a, n)| Moved::Deleted(a, n)),
    ];
    prop::collection::vec(one, 0..5)
}

/// Make `main.t` hold these sorted keys, stored in another order.
fn hold_keys(conn: &Connection, keys: &[i64]) -> anyhow::Result<()> {
    conn.execute_batch("CREATE OR REPLACE TABLE main.t (_rf_id BIGINT, _rf_ord BIGINT);")?;
    let apart = |odd: usize| keys.iter().enumerate().filter(move |(i, _)| i % 2 == odd);
    let rows: Vec<String> = apart(1).chain(apart(0)).map(|(i, k)| format!("({i}, '{k}'::BIGINT)")).collect();
    if !rows.is_empty() {
        conn.execute_batch(&format!("INSERT INTO main.t VALUES {};", rows.join(",")))?;
    }
    Ok(())
}

/// The keys by a window sort of the Table, as the index was built before.
fn sorted(conn: &Connection) -> anyhow::Result<Vec<i64>> {
    let mut all = conn.prepare("SELECT _rf_ord FROM (SELECT _rf_ord, row_number() OVER (ORDER BY _rf_ord) - 1 AS rn FROM main.t) ORDER BY rn")?;
    let out = all.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(out)
}

/// The index answers as the sorted keys do. A chunk holds at most `most` rows, unless all its keys
/// are equal. Where chunks begin is the builder's choice, and is not compared.
fn answers_as_sorted(conn: &Connection, index: &PosIndex, most: u64) -> anyhow::Result<()> {
    let keys = sorted(conn)?;
    let rows = keys.len() as u64;
    let below = |k: i64| keys.partition_point(|x| *x < k);
    anyhow::ensure!(index.rows() == rows, "{} rows, the index says {}", rows, index.rows());

    let chunks: Vec<(i64, u64)> = index.chunks();
    anyhow::ensure!(chunks.first().is_some_and(|c| c.0 == i64::MIN), "every key falls in a chunk: {chunks:?}");
    for (i, (lo, count)) in chunks.iter().enumerate() {
        let end = chunks.get(i + 1).map_or(keys.len(), |next| below(next.0));
        anyhow::ensure!(chunks.get(i + 1).is_none_or(|next| next.0 > *lo), "chunks go up: {chunks:?}");
        let held = &keys[below(*lo)..end];
        anyhow::ensure!(held.len() as u64 == *count, "chunk {i} holds {} rows, the index says {count}", held.len());
        anyhow::ensure!(*count <= most || held.first() == held.last(), "chunk {i} holds {count} rows; at most {most}");
    }

    let step = (keys.len() / 20).max(1);
    let places: Vec<usize> = (0..keys.len()).step_by(step).chain(keys.len().checked_sub(1)).collect();
    for &p in &places {
        let at = index.ord_at(conn, "t", p as u64)?;
        anyhow::ensure!(at == keys[p], "key {} stands at {p}, the index says {at}", keys[p]);
        for k in [keys[p], keys[p].saturating_sub(1), keys[p].saturating_add(1)] {
            let place = index.position(conn, "t", k)?;
            anyhow::ensure!(place == below(k) as u64, "{} rows stand before key {k}, the index says {place}", below(k));
        }
    }
    // Many keys at once: in no order, some twice, between rows, and beyond the first and the last one.
    let many: Vec<i64> = places.iter().rev().flat_map(|&p| [keys[p].saturating_add(1), keys[p], keys[p].saturating_sub(1)]).chain([i64::MAX, 0, i64::MIN, 0]).collect();
    let at: Vec<u64> = many.iter().map(|k| below(*k) as u64).collect();
    let got = index.positions(conn, "t", &many)?;
    anyhow::ensure!(got == at, "the keys {many:?} stand at {at:?}, the index says {got:?}");
    anyhow::ensure!(index.positions(conn, "t", &[])?.is_empty(), "no key has no place");
    anyhow::ensure!(index.ord_at(conn, "t", rows).is_err(), "there is no row past the end");

    let count = |condition: &str| -> anyhow::Result<usize> {
        Ok(conn.query_row(&format!("SELECT count(*) FROM main.t WHERE {condition}"), [], |r| r.get::<_, i64>(0))? as usize)
    };
    for (a, b) in [(0, keys.len()), (keys.len() / 3, keys.len() / 2), (SMALL as usize, 2 * SMALL as usize), (keys.len() / 2, keys.len() + 9), (keys.len(), keys.len() + 1)] {
        let n = count(&index.range_condition(conn, "t", a as u64, b as u64)?)?;
        let last = b.min(keys.len());
        // Rows with the key of the first or the last one come along.
        let wanted = if a < last { keys.partition_point(|x| *x <= keys[last - 1]) - below(keys[a]) } else { 0 };
        anyhow::ensure!(n == wanted, "places {a} to {b} are {wanted} rows, the index gives {n}");
    }
    Ok(())
}

fn failed(e: anyhow::Error) -> TestCaseError {
    TestCaseError::fail(format!("{e:#}"))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(
        std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(48)
    ))]

    #[test]
    fn a_counted_index_equals_a_sorted_one(mut keys in some_keys(), moves in some_moves()) {
        let conn = Connection::open_in_memory().unwrap();
        keys.sort_unstable();
        hold_keys(&conn, &keys).map_err(failed)?;
        let mut index = PosIndex::build_in_chunks(&conn, "t", 7, SMALL).map_err(failed)?;
        prop_assert_eq!(index.gen(), 7);
        answers_as_sorted(&conn, &index, 2 * SMALL).map_err(failed)?;
        prop_assert!(index.chunks().len() as u64 <= 2 * keys.len() as u64 / SMALL + 2, "{} chunks for {} rows", index.chunks().len(), keys.len());

        for m in moves {
            match &m {
                Moved::Appended(n) => {
                    let first = keys.last().map_or(0, |k| k.saturating_add(ORD_GAP));
                    if first > i64::MAX - 100 * ORD_GAP {
                        continue;
                    }
                    keys.extend((0..*n as i64).map(|i| first + i * ORD_GAP));
                    index = index.appended(*n);
                }
                Moved::Inserted(at, by) => {
                    if keys.is_empty() {
                        continue;
                    }
                    let beside = keys[at % keys.len()];
                    let new: Vec<i64> = by.iter().map(|d| beside.saturating_add(*d)).collect();
                    index = index.inserted(&new);
                    keys.extend(new);
                }
                Moved::Deleted(a, n) => {
                    let (a, b) = ((*a).min(keys.len()), (a + n).min(keys.len()));
                    index = index.deleted(a as u64, b as u64);
                    keys.drain(a..b);
                }
            }
            keys.sort_unstable();
            hold_keys(&conn, &keys).map_err(failed)?;
            index = index.split_large(&conn, "t").map_err(failed)?;
            answers_as_sorted(&conn, &index, 4 * SMALL).map_err(|e| failed(e.context(format!("after {m:?}"))))?;
        }
    }
}

/// Real chunks: one row fewer than a chunk, a whole one and one more, from zero and from below zero.
#[test]
fn rows_at_the_edge_of_a_bucket_are_counted_once() {
    let conn = Connection::open_in_memory().unwrap();
    for rows in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 2 * CHUNK + 1] {
        for first in [0, -(CHUNK as i64) - 3] {
            conn.execute_batch(&format!("CREATE OR REPLACE TABLE main.t AS SELECT i AS _rf_id, (i + {first}) * {ORD_GAP} AS _rf_ord FROM range({rows}) r(i);")).unwrap();
            let index = PosIndex::build(&conn, "t", 1, false).unwrap();
            assert!(!index.is_dense());
            assert_eq!(index.rows(), rows);
            index.verify(&conn, "t").unwrap();
            for p in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK - 1, 2 * CHUNK].into_iter().filter(|p| *p < rows) {
                let key = (p as i64 + first) * ORD_GAP;
                assert_eq!(index.ord_at(&conn, "t", p).unwrap(), key, "place {p} of {rows} from {first}");
                assert_eq!(index.position(&conn, "t", key).unwrap(), p, "the key at {p} of {rows} from {first}");
            }
            assert!(index.ord_at(&conn, "t", rows).is_err());
        }
    }
}

/// Keys from all over a Table, in many chunks. Rows between two of them are read along when they fill
/// eight chunks or fewer, and the smallest of the wider gaps too when there are more than 200 stretches
/// without them. Rows read along count for the keys after them, and for no other.
#[test]
fn many_keys_far_apart_have_the_right_places() {
    const ROWS: usize = 40_000;
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&format!("CREATE TABLE main.t AS SELECT i AS _rf_id, i * {ORD_GAP} AS _rf_ord FROM range({ROWS}) r(i) ORDER BY hash(i);")).unwrap();
    let keys = sorted(&conn).unwrap();
    let index = PosIndex::build_in_chunks(&conn, "t", 1, SMALL).unwrap();
    let chunks = index.chunks();
    assert!(chunks.len() == ROWS / SMALL as usize && chunks.iter().all(|c| c.1 == SMALL), "chunks of {SMALL} rows");
    let chunk_of = |key: i64| chunks.partition_point(|c| c.0 <= key) - 1;

    let even = |n: usize, step: usize| -> Vec<usize> { (0..n).map(|i| i * step).collect() };
    let cases: [(&str, Vec<usize>, usize); 4] = [
        ("200 keys, 100 rows apart", even(200, 100), 200),
        ("300 keys, further and further apart", (0..300).map(|i| i * i / 5).collect(), 110),
        ("500 keys, 40 rows apart", even(500, 40), 1),
        // Over the limit of 200: the wider gaps are left out, and the others are read along.
        ("300 keys, all far apart", (0..300).map(|i| 90 * i + i * i / 10).collect(), 300),
    ];
    for (what, places, far_apart) in cases {
        let plain: Vec<i64> = places.iter().map(|p| keys[*p]).collect();
        let stretches = 1 + plain.windows(2).filter(|k| chunk_of(k[1]) > chunk_of(k[0]) + 9).count();
        assert_eq!(stretches, far_apart, "{what}: stretches with more than eight chunks between them; the case this test is about");
        // The keys beside them, and the first key of every third chunk, in no order.
        let firsts = plain.iter().step_by(3).map(|k| chunks[chunk_of(*k)].0);
        let mut more: Vec<i64> = plain.iter().flat_map(|k| [k + 1, *k, k - 1]).chain(firsts).collect();
        more.sort_by_key(|k| (k / ORD_GAP).wrapping_mul(7_919) % 1_009);
        for asked in [plain, more] {
            let right: Vec<u64> = asked.iter().map(|k| keys.partition_point(|x| x < k) as u64).collect();
            let got = index.positions(&conn, "t", &asked).unwrap();
            let wrong: Vec<(i64, u64, u64)> = asked.iter().zip(right.iter().zip(&got)).filter(|(_, (r, g))| r != g).map(|(k, (r, g))| (*k, *r, *g)).collect();
            assert!(got.len() == asked.len() && wrong.is_empty(), "{what}: {} of {} keys are wrong; key, right place, place given: {:?}", wrong.len(), asked.len(), &wrong[..wrong.len().min(5)]);
        }
    }
}

/// Whether a line of code, not of a comment, has a window of SQL in it.
fn has_window(code: &str) -> bool {
    let lines = code.lines().filter(|l| !l.trim_start().starts_with("//"));
    lines.flat_map(|l| l.split(|c: char| !c.is_alphanumeric() && c != '_')).any(|w| w.eq_ignore_ascii_case("over") || w.eq_ignore_ascii_case("window"))
}

/// `code` without the item that begins at each `start` and ends at the first line that is `end`.
fn without(code: &str, start: &str, end: &str) -> String {
    let mut parts = code.split(start);
    let first = parts.next().unwrap_or_default().to_string();
    parts.fold(first, |kept, rest| kept + rest.split_once(end).expect("the item ends").1)
}

/// The statement for a real chunk runs, and reads the Table without sorting it. It is the only one
/// for a Table with a hole.
#[test]
fn the_index_is_counted_not_sorted() {
    let (t, _) = holed(1_000, "n = 5");
    let sql = count_statement("t", CHUNK);
    t.wb.conn.execute_batch(&sql).unwrap();
    let mut plan = t.wb.conn.prepare(&format!("EXPLAIN {sql}")).unwrap();
    let plan: Vec<String> = plan.query_map([], |r| r.get(1)).unwrap().map(Result::unwrap).collect();
    assert!(!plan.join("\n").to_uppercase().contains("WINDOW"), "{}", plan.join("\n"));
    statements_run();
    assert_eq!(PosIndex::build(&t.wb.conn, "t", 1, false).unwrap().rows(), 999);
    assert_eq!(statements_run(), 1);

    // No other statement sorts: only the keys of a crowded place are put in order.
    let build = include_str!("../roworder/build.rs");
    assert!(has_window(build), "the check finds the window there is");
    assert!(!has_window(&without(build, "fn cut_in_order(", "\n}\n")), "build.rs has a window outside cut_in_order");
    let position = include_str!("../roworder/position.rs");
    assert!(!has_window(&without(position, "    #[cfg(test)]\n", "\n    }\n")), "position.rs has a window outside tests");
}

/// A crowded bucket is cut with at most two more statements, however uneven its keys. A place across
/// the border of two buckets crowds both.
#[test]
fn a_crowded_place_takes_few_statements() {
    let conn = Connection::open_in_memory().unwrap();
    let appended = |rows: i64| (0..rows).map(|i| i * ORD_GAP);
    let ten: Vec<i64> = appended(2_000).chain((0..10).flat_map(|c| (0..300).map(move |i| c * 170 * ORD_GAP + 1 + i))).collect();
    // Crowds at distances that double: cutting in equal widths takes one pass for each.
    let doubling: Vec<i64> = appended(100).chain((0..20).flat_map(|c| (0..20).map(move |i| 1 + (1i64 << c) * 32 + i))).collect();
    let border: Vec<i64> = appended(200).chain((-300..300).map(|i| 64 * ORD_GAP + 2 * i + 1)).collect();
    for (what, buckets, mut keys) in [("ten crowds", 10, ten), ("crowds in a crowd", 1, doubling), ("a crowd across a border", 2, border)] {
        keys.sort_unstable();
        let crowded = keys.chunk_by(|a, b| a / (64 * ORD_GAP) == b / (64 * ORD_GAP)).filter(|b| b.len() > 128).count();
        assert_eq!(crowded, buckets, "{what}: the case this test is about");
        hold_keys(&conn, &keys).unwrap();
        statements_run();
        let index = PosIndex::build_in_chunks(&conn, "t", 1, 64).unwrap();
        let ran = statements_run();
        answers_as_sorted(&conn, &index, 128).unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert!((1..=1 + 2 * buckets).contains(&ran), "{what}: {ran} statements");
    }
}

#[test]
fn a_crowded_bucket_is_cut() {
    let (mut t, view) = holed(10_000, "n = 5");
    t.wb.insert_rows(view, 100, 400_000).unwrap();
    let largest = |t: &TempWb| t.wb.db().index("t").unwrap().chunks().iter().map(|c| c.1).max().unwrap();
    assert!(largest(&t) <= 4 * CHUNK, "after the change: {}", largest(&t));
    pages_are_right(&t.wb, view, "t");
    forget(&t.wb, "t");
    assert!(largest(&t) <= 2 * CHUNK, "counted: {}", largest(&t));
    pages_are_right(&t.wb, view, "t");
}

/// Only a change from outside leaves a row without a key. That is an error, and nobody waits forever.
#[test]
fn a_row_without_a_key_is_an_error() {
    let (t, view) = holed(1_000, "n = 5");
    t.wb.conn.execute("UPDATE main.t SET _rf_ord = NULL WHERE n = 7", []).unwrap();
    for _ in 0..2 {
        let e = ask(&t, view, 0).join().expect("no panic").unwrap_err();
        assert!(format!("{e:#}").contains("position index"), "{e:#}");
    }
    assert_eq!(t.wb.shared().index_waiters(), 0);
}

// ---------------------------------------------------------------- what a change builds

#[test]
fn a_plain_edit_builds_no_index() {
    let (mut t, view) = holed(1_000, "n = 5");
    assert_eq!(builds(&mut t, |t| { t.wb.edit(view, &[by_record(500, "-1")]).unwrap(); }), 0, "an edit by record");
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM t WHERE n = -1"), json!(1));

    // An edit that names rows by place needs the index once, and leaves it for the next page.
    assert_eq!(builds(&mut t, |t| { t.wb.edit(view, &[edit(10, "n", "-2"), edit(700, "n", "-2"), edit(701, "n", "-2")]).unwrap(); }), 1, "an edit by position");
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the page after it");
    let at = |p: u64| t.wb.fetch(view, p, 1).unwrap().rows[0][0].clone();
    assert_eq!([at(10), at(700), at(701), at(702)], [json!(-2), json!(-2), json!(-2), json!(703)]);
    pages_are_right(&t.wb, view, "t");
}

/// The three ways to add `n` rows at the end.
fn append(wb: &mut Workbook, view: u64, way: &str, n: u64) {
    try_append(wb, view, way, n).unwrap_or_else(|e| panic!("{way}: {e:#}"));
}

fn try_append(wb: &mut Workbook, view: u64, way: &str, n: u64) -> anyhow::Result<()> {
    let rows = wb.view_info(view).unwrap().row_count;
    match way {
        "typed" => { wb.edit(view, &(0..n).map(|i| edit(rows + i, "n", "-3")).collect::<Vec<_>>())?; }
        "inserted" => { wb.insert_rows(view, rows, n)?; }
        "sql" => { wb.sql_change(&format!("INSERT INTO t (n) SELECT i FROM range({n}) r(i)"), &[])?; }
        other => panic!("{other}"),
    }
    Ok(())
}

/// New rows get the same ids and keys whether the index was there or not, and no index is built.
#[test]
fn an_append_without_an_index_builds_none() {
    for gone in ["n = 5", "n = 999", "n >= 0", "false"] {
        for way in ["typed", "inserted", "sql"] {
            let (mut warm, seen) = holed(1_000, gone);
            warm.wb.verify_index("t").unwrap();
            append(&mut warm.wb, seen, way, 3);

            let (mut cold, view) = holed(1_000, gone);
            assert_eq!(builds(&mut cold, |t| append(&mut t.wb, view, way, 3)), 0, "{way} after deleting {gone}");
            assert_eq!(keys(&cold.wb), keys(&warm.wb), "{way} after deleting {gone}");
            pages_are_right(&cold.wb, view, "t");
        }
    }
    // A dense Table: a key is arithmetic.
    let mut t = TempWb::new();
    make(&mut t.wb, "t", 100);
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    for way in ["typed", "inserted", "sql"] {
        assert_eq!(builds(&mut t, |t| append(&mut t.wb, view, way, 2)), 0, "{way} in a dense Table");
    }
    assert!(t.wb.verify_index("t").unwrap(), "still dense");
    assert_eq!(keys(&t.wb), (0..106).map(|i| (i, i * ORD_GAP)).collect::<Vec<_>>());
}

/// The last key is known after the first append, so the ones that follow read nothing for it.
#[test]
fn appends_in_a_row_read_the_last_key_once() {
    let (mut t, view) = holed(1_000, "n = 5");
    let reads = |t: &TempWb| t.wb.shared().last_key_reads();
    let before = reads(&t);
    let built = builds(&mut t, |t| {
        for way in ["typed", "inserted", "sql", "typed"] {
            append(&mut t.wb, view, way, 2);
        }
        let ops = writes(t, &[1_007], "-4");
        by_agent(t, &ops);
    });
    assert_eq!((built, reads(&t) - before), (0, 1), "indexes built, and reads of the whole Table for its last key");
    let last: Vec<(i64, i64)> = keys(&t.wb).split_off(999);
    assert_eq!(last, (1_000..1_009).map(|i| (i, i * ORD_GAP)).collect::<Vec<_>>());

    // With an index there is no need to ask either.
    page(&mut t, view);
    let before = reads(&t);
    assert_eq!(builds(&mut t, |t| append(&mut t.wb, view, "sql", 2)), 0);
    assert_eq!(reads(&t), before);
    pages_are_right(&t.wb, view, "t");
}

/// What a failed append knew of the last key goes with it: the next change has the same generation.
#[test]
fn an_append_taken_back_leaves_no_last_key() {
    for way in ["typed", "inserted", "sql"] {
        let (mut t, view) = holed(1_000, "n = 5");
        append(&mut t.wb, view, way, 1);
        crate::faults::fail_next("commit");
        t.wb.insert_rows(view, 1_000, 7).unwrap_err();
        crate::faults::reset();
        cut(&mut t.wb, "t", "n = 7");
        append(&mut t.wb, view, way, 1);
        assert_eq!(keys(&t.wb).split_off(998), [(1_000, 1_000 * ORD_GAP), (1_001, 1_001 * ORD_GAP)], "{way}");
        pages_are_right(&t.wb, view, "t");
    }
}

/// The largest key there is can be used. After it an append is refused, and nothing is stored.
#[test]
fn an_append_past_the_largest_key_is_refused() {
    for way in ["typed", "inserted", "sql"] {
        for warm in [false, true] {
            let (mut t, view) = holed(1_000, "n = 5");
            t.wb.conn.execute(&format!("UPDATE main.t SET _rf_ord = {} WHERE n = 999", i64::MAX - ORD_GAP), []).unwrap();
            if warm {
                t.wb.verify_index("t").unwrap();
            }
            append(&mut t.wb, view, way, 1);
            assert_eq!(keys(&t.wb).last().unwrap().1, i64::MAX, "{way}, warm: {warm}");
            pages_are_right(&t.wb, view, "t");
            if !warm {
                forget(&t.wb, "t");
            }
            let before = fingerprint(&t.wb);
            let e = try_append(&mut t.wb, view, way, 1).unwrap_err();
            assert!(format!("{e:#}").contains("order keys are exhausted"), "{way}, warm: {warm}: {e:#}");
            assert_eq!(fingerprint(&t.wb), before, "{way}, warm: {warm}");
            pages_are_right(&t.wb, view, "t");
        }
    }
}

#[derive(Debug, Clone)]
enum Change {
    Append(&'static str, u64),
    InsertAt(u64, u64),
    DeleteRecord(u64),
    DeleteRows(u64, u64),
    Undo,
}

fn some_changes() -> impl Strategy<Value = Vec<Change>> {
    let one = prop_oneof![
        4 => (prop::sample::select(vec!["typed", "inserted", "sql"]), 1u64..4).prop_map(|(w, n)| Change::Append(w, n)),
        2 => (0u64..12, 1u64..4).prop_map(|(a, n)| Change::InsertAt(a, n)),
        2 => (0u64..12).prop_map(Change::DeleteRecord),
        1 => (0u64..12, 1u64..4).prop_map(|(a, n)| Change::DeleteRows(a, n)),
        2 => Just(Change::Undo),
    ];
    prop::collection::vec(one, 1..12)
}

fn make_change(wb: &mut Workbook, view: u64, c: &Change) {
    match c {
        Change::Append(way, n) => append(wb, view, way, *n),
        Change::InsertAt(at, n) => { wb.insert_rows(view, *at, *n).unwrap(); }
        Change::DeleteRecord(at) => {
            let id = ids(wb, "t", *at, 1);
            if !id.is_empty() {
                wb.delete_records(view, *at, &id).unwrap();
            }
        }
        Change::DeleteRows(at, n) => { wb.delete_rows(view, *at, *n).unwrap(); }
        // Refused or not, it does the same in both workbooks; the keys tell.
        Change::Undo => { let _ = wb.undo_step(None, false); }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(
        std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(24)
    ))]

    /// Nobody reads a page of one workbook; the index of the other is there before each change. Both
    /// give the same ids, keys, density and generation.
    #[test]
    fn a_change_does_the_same_with_and_without_an_index(changes in some_changes()) {
        let ((mut cold, a), (mut warm, b)) = (holed(10, "n = 5"), holed(10, "n = 5"));
        // Changes that can be undone, so that no undo takes the Table itself away.
        let mut made = 0;
        for c in &changes {
            let before = keys(&warm.wb);
            if matches!(c, Change::Undo) {
                if made == 0 {
                    continue;
                }
                made -= 1;
            }
            warm.wb.verify_index("t").map_err(failed)?;
            make_change(&mut warm.wb, b, c);
            make_change(&mut cold.wb, a, c);
            prop_assert_eq!(keys(&cold.wb), keys(&warm.wb), "after {:?}", c);
            if !matches!(c, Change::Undo) && keys(&warm.wb) != before {
                made += 1;
            }
            let meta = |t: &TempWb| storage::table_meta(&t.wb.conn, "t").map(|m| (m.next_id, m.dense, m.gen)).unwrap();
            prop_assert_eq!(meta(&cold), meta(&warm), "after {:?}", c);
        }
        cold.wb.verify_index("t").map_err(failed)?;
    }
}

#[test]
fn one_change_builds_an_index_once() {
    let (mut t, view) = holed(1_000, "n = 5");
    let ops = writes(&t, &[2, 500, 900], "-5");
    assert_eq!(builds(&mut t, |t| by_agent(t, &ops)), 1, "an agent writes to three rows apart");
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the page after it");
    assert_eq!(scalar(&t.wb, "SELECT string_agg(_rf_id::VARCHAR, ' ' ORDER BY _rf_id) FROM t WHERE n = -5"), json!("2 501 901"));

    forget(&t.wb, "t");
    assert_eq!(builds(&mut t, |t| by_agent(t, &[SheetOp::DeleteRecords { table: "t".into(), row: 10, count: 3 }])), 1, "an agent deletes records");
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the page after it");
    pages_are_right(&t.wb, view, "t");

    forget(&t.wb, "t");
    assert_eq!(builds(&mut t, |t| { t.wb.delete_rows(view, 20, 3).unwrap(); }), 1, "rows deleted by position");
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the page after it");

    forget(&t.wb, "t");
    assert_eq!(builds(&mut t, |t| { t.wb.insert_rows(view, 20, 3).unwrap(); }), 1, "rows inserted in the middle");
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the page after it");
    pages_are_right(&t.wb, view, "t");
}

/// To delete records by id nobody has to know where they are.
#[test]
fn a_delete_by_record_builds_no_index() {
    for at in [[100, 101, 102], [100, 300, 700]] {
        let (mut t, view) = holed(1_000, "n = 5");
        let gone: Vec<i64> = at.iter().flat_map(|p| ids(&t.wb, "t", *p, 1)).collect();
        assert_eq!(builds(&mut t, |t| { t.wb.delete_records(view, 100, &gone).unwrap(); }), 0, "places {at:?}");
        assert_eq!(t.wb.view_info(view).unwrap().row_count, 996);
        assert!(keys(&t.wb).iter().all(|(id, _)| !gone.contains(id)));
        pages_are_right(&t.wb, view, "t");
        t.wb.undo_step(None, false).unwrap().unwrap();
        assert_eq!(t.wb.view_info(view).unwrap().row_count, 999);
        pages_are_right(&t.wb, view, "t");
    }
}

/// Formulas are worked out inside the change that moves the rows they read. The change knows the new
/// index, so they do not build one.
#[test]
fn a_change_reads_its_own_index() {
    let (mut t, view) = holed(1_000, "n = 5");
    let notes = t.wb.with_sheets(|s| s.create("Notes")).unwrap().index;
    // A11 is the tenth record; A3 to A12 are the second to the eleventh.
    t.wb.set_sheet_cells(notes, &[sheet_input(0, 0, "=t!A11*1"), sheet_input(1, 0, "=SUM(t!A3:A12)")]).unwrap();
    let shown = |t: &TempWb| [0, 1].map(|row| cell_text(&t.wb, notes, row, 0).unwrap());
    // 0 1 2 3 4 6 7 8 9 10 11
    assert_eq!(shown(&t), ["10", "61"]);
    page(&mut t, view);
    // An empty row in the fourth place. Both values change, so both formulas were read again.
    assert_eq!(builds(&mut t, |t| { t.wb.insert_rows(view, 3, 1).unwrap(); }), 0);
    assert_eq!(shown(&t), ["9", "50"]);
    assert_eq!(builds(&mut t, |t| { t.wb.delete_rows(view, 0, 2).unwrap(); }), 0);
    // 2 _ 3 4 6 7 8 9 10 11 12
    assert_eq!(shown(&t), ["11", "70"]);
    assert_eq!(builds(&mut t, |t| page(t, view)), 0);
    pages_are_right(&t.wb, view, "t");
}

/// The index of the first change is not that of the second.
#[test]
fn two_changes_of_rows_in_one_change_keep_no_old_index() {
    type Second = fn(&mut Workbook, u64) -> anyhow::Result<()>;
    let second: [(&str, Second); 3] = [
        ("records deleted", |wb, view| wb.delete_records(view, 10, &[10, 150_000]).map(|_| ())),
        ("rows deleted by SQL", |wb, _| wb.sql_change("DELETE FROM t WHERE n IN (10, 150000)", &[]).map(|_| ())),
        ("rows inserted", |wb, view| wb.insert_rows(view, 10, 2).map(|_| ())),
    ];
    for (what, second) in second {
        let (mut t, view) = holed(200_000, "n = 5");
        page(&mut t, view);
        at_once(&mut t.wb, |wb| {
            wb.insert_rows(view, 70_000, 3)?;
            second(wb, view)?;
            wb.db().index("t")?.verify(&wb.conn, "t")
        })
        .unwrap_or_else(|e| panic!("{what}, inside the change: {e:#}"));
        pages_are_right(&t.wb, view, "t");
    }
}

/// A change that fails takes its index with it. The next one reaches the same generation.
#[test]
fn a_change_taken_back_leaves_no_index() {
    for panics in [false, true] {
        let (mut t, view) = holed(200_000, "n = 5");
        page(&mut t, view);
        let (reader, before) = (t.wb.reader().unwrap(), ids(&t.wb, "t", 140_000, 50));
        if panics {
            at_once(&mut t.wb, |wb| {
                wb.insert_rows(view, 70_000, 3)?;
                wb.db().index("t")?;
                panic!("a panic made by the test")
            })
            .unwrap_err();
        } else {
            let old = before.clone();
            // Before the commit others read the rows as they were, with the index as it was.
            crate::faults::run_at("commit", move || assert_eq!(reader.fetch(view, 140_000, 50, 0, None).unwrap().ids, old));
            crate::faults::fail_next("commit");
            assert_eq!(builds(&mut t, |t| { t.wb.insert_rows(view, 70_000, 3).unwrap_err(); }), 0);
            crate::faults::reset();
        }
        assert_eq!(builds(&mut t, |t| assert_eq!(t.wb.fetch(view, 140_000, 50).unwrap().ids, before)), 0, "the index from before is still right");
        cut(&mut t.wb, "t", "n = 100000");
        pages_are_right(&t.wb, view, "t");
    }
}

// ---------------------------------------------------------------- one build for all readers

#[test]
fn readers_that_ask_at_once_share_one_build() {
    let (mut t, view) = holed(200_000, "n = 5");
    let wanted = [0, 65_500, 140_000, 199_000].map(|p| ids(&t.wb, "t", p, 50));
    let other = t.wb.open_view(spec("t")).unwrap().view_id;
    let first = hold(&t, view, 0, Then::Reads);
    let rest = [ask(&t, view, 65_500), ask(&t, other, 140_000), ask(&t, other, 199_000)];
    all_wait_or_end(&t, &rest);
    let mut got = vec![first.let_go().join().unwrap().unwrap()];
    got.extend(rest.map(|j| j.join().unwrap().unwrap()));
    assert_eq!(got, wanted);
    assert_eq!(t.wb.shared().index_builds(), 1, "one build for four readers");
    assert_eq!(t.wb.shared().index_waiters(), 0);
}

/// A find needs the index for the places of its hits. While another reader builds it, a find takes that
/// one and builds none.
#[test]
fn a_find_shares_the_build_of_another_reader() {
    let (t, view) = holed(200_000, "n = 5");
    let first = hold(&t, view, 0, Then::Reads);
    let find = |from: u64, backwards: bool| -> JoinHandle<Page> {
        let reader = t.wb.reader().unwrap();
        std::thread::spawn(move || {
            let found = reader.find_in_view(view, "9999", false, from, backwards, false, &FindWithin::default())?;
            Ok(found.hits.iter().map(|h| h.row as i64).collect())
        })
    };
    let finds = [find(0, false), find(150_000, true)];
    all_wait_or_end(&t, &finds);
    first.let_go().join().unwrap().unwrap();
    // Row 5 is gone, so `n` stands one row higher.
    assert_eq!(finds.map(|j| j.join().unwrap().unwrap()), [vec![9_998, 19_998], vec![149_998, 139_998]]);
    assert_eq!(t.wb.shared().index_builds(), 1, "one build for the page and the finds");
    assert_eq!(t.wb.shared().index_waiters(), 0);
}

/// The index that readers wait for is out of date, or its Table gone, before it is built. It is not
/// kept then. They still take it, and do not build one after the other.
#[test]
fn waiters_take_an_index_that_is_not_kept() {
    for drops in [false, true] {
        let (mut t, view) = holed(200_000, "n = 5");
        let wanted = [0, 65_500, 140_000, 199_000].map(|p| ids(&t.wb, "t", p, 50));
        let first = hold(&t, view, 0, Then::Reads);
        let rest = [65_500, 140_000, 199_000].map(|p| ask(&t, view, p));
        all_wait_or_end(&t, &rest);
        let by_the_change = if drops {
            t.wb.drop_table("t").unwrap();
            0
        } else {
            t.wb.insert_rows(view, 70_000, 3).unwrap();
            1
        };
        let mut got = vec![first.let_go().join().unwrap().unwrap()];
        got.extend(rest.map(|j| j.join().unwrap().unwrap()));
        assert_eq!(got, wanted, "the rows as they were when the readers began; dropped: {drops}");
        assert_eq!(t.wb.shared().index_builds(), 1 + by_the_change, "dropped: {drops}");
        if !drops {
            assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the newer index stays");
            pages_are_right(&t.wb, view, "t");
        }
    }
}

/// A build that fails or panics is the trouble of the one who ran it. One of the others builds.
#[test]
fn a_stopped_build_lets_the_next_reader_build() {
    for then in [Then::Fails, Then::Panics] {
        let (t, view) = holed(200_000, "n = 5");
        let wanted = [65_500, 140_000].map(|p| ids(&t.wb, "t", p, 50));
        let first = hold(&t, view, 0, then);
        let rest = [65_500, 140_000].map(|p| ask(&t, view, p));
        all_wait_or_end(&t, &rest);
        match (then, first.let_go().join()) {
            (Then::Fails, Ok(Err(e))) => assert!(format!("{e:#}").contains("injected fault"), "{e:#}"),
            (Then::Panics, Err(_)) => {}
            (_, other) => panic!("{then:?}: {other:?}"),
        }
        assert_eq!(rest.map(|j| j.join().unwrap().unwrap()), wanted, "{then:?}");
        assert_eq!(t.wb.shared().index_builds(), 1, "{then:?}: the Table was read once");
        assert_eq!(t.wb.shared().index_waiters(), 0, "{then:?}");
    }
}

/// Neither the writer, in a change or outside one, nor a reader of another Table stands behind a build.
#[test]
fn nobody_else_waits_for_a_reader_that_builds() {
    type Other = fn(&mut TempWb, u64, u64);
    let others: [(&str, Other); 3] = [
        ("a change", |t, view, _| { t.wb.edit(view, &[edit(140_000, "n", "-6")]).unwrap(); }),
        ("a page the writer reads", |t, view, _| page(t, view)),
        ("a reader of another Table", |t, _, other| { ask(t, other, 0).join().unwrap().unwrap(); }),
    ];
    for (what, other) in others {
        let (mut t, view) = holed(200_000, "n = 5");
        make(&mut t.wb, "u", 1_000);
        cut(&mut t.wb, "u", "n = 5");
        let second = t.wb.open_view(spec("u")).unwrap().view_id;
        let wanted = ids(&t.wb, "t", 0, 50);
        let held = hold(&t, view, 0, Then::Reads);
        other(&mut t, view, second);
        assert!(!held.job.is_finished(), "{what} waited until the reader gave up");
        assert_eq!(held.let_go().join().unwrap().unwrap(), wanted, "{what}");
        pages_are_right(&t.wb, view, "t");
    }
}

#[test]
fn an_older_index_never_replaces_a_newer_one() {
    let (mut t, view) = holed(200_000, "n = 5");
    let (go, old) = from_before(&t, "t");
    cut(&mut t.wb, "t", "n = 100000");
    page(&mut t, view);
    go.send(()).unwrap();
    old.join().unwrap().unwrap();
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the newer index is still there");
    pages_are_right(&t.wb, view, "t");
}

/// A snapshot that is older than the shared index, or than something that was forgotten, cannot leave
/// its index to others. It still has it for its own next question, also through a handle inside it.
#[test]
fn an_older_snapshot_builds_once() {
    for drops in [false, true] {
        for inside_first in [false, true] {
            let what = format!("another Table dropped: {drops}, asked inside first: {inside_first}");
            let (mut t, view) = holed(200_000, "n = 5");
            make(&mut t.wb, "other", 10);
            let reader = t.wb.reader().unwrap();
            let db = reader.db();
            let built = db.snapshot(|| {
                // The first statement opens the snapshot.
                let gen = storage::table_meta(db.conn, "t")?.gen;
                if drops {
                    t.wb.drop_table("other")?;
                } else {
                    t.wb.insert_rows(view, 70_000, 3)?;
                    t.wb.fetch(view, 0, 50)?;
                }
                let before = t.wb.shared().index_builds();
                for inside in [inside_first, !inside_first] {
                    let index = if inside { db.inside().index("t")? } else { db.index("t")? };
                    anyhow::ensure!((index.gen(), index.rows()) == (gen, 199_999), "generation {}, {} rows", index.gen(), index.rows());
                    index.verify(db.conn, "t")?;
                }
                Ok(t.wb.shared().index_builds() - before)
            });
            assert_eq!(built.unwrap_or_else(|e| panic!("{what}: {e:#}")), 1, "{what}");
            pages_are_right(&t.wb, view, "t");
        }
    }
}

// ---------------------------------------------------------------- Tables that go and come

/// Tables `t` and `u`. Once `u` is renamed to `t` it has the generation that `t` has now.
fn two_tables() -> TempWb {
    let mut t = TempWb::new();
    make(&mut t.wb, "t", 150_000);
    cut(&mut t.wb, "t", "n = 5");
    cut(&mut t.wb, "t", "n = 6");
    make(&mut t.wb, "u", 150_000);
    cut(&mut t.wb, "u", "n = 140000");
    t
}

/// What a handle remembers ends with its snapshot: in the next one the name can be another Table's.
#[test]
fn a_handle_remembers_no_index_after_its_snapshot() {
    let mut t = two_tables();
    let reader = t.wb.reader().unwrap();
    let db = reader.db();
    let ask = || db.snapshot(|| {
        let index = db.index("t")?;
        index.verify(db.conn, "t")?;
        Ok(index.gen())
    });
    let gen = ask().unwrap();
    t.wb.rename_table("t", "gone").unwrap();
    t.wb.rename_table("u", "t").unwrap();
    assert_eq!(ask().unwrap(), gen, "the right index; the same generation is the case this test is about");
}

/// A change is committed, and the index of the Table that had the name is not forgotten yet. Whoever
/// reads just then sees the new Table, and must not go by that index.
#[test]
fn a_page_between_the_commit_and_the_forgetting_is_right() {
    for drops in [true, false] {
        let mut t = two_tables();
        t.wb.verify_index("t").unwrap();
        let gen = storage::table_meta(&t.wb.conn, "t").unwrap().gen;
        let wanted = ids(&t.wb, "u", 145_000, 50);
        assert_ne!(wanted, ids(&t.wb, "t", 145_000, 50));
        let reader = t.wb.reader().unwrap();
        let (tell, told) = channel::<anyhow::Result<Vec<i64>>>();
        // What it reads is compared later: a panic here would leave the workbook half told of the change.
        crate::faults::run_at(COMMITTED, move || {
            let view = reader.open_view(spec("t"));
            tell.send(view.and_then(|v| Ok(reader.fetch(v.view_id, 145_000, 50, 0, None)?.ids))).unwrap();
        });
        at_once(&mut t.wb, |wb| {
            if drops {
                wb.drop_table("t")?;
            } else {
                wb.rename_table("t", "gone")?;
            }
            wb.rename_table("u", "t").map(|_| ())
        })
        .unwrap();
        let got = told.try_recv().expect("the change came to that point").unwrap_or_else(|e| panic!("dropped: {drops}: {e:#}"));
        assert_eq!(got, wanted, "dropped: {drops}");
        assert_eq!(storage::table_meta(&t.wb.conn, "t").unwrap().gen, gen, "the case this test is about");
        let view = t.wb.open_view(spec("t")).unwrap().view_id;
        pages_are_right(&t.wb, view, "t");
    }
}

/// A new Table has the name and the generation of one that is gone. A reader from before neither
/// leaves it the old index nor takes the new one.
#[test]
fn a_table_that_is_gone_leaves_no_index_to_the_next_of_its_name() {
    for renamed in [false, true] {
        for old_first in [true, false] {
            let what = format!("renamed: {renamed}, the old reader first: {old_first}");
            let mut t = TempWb::new();
            make(&mut t.wb, "t", 150_000);
            cut(&mut t.wb, "t", "n = 5");
            if renamed {
                cut(&mut t.wb, "t", "n = 6");
                make(&mut t.wb, "u", 150_000);
                cut(&mut t.wb, "u", "n = 140000");
            }
            let gen = storage::table_meta(&t.wb.conn, "t").unwrap().gen;
            let (go, old) = from_before(&t, "t");
            if renamed {
                t.wb.rename_table("t", "gone").unwrap();
                t.wb.rename_table("u", "t").unwrap();
            } else {
                t.wb.drop_table("t").unwrap();
                make(&mut t.wb, "t", 150_000);
                cut(&mut t.wb, "t", "n = 140000");
            }
            assert_eq!(storage::table_meta(&t.wb.conn, "t").unwrap().gen, gen, "the case this test is about; {what}");
            let view = t.wb.open_view(spec("t")).unwrap().view_id;
            let new = ids(&t.wb, "t", 145_000, 50);
            if !old_first {
                assert_eq!(t.wb.fetch(view, 145_000, 50).unwrap().ids, new, "{what}");
            }
            go.send(()).unwrap();
            old.join().unwrap().unwrap_or_else(|e| panic!("the old reader; {what}: {e:#}"));
            assert_eq!(t.wb.fetch(view, 145_000, 50).unwrap().ids, new, "{what}");
            pages_are_right(&t.wb, view, "t");
        }
    }
}

/// That the shared index is of no use in this change is one fact, the change's own index another: the
/// own one does not bring the shared one back when it is out of date.
#[test]
fn a_change_that_forgets_the_shared_index_still_has_its_own() {
    // Dropped and made again.
    let (mut t, view) = holed(150_000, "n = 5");
    page(&mut t, view);
    let old = storage::table_meta(&t.wb.conn, "t").unwrap().gen;
    let built = builds(&mut t, |t| {
        at_once(&mut t.wb, |wb| {
            wb.drop_table("t")?;
            wb.create_table_from_query("t", "SELECT i AS n FROM range(150000) r(i)")?;
            // An own index, of the new Table while it is dense.
            assert!(wb.db().index("t")?.is_dense());
            wb.sql_change("DELETE FROM t WHERE n = 140000", &[])?;
            assert_eq!(storage::table_meta(&wb.conn, "t")?.gen, old, "the case this test is about");
            wb.db().index("t")?.verify(&wb.conn, "t")?;
            wb.db().index("t")?.verify(&wb.conn, "t")
        })
        .unwrap();
    });
    assert_eq!(built, 1, "built once, for the new Table");
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the page after it");
    pages_are_right(&t.wb, view, "t");

    // Another Table takes the name.
    let (mut t, view) = holed(150_000, "n = 5");
    cut(&mut t.wb, "t", "n = 6");
    make(&mut t.wb, "u", 150_000);
    cut(&mut t.wb, "u", "n = 140000");
    page(&mut t, view);
    let old = storage::table_meta(&t.wb.conn, "t").unwrap().gen;
    at_once(&mut t.wb, |wb| {
        wb.rename_table("t", "gone")?;
        wb.rename_table("u", "t")?;
        assert_eq!(storage::table_meta(&wb.conn, "t")?.gen, old, "the case this test is about");
        wb.db().index("t")?.verify(&wb.conn, "t")?;
        wb.db().index("gone")?.verify(&wb.conn, "gone")
    })
    .unwrap();
    for table in ["t", "gone"] {
        let view = t.wb.open_view(spec(table)).unwrap().view_id;
        pages_are_right(&t.wb, view, table);
    }
}

// ---------------------------------------------------------------- reads inside a read

/// A preview of Replace in chosen rows reads through a handle of its own in the same snapshot. It uses
/// and keeps the index as any reader does, also after another Table was forgotten.
#[test]
fn a_preview_keeps_the_index_it_builds() {
    let (mut t, view) = holed(1_000, "n = 5");
    let chosen = ReplaceSpec { table: "t".into(), find: "row".into(), replacement: "line".into(), rows: Some(ReplaceRows { view_id: view, start: 500, count: 20 }), ..Default::default() };
    let reader = t.wb.reader().unwrap();
    let preview = || assert_eq!(reader.replace_preview(&chosen).unwrap().matches, 20);
    assert_eq!(builds(&mut t, |_| preview()), 1, "the first preview");
    assert_eq!(builds(&mut t, |_| preview()), 0, "the second");
    assert_eq!(builds(&mut t, |t| { t.wb.replace_preview(&chosen).unwrap(); }), 0, "one the writer makes");
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "the page after them");

    make(&mut t.wb, "other", 10);
    t.wb.drop_table("other").unwrap();
    assert_eq!(builds(&mut t, |_| preview()), 0, "after another Table went");
    t.wb.rename_column("t", "n", "number").unwrap();
    assert_eq!(builds(&mut t, |_| preview()), 1, "after a column was renamed");
    assert_eq!(builds(&mut t, |_| preview()), 0, "the one after that");
    assert_eq!(builds(&mut t, |t| page(t, view)), 0, "and the page");
}

/// Analyses, previews and reports make that handle in one way, which hands on all that an index needs.
#[test]
fn a_handle_inside_a_snapshot_shares_the_index() {
    let (mut t, view) = holed(1_000, "n = 5");
    make(&mut t.wb, "other", 10);
    t.wb.drop_table("other").unwrap();
    let reader = t.wb.reader().unwrap();
    let built = builds(&mut t, |_| {
        let db = reader.db();
        for _ in 0..2 {
            db.snapshot(|| db.inside().index("t")?.verify(db.conn, "t")).unwrap();
        }
    });
    assert_eq!(built, 1);
    assert_eq!(builds(&mut t, |t| page(t, view)), 0);

    // Inside a change the handle has the change's own index, and nobody else sees it.
    at_once(&mut t.wb, |wb| {
        wb.sql_change("DELETE FROM t WHERE n = 7", &[])?;
        let before = wb.shared().index_builds();
        let db = wb.db();
        db.inside().index("t")?.verify(db.conn, "t")?;
        db.index("t")?.verify(db.conn, "t")?;
        assert_eq!(wb.shared().index_builds() - before, 1);
        let db = reader.db();
        db.snapshot(|| db.index("t")?.verify(db.conn, "t"))
    })
    .unwrap();
    for (file, source) in [("analysis.rs", include_str!("../analysis.rs")), ("reports.rs", include_str!("../reports.rs"))] {
        assert!(!source.contains("in_txn: true"), "{file} makes a handle by hand");
    }
}

// ---------------------------------------------------------------- time

/// Prints the time of both ways to build the index at 2 million rows. Run by hand:
/// `cargo test -p alephgrid-core --lib time_to_build_the_index -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, to run by hand"]
fn time_to_build_the_index() {
    const ROWS: u64 = 2_000_000;
    let (t, _) = holed(ROWS, "n = 1000000");
    let conn = &t.wb.conn;
    let window = format!(
        "SELECT _rf_ord FROM (SELECT _rf_ord, row_number() OVER (ORDER BY _rf_ord) - 1 AS rn FROM main.t) WHERE rn % {CHUNK} = 0 ORDER BY _rf_ord"
    );
    // The statements of the sorted build, as it was.
    let sort = || {
        let rows: i64 = conn.query_row("SELECT count(*) FROM main.t", [], |r| r.get(0)).unwrap();
        let bounds: Vec<i64> = conn.prepare(&window).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!((rows as u64, bounds.len() as u64), (ROWS - 1, ROWS.div_ceil(CHUNK)));
    };
    let count = || assert_eq!(PosIndex::build(conn, "t", 1, false).unwrap().rows(), ROWS - 1);
    let median = |f: &dyn Fn()| {
        f();
        let mut ms: Vec<f64> = (0..7).map(|_| { let at = Instant::now(); f(); at.elapsed().as_secs_f64() * 1e3 }).collect();
        ms.sort_by(f64::total_cmp);
        ms[3]
    };
    let (sorted, counted) = (median(&sort), median(&count));
    println!("position index of {ROWS} rows, median of 7: sorted {sorted:.1} ms, counted {counted:.1} ms");
}
