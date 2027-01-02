//! Linked source tables (docs/OPERATIONS.md): refresh merges by key, links
//! follow renames, and a change written back carries exactly its rows, by key, with the rules
//! the source holds it to.

use super::*;
use crate::changeset::{ChangeOp, NewChangeset};
use crate::sources::{NeedsFullRefresh, NewLink, RefreshFacts, RowKind, SourceCommitted, SourceMoved, SourceUnavailable, SourceWrite, WritebackRefused, WritebackRows};
use serde_json::json;

/// A Parquet file of `select` (columns `id`, `status`, `amount` as the server writes them).
fn parquet(t: &TempWb, name: &str, select: &str) -> std::path::PathBuf {
    let path = t.dir.path().join(name);
    let c = duckdb::Connection::open_in_memory().unwrap();
    c.execute_batch(&format!("COPY ({select}) TO {} (FORMAT parquet)", crate::sql::lit(&path.to_string_lossy()))).unwrap();
    path
}

fn columns() -> Vec<(String, String, bool)> {
    vec![("id".into(), "bigint".into(), true), ("status".into(), "text".into(), false), ("amount".into(), "numeric(12,2)".into(), false)]
}

fn linked() -> (TempWb, String) {
    let mut t = TempWb::new();
    let file = parquet(&t, "first.parquet", "SELECT i::BIGINT AS id, CASE WHEN i % 2 = 0 THEN 'open' ELSE 'closed' END AS status, (i * 1.5)::DECIMAL(12,2) AS amount FROM range(1, 101) r(i)");
    let cols = columns();
    let link = NewLink { connection: "c1", kind: "postgres", schema: "public", source_table: "orders", view: false, columns: &cols, updated_column: None, snapshot: Some("10:12:"), high_water: None, source_rows: 100, query: None };
    let (info, saved) = t.wb.link_source(&file, "orders", link, "user:owner").unwrap();
    assert_eq!((info.name.as_str(), info.row_count), ("orders", 100));
    assert_eq!(saved.columns.iter().filter(|c| c.key).map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["id"]);
    (t, saved.id)
}

fn ids_of(t: &mut TempWb, cond: &str) -> Vec<serde_json::Value> {
    t.wb.run_query(&format!("SELECT _rf_id AS rid FROM orders WHERE {cond} ORDER BY id"), &[], 1000).unwrap().rows.into_iter().map(|r| r[0].clone()).collect()
}

#[test]
fn a_full_refresh_merges_by_key_and_keeps_row_ids() {
    let (mut t, id) = linked();
    let kept_before = ids_of(&mut t, "id BETWEEN 10 AND 20");
    // At the source: row 5 changed, row 7 went, row 500 is new.
    let file = parquet(
        &t,
        "second.parquet",
        "SELECT i::BIGINT AS id, CASE WHEN i = 5 THEN 'held' WHEN i % 2 = 0 THEN 'open' ELSE 'closed' END AS status, (i * 1.5)::DECIMAL(12,2) AS amount
         FROM (SELECT * FROM range(1, 101) UNION ALL SELECT 500) r(i) WHERE i <> 7",
    );
    let out = t.wb.refresh_source(&id, &file, RefreshFacts { mode: "full", snapshot: Some("20:21:"), high_water: None, source_rows: 100, scheduled: false }, "user:owner").unwrap();
    assert_eq!((out.inserted, out.updated, out.deleted, out.rows), (1, 1, 1, 100));
    assert_eq!(ids_of(&mut t, "id BETWEEN 10 AND 20"), kept_before, "unchanged rows keep their ids");
    assert_eq!(t.wb.run_query("SELECT status FROM orders WHERE id = 5", &[], 1).unwrap().rows[0][0], json!("held"));
    let link = t.wb.source_link(&id).unwrap().unwrap();
    assert_eq!((link.snapshot.as_deref(), link.refresh_mode.as_str(), link.source_rows), (Some("20:21:"), "full", 100));
}

