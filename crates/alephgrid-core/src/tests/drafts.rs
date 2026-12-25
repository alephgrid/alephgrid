//! What people change in a connected Table (`drafts.rs`): refused while it is read-only, kept
//! aside with write-back on, carried over a refresh, and sent as one change.

use super::*;
use crate::changeset::ChangeOp;
use crate::drafts::DraftAt;
use crate::sources::{NewLink, RefreshFacts};
use serde_json::json;

fn parquet(t: &TempWb, name: &str, select: &str) -> std::path::PathBuf {
    let path = t.dir.path().join(name);
    let c = duckdb::Connection::open_in_memory().unwrap();
    c.execute_batch(&format!("COPY ({select}) TO {} (FORMAT parquet)", crate::sql::lit(&path.to_string_lossy()))).unwrap();
    path
}

/// `orders`: ids 1 to 10, city `c1` to `c10`.
fn linked(write_back: bool) -> (TempWb, String) {
    linked_kind("postgres", write_back)
}

fn linked_kind(kind: &str, write_back: bool) -> (TempWb, String) {
    let mut t = TempWb::new();
    let file = parquet(&t, "a.parquet", "SELECT i::BIGINT AS id, 'c' || i AS city FROM range(1, 11) r(i)");
    let columns = vec![("id".to_string(), "bigint".to_string(), true), ("city".to_string(), "text".to_string(), false)];
    let link = NewLink { connection: "c1", kind, schema: "public", source_table: "orders", view: false, columns: &columns, updated_column: None, snapshot: None, high_water: None, source_rows: 10, query: None };
    let (_, saved) = t.wb.link_source(&file, "orders", link, "user:owner").unwrap();
    if write_back {
        t.wb.set_source_writeback(&saved.id, true, "user:owner").unwrap();
    }
    (t, saved.id)
}

fn view(t: &TempWb) -> u64 {
    t.wb.shared().table_view("orders").id
}

fn edit(record: Option<i64>, row: u64, column: &str, value: &str) -> CellEdit {
    CellEdit { row, column: column.into(), value: Some(value.into()), record, base: None }
}

/// As a person's WebSocket change: one committed step, under the guard.
fn person<T>(t: &mut TempWb, f: impl FnOnce(&mut Workbook) -> anyhow::Result<T>) -> anyhow::Result<T> {
    let mut out = None;
    t.wb.mutate(crate::Mutation { id: None, op: "edit", actor: Some("user:p"), summary: String::new() }, None, |wb| {
        out = Some(wb.guarding_sources(f)?);
        Ok(json!(null))
    })?;
    Ok(out.unwrap())
}

fn city(t: &mut TempWb, id: i64) -> serde_json::Value {
    t.wb.run_query(&format!("SELECT city FROM orders WHERE id = {id}"), &[], 1).unwrap().rows[0][0].clone()
}

#[test]
fn a_read_only_connected_table_refuses_people() {
    let (mut t, _) = linked(false);
    let v = view(&t);
    let refused = [
        person(&mut t, |wb| wb.edit(v, &[edit(Some(0), 0, "city", "x")]).map(|_| ())),
        person(&mut t, |wb| wb.insert_rows(v, 0, 1).map(|_| ())),
        person(&mut t, |wb| wb.delete_records(v, 0, &[0]).map(|_| ())),
    ];
    for r in refused {
        let e = r.unwrap_err().to_string();
        assert!(e.contains("Make an editable copy, or turn on write-back"), "{e}");
    }
    assert_eq!(city(&mut t, 1), json!("c1"));
}

#[test]
fn a_source_that_is_only_read_does_not_offer_write_back() {
    for kind in ["mysql", "redshift", "adbc"] {
        let (mut t, _) = linked_kind(kind, false);
        let v = view(&t);
        let e = person(&mut t, |wb| wb.edit(v, &[edit(Some(0), 0, "city", "x")]).map(|_| ())).unwrap_err().to_string();
        assert!(e.contains("nothing is written back to this source") && !e.contains("turn on"), "{kind}: {e}");
    }
}

