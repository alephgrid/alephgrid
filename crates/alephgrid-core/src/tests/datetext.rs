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

#[test]
fn a_filter_on_days_that_begins_with_the_year_leaves_out_the_time_as_before() {
    use FilterOp::*;
    let mut t = days();
    for (op, text, want) in [
        (Eq, "2027-01-04 14:30", vec![1]),
        (Eq, "2027-01-04T14:30:00", vec![1]),
        (Eq, "2027-01-04T14:30:00+05:30", vec![1]),
        (Gte, "2027-01-04 14:30", vec![1, 2, 3]),
        (Lt, "2027-01-04 14:30", vec![4, 6, 7]),
    ] {
        assert_eq!(kept(&mut t, "day", op, json!(text)), Some(want), "{op:?} {text}");
    }
}

/// `visits`: a visit on each of the days that `4/1/27` may be, one more, and how many came.
fn visits() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query(
        "visits",
        "SELECT * FROM (VALUES (1, DATE '2027-01-04', TIMESTAMP '2027-01-04 09:00:00', 'a', 10), (2, DATE '2027-04-01', TIMESTAMP '2027-04-01 14:30:00', 'b', 200), (3, DATE '0004-01-27', NULL, 'c', 3000)) v(id, day, moment, who, n)",
    )
    .unwrap();
    t
}

fn on_the_day() -> Vec<Filter> {
    vec![Filter { column: "day".into(), op: FilterOp::Eq, value: json!("4/1/27") }]
}

#[test]
fn everything_that_filters_a_table_reads_a_date_as_a_typed_date() {
    use crate::analysis::{Aggregate, AnalysisSpec};
    use crate::reports::Measure;
    let mut t = visits();
    for (locale, n, who) in [("en-US", 200.0, "b"), ("en-GB", 10.0, "a")] {
        speak(&mut t, "visits", locale);
        let r = t.wb.reader().unwrap();
        let columns = ["id".to_string(), "n".to_string()];
        let points = r.table_points("visits", &columns, &on_the_day()).unwrap();
        assert_eq!(points.points.iter().map(|p| p[1]).collect::<Vec<_>>(), [n], "points in {locale}");
        let boxes = r.table_boxes("visits", "n", Some("who"), &on_the_day()).unwrap();
        assert_eq!(boxes.iter().map(|b| b.median).collect::<Vec<_>>(), [n], "boxes in {locale}");
        let buckets = r.table_buckets("visits", "n", &on_the_day(), Some(1), None).unwrap().unwrap();
        assert_eq!((buckets.counts.iter().sum::<u64>(), buckets.low), (1, n), "buckets in {locale}");
        let spec = ViewSpec { filters: on_the_day(), ..spec("visits") };
        let values = r.column_values(&spec, "who", "", 10).unwrap();
        assert_eq!(values.values.iter().map(|v| v.value.clone()).collect::<Vec<_>>(), [Some(who.to_string())], "values in {locale}");
        let measures = vec![Measure { aggregate: Aggregate::Sum, value: Some("n".into()), name: "came".into() }];
        let report = AnalysisSpec::Report { table: "visits".into(), groups: vec!["who".into()], measures, calculated: vec![], totals: false, filters: on_the_day(), pivot: None };
        let rows = t.wb.analyze(&report).unwrap().result.rows;
        assert_eq!((rows.len(), &rows[0][0]), (1, &json!(who)), "a report in {locale}");
    }
}