#[test]
fn a_refresh_flags_rows_that_changed_at_the_source_without_the_ledger() {
    let (mut t, id) = linked();
    // A person's own edit of the copy is not a change at the source.
    t.wb.sql_change("UPDATE orders SET status = 'local' WHERE id = 4", &[]).unwrap();
    // The ledger wrote row 2 back to the source; what the source returned is kept.
    let cs = propose(&mut t, "UPDATE orders SET status = 'held' WHERE id = 2");
    t.wb.apply_changeset_writeback(&cs.id, "user:approver", spec(&t, &id), Box::new(|rows| Ok(SourceWrite { record: json!({ "transaction": "1" }), images: Some(rows.clone()) })))
        .unwrap()
        .expect("applied");
    // At the source now: row 2 as the ledger left it, row 5 changed by someone else, row 7
    // gone, row 500 new, row 4 as it was.
    let file = parquet(
        &t,
        "drift.parquet",
        "SELECT i::BIGINT AS id, CASE WHEN i = 2 THEN 'held' WHEN i = 5 THEN 'other' WHEN i % 2 = 0 THEN 'open' ELSE 'closed' END AS status, (i * 1.5)::DECIMAL(12,2) AS amount
         FROM (SELECT * FROM range(1, 101) UNION ALL SELECT 500) r(i) WHERE i <> 7",
    );
    let out = t.wb.refresh_source(&id, &file, RefreshFacts { mode: "full", snapshot: Some("40:41:"), high_water: None, source_rows: 100, scheduled: false }, "user:owner").unwrap();
    let d = out.drift.expect("compared with the source as the last read saw it");
    assert_eq!((d.updated, d.inserted, d.deleted), (1, 1, 1), "{d:?}");
    let has = |k: &str, kind: &str| d.keys.iter().any(|x| x.key == k && x.kind == kind);
    assert!(has("id=5", "updated") && has("id=500", "inserted") && has("id=7", "deleted"), "{d:?}");
    // Reading the same again finds nothing new.
    let again = t.wb.refresh_source(&id, &file, RefreshFacts { mode: "full", snapshot: Some("41:42:"), high_water: None, source_rows: 100, scheduled: false }, "user:owner").unwrap();
    assert_eq!(again.drift.map(|d| d.total()), Some(0));
    // An incremental read sees changed rows only, never deletes.
    let delta = parquet(&t, "delta2.parquet", "SELECT 9::BIGINT AS id, 'moved' AS status, 13.50::DECIMAL(12,2) AS amount");
    let inc = t.wb.refresh_source(&id, &delta, RefreshFacts { mode: "incremental", snapshot: Some("42:43:"), high_water: None, source_rows: 100, scheduled: false }, "user:owner").unwrap();
    let d = inc.drift.unwrap();
    assert_eq!((d.updated, d.deleted), (1, 0));
}

#[test]
fn an_incremental_refresh_that_misses_deletes_is_taken_back() {
    let (mut t, id) = linked();
    // Only changed rows come in; the source says it has 99 rows (one was deleted), the merge
    // leaves 100: nothing is kept and the server reads the whole table.
    let file = parquet(&t, "delta.parquet", "SELECT 3::BIGINT AS id, 'held' AS status, 4.50::DECIMAL(12,2) AS amount");
    let err = t.wb.refresh_source(&id, &file, RefreshFacts { mode: "incremental", snapshot: Some("30:31:"), high_water: None, source_rows: 99, scheduled: false }, "user:owner").unwrap_err();
    assert!(err.downcast_ref::<NeedsFullRefresh>().is_some(), "{err:#}");
    assert_eq!(t.wb.run_query("SELECT status FROM orders WHERE id = 3", &[], 1).unwrap().rows[0][0], json!("closed"));
    // With the right count it is kept.
    let out = t.wb.refresh_source(&id, &file, RefreshFacts { mode: "incremental", snapshot: Some("30:31:"), high_water: None, source_rows: 100, scheduled: false }, "user:owner").unwrap();
    assert_eq!((out.inserted, out.updated, out.deleted), (0, 1, 0));
}

#[test]
fn links_follow_renamed_tables_and_columns_and_go_with_the_table() {
    let (mut t, id) = linked();
    t.wb.rename_table("orders", "sales").unwrap();
    t.wb.rename_column("sales", "status", "state").unwrap();
    let link = t.wb.source_link(&id).unwrap().unwrap();
    assert_eq!(link.table, "sales");
    assert!(link.columns.iter().any(|c| c.name == "state" && c.source == "status"));
    assert_eq!(t.wb.source_link_for_table("SALES").unwrap().map(|l| l.id), Some(id.clone()));
    t.wb.drop_table("sales").unwrap();
    assert!(t.wb.source_link(&id).unwrap().is_none());
}