#[test]
fn drafts_wait_beside_the_copy_and_undo_takes_them_back() {
    let (mut t, _) = linked(true);
    let v = view(&t);
    person(&mut t, |wb| wb.edit(v, &[edit(Some(0), 0, "city", "Oslo"), edit(Some(1), 1, "city", "c2")])).unwrap();
    let d = t.wb.source_drafts("orders").unwrap();
    assert_eq!((d.cells.len(), d.rows), (1, 1), "a value typed again as it was is no change");
    assert_eq!((d.cells[0].before.as_deref(), d.cells[0].after.as_deref(), d.cells[0].key.as_str()), (Some("c1"), Some("Oslo"), "id=1"));
    assert_eq!(city(&mut t, 1), json!("c1"), "the copy of the source stays");
    // The key names the row at the source.
    assert!(person(&mut t, |wb| wb.edit(v, &[edit(Some(2), 2, "id", "99")])).is_err());
    // A new row and a deleted one.
    person(&mut t, |wb| wb.edit(v, &[edit(None, 10, "id", "11"), edit(None, 10, "city", "New")])).unwrap();
    person(&mut t, |wb| wb.delete_records(v, 4, &[4])).unwrap();
    let d = t.wb.source_drafts("orders").unwrap();
    assert_eq!((d.inserts.len(), d.deletes.len(), d.rows), (1, 1, 3));
    // The review shows the whole row that goes.
    let told: Vec<_> = d.deletes[0].values.iter().map(|v| (v.column.as_str(), v.value.as_deref())).collect();
    assert_eq!(told, [("id", Some("5")), ("city", Some("c5"))]);
    t.wb.acting_as("user:p", |wb| wb.undo_step(None, false)).unwrap().unwrap();
    assert_eq!(t.wb.source_drafts("orders").unwrap().deletes.len(), 0);
}

#[test]
fn a_locked_sheet_holds_waiting_changes_against_undo_and_redo() {
    let (mut t, _) = linked(true);
    let v = view(&t);
    person(&mut t, |wb| wb.edit(v, &[edit(Some(0), 0, "city", "Oslo")])).unwrap();
    let step = t.wb.steps(1).unwrap().steps[0].step;
    let sheet = t.wb.sheet_table("orders").unwrap().unwrap().sheet;
    for (redo, waiting) in [(false, 1), (true, 0)] {
        t.wb.set_sheet_locks(sheet, crate::SheetLocks { sheet: true, ..Default::default() }).unwrap();
        let e = format!("{:#}", t.wb.undo_step(Some(step), redo).unwrap_err());
        assert!(e.contains("lies on a locked sheet"), "{e}");
        assert_eq!(t.wb.source_drafts("orders").unwrap().cells.len(), waiting);
        t.wb.set_sheet_locks(sheet, Default::default()).unwrap();
        t.wb.undo_step(Some(step), redo).unwrap();
        assert_eq!(t.wb.source_drafts("orders").unwrap().cells.len(), 1 - waiting);
    }
}

/// A refresh that a person asked for is theirs, and cannot be undone. One that a schedule started
/// is not: their Undo still takes back what they did.
#[test]
fn undo_passes_over_a_scheduled_refresh_only() {
    for scheduled in [true, false] {
        let (mut t, id) = linked(false);
        t.wb.with_sheets(|s| s.create("Notes")).unwrap();
        let notes = t.wb.sheets().list().iter().position(|s| s.name == "Notes").unwrap() as u32;
        t.wb.acting_as("user:p", |wb| wb.set_sheet_cells(notes, &[sheet_input(0, 0, "mine")])).unwrap();
        let file = parquet(&t, "again.parquet", "SELECT i::BIGINT AS id, 'new' || i AS city FROM range(1, 11) r(i)");
        t.wb.refresh_source(&id, &file, RefreshFacts { mode: "full", snapshot: None, high_water: None, source_rows: 10, scheduled }, "user:p").unwrap();
        let undone = t.wb.acting_as("user:p", |wb| wb.undo_step(None, false));
        if scheduled {
            undone.unwrap().unwrap();
        } else {
            let e = undone.unwrap_err().to_string();
            assert!(e.contains("cannot be undone: it read the table's rows from their source again"), "{e}");
        }
        assert_eq!(cell_text(&t.wb, notes, 0, 0).is_none(), scheduled);
    }
}

#[test]
fn a_refresh_keeps_drafts_and_marks_what_changed_at_the_source() {
    let (mut t, id) = linked(true);
    let v = view(&t);
    person(&mut t, |wb| wb.edit(v, &[edit(Some(0), 0, "city", "Mine"), edit(Some(1), 1, "city", "Also mine"), edit(Some(2), 2, "city", "Same")])).unwrap();
    let file = parquet(&t, "b.parquet", "SELECT i::BIGINT AS id, CASE i WHEN 1 THEN 'Theirs' WHEN 3 THEN 'Same' ELSE 'c' || i END AS city FROM range(1, 11) r(i)");
    t.wb.refresh_source(&id, &file, RefreshFacts { mode: "full", snapshot: None, high_water: None, source_rows: 10, scheduled: false }, "user:owner").unwrap();
    let d = t.wb.source_drafts("orders").unwrap();
    assert_eq!((d.cells.len(), d.conflicts), (2, 1), "what the source holds already is done: {d:?}");
    let c = d.cells.iter().find(|c| c.conflict.is_some()).unwrap();
    assert_eq!((c.after.as_deref(), c.theirs.as_deref()), (Some("Mine"), Some("Theirs")));
    assert!(t.wb.source_edits("orders").is_err(), "a conflict is decided first");
    let left = person(&mut t, |wb| wb.resolve_drafts("orders", Some(&[DraftAt { record: 0, column: Some("city".into()) }]), true)).unwrap();
    assert_eq!((left.cells.len(), left.conflicts), (2, 0));
    let ChangeOp::SourceEdits { updates, inserts, deletes, .. } = t.wb.source_edits("orders").unwrap() else { panic!("a change of the source") };
    assert_eq!((updates.len(), inserts.len(), deletes.len()), (2, 0, 0));
    assert!(person(&mut t, |wb| wb.resolve_drafts("orders", None, false)).unwrap().cells.is_empty());
}

