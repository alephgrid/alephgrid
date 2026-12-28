//! Offsets and date filters in a Table. A time that is typed or written by an agent with an offset
//! is stored as its UTC time (#162). A filter reads a date as a typed date is read (#163,
//! `typed.rs`): month first unless the column is shown day first, and two digits of a year are
//! 1930 to 2029.

use super::*;
use crate::analysis::{DisplayFormat, DisplayKind, Presentation};
use crate::changeset::{CellWrite, ChangeOp, NewChangeset, SheetOp};
use serde_json::json;

/// Show the `day` and the `moment` of a table as people of this language write them.
pub(super) fn speak(t: &mut TempWb, table: &str, locale: &str) {
    let f = |kind| DisplayFormat { kind, decimals: 0, locale: locale.into(), timezone: "UTC".into(), plain: false, symbol: None };
    let formats = std::collections::BTreeMap::from([("day".to_string(), f(DisplayKind::Date)), ("moment".to_string(), f(DisplayKind::Datetime))]);
    t.wb.save_presentation(table, Presentation { formats, ..Default::default() }).unwrap();
}

/// Propose `op` as an agent and approve it.
pub(super) fn approve(t: &mut TempWb, op: &ChangeOp) {
    let effect = t.wb.preview_change("agent:a", op, 5).unwrap();
    let n = NewChangeset { op, title: "dates", rationale: "", proposer: "agent:a", run: None, taint: &[], supersedes: None, operation_id: None };
    let id = t.wb.create_changeset(n, &effect).unwrap().id;
    t.wb.apply_changeset(&id, "user:a").unwrap().unwrap();
}

/// `orders`: three records with a day, a day with a time, and a word.
pub(super) fn orders() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT i AS id, DATE '2020-01-01' AS day, TIMESTAMP '2020-01-01 08:00:00' AS moment, 'x' AS note FROM range(3) r(i)").unwrap();
    t
}

/// What `column` of `orders` holds in the record `id`.
pub(super) fn held(t: &TempWb, column: &str, id: i64) -> Value {
    scalar(&t.wb, &format!("SELECT CAST({column} AS VARCHAR) FROM orders WHERE id = {id}"))
}

/// Sets `column` of record 1 to the SQL expression `value`, and gives what it holds then.
pub(super) fn set(t: &mut TempWb, column: &str, value: &str) -> Value {
    let done = t.wb.sql_change(&format!("UPDATE orders SET {column} = {value} WHERE id = 1"), &[]).unwrap_or_else(|e| panic!("{column} = {value}: {e:#}"));
    assert_eq!(done.rows, 1);
    held(t, column, 1)
}

// ------------------------------------------------------------------ #162: offsets

/// A time with an offset, and the UTC time it is.
pub(super) const OFFSETS: &[(&str, &str)] = &[
    ("2027-01-04T14:30:00+05:30", "2027-01-04 09:00:00"),
    ("2027-01-04 14:30:00+05:30", "2027-01-04 09:00:00"),
    ("2027-01-04T14:30:00.250+05:30", "2027-01-04 09:00:00.25"),
    ("2027-01-04T14:30:00-05:00", "2027-01-04 19:30:00"),
    // The day changes with the time.
    ("2027-01-04T02:00:00+05:30", "2027-01-03 20:30:00"),
    ("2027-01-04T22:00:00-05:00", "2027-01-05 03:00:00"),
];

#[test]
fn issue_162_a_time_typed_with_an_offset_is_stored_as_its_utc_time() {
    let mut t = orders();
    let v = t.wb.open_view(spec("orders")).unwrap().view_id;
    for (text, want) in OFFSETS {
        t.wb.edit(v, &[edit(1, "moment", text)]).unwrap();
        assert_eq!(held(&t, "moment", 1), json!(want), "{text}");
    }
}

#[test]
fn issue_162_a_time_that_an_agent_writes_with_an_offset_is_stored_as_its_utc_time() {
    let mut t = orders();
    // A row it adds.
    let row = vec![json!(9), json!("2027-01-04T14:30:00+05:30")];
    approve(&mut t, &ChangeOp::AppendRows { table: "orders".into(), columns: vec!["id".into(), "moment".into()], rows: vec![row] });
    assert_eq!(held(&t, "moment", 9), json!("2027-01-04 09:00:00"));
    // A cell it writes: what the preview shows is what will be there.
    let sheet = { let at = t.wb.sheet_table("orders").unwrap().unwrap().sheet; t.wb.sheets().name_of(at).unwrap() };
    let write = ChangeOp::Batch { ops: vec![SheetOp::WriteCells { sheet, cells: vec![CellWrite { row: 1, column: 2, value: "2027-01-04T14:30:00+05:30".into() }] }] };
    let effect = t.wb.preview_change("agent:a", &write, 5).unwrap();
    assert_eq!(effect.sheet_effect.as_ref().unwrap().samples[0].after, "2027-01-04 09:00:00");
}