fn propose(t: &mut TempWb, s: &str) -> crate::Changeset {
    let op = ChangeOp::SqlChange { sql: s.into(), params: vec![] };
    let effect = t.wb.preview_change("agent:test", &op, 50).unwrap();
    let n = NewChangeset { op: &op, title: s, rationale: "", proposer: "agent:test", run: None, taint: &[], supersedes: None, operation_id: None };
    t.wb.create_changeset(n, &effect).unwrap()
}

fn spec(t: &TempWb, id: &str) -> crate::sources::WritebackSpec {
    t.wb.source_link(id).unwrap().unwrap().writeback_spec(1000)
}

#[test]
fn a_write_back_capture_collects_every_changed_row_by_key() {
    let (mut t, id) = linked();
    t.wb.set_writeback_capture(Some(spec(&t, &id)));
    let op = ChangeOp::SqlChange { sql: "UPDATE orders SET status = 'held' WHERE id IN (2, 3)".into(), params: vec![] };
    t.wb.preview_change("agent:test", &op, 50).unwrap();
    let rows = t.wb.take_writeback_rows().unwrap();
    assert_eq!(rows.counts(), (0, 2, 0));
    let r = &rows.rows[0];
    assert_eq!(r.kind, RowKind::Update);
    assert_eq!(r.before, vec![Some("2".into()), Some("open".into()), Some("3.00".into())]);
    assert_eq!(r.after, vec![Some("2".into()), Some("held".into()), Some("3.00".into())]);
    // Inserts and deletes too.
    let op = ChangeOp::SqlChange { sql: "DELETE FROM orders WHERE id = 9".into(), params: vec![] };
    t.wb.preview_change("agent:test", &op, 50).unwrap();
    assert_eq!(t.wb.take_writeback_rows().unwrap().counts(), (0, 0, 1));
    let op = ChangeOp::AppendRows { table: "orders".into(), columns: vec!["id".into(), "status".into()], rows: vec![vec![json!(1000), json!("new")]] };
    t.wb.preview_change("agent:test", &op, 50).unwrap();
    let rows = t.wb.take_writeback_rows().unwrap();
    assert_eq!((rows.counts(), rows.rows[0].after.clone()), ((1, 0, 0), vec![Some("1000".into()), Some("new".into()), None]));
    t.wb.set_writeback_capture(None);
}

#[test]
fn the_source_rules_refuse_key_changes_and_rows_without_a_key() {
    let (mut t, id) = linked();
    t.wb.set_writeback_capture(Some(spec(&t, &id)));
    let refused = |e: anyhow::Error| e.chain().any(|c| c.downcast_ref::<WritebackRefused>().is_some());
    let key = ChangeOp::SqlChange { sql: "UPDATE orders SET id = id + 1000 WHERE id = 4".into(), params: vec![] };
    assert!(refused(t.wb.preview_change("agent:test", &key, 50).unwrap_err()));
    let no_key = ChangeOp::AppendRows { table: "orders".into(), columns: vec!["status".into()], rows: vec![vec![json!("x")]] };
    assert!(refused(t.wb.preview_change("agent:test", &no_key, 50).unwrap_err()));
    let mut small = spec(&t, &id);
    small.max_rows = 1;
    t.wb.set_writeback_capture(Some(small));
    let many = ChangeOp::SqlChange { sql: "UPDATE orders SET status = 'x' WHERE id < 5".into(), params: vec![] };
    assert!(refused(t.wb.preview_change("agent:test", &many, 50).unwrap_err()));
    t.wb.set_writeback_capture(None);
    // Without the capture the same change is an ordinary local change.
    t.wb.preview_change("agent:test", &key, 50).unwrap();
}