/// What is kept of filtered rows goes by how the date was read, not only by what was written.
#[test]
fn rows_that_were_kept_follow_the_language_of_the_dates() {
    use crate::analysis::Aggregate;
    use crate::{PivotField, PivotShow, PivotSource, PivotSpec, PivotValue};
    let mut t = visits();
    speak(&mut t, "visits", "en-US");
    let own = t.wb.open_view(ViewSpec { filters: on_the_day(), ..spec("visits") }).unwrap().view_id;
    let sheet = t.wb.sheet_table("visits").unwrap().unwrap().sheet;
    // A slicer on the day, so that a pivot goes by the filter too.
    let place = crate::slicers::SlicerPlace { row: 0, column: 12, width: 200, height: 200 };
    t.wb.add_slicer(sheet, "visits", "day", place).unwrap();
    t.wb.set_table_view("visits", ViewSpec { filters: on_the_day(), ..spec("visits") }).unwrap();
    // E is `n`: by address a formula reads the records shown.
    t.wb.set_sheet_cells(sheet, &[sheet_input(0, 9, "=SUM(E2:E50)")]).unwrap();
    let field = |c: &str| PivotField { column: c.into(), items: None, sort: Default::default() };
    let sum = PivotValue { aggregate: Aggregate::Sum, column: Some("n".into()), name: None, format: None, show: PivotShow::Plain };
    let source = PivotSource::Table { table: "visits".into() };
    let pivot = PivotSpec { source, rows: vec![field("who")], columns: vec![], values: vec![sum], filters: vec![], subtotals: true, total_row: true, total_column: true, slicers: true };
    let made = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.create_pivot(Some(made), (0, 0), pivot).unwrap();
    let shared = t.wb.reader().unwrap().sheets_with_tables().unwrap().into_iter().flat_map(|s| s.tables.unwrap_or_default()).find(|i| i.name == "visits").unwrap().view_id;
    let seen = |t: &TempWb| {
        let ids = |view| all_rows(&t.wb, view).iter().map(|r| r[0].as_i64().unwrap()).collect::<Vec<_>>();
        let area = t.wb.sheet_pivots(made).unwrap()[0].area;
        (ids(own), ids(shared), cell_text(&t.wb, sheet, 0, 9).unwrap(), cell_text(&t.wb, made, area.row + area.rows - 1, 1).unwrap())
    };
    let of = |id: i64, n: &str| (vec![id], vec![id], n.to_string(), n.to_string());
    assert_eq!(seen(&t), of(2, "200"));
    speak(&mut t, "visits", "en-GB");
    assert_eq!(seen(&t), of(1, "10"));
    speak(&mut t, "visits", "en-US");
    assert_eq!(seen(&t), of(2, "200"));
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(seen(&t), of(1, "10"));
    // A changed cell is added to what is shown now.
    t.wb.edit(own, &[edit(0, "n", "11")]).unwrap();
    assert_eq!(seen(&t), of(1, "11"));
}

/// `visits` with a slicer on the day, a formula in J1 that adds up the records shown, and a pivot
/// that does it on the sheet `Report`; both sheets.
fn followed(day: &str) -> (TempWb, u32, u32) {
    use crate::{PivotField, PivotShow, PivotSource, PivotSpec, PivotValue};
    let mut t = visits();
    let sheet = t.wb.sheet_table("visits").unwrap().unwrap().sheet;
    let place = crate::slicers::SlicerPlace { row: 0, column: 12, width: 200, height: 200 };
    t.wb.add_slicer(sheet, "visits", "day", place).unwrap();
    t.wb.set_table_view("visits", ViewSpec { filters: vec![equals("day", day)], ..spec("visits") }).unwrap();
    t.wb.set_sheet_cells(sheet, &[sheet_input(0, 9, "=SUM(E2:E50)")]).unwrap();
    let sum = PivotValue { aggregate: crate::analysis::Aggregate::Sum, column: Some("n".into()), name: None, format: None, show: PivotShow::Plain };
    let rows = vec![PivotField { column: "who".into(), items: None, sort: Default::default() }];
    let pivot = PivotSpec { source: PivotSource::Table { table: "visits".into() }, rows, columns: vec![], values: vec![sum], filters: vec![], subtotals: true, total_row: true, total_column: true, slicers: true };
    let made = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.create_pivot(Some(made), (0, 0), pivot).unwrap();
    (t, sheet, made)
}

fn equals(column: &str, text: &str) -> Filter {
    Filter { column: column.into(), op: FilterOp::Eq, value: json!(text) }
}

/// The formula and the total of the pivot in [`followed`].
fn followers(t: &TempWb, sheet: u32, made: u32) -> (String, String) {
    let area = t.wb.sheet_pivots(made).unwrap()[0].area;
    (cell_text(&t.wb, sheet, 0, 9).unwrap(), cell_text(&t.wb, made, area.row + area.rows - 1, 1).unwrap().replace(',', ""))
}

/// The part of a pivot's mark that 0.6.0 made of the filter in [`followed`].
fn mark(day: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(&(vec![equals("day", day)], vec![None::<String>])).unwrap().hash(&mut h);
    format!("#{:x}", h.finish())
}

