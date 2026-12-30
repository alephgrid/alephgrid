//! Cells that wait for a new result, held in that state for as long as a test wants, and what a
//! read of them may answer (issues #291 and #292). Used by `waitingreads.rs` and `assistant.rs`.
//!
//! After a change of a Table, a formula that takes a long read keeps its earlier result. A task
//! works out the new one and stores it through the workbook's one write slot. A test that holds
//! that slot keeps the cells waiting: no sleep and no race decides it.
//!
//! What a read may answer about a cell that waits:
//! * its new value (the read waited for it), or
//! * any value, with the cell named as waiting where a program sees it. An agent's answer then
//!   does not say `"exact": true`.
//!
//! Never the earlier value with nothing said.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::future::Future;
use std::time::{Duration, Instant};

use alephgrid_core::CellEdit;
use alephgrid_server::sched::{Class, Lane, Ticket};
use serde_json::{json, Value};

use crate::common::{TestServer, Ws};

/// How long a read may take before the test lets the results arrive. A read that names the
/// waiting cells answers at once. A read that waits for them answers after that.
pub const PATIENCE: Duration = Duration::from_secs(3);

/// Wait until no cell in the first rows and columns of `sheet` waits for a result.
pub async fn settled(ws: &mut Ws, sheet: u64) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let waiting = stale(ws, sheet, 100, 10).await;
        if waiting.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "still waiting for a result: {waiting:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The waiting cells `sheet_fetch` names, as (row, column) counted from 0.
pub async fn stale(ws: &mut Ws, sheet: u64, rows: u32, columns: u32) -> BTreeSet<(u32, u32)> {
    let block = ws.ok("sheet_fetch", json!({ "sheet": sheet, "row_start": 0, "row_count": rows, "column_count": columns })).await;
    block["stale"].as_array().into_iter().flatten().map(|c| (c[0].as_u64().unwrap() as u32, c[1].as_u64().unwrap() as u32)).collect()
}

/// Take the workbook's write slot, then change one cell of a Table. From then on the results
/// that were put off cannot be stored, until the ticket is dropped. The change goes to the
/// engine directly, because a change over the WebSocket would queue behind the ticket.
/// `put_off`: put off every result that reads a Table, however small the Table is.
pub async fn change_and_hold(server: &TestServer, wb: &str, view: u64, column: &str, value: &str, put_off: bool) -> Ticket {
    let h = server.state.controller.handle(wb).expect("the workbook is open");
    let mut ticket = h.sched.submit((u64::MAX, 1), Lane::Write, Class::Interactive).unwrap();
    ticket.granted().await;
    let edit = CellEdit { row: 0, column: column.into(), value: Some(value.into()), record: None, base: None };
    h.with_engine(move |wb| {
        if put_off {
            wb.put_off_results(Some(0));
        }
        wb.edit(view, &[edit])?;
        Ok(())
    })
    .unwrap();
    ticket
}

/// Run a read while the cells wait. When it does not answer in time it waits for the results:
/// the write slot is given back, so that they arrive, and the read goes on.
pub async fn patient<T>(held: &mut Option<Ticket>, read: impl Future<Output = T>) -> T {
    tokio::pin!(read);
    let first = tokio::time::timeout(PATIENCE, &mut read).await;
    match first {
        Ok(v) => v,
        Err(_) => {
            held.take();
            read.await
        }
    }
}