#[test]
fn a_written_back_change_commits_the_source_first_and_reports_what_it_returned() {
    let (mut t, id) = linked();
    let cs = propose(&mut t, "UPDATE orders SET status = 'held' WHERE id = 2");
    let seen = std::cell::RefCell::new(None::<WritebackRows>);
    let out = t
        .wb
        .apply_changeset_writeback(&cs.id, "user:approver", spec(&t, &id), Box::new(|rows| {
            *seen.borrow_mut() = Some(rows.clone());
            Ok(SourceWrite { record: json!({ "transaction": "4711", "updated": 1 }), images: Some(rows.clone()) })
        }))
        .unwrap();
    let (applied, _, source) = out.expect("applied");
    assert_eq!((applied.state.as_str(), source["transaction"].as_str()), ("applied", Some("4711")));
    assert_eq!(seen.borrow().as_ref().map(|r| r.counts()), Some((0, 1, 0)));
    assert_eq!(t.wb.run_query("SELECT status FROM orders WHERE id = 2", &[], 1).unwrap().rows[0][0], json!("held"));
    // The record and the rows the source returned are kept in the workbook itself, so they go
    // with its backups.
    let (record, rows) = t.wb.writeback_kept(&cs.id, "apply").unwrap().expect("kept");
    assert_eq!(record["transaction"], json!("4711"));
    assert_eq!(rows.as_ref(), seen.borrow().as_ref());
    assert!(t.wb.writeback_kept(&cs.id, "revert").unwrap().is_none());
}

#[test]
fn kept_rows_read_back_as_written() {
    let rows = WritebackRows {
        table: "orders".into(),
        columns: vec!["id".into(), "note".into()],
        key: vec![0],
        rows: vec![
            crate::sources::RowChange { kind: RowKind::Update, before: vec![Some("1".into()), None], after: vec![Some("1".into()), Some("tab\there".into())] },
            crate::sources::RowChange { kind: RowKind::Delete, before: vec![Some("2".into()), Some("x".into())], after: vec![] },
        ],
    };
    assert_eq!(WritebackRows::from_json(&rows.to_json()), Some(rows));
    assert_eq!(WritebackRows::from_json(&json!({ "rows": 3 })), None);
}

#[test]
fn a_moved_source_makes_the_change_stale_and_writes_nothing() {
    let (mut t, id) = linked();
    let cs = propose(&mut t, "UPDATE orders SET status = 'held' WHERE id = 2");
    let out = t.wb.apply_changeset_writeback(&cs.id, "user:approver", spec(&t, &id), Box::new(|_| Err(anyhow::Error::new(SourceMoved("rows moved at the source (id=2)".into()))))).unwrap();
    assert_eq!(out.err().as_deref(), Some("rows moved at the source (id=2)"));
    assert_eq!(t.wb.changeset(&cs.id).unwrap().unwrap().state, "stale");
    assert_eq!(t.wb.run_query("SELECT status FROM orders WHERE id = 2", &[], 1).unwrap().rows[0][0], json!("open"));
}

#[test]
fn an_unreachable_source_leaves_the_change_pending() {
    let (mut t, id) = linked();
    let cs = propose(&mut t, "UPDATE orders SET status = 'held' WHERE id = 2");
    let err = t.wb.apply_changeset_writeback(&cs.id, "user:approver", spec(&t, &id), Box::new(|_| Err(anyhow::Error::new(SourceUnavailable("connection refused".into()))))).unwrap_err();
    assert!(err.downcast_ref::<SourceUnavailable>().is_some());
    assert_eq!(t.wb.changeset(&cs.id).unwrap().unwrap().state, "pending");
}

#[test]
fn a_written_back_change_is_reverted_at_the_source_first_or_not_at_all() {
    let (mut t, id) = linked();
    let cs = propose(&mut t, "UPDATE orders SET status = 'held' WHERE id = 2");
    t.wb.apply_changeset_writeback(&cs.id, "user:approver", spec(&t, &id), Box::new(|_| Ok(SourceWrite { record: json!({ "transaction": "10" }), images: None }))).unwrap().expect("applied");
    // The source moved since: nothing is taken back, here or there.
    let err = t.wb.revert_changeset_writeback(&cs.id, "user:approver", Box::new(|| Err(anyhow::Error::new(SourceMoved("row id=2 changed at the source".into()))))).unwrap_err();
    assert!(err.downcast_ref::<SourceMoved>().is_some());
    assert_eq!(t.wb.changeset(&cs.id).unwrap().unwrap().state, "applied");
    assert_eq!(t.wb.run_query("SELECT status FROM orders WHERE id = 2", &[], 1).unwrap().rows[0][0], json!("held"));
    // The compensating change commits at the source, then the workbook takes it back too.
    let (reverted, source) = t.wb.revert_changeset_writeback(&cs.id, "user:approver", Box::new(|| Ok(SourceWrite { record: json!({ "transaction": "11" }), images: None }))).unwrap();
    assert_eq!((reverted.state.as_str(), source["transaction"].as_str()), ("reverted", Some("11")));
    assert_eq!(t.wb.writeback_kept(&cs.id, "revert").unwrap().map(|k| k.0["transaction"].clone()), Some(json!("11")));
    assert_eq!(t.wb.run_query("SELECT status FROM orders WHERE id = 2", &[], 1).unwrap().rows[0][0], json!("open"));
}