/// Leave the workbook as 0.6.0 saved it with a filter on `4/1/27`: with the results for the day
/// in the year 4, and without a word of how the date was read.
fn as_saved_by_0_6_0(t: &mut TempWb) {
    let written = crate::storage::meta_get(&t.wb.conn, "pivot_written").unwrap().unwrap();
    assert!(written.contains(&mark("0004-01-27")), "the mark of a pivot whose filter reads as before is as before: {written}");
    crate::storage::meta_set(&t.wb.conn, "pivot_written", &written.replace(&mark("0004-01-27"), &mark("4/1/27"))).unwrap();
    assert_eq!(t.wb.conn.execute("UPDATE _rf_sheet_tables SET view = replace(view, '0004-01-27', '4/1/27')", []).unwrap(), 1);
    t.reopen();
}

#[test]
fn a_pivot_and_a_formula_saved_by_0_6_0_follow_the_filter_after_the_next_change() {
    let (mut t, sheet, made) = followed("0004-01-27");
    let of = |n: &str| (n.to_string(), n.to_string());
    assert_eq!(followers(&t, sheet, made), of("3000"));
    as_saved_by_0_6_0(&mut t);
    assert_eq!(followers(&t, sheet, made), of("3000"));
    // Any change will do.
    t.wb.set_sheet_cells(made, &[sheet_input(30, 5, "x")]).unwrap();
    assert_eq!(followers(&t, sheet, made), of("200"));
    // Once is enough: the values are right from then on, also after opening again.
    t.reopen();
    t.wb.set_sheet_cells(made, &[sheet_input(30, 5, "y")]).unwrap();
    assert_eq!(followers(&t, sheet, made), of("200"));
}

/// The rows of the Table `days` under a saved view that holds `f`, which could be set before.
fn kept_as_saved(t: &mut TempWb, f: &Filter) -> Vec<i64> {
    let view = ViewSpec { filters: vec![f.clone()], ..spec("days") };
    let saved = t.wb.save_view(None, "saved", view, Default::default()).unwrap();
    let id = t.wb.open_view(saved.spec).unwrap().view_id;
    let ids = all_rows(&t.wb, id).iter().map(|r| r[0].as_i64().unwrap()).collect();
    t.wb.close_view(id);
    t.wb.delete_saved_view(&saved.id).unwrap();
    ids
}

#[test]
fn a_saved_filter_whose_text_is_no_date_opens_and_hides_no_row_with_not_equals() {
    use FilterOp::*;
    let mut t = days();
    for (column, text) in [("day", "13/1/27"), ("day", "soon"), ("day", "2027-13-01"), ("moment", "13/1/27"), ("moment", "2027-01-04 14:30:00 Asia/Kolkata"), ("moment", "2027-02-30 14:30")] {
        for op in [Neq, Eq, Gt, Gte, Lt, Lte] {
            let want = if op == Neq { vec![1, 2, 3, 4, 5, 6, 7] } else { vec![] };
            let f = Filter { column: column.into(), op, value: json!(text) };
            assert_eq!(kept_as_saved(&mut t, &f), want, "{column} {op:?} {text}");
        }
    }
    // The text of no value yet, and a date: as before.
    assert_eq!(kept(&mut t, "day", Neq, json!("")), Some(vec![1, 2, 3, 4, 6, 7]));
    assert_eq!(kept(&mut t, "moment", Neq, json!("2027-01-04 14:30:00")), Some(vec![1, 2, 4, 5, 6, 7]));
}

#[test]
fn text_that_begins_with_the_year_is_read_as_before_with_every_separator() {
    use FilterOp::*;
    let mut t = days();
    for locale in ["en-US", "en-GB"] {
        speak(&mut t, "days", locale);
        for (column, op, text, want) in [
            ("day", Eq, "2027 01 04", vec![1]),
            ("day", Eq, r"2027\01\04", vec![1]),
            ("day", Eq, "2027/01/04", vec![1]),
            ("day", Eq, "2027 1 4 14:30", vec![1]),
            ("day", Gte, r" 2027\4\1 ", vec![2, 3]),
            ("moment", Eq, "2027 01 04 14:30:00", vec![3]),
            ("moment", Eq, r"2027\01\04 14:30", vec![3]),
            ("moment", Eq, "2027/01/04T14:30:00", vec![3]),
            ("moment", Gte, "2027 04 01", vec![2]),
            ("moment", Gte, r"2027\04\01", vec![2]),
            // An offset counts here too.
            ("moment", Eq, "2027 01 04 14:30:00+05:30", vec![1]),
        ] {
            assert_eq!(kept(&mut t, column, op, json!(text)), Some(want), "{column} {op:?} {text} in {locale}");
        }
    }
}

