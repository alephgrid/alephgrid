//! Changesets: a capture limited to the rows a change can touch
//! computes exactly the effect a whole-table copy does, so a scoped preview and an apply
//! agree on the digest.

use super::*;
use crate::changeset::{ChangeOp, NewChangeset};
use serde_json::json;

fn setup() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query(
        "t",
        "SELECT i AS id, CASE i % 3 WHEN 0 THEN 'north' WHEN 1 THEN 'south' ELSE NULL END AS region, (i * 1.25)::DECIMAL(12,2) AS amount,
                DATE '2026-01-01' + CAST(i AS INTEGER) AS day, CASE WHEN i % 5 = 0 THEN NULL ELSE 'note ' || i END AS note
         FROM range(200) r(i)",
    )
    .unwrap();
    // Ids are no longer dense after a delete; scoped captures must not rely on that.
    t.wb.sql_change("DELETE FROM t WHERE id IN (3, 50, 51)", &[]).unwrap();
    t
}

fn sql(s: &str) -> ChangeOp {
    ChangeOp::SqlChange { sql: s.into(), params: vec![] }
}

#[track_caller]
fn same(t: &mut TempWb, op: &ChangeOp) {
    let scoped = t.wb.preview_change("agent:test", op, 50).unwrap();
    let full = t.wb.preview_change_full("agent:test", op, 50).unwrap();
    assert_eq!(scoped, full, "{op:?}");
}

#[test]
fn scoped_capture_equals_whole_table_capture() {
    let mut t = setup();
    for s in [
        "UPDATE t SET amount = amount + 1 WHERE region = 'north'",
        "UPDATE t SET amount = amount WHERE id < 10",
        "UPDATE t AS x SET region = 'east', note = NULL WHERE x.id IN (SELECT id FROM t WHERE amount > 100)",
        "UPDATE t SET note = 'all'",
        "UPDATE t SET day = day + 1 WHERE false",
        "DELETE FROM t WHERE id % 7 = 0",
        "DELETE FROM t AS x WHERE x.region IS NULL AND x.amount < 50",
        "DELETE FROM t",
        "INSERT INTO t (id, region, amount) VALUES (1000, 'x', 1.5), (1001, NULL, NULL)",
        "INSERT INTO t (id, region, amount, day, note) SELECT id + 500, region, amount, day, note FROM t WHERE id < 5",
    ] {
        same(&mut t, &sql(s));
    }
    same(&mut t, &ChangeOp::AppendRows { table: "t".into(), columns: vec!["id".into(), "note".into()], rows: vec![vec![json!(7000), json!("a")], vec![json!(7001), json!(null)]] });
    same(&mut t, &ChangeOp::CreateTableFromQuery { name: "fresh".into(), sql: "SELECT id, amount FROM t WHERE id < 20".into() });
    // An existing name: the new table gets another name and this one does not change.
    same(&mut t, &ChangeOp::CreateTableFromQuery { name: "t".into(), sql: "SELECT 1 AS a".into() });
    let d = crate::Description { table: "t".into(), column: Some("amount".into()), text: "Amount in euros".into(), source: "agent".into(), author: String::new(), updated_at: 0 };
    same(&mut t, &ChangeOp::SetDescriptions { items: vec![d] });
}

#[test]
fn a_scoped_preview_applies_with_the_same_digest() {
    let mut t = setup();
    for s in ["UPDATE t SET amount = amount * 2 WHERE region = 'south'", "DELETE FROM t WHERE id > 190", "INSERT INTO t (id) VALUES (9000)"] {
        let op = sql(s);
        let effect = t.wb.preview_change("agent:test", &op, 50).unwrap();
        let n = NewChangeset { op: &op, title: s, rationale: "", proposer: "agent:test", run: None, taint: &[], supersedes: None, operation_id: None };
        let cs = t.wb.create_changeset(n, &effect).unwrap();
        match t.wb.apply_changeset(&cs.id, "user:approver").unwrap() {
            Ok((applied, _)) => assert_eq!(applied.state, "applied", "{s}"),
            Err(reason) => panic!("{s}: went stale: {reason}"),
        }
    }
}