#[test]
fn a_revert_takes_back_the_rows_later_work_left_and_lists_the_conflicts() {
    let (mut t, _id) = linked();
    let cs = propose(&mut t, "UPDATE orders SET status = 'held' WHERE id IN (2, 4, 6)");
    t.wb.apply_changeset(&cs.id, "user:approver").unwrap().expect("applied");
    // Later work changed row 4: a plain revert is refused.
    t.wb.sql_change("UPDATE orders SET status = 'later' WHERE id = 4", &[]).unwrap();
    assert!(t.wb.revert_changeset(&cs.id, "user:approver").is_err());
    let key = vec!["id".to_string()];
    let plan = t.wb.changeset_revert_plan(&cs.id, &key, None).unwrap();
    assert_eq!((plan.rows, plan.untouched, plan.conflicted, plan.conflicts_total), (3, 2, 1, 1));
    let c = &plan.conflicts[0];
    assert_eq!((c.key.as_deref(), c.column.as_deref(), c.kind.as_str()), (Some("id=4"), Some("status"), "changed"));
    assert_eq!((c.before.clone(), c.wrote.clone(), c.now.clone()), (json!("open"), json!("held"), json!("later")));
    // Rows that moved at the source stay as they are too.
    let moved = vec![vec![Some("2".to_string())]];
    let at_source = t.wb.changeset_revert_plan(&cs.id, &key, Some(&crate::ExcludeKeys { columns: &key, keys: &moved })).unwrap();
    assert_eq!(at_source.conflicted, 2);
    assert!(at_source.conflicts.iter().any(|c| c.kind == "at_source" && c.key.as_deref() == Some("id=2")));
    assert_ne!(at_source.digest, plan.digest);
    // Another plan than the one seen changes nothing.
    assert!(t.wb.revert_changeset_partial(&cs.id, "user:approver", &at_source.digest, &key, None, None).is_err());
    assert_eq!(t.wb.changeset(&cs.id).unwrap().unwrap().state, "applied");
    let (after, done, source) = t.wb.revert_changeset_partial(&cs.id, "user:approver", &plan.digest, &key, None, None).unwrap();
    assert_eq!((after.state.as_str(), done.untouched, source), ("partly_reverted", 2, None));
    let status = |t: &mut TempWb, id: i64| t.wb.run_query(&format!("SELECT status FROM orders WHERE id = {id}"), &[], 1).unwrap().rows[0][0].clone();
    assert_eq!((status(&mut t, 2), status(&mut t, 4), status(&mut t, 6)), (json!("open"), json!("later"), json!("open")));
    // It cannot be reverted again.
    assert!(t.wb.changeset_revert_plan(&cs.id, &key, None).is_err());
}

#[test]
fn a_workbook_commit_that_fails_after_the_source_committed_is_reported_loudly() {
    let (mut t, id) = linked();
    let cs = propose(&mut t, "UPDATE orders SET status = 'held' WHERE id = 2");
    let err = t
        .wb
        .apply_changeset_writeback(&cs.id, "user:approver", spec(&t, &id), Box::new(|_| {
            crate::faults::fail_next("commit");
            Ok(SourceWrite { record: json!({ "transaction": "99" }), images: None })
        }))
        .unwrap_err();
    crate::faults::reset();
    let committed = err.downcast_ref::<SourceCommitted>().expect("the source committed");
    assert_eq!(committed.source["transaction"], json!("99"));
    let after = t.wb.changeset(&cs.id).unwrap().unwrap();
    assert_eq!(after.state, "failed");
    assert!(after.reason.as_deref().is_some_and(|r| r.contains("transaction 99") && r.contains("next refresh")), "{:?}", after.reason);
}