#[test]
fn times_without_an_offset_or_in_utc_stay_and_a_typed_named_zone_is_refused() {
    let mut t = orders();
    let v = t.wb.open_view(spec("orders")).unwrap().view_id;
    for text in ["2027-01-04 14:30:00", "2027-01-04T14:30", "2027-01-04T14:30:00Z", "2027-01-04T14:30:00+00:00", "2027-01-04T14:30:00-00:00", "2027-01-04 14:30:00+00", "2027-01-04 14:30:00 UTC"] {
        t.wb.edit(v, &[edit(1, "moment", "2020-01-01")]).unwrap();
        t.wb.edit(v, &[edit(1, "moment", text)]).unwrap();
        assert_eq!(held(&t, "moment", 1), json!("2027-01-04 14:30:00"), "{text}");
    }
    for text in ["2027-01-04 14:30:00 Asia/Kolkata", "2027-01-04 14:30:00 IST"] {
        let e = t.wb.edit(v, &[edit(1, "moment", text)]).unwrap_err().to_string();
        assert_eq!(e, format!("{text:?} is not a date and time, which \"moment\" holds"));
    }
    assert_eq!(held(&t, "moment", 1), json!("2027-01-04 14:30:00"));
    // An empty cell is empty.
    t.wb.edit(v, &[edit(1, "moment", "")]).unwrap();
    assert_eq!(held(&t, "moment", 1), Value::Null);
}

#[test]
fn a_column_that_holds_a_time_zone_keeps_the_moment_that_was_written() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT i AS id, TIMESTAMPTZ '2020-01-01 00:00:00+00' AS stamp FROM range(2) r(i)").unwrap();
    let v = t.wb.open_view(spec("orders")).unwrap().view_id;
    t.wb.edit(v, &[edit(0, "stamp", "2027-01-04T14:30:00+05:30")]).unwrap();
    assert_eq!(held(&t, "stamp", 0), json!("2027-01-04 09:00:00+00"));
    assert_eq!(set(&mut t, "stamp", "'2027-01-04T14:30:00+05:30'"), json!("2027-01-04 09:00:00+00"));
}

// ------------------------------------------------------------------ #163: filters

/// `days`: the two days that `4/1/27` may be, days on both sides of the two-digit years, the
/// days of the years 4 and 13 that the database makes of `4/1/27` and `13/1/27`, and no day.
fn days() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query(
        "days",
        "SELECT * FROM (VALUES
            (1, DATE '2027-01-04', TIMESTAMP '2027-01-04 09:00:00', '4/1/27'),
            (2, DATE '2027-04-01', TIMESTAMP '2027-04-01 14:30:00', 'x'),
            (3, DATE '2029-04-01', TIMESTAMP '2027-01-04 14:30:00', 'x'),
            (4, DATE '0004-01-27', TIMESTAMP '0004-01-27 14:30:00', 'x'),
            (5, NULL, NULL, 'x'),
            (6, DATE '0013-01-27', TIMESTAMP '0013-01-27 14:30:00', 'x'),
            (7, DATE '1930-04-01', NULL, 'x')) v(id, day, moment, note)",
    )
    .unwrap();
    t
}

fn condition(column: &str, op: FilterOp, value: Value) -> ViewSpec {
    ViewSpec { table: "days".into(), filters: vec![Filter { column: column.into(), op, value }], ..Default::default() }
}

/// The records of `days` that the condition keeps; `None` when it is refused.
fn kept(t: &mut TempWb, column: &str, op: FilterOp, value: Value) -> Option<Vec<i64>> {
    let view = t.wb.open_view(condition(column, op, value)).ok()?.view_id;
    let ids = all_rows(&t.wb, view).iter().map(|r| r[0].as_i64().unwrap()).collect();
    t.wb.close_view(view);
    Some(ids)
}