#[test]
fn checks_run_after_the_change_and_gate_the_apply() {
    let mut t = setup();
    let north = "SELECT sum(amount) < 100000 AS ok, 'north is ' || sum(amount) AS message FROM t WHERE region = 'north'";
    let check = t.wb.save_check(None, "North total", north, "", "user:owner").unwrap();
    assert!(t.wb.run_checks().unwrap().iter().all(|r| r.ok));
    // A check has a boolean ok column and takes no parameters; names are unique.
    assert!(t.wb.save_check(None, "No ok", "SELECT 1 AS x", "", "user:owner").is_err());
    assert!(t.wb.save_check(None, "Param", "SELECT amount > $limit AS ok FROM t", "", "user:owner").is_err());
    assert!(t.wb.save_check(None, "north total", "SELECT true AS ok", "", "user:owner").is_err());

    // The check sees the changed data, inside the change's transaction.
    let breaks = t.wb.preview_change("agent:test", &sql("UPDATE t SET amount = amount + 100000 WHERE id = 0"), 50).unwrap();
    assert_eq!(breaks.checks.len(), 1);
    assert!(!breaks.checks[0].ok);
    assert!(breaks.checks[0].message.as_deref().is_some_and(|m| m.starts_with("north is ")));

    // Passing at proposal, failing at apply (the check changed): nothing is written.
    let op = sql("UPDATE t SET note = 'checked' WHERE id = 1");
    let effect = t.wb.preview_change("agent:test", &op, 50).unwrap();
    assert!(effect.checks.iter().all(|c| c.ok));
    let n = NewChangeset { op: &op, title: "note", rationale: "", proposer: "agent:test", run: None, taint: &[], supersedes: None, operation_id: None };
    let cs = t.wb.create_changeset(n, &effect).unwrap();
    t.wb.save_check(Some(&check.id), "North total", "SELECT false AS ok, 'the period is closed' AS message", "", "user:owner").unwrap();
    match t.wb.apply_changeset(&cs.id, "user:approver").unwrap() {
        Ok(_) => panic!("applied although a check fails"),
        Err(reason) => assert!(reason.contains("the period is closed"), "{reason}"),
    }
    assert_eq!(t.wb.changeset(&cs.id).unwrap().unwrap().state, "stale");
    assert_eq!(t.wb.run_query("SELECT count(*) AS n FROM t WHERE note = 'checked'", &[], 10).unwrap().rows[0][0], json!(0));
}

#[test]
fn period_locks_refuse_changes_that_touch_locked_rows() {
    let mut t = setup();
    // Days run from 2026-01-01 (id 0); id 3 was deleted, so January holds 30 rows.
    let lock = t.wb.lock_period("t", "day", "2026-01-31", "January is closed", "user:owner").unwrap();
    assert_eq!((lock.rows, lock.through.as_str()), (30, "2026-01-31"));
    assert!(t.wb.lock_period("t", "note", "2026-01-31", "", "user:owner").is_ok(), "text dates in YYYY-MM-DD are allowed");
    assert!(t.wb.lock_period("t", "amount", "2026-01-31", "", "user:owner").is_err(), "a number is not a date");
    assert!(t.wb.lock_period("t", "day", "soon", "", "user:owner").is_err());

    let locked = |e: anyhow::Error| e.chain().any(|c| c.downcast_ref::<NotAllowed>().is_some()) && format!("{e:#}").contains("locked");
    // People's SQL changes: rows before the change, rows after it, and new rows.
    assert!(locked(t.wb.sql_change("UPDATE t SET note = 'x' WHERE id = 5", &[]).unwrap_err()));
    assert!(locked(t.wb.sql_change("UPDATE t SET day = DATE '2026-01-15' WHERE id = 41", &[]).unwrap_err()));
    assert!(locked(t.wb.sql_change("INSERT INTO t (id, day) VALUES (999, DATE '2025-12-31')", &[]).unwrap_err()));
    assert!(locked(t.wb.sql_change("DELETE FROM t WHERE id < 40", &[]).unwrap_err()));
    t.wb.sql_change("UPDATE t SET note = 'fine' WHERE id = 40", &[]).unwrap();
    // Changesets are refused at proposal.
    assert!(locked(t.wb.preview_change("agent:test", &sql("UPDATE t SET amount = 0 WHERE id < 10"), 50).unwrap_err()));
    t.wb.preview_change("agent:test", &sql("UPDATE t SET amount = 0 WHERE id > 100"), 50).unwrap();

    // The proof still holds; it would not if a locked row had changed.
    let v = t.wb.verify_period_lock(&lock.id).unwrap().unwrap();
    assert!(v.intact && v.rows_now == 30 && v.digest_now == lock.digest);
    t.wb.unlock_period(&lock.id).unwrap().unwrap();
    assert!(t.wb.period_locks().unwrap().iter().all(|l| l.id != lock.id));
}