/// The result of a query is a link too: named so, read whole, with no key to write back by. A
/// workbook whose links were made before queries existed opens, and takes one.
#[test]
fn a_query_is_kept_with_its_link() {
    let (mut t, first) = linked();
    t.wb.conn.execute_batch("ALTER TABLE _rf_sources DROP COLUMN source_query").unwrap();
    assert_eq!(t.wb.source_link(&first).unwrap().unwrap().query, None);
    let sql = "SELECT status, count(*) AS n FROM orders GROUP BY status";
    let file = parquet(&t, "q1.parquet", "SELECT * FROM (VALUES ('open', 50), ('closed', 50)) v(status, n)");
    let cols: Vec<(String, String, bool)> = vec![("status".into(), "VARCHAR".into(), false), ("n".into(), "INTEGER".into(), false)];
    let link = NewLink { connection: "c1", kind: "postgres", schema: "public", source_table: "query", view: true, columns: &cols, updated_column: None, snapshot: Some("1:2:"), high_water: None, source_rows: 2, query: Some(sql) };
    let (info, saved) = t.wb.link_source(&file, "by status", link, "user:owner").unwrap();
    assert_eq!((saved.query.as_deref(), saved.qualified().as_str(), saved.has_key()), (Some(sql), "public (query)", false));
    let file = parquet(&t, "q2.parquet", "SELECT * FROM (VALUES ('open', 49)) v(status, n)");
    let out = t.wb.refresh_source(&saved.id, &file, RefreshFacts { mode: "full", snapshot: Some("3:4:"), high_water: None, source_rows: 1, scheduled: false }, "user:owner").unwrap();
    assert_eq!(out.rows, 1);
    t.reopen();
    let again = t.wb.source_link_for_table(&info.name).unwrap().unwrap();
    assert_eq!((again.query.as_deref(), again.source_rows), (Some(sql), 1));
    assert_eq!(t.wb.source_link(&first).unwrap().unwrap().qualified(), "public.orders");
}

#[test]
fn an_editable_copy_holds_every_record_whatever_filter_the_sheet_has() {
    let (mut t, _) = linked();
    let filtered = crate::ViewSpec { table: "orders".into(), filters: vec![crate::Filter { column: "status".into(), op: crate::FilterOp::Eq, value: json!("open") }], ..Default::default() };
    t.wb.set_table_view("orders", filtered.clone()).unwrap();
    // What the browser does: a view of its own without the filter, unless the person asks for
    // the filtered rows.
    let all = t.wb.open_view(crate::ViewSpec { filters: vec![], ..filtered }).unwrap().view_id;
    assert_eq!(t.wb.table_from_view(all, "all_rows").unwrap().row_count, 100);
    let shared = t.wb.shared.table_view("orders").id;
    assert_eq!(t.wb.table_from_view(shared, "shown_rows").unwrap().row_count, 50);
    // The copy is an ordinary table: it can be edited.
    t.wb.sql_change("UPDATE all_rows SET status = 'held' WHERE id = 1", &[]).unwrap();
}

/// A read of 300,000 rows with their place in the read as the amount. The ids are in no order.
const READ: u64 = 300_000;

fn read_of_many(key: bool) -> (TempWb, String) {
    let mut t = TempWb::new();
    super::import::log_statements(&t.wb);
    let file = parquet(&t, "many.parquet", &format!("SELECT (i * 7919) % {READ} AS id, 'open' AS status, i::DECIMAL(12,2) AS amount FROM range({READ}) r(i)"));
    let cols: Vec<_> = columns().into_iter().map(|(name, ty, is_key)| (name, ty, is_key && key)).collect();
    let link = NewLink { connection: "c1", kind: "postgres", schema: "public", source_table: "orders", view: false, columns: &cols, updated_column: None, snapshot: Some("10:12:"), high_water: None, source_rows: READ, query: None };
    let (info, saved) = t.wb.link_source(&file, "orders", link, "user:owner").unwrap();
    assert_eq!((info.row_count, saved.has_key()), (READ, key));
    (t, saved.id)
}