#[test]
fn write_back_is_not_turned_off_over_waiting_changes() {
    let (mut t, id) = linked(true);
    let v = view(&t);
    person(&mut t, |wb| wb.edit(v, &[edit(Some(0), 0, "city", "Oslo")])).unwrap();
    assert!(t.wb.set_source_writeback(&id, false, "user:owner").is_err());
    person(&mut t, |wb| wb.resolve_drafts("orders", None, false)).unwrap();
    t.wb.set_source_writeback(&id, false, "user:owner").unwrap();
}

/// What a person reviewed is named by a digest: another value or another author is another one.
/// What is sent lists everyone who typed a part of it.
#[test]
fn drafts_know_who_typed_them_and_have_a_digest() {
    let (mut t, _) = linked(true);
    let v = view(&t);
    let typed = |t: &mut TempWb, who: &str, row: i64, value: &str| {
        t.wb.acting_as(who, |wb| wb.guarding_sources(|wb| wb.edit(v, &[edit(Some(row), row as u64, "city", value)]).map(|_| ()))).unwrap();
        t.wb.source_drafts("orders").unwrap()
    };
    let one = typed(&mut t, "user:a", 0, "Oslo");
    assert_eq!(one.digest, t.wb.source_drafts("orders").unwrap().digest, "the same drafts, the same digest");
    assert_eq!(one.cells[0].by.as_deref(), Some("user:a"));
    let two = typed(&mut t, "user:b", 1, "Lima");
    let other = typed(&mut t, "user:b", 1, "Rome");
    let again = typed(&mut t, "user:a", 1, "Rome");
    let digests: std::collections::BTreeSet<&str> = [&one, &two, &other, &again].iter().map(|d| d.digest.as_str()).collect();
    assert_eq!(digests.len(), 4, "a value or an author that changed changes it");
    typed(&mut t, "user:b", 2, "Bonn");
    let ChangeOp::SourceEdits { authors, .. } = t.wb.source_edits("orders").unwrap() else { panic!("a change of the source") };
    assert_eq!(authors, ["user:a", "user:b"]);
}

/// G5 of security review 2: a lock holds for a change of any size, also one too large to undo.
#[test]
fn a_locked_sheet_refuses_drafts_of_any_size() {
    let mut t = TempWb::new();
    let file = parquet(&t, "a.parquet", "SELECT i::BIGINT AS id, 'c' || i AS city FROM range(1, 20002) r(i)");
    let columns = vec![("id".to_string(), "bigint".to_string(), true), ("city".to_string(), "text".to_string(), false)];
    let link = NewLink { connection: "c1", kind: "postgres", schema: "public", source_table: "orders", view: false, columns: &columns, updated_column: None, snapshot: None, high_water: None, source_rows: 20_001, query: None };
    let (_, saved) = t.wb.link_source(&file, "orders", link, "user:owner").unwrap();
    t.wb.set_source_writeback(&saved.id, true, "user:owner").unwrap();
    let sheet = t.wb.sheet_table("orders").unwrap().expect("a linked Table lies on a sheet").sheet;
    let v = view(&t);
    let typed = |n: u64| (0..n).map(|r| edit(Some(r as i64), r, "city", "Oslo")).collect::<Vec<_>>();
    let lock = |on: bool| serde_json::from_value::<crate::SheetLocks>(json!({ "sheet": on })).unwrap();
    t.wb.set_sheet_locks(sheet, lock(true)).unwrap();
    for n in [1, 20_001] {
        let e = person(&mut t, |wb| wb.edit(v, &typed(n)).map(|_| ())).unwrap_err();
        assert!(format!("{e:#}").contains("locked"), "{n}: {e:#}");
    }
    assert!(t.wb.source_drafts("orders").unwrap().cells.is_empty());
    t.wb.set_sheet_locks(sheet, lock(false)).unwrap();
    person(&mut t, |wb| wb.edit(v, &typed(20_001)).map(|_| ())).unwrap();
}