fn record(t: &mut TempWb, s: &str) -> crate::Changeset {
    let op = sql(s);
    let effect = t.wb.preview_change("agent:test", &op, 50).unwrap();
    let n = NewChangeset { op: &op, title: s, rationale: "", proposer: "agent:test", run: None, taint: &[], supersedes: None, operation_id: None };
    t.wb.create_changeset(n, &effect).unwrap()
}

/// Sampled sign-off (docs/TEAMS.md): the seed draws the same rows again,
/// strata get their share, and nothing is written.
#[test]
fn a_seed_draws_the_same_stratified_sample_again() {
    use crate::sampling::SamplePlan;
    let mut t = setup();
    let cs = record(&mut t, "UPDATE t SET amount = amount + 1 WHERE id >= 20");
    let before = t.wb.run_query("SELECT sum(amount) AS s FROM t", &[], 10).unwrap().rows[0][0].clone();
    let plan = |seed: &str| SamplePlan { size: 30, seed: seed.into(), strata_column: Some("AMOUNT".into()), bands: 3, amount_column: None, certain_above: None };
    let a = t.wb.draw_sample(&cs.id, &plan("one")).unwrap();
    let again = t.wb.draw_sample(&cs.id, &plan("one")).unwrap();
    let other = t.wb.draw_sample(&cs.id, &plan("two")).unwrap();
    assert_eq!(a, again, "the same seed draws the same rows");
    assert_ne!(a.rows, other.rows, "another seed draws other rows");
    assert_eq!(a.population, cs.effect.tables[0].updated);
    assert_eq!(a.effect_digest, cs.effect.digest);
    assert_eq!(a.strata_column.as_deref(), Some("amount"));
    // Three bands of updated rows, each at least at the plan's rate.
    assert_eq!(a.strata.len(), 3);
    for s in &a.strata {
        assert!(s.take * a.population >= 30 * s.rows, "{s:?}");
        assert_eq!(a.rows.iter().filter(|r| r.band == s.band).count() as u64, s.take);
    }
    assert!(a.rows.iter().all(|r| r.kind == "update" && r.before.is_some() && r.after.is_some()));
    // Nothing was written, and the changeset is still pending.
    assert_eq!(t.wb.run_query("SELECT sum(amount) AS s FROM t", &[], 10).unwrap().rows[0][0], before);
    assert_eq!(t.wb.changeset(&cs.id).unwrap().unwrap().state, "pending");
    // A small change is checked whole.
    let small = record(&mut t, "DELETE FROM t WHERE id IN (10, 11, 12)");
    let whole = t.wb.draw_sample(&small.id, &plan("one")).unwrap();
    assert_eq!((whole.population, whole.rows.len()), (3, 3));
    assert!(whole.rows.iter().all(|r| r.kind == "delete" && r.before.is_some() && r.after.is_none()));
    // Once the data moves, the sample is refused: the change would go stale.
    t.wb.sql_change("UPDATE t SET amount = 0 WHERE id = 25", &[]).unwrap();
    assert!(t.wb.draw_sample(&cs.id, &plan("one")).is_err());
}