/// Rows that have another id or order key than `id` and `ord` say.
fn misnumbered(t: &TempWb, rows: &str, id: &str, ord: &str) -> i64 {
    super::import::number(&t.wb, &format!("SELECT count(*) FROM orders WHERE ({rows}) AND (_rf_id IS DISTINCT FROM ({id}) OR _rf_ord IS DISTINCT FROM ({ord}))"))
}

const GAP: i64 = crate::storage::ORD_GAP;

#[test]
fn the_first_read_of_a_linked_table_is_numbered_by_the_file() {
    let (t, _) = read_of_many(true);
    assert_eq!(misnumbered(&t, "true", "amount::BIGINT", &format!("amount::BIGINT * {GAP}")), 0);
    let meta = crate::storage::table_meta(&t.wb.conn, "orders").unwrap();
    assert_eq!((meta.next_id, meta.dense), (READ as i64, true));
    assert_eq!(t.wb.history(0, 10).unwrap().iter().map(|h| h.op.as_str()).collect::<Vec<_>>(), ["link_source"], "one change");
    assert!(!super::import::made_with_window(&t.wb, "orders"), "the ids came from a window, not from the file");
}

#[test]
fn a_refresh_by_key_keeps_the_ids_and_numbers_new_rows_as_read() {
    let (mut t, id) = read_of_many(true);
    // Backwards, without the rows whose id ends in 07, and with five new rows between the others.
    let file = parquet(
        &t,
        "again.parquet",
        &format!(
            "SELECT id, status, amount FROM (
               SELECT (i * 7919) % {READ} AS id, 'open' AS status, i::DECIMAL(12,2) AS amount, ({READ} - i)::DOUBLE AS k FROM range({READ}) r(i)
               UNION ALL SELECT 1000000 + 4 - i, 'new', i::DECIMAL(12,2), i * 50000 + 0.5 FROM range(5) n(i)) WHERE id % 100 <> 7 ORDER BY k"
        ),
    );
    let gone = READ / 100;
    let rows = READ - gone + 5;
    let out = t.wb.refresh_source(&id, &file, RefreshFacts { mode: "full", snapshot: Some("20:21:"), high_water: None, source_rows: rows, scheduled: false }, "user:owner").unwrap();
    assert_eq!((out.inserted, out.updated, out.deleted, out.rows), (5, 0, gone, rows));
    assert_eq!(misnumbered(&t, "id < 1000000", "amount::BIGINT", &format!("amount::BIGINT * {GAP}")), 0, "rows that stay keep their ids and their places");
    let next = format!("{READ} + amount::BIGINT");
    assert_eq!(misnumbered(&t, "id >= 1000000", &next, &format!("({next}) * {GAP}")), 0, "new rows follow in the order of the read, without holes");
    let meta = crate::storage::table_meta(&t.wb.conn, "orders").unwrap();
    assert_eq!((meta.next_id, meta.dense), (READ as i64 + 5, false));
}

#[test]
fn a_refresh_without_a_key_numbers_every_row_anew_as_read() {
    let (mut t, id) = read_of_many(false);
    assert_eq!(misnumbered(&t, "true", "amount::BIGINT", &format!("amount::BIGINT * {GAP}")), 0);
    let rows = READ - 1_000;
    let file = parquet(&t, "again.parquet", &format!("SELECT (i * 31) % {rows} AS id, 'again' AS status, i::DECIMAL(12,2) AS amount FROM range({rows}) r(i)"));
    let out = t.wb.refresh_source(&id, &file, RefreshFacts { mode: "full", snapshot: Some("20:21:"), high_water: None, source_rows: rows, scheduled: false }, "user:owner").unwrap();
    assert_eq!((out.inserted, out.updated, out.deleted, out.rows), (rows, 0, READ, rows));
    assert_eq!(misnumbered(&t, "true", &format!("{READ} + amount::BIGINT"), &format!("amount::BIGINT * {GAP}")), 0, "ids are never used twice, places start again");
    let meta = crate::storage::table_meta(&t.wb.conn, "orders").unwrap();
    assert_eq!((meta.next_id, meta.dense), ((READ + rows) as i64, false));
}