#[test]
fn other_names_of_utc_mean_utc_in_a_filter_and_where_a_time_is_typed() {
    let mut t = days();
    let mut o = orders();
    let v = o.wb.open_view(spec("orders")).unwrap().view_id;
    for zone in ["GMT", "gmt", "UT", "ut", "Etc/UTC", "ETC/utc", "UTC", "Z"] {
        let text = format!("2027-01-04 14:30:00 {zone}");
        assert_eq!(kept(&mut t, "moment", FilterOp::Eq, json!(text)), Some(vec![3]), "{text}");
        o.wb.edit(v, &[edit(1, "moment", "2020-01-01")]).unwrap();
        o.wb.edit(v, &[edit(1, "moment", &text)]).unwrap();
        assert_eq!(held(&o, "moment", 1), json!("2027-01-04 14:30:00"), "{text}");
    }
}

#[test]
fn an_offset_after_a_tab_or_a_new_line_counts() {
    let mut t = orders();
    let v = t.wb.open_view(spec("orders")).unwrap().view_id;
    for space in ["\t", "\n", " \t"] {
        t.wb.edit(v, &[edit(1, "moment", "2020-01-01")]).unwrap();
        t.wb.edit(v, &[edit(1, "moment", &format!("2027-01-04{space}14:30:00+05:30"))]).unwrap();
        assert_eq!(held(&t, "moment", 1), json!("2027-01-04 09:00:00"), "{space:?}");
    }
}

#[test]
fn a_new_filter_whose_text_is_no_date_is_refused_and_one_that_was_there_stays() {
    use FilterOp::*;
    let mut t = days();
    let with = |filters: Vec<Filter>| ViewSpec { filters, ..spec("days") };
    let at = |column: &str, op, text: &str| Filter { column: column.into(), op, value: json!(text) };
    let own = t.wb.open_view(spec("days")).unwrap().view_id;
    for (column, text, is) in [("day", "13/1/27", "a date"), ("day", "2027-13-01", "a date"), ("moment", "13/1/27 14:30", "a date and time"), ("moment", "2027-01-04 14:30:00 Asia/Kolkata", "a date and time")] {
        for op in [Eq, Neq, Gt, Gte, Lt, Lte] {
            let want = format!("{text:?} is not {is}, which {column:?} holds");
            let bad = with(vec![at(column, op, text)]);
            assert_eq!(t.wb.set_table_view("days", bad.clone()).unwrap_err().to_string(), want);
            assert_eq!(t.wb.open_view(bad.clone()).unwrap_err().to_string(), want);
            assert_eq!(t.wb.reader().unwrap().open_view(bad.clone()).unwrap_err().to_string(), want);
            assert_eq!(t.wb.update_view(own, bad).unwrap_err().to_string(), want);
        }
        // Parts of what a cell shows are no dates.
        t.wb.open_view(with(vec![at(column, Contains, text), at(column, StartsWith, text), at(column, NotContains, text)])).unwrap();
    }
    assert!(t.wb.sheet_table("days").unwrap().unwrap().view.filters.is_empty());
    // Shown day first, it is one.
    speak(&mut t, "days", "en-GB");
    t.wb.set_table_view("days", with(vec![at("day", Neq, "13/1/27")])).unwrap();
    speak(&mut t, "days", "en-US");
    // The Table is sorted and filtered further with it.
    let more = with(vec![at("day", Neq, "13/1/27"), at("id", Gt, "1")]);
    t.wb.set_table_view("days", more.clone()).unwrap();
    t.wb.open_view(more.clone()).unwrap();
    // One that is changed is new.
    assert!(t.wb.set_table_view("days", with(vec![at("day", Neq, "14/1/27")])).is_err());
    // A saved view is still shown to everyone.
    t.wb.save_view(None, "old", more.clone(), Default::default()).unwrap();
    t.wb.set_table_view("days", spec("days")).unwrap();
    t.wb.set_table_view("days", more).unwrap();
}