/// Earned trust (docs/TEAMS.md): the last writer of each cell, an applied
/// changeset written as its agent's, a person's overwrite as an outcome, and what a proposal
/// would overwrite.
#[test]
fn provenance_follows_writers_and_outcomes() {
    let mut t = setup();
    let id_of = |t: &TempWb, id: i64| -> i64 { t.wb.run_query(&format!("SELECT _rf_id AS rid FROM t WHERE id = {id}"), &[], 1).unwrap().rows[0][0].as_i64().unwrap() };
    let writer = |t: &TempWb, rid: i64, col: &str| t.wb.provenance_of("t", rid).unwrap().into_iter().find(|p| p.0 == col).map(|p| (p.1, p.2));
    // A person sets a cell.
    t.wb.acting_as("user:pat", |wb| wb.sql_change("UPDATE t SET region = 'west' WHERE id = 7", &[])).unwrap();
    let r7 = id_of(&t, 7);
    assert_eq!(writer(&t, r7, "region"), Some(("user:pat".into(), None)));
    let mark = t.wb.outcomes_since(0, 100).unwrap().last().map(|o| o.revision).unwrap();

    // An agent's proposal over it says whose value it overwrites; nothing is written.
    let op = sql("UPDATE t SET region = 'east' WHERE id IN (7, 8)");
    let effect = t.wb.preview_change("agent:bot", &op, 50).unwrap();
    assert_eq!(effect.overwrites, vec![crate::Overwritten { table: "t".into(), column: "region".into(), writer: "user:pat".into(), cells: 1 }]);
    assert_eq!(writer(&t, r7, "region"), Some(("user:pat".into(), None)));

    // Applied, the cells are the agent's, by the changeset, whoever approved it.
    let n = NewChangeset { op: &op, title: "east", rationale: "", proposer: "agent:bot", run: None, taint: &[], supersedes: None, operation_id: None };
    let cs = t.wb.create_changeset(n, &effect).unwrap();
    t.wb.apply_changeset(&cs.id, "user:approver").unwrap().unwrap();
    assert_eq!(writer(&t, r7, "region"), Some(("agent:bot".into(), Some(cs.id.clone()))));
    let written = t.wb.outcomes_since(mark, 100).unwrap();
    assert!(written.iter().any(|o| o.outcome == "written" && o.writer == "agent:bot" && o.changeset.as_deref() == Some(cs.id.as_str()) && o.column == "region" && o.cells == 2));
    // No outcome counts an agent's overwrite against a person.
    assert!(!written.iter().any(|o| o.outcome == "overwritten"));

    // A person changes it back: an overwrite outcome for the agent's changeset.
    let mark = written.last().unwrap().revision;
    t.wb.acting_as("user:pat", |wb| wb.sql_change("UPDATE t SET region = 'west' WHERE id = 7", &[])).unwrap();
    let after = t.wb.outcomes_since(mark, 100).unwrap();
    let over = after.iter().find(|o| o.outcome == "overwritten").expect("an overwrite outcome");
    assert_eq!((over.writer.as_str(), over.changeset.as_deref(), over.column.as_str(), over.cells), ("agent:bot", Some(cs.id.as_str()), "region", 1));
    assert!(over.prev_revision.is_some() && over.prev_at_ms.is_some());

    // Added rows carry a row-level writer; undoing a change forgets what it wrote.
    t.wb.acting_as("user:pat", |wb| wb.sql_change("INSERT INTO t (id, region) VALUES (5000, 'x')", &[])).unwrap();
    let r = id_of(&t, 5000);
    assert_eq!(writer(&t, r, "*"), Some(("user:pat".into(), None)));
    t.wb.acting_as("user:pat", |wb| wb.undo_change(None, false)).unwrap();
    assert!(t.wb.provenance_of("t", r).unwrap().is_empty());
}