#[test]
fn issue_163_a_filter_reads_a_date_as_a_typed_date() {
    use FilterOp::*;
    let mut t = days();
    for (locale, column, op, text, want) in [
        ("en-US", "day", Eq, "4/1/27", vec![2]),
        ("en-US", "day", Eq, "4/1/2027", vec![2]),
        ("en-US", "day", Eq, " 4-1-27 ", vec![2]),
        ("en-US", "day", Eq, "4/1/29", vec![3]),
        ("en-US", "day", Eq, "4/1/30", vec![7]),
        ("en-US", "day", Neq, "4/1/27", vec![1, 3, 4, 5, 6, 7]),
        ("en-US", "day", Gt, "4/1/27", vec![3]),
        ("en-US", "day", Gte, "4/1/27", vec![2, 3]),
        ("en-US", "day", Lt, "4/1/27", vec![1, 4, 6, 7]),
        ("en-US", "day", Lte, "4/1/27", vec![1, 2, 4, 6, 7]),
        ("en-GB", "day", Eq, "4/1/27", vec![1]),
        ("en-GB", "day", Lt, "13/1/27", vec![1, 4, 6, 7]),
        ("en-US", "moment", Eq, "4/1/27 14:30", vec![2]),
        ("en-US", "moment", Gte, "4/1/27", vec![2]),
        ("en-US", "moment", Eq, "2027-01-04 2:30 pm", vec![3]),
        ("en-GB", "moment", Eq, "4/1/27 14:30", vec![3]),
    ] {
        speak(&mut t, "days", locale);
        assert_eq!(kept(&mut t, column, op, json!(text)), Some(want), "{column} {op:?} {text} in {locale}");
    }
}

#[test]
fn issue_163_the_query_of_a_filtered_view_keeps_the_rows_of_the_view() {
    let t = days();
    let sql = t.wb.view_sql(&condition("day", FilterOp::Eq, json!("4/1/27"))).unwrap();
    let ids: Vec<Value> = t.wb.preview_query(&sql, 10).unwrap().rows.into_iter().map(|r| r[0].clone()).collect();
    assert_eq!(ids, [json!(2)], "{sql}");
}

#[test]
fn issue_163_a_filter_for_no_date_is_refused_or_keeps_nothing() {
    let mut t = days();
    // Month first, 13/1/27 is no date: not a day of the year 13.
    for op in [FilterOp::Eq, FilterOp::Lte] {
        let ids = kept(&mut t, "day", op, json!("13/1/27"));
        assert!(ids.as_ref().is_none_or(Vec::is_empty), "{op:?}: {ids:?}");
    }
}

#[test]
fn issue_162_and_163_a_filter_does_not_drop_an_offset() {
    let mut t = days();
    // 14:30 at +05:30 is 9:00 UTC, which record 1 holds. Record 3 holds 14:30.
    let ids = kept(&mut t, "moment", FilterOp::Eq, json!("2027-01-04T14:30:00+05:30"));
    assert!(ids.is_none() || ids == Some(vec![1]), "{ids:?}");
}

#[test]
fn filters_that_are_right_today_keep_their_rows() {
    use FilterOp::*;
    let mut t = days();
    for locale in ["en-US", "en-GB"] {
        speak(&mut t, "days", locale);
        for (column, op, value, want) in [
            ("day", Eq, json!("2027-01-04"), vec![1]),
            ("day", Eq, json!(" 2027-01-04 "), vec![1]),
            ("day", Eq, json!("2027/1/4"), vec![1]),
            ("day", Eq, json!("2027-01-04T00:00:00Z"), vec![1]),
            ("day", Gte, json!("2027-04-01"), vec![2, 3]),
            // Four digits are the year that was written.
            ("day", Eq, json!("0004-01-27"), vec![4]),
            ("day", Lt, json!("infinity"), vec![1, 2, 3, 4, 6, 7]),
            ("moment", Eq, json!("2027-01-04 14:30:00"), vec![3]),
            ("moment", Eq, json!("2027-01-04T14:30:00Z"), vec![3]),
            ("moment", Eq, json!("2027-01-04 14:30:00 UTC"), vec![3]),
            ("moment", Gte, json!("2027-01-04"), vec![1, 2, 3]),
            // Values picked from the list, and parts of the text a cell shows.
            ("day", In, json!(["2027-04-01", null]), vec![2, 5]),
            // Record 4 holds 0004-01-27.
            ("day", Contains, json!("04-01"), vec![2, 3, 4, 7]),
            ("day", StartsWith, json!("2027"), vec![1, 2]),
            ("day", IsEmpty, Value::Null, vec![5]),
            ("day", NotEmpty, Value::Null, vec![1, 2, 3, 4, 6, 7]),
            // A condition without a value yet.
            ("day", Eq, json!(""), vec![]),
            ("day", Eq, Value::Null, vec![]),
            // A text column is compared as text.
            ("note", Eq, json!("4/1/27"), vec![1]),
        ] {
            assert_eq!(kept(&mut t, column, op, value.clone()), Some(want), "{column} {op:?} {value} in {locale}");
        }
        let ids = kept(&mut t, "day", Eq, json!("soon"));
        assert!(ids.as_ref().is_none_or(Vec::is_empty), "refused, or nothing: {ids:?}");
    }
}