#[test]
fn a_report_that_names_the_table_in_other_letters_reads_the_date_the_same() {
    use crate::analysis::{Aggregate, AnalysisSpec};
    let mut t = visits();
    speak(&mut t, "visits", "en-GB");
    for table in ["visits", "Visits"] {
        let measures = vec![crate::reports::Measure { aggregate: Aggregate::Sum, value: Some("n".into()), name: "came".into() }];
        let report = AnalysisSpec::Report { table: table.into(), groups: vec!["who".into()], measures, calculated: vec![], totals: false, filters: on_the_day(), pivot: None };
        let rows = t.wb.analyze(&report).unwrap().result.rows;
        assert_eq!(rows.iter().map(|r| r[0].clone()).collect::<Vec<_>>(), [json!("a")], "{table}");
    }
}

/// What the server does after it opened a workbook: nobody changes anything.
fn settle_after_opening(t: &mut TempWb) {
    if t.wb.renew_filter_dates().unwrap() {
        t.wb.calculate_pivots().unwrap();
    }
    while let Some(results) = t.wb.reader().unwrap().waiting_results().unwrap() {
        t.wb.store_results(results).unwrap();
    }
}

/// Everything in `_rf_meta`.
fn notes(t: &TempWb) -> Vec<(String, String)> {
    let mut stmt = t.wb.conn.prepare("SELECT key, value FROM _rf_meta ORDER BY key").unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

#[test]
fn a_pivot_and_a_formula_saved_by_0_6_0_are_renewed_after_opening_without_a_change() {
    let (mut t, sheet, made) = followed("0004-01-27");
    // Where no filter is read otherwise, opening notes nothing.
    t.reopen();
    let before = notes(&t);
    assert!(!t.wb.renew_filter_dates().unwrap());
    assert_eq!((notes(&t), t.wb.waiting_cells()), (before, 0));

    let of = |n: &str| (n.to_string(), n.to_string());
    as_saved_by_0_6_0(&mut t);
    let revision = t.wb.revision().unwrap();
    assert!(t.wb.renew_filter_dates().unwrap());
    // Until they are worked out, both say that they are old.
    assert_eq!((t.wb.waiting_cells(), t.wb.sheet_pivots(made).unwrap()[0].stale), (1, true));
    assert_eq!(followers(&t, sheet, made), of("3000"));
    // Closed before that, it goes on from there.
    t.reopen();
    settle_after_opening(&mut t);
    assert_eq!(followers(&t, sheet, made), of("200"));
    assert_eq!((t.wb.waiting_cells(), t.wb.sheet_pivots(made).unwrap()[0].stale), (0, false));
    assert_eq!(t.wb.revision().unwrap(), revision, "nobody changed the workbook");
    // Once.
    t.reopen();
    let before = notes(&t);
    assert!(!t.wb.renew_filter_dates().unwrap());
    assert_eq!((notes(&t), t.wb.waiting_cells()), (before, 0));
}

#[test]
fn what_0_6_0_saves_after_a_later_version_is_renewed_again() {
    for any_change in [false, true] {
        let (mut t, sheet, made) = followed("4/1/27");
        let of = |n: &str| (n.to_string(), n.to_string());
        assert_eq!(followers(&t, sheet, made), of("200"));
        // It changes something: a revision more, its own mark and its own result.
        let written = crate::storage::meta_get(&t.wb.conn, "pivot_written").unwrap().unwrap();
        let now = written[written.find('#').unwrap()..].split('"').next().unwrap().to_string();
        crate::storage::meta_set(&t.wb.conn, "pivot_written", &written.replace(&now, &mark("4/1/27"))).unwrap();
        assert_eq!(t.wb.conn.execute("UPDATE _rf_table_cells SET num = 3000 WHERE num = 200", []).unwrap(), 1);
        t.wb.conn.execute("UPDATE _rf_meta SET value = CAST(CAST(value AS BIGINT) + 1 AS VARCHAR) WHERE key = 'revision'", []).unwrap();
        t.reopen();
        if any_change {
            t.wb.set_sheet_cells(made, &[sheet_input(30, 5, "x")]).unwrap();
        } else {
            assert!(t.wb.renew_filter_dates().unwrap(), "the pivot");
            assert_eq!(t.wb.waiting_cells(), 1);
            settle_after_opening(&mut t);
        }
        let saved: f64 = t.wb.conn.query_row("SELECT num FROM _rf_table_cells", [], |r| r.get(0)).unwrap();
        assert_eq!(saved, 200.0);
        assert_eq!(followers(&t, sheet, made), of("200"));
    }
}

#[test]
fn a_not_equals_filter_on_no_day_is_known_to_keep_other_rows_than_before() {
    let f = |text: &str| Filter { column: "day".into(), op: FilterOp::Neq, value: json!(text) };
    for (text, anew) in [("2027-13-01", true), ("2027-02-30", true), ("13/1/27", true), ("2027-01-04", false), ("2027/1/4", false), ("", false)] {
        assert_eq!(crate::reads::read_anew(crate::model::Kind::Date, &f(text), false), anew, "{text}");
    }
}

#[test]
fn midnight_in_utc_typed_into_a_column_of_days_is_that_day() {
    let mut t = orders();
    let v = t.wb.open_view(spec("orders")).unwrap().view_id;
    for text in ["2027-01-04 00:00 UTC", "2027-01-04T00:00:00 utc", "2027-01-04 00:00 GMT", "2027-01-04 00:00:00 Etc/UTC"] {
        t.wb.edit(v, &[edit(1, "day", "2020-01-01")]).unwrap();
        t.wb.edit(v, &[edit(1, "day", text)]).unwrap();
        assert_eq!(held(&t, "day", 1), json!("2027-01-04"), "{text}");
    }
    // Any other time is refused, as before.
    assert!(t.wb.edit(v, &[edit(1, "day", "2027-01-04 14:30 UTC")]).is_err());
}

#[test]
fn a_view_that_was_open_can_be_downloaded_after_its_column_is_shown_otherwise() {
    let mut t = days();
    speak(&mut t, "days", "en-GB");
    let own = condition("day", FilterOp::Neq, json!("13/1/27"));
    t.wb.open_view(own.clone()).unwrap();
    speak(&mut t, "days", "en-US");
    let r = t.wb.reader().unwrap();
    assert!(r.open_view(own.clone()).is_err());
    assert_eq!(r.open_view_again(own).unwrap().row_count, 7);
}

/// A view that someone closes while the marks are written leaves a scratch table. It is dropped
/// after the change: a transaction writes one database.
#[test]
fn a_view_closed_while_old_results_are_marked_does_not_take_the_marks_back() {
    let (mut t, sheet, made) = followed("0004-01-27");
    as_saved_by_0_6_0(&mut t);
    let id = t.wb.open_view(ViewSpec { filters: vec![Filter { column: "n".into(), op: FilterOp::Gt, value: json!(5) }], ..spec("visits") }).unwrap().view_id;
    let scratch = |t: &TempWb| t.wb.conn.query_row("SELECT count(*) FROM duckdb_tables() WHERE database_name = ?", [crate::catalog::SCRATCH], |r| r.get::<_, i64>(0)).unwrap();
    let had = scratch(&t);
    assert!(had > 0);
    let shared = t.wb.shared.clone();
    crate::faults::run_at("mark_dates", move || drop(shared.remove_view(id)));
    assert!(t.wb.renew_filter_dates().unwrap());
    assert_eq!((t.wb.waiting_cells(), t.wb.sheet_pivots(made).unwrap()[0].stale), (1, true));
    settle_after_opening(&mut t);
    assert_eq!(followers(&t, sheet, made), ("200".to_string(), "200".to_string()));
    assert!(scratch(&t) < had, "the closed view's table is gone");
}

#[test]
fn old_results_are_marked_again_after_a_fault_or_a_panic() {
    for (panics, reopened) in [(true, true), (true, false), (false, true), (false, false)] {
        let (mut t, sheet, made) = followed("0004-01-27");
        as_saved_by_0_6_0(&mut t);
        let before = notes(&t);
        if panics {
            crate::faults::run_at("mark_dates", || panic!("a bug while marking"));
        } else {
            crate::faults::fail_next("mark_dates");
        }
        assert!(t.wb.renew_filter_dates().is_err());
        // Nothing of it stays, in the file or in memory, and the writer takes changes.
        assert_eq!((notes(&t), t.wb.waiting_cells(), t.wb.in_txn()), (before, 0, false));
        assert!(!crate::workbook::take_back(&t.wb.conn).unwrap(), "no transaction is left open");
        if reopened {
            t.reopen();
            settle_after_opening(&mut t);
        } else {
            t.wb.set_sheet_cells(made, &[sheet_input(30, 5, "x")]).unwrap();
        }
        assert_eq!(followers(&t, sheet, made), ("200".to_string(), "200".to_string()), "panics: {panics}, reopened: {reopened}");
    }
}