/// Undo is held by a period lock as the rows are now and as they would be, not as they were
/// when the change was made.
#[test]
fn period_locks_hold_against_the_undo_of_an_older_change() {
    let locked = |e: anyhow::Error| e.chain().any(|c| c.downcast_ref::<NotAllowed>().is_some()) && format!("{e:#}").contains("locked");
    let make = |day: &str| {
        let mut t = TempWb::new();
        t.wb.create_table_from_query("p", &format!("SELECT 1 AS id, DATE '{day}' AS day, 10 AS amount")).unwrap();
        t
    };
    let set = |t: &mut TempWb, what: &str| {
        t.wb.sql_change(&format!("UPDATE p SET {what} WHERE id = 1"), &[]).unwrap();
        t.wb.steps(1).unwrap().steps[0].last
    };
    let row = |t: &mut TempWb| t.wb.run_query("SELECT CAST(day AS VARCHAR), amount FROM p", &[], 10).unwrap().rows;
    let lock = |t: &mut TempWb| t.wb.lock_period("p", "day", "2026-01-31", "", "user:owner").unwrap().id;

    // The row came into the locked period after the change.
    let mut t = make("2026-03-05");
    let amount = set(&mut t, "amount = 99");
    set(&mut t, "day = DATE '2026-01-15'");
    let id = lock(&mut t);
    assert!(locked(t.wb.undo_change(Some(amount), false).unwrap_err()));
    let digest = t.wb.revert_plan(amount, &[], None).unwrap().digest;
    assert!(locked(t.wb.mutating("revert", None, |wb| wb.undo_partial_in_txn(amount, &[], None, &digest).map(|_| ())).unwrap_err()));
    assert_eq!(row(&mut t), [[json!("2026-01-15"), json!(99)]]);
    assert!(t.wb.verify_period_lock(&id).unwrap().unwrap().intact);
    t.wb.unlock_period(&id).unwrap();
    t.wb.undo_change(Some(amount), false).unwrap();
    assert_eq!(row(&mut t), [[json!("2026-01-15"), json!(10)]]);

    // The undo itself would bring the row into it.
    let mut t = make("2026-01-15");
    let moved = set(&mut t, "day = DATE '2026-03-05'");
    let id = lock(&mut t);
    assert!(locked(t.wb.undo_change(Some(moved), false).unwrap_err()));
    let digest = t.wb.revert_plan(moved, &[], None).unwrap().digest;
    assert!(locked(t.wb.mutating("revert", None, |wb| wb.undo_partial_in_txn(moved, &[], None, &digest).map(|_| ())).unwrap_err()));
    assert_eq!(row(&mut t), [[json!("2026-03-05"), json!(10)]]);
    assert!(t.wb.verify_period_lock(&id).unwrap().unwrap().intact);

    // The row left it since: undoing the older change is as free as an edit.
    let mut t = make("2026-01-15");
    let amount = set(&mut t, "amount = 99");
    set(&mut t, "day = DATE '2026-03-05'");
    let id = lock(&mut t);
    t.wb.undo_change(Some(amount), false).unwrap();
    assert_eq!(row(&mut t), [[json!("2026-03-05"), json!(10)]]);
    assert!(t.wb.verify_period_lock(&id).unwrap().unwrap().intact);

    // Rows a change added or deleted.
    let mut t = make("2026-03-05");
    t.wb.sql_change("INSERT INTO p (id, day, amount) VALUES (2, DATE '2026-01-10', 5)", &[]).unwrap();
    let added = t.wb.steps(1).unwrap().steps[0].last;
    let id = lock(&mut t);
    assert!(locked(t.wb.undo_change(Some(added), false).unwrap_err()));
    t.wb.unlock_period(&id).unwrap();
    t.wb.sql_change("DELETE FROM p WHERE id = 2", &[]).unwrap();
    let deleted = t.wb.steps(1).unwrap().steps[0].last;
    lock(&mut t);
    assert!(locked(t.wb.undo_change(Some(deleted), false).unwrap_err()));
    assert_eq!(row(&mut t).len(), 1);
}