/// `B2` or `A1:C3`, with or without a sheet's name, as (row, column) counted from 0.
fn cells_of(s: &str) -> Option<Vec<(u32, u32)>> {
    let s = s.rsplit('!').next().unwrap_or("").replace('$', "");
    let one = |t: &str| -> Option<(u32, u32)> {
        let (letters, digits) = t.split_at(t.find(|c: char| c.is_ascii_digit())?);
        if letters.is_empty() || letters.len() > 3 || !letters.bytes().all(|b| b.is_ascii_uppercase()) {
            return None;
        }
        let column = letters.bytes().fold(0u32, |v, b| v * 26 + (b - b'A' + 1) as u32);
        Some((digits.parse::<u32>().ok()?.checked_sub(1)?, column - 1))
    };
    let (from, to) = match s.split_once(':') {
        Some((a, b)) => (one(a)?, one(b)?),
        None => (one(s.as_str())?, one(s.as_str())?),
    };
    if to.0 < from.0 || to.1 < from.1 || (to.0 - from.0) as u64 * (to.1 - from.1 + 1) as u64 > 100_000 {
        return None;
    }
    Some((from.0..=to.0).flat_map(|r| (from.1..=to.1).map(move |c| (r, c))).collect())
}

/// One entry of a list, when it names a cell: `[row, column]` as `sheet_fetch` writes it,
/// `"B2"`, `{"cell": "B2"}`, `{"range": "B2:B4"}` or `{"row": 1, "column": 1}`.
fn entry(v: &Value) -> Option<Vec<(u32, u32)>> {
    let at = |r: &Value, c: &Value| Some(vec![(r.as_u64()? as u32, c.as_u64()? as u32)]);
    match v {
        Value::String(s) => cells_of(s),
        Value::Array(a) if a.len() == 2 => at(&a[0], &a[1]),
        Value::Object(o) => match (o.get("cell").or_else(|| o.get("range")), o.get("row"), o.get("column")) {
            (Some(Value::String(s)), _, _) => cells_of(s),
            (_, Some(r), Some(c)) => at(r, c),
            _ => None,
        },
        _ => None,
    }
}

/// Parts of an answer that hold cells or addresses for another reason than waiting.
const OTHER: [&str; 13] = ["rows", "columns", "tables", "numbers", "styles", "errors", "receipt", "request", "sources", "masked_ranges", "read_leaf", "range", "area"];

/// The cells an answer names as waiting, as (row, column) counted from 0 in the sheet.
///
/// The name of the field is free. The issues do not choose one, so any list of cells counts
/// that is not one of the lists answers have today. `stale`, as `[row, column]` in the sheet, is
/// what `sheet_fetch` has; to accept the other spellings in `entry` is a choice of these tests.
/// A flag on an entry of the list of formulas (`{"cell": "B1", "waiting": true}`) counts too.
pub fn named(answer: &Value) -> BTreeSet<(u32, u32)> {
    fn walk(v: &Value, out: &mut BTreeSet<(u32, u32)>) {
        match v {
            Value::Object(o) => {
                for (k, v) in o {
                    if k == "formulas" {
                        for f in v.as_array().into_iter().flatten() {
                            if f.as_object().is_some_and(|f| f.values().any(|x| x == true)) {
                                out.extend(entry(f).unwrap_or_default());
                            }
                        }
                    } else if !OTHER.contains(&k.as_str()) {
                        walk(v, out);
                    }
                }
            }
            Value::Array(a) => {
                for x in a {
                    match entry(x) {
                        Some(cells) => out.extend(cells),
                        None => walk(x, out),
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(answer, &mut out);
    out
}

/// A cell of an answer as text; empty where there is none.
pub fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// Check what an agent was told about cells that waited while it read. `from`: the first cell
/// of the range it asked for. `right`: cells of that range, with their new values.
pub fn agent_was_told(what: &str, answer: &Value, from: (u32, u32), right: &[((u32, u32), &str)]) {
    let waiting = named(answer);
    for ((row, column), new) in right {
        if waiting.contains(&(*row, *column)) {
            continue;
        }
        let shown = text_of(&answer["rows"][(row - from.0) as usize][(column - from.1) as usize]);
        assert_eq!(&shown, new, "{what}: row {row}, column {column} waited for a new result. The answer has another value and does not name the cell as waiting: {answer}");
    }
    assert!(waiting.is_empty() || answer["exact"] != true, "{what}: the answer names waiting cells and still calls itself exact: {answer}");
}
