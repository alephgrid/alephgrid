//! The ledger side of governed write-back (docs/OPERATIONS.md): intents, apply,
//! compensating revert and the reconciler.
//!
//! The control database, a workbook file and a source cannot commit together, and most targets
//! have no prepare phase, so there is no two-phase commit. Every write follows one order
//! instead (an outbox):
//!
//! 1. **Intent.** A row in `source_writebacks` (status `intent`: attempt id, changeset, kind,
//!    who, the reviewed rows' digest) commits in the control database before the source is
//!    touched.
//! 2. **Source transaction.** Its idempotency marker (`alephgrid.applied`, required), the rows
//!    the change only read checked against the copy ([`reads_of`]: locked `FOR SHARE`, or at
//!    SERIALIZABLE), row locks in key order, the conditional writes, and, before `COMMIT`, its
//!    transaction id recorded on the intent ([`Intent::record`]). Then `COMMIT`. The record and
//!    the rows the source returned are kept in the workbook, in its transaction.
//! 3. **Workbook, then settle.** The workbook commits; the intent is settled: `applied`,
//!    `aborted`, `unreconciled` (the source committed, the workbook did not), `committed` (an
//!    earlier attempt another one finished), or `unknown`.
//!
//! A crash at any point leaves an open intent that names the source transaction. The
//! reconciler ([`settle`], with the refresh schedule, for intents older than
//! [`SETTLE_AFTER_MS`]) asks the source: the marker is there or the transaction committed →
//! the change is recorded in the workbook now (exactly once: [`apply`] finds the committed
//! attempt and does not write the source again); it aborted or never got a transaction id →
//! the intent is closed and the changeset stays pending; the source no longer knows → the table
//! is refreshed from the source and the case is flagged. Every settlement leaves a receipt.

use anyhow::{bail, Result};
use duckdb::{params, OptionalExt};
use serde_json::{json, Value};

use alephgrid_core::sources::{SourceCommitted, SourceMoved, SourceWrite, WritebackRows};
use alephgrid_core::{Changeset, Committed, SourceLink, Workbook};

use super::connectors::AnyTarget;
use super::lake;
use super::postgres::ReadRequest;
use super::sources::{self, Writeback};
use super::targets::{in_doubt, inverse, rows_digest, target_images, ChangeTarget, CommitStatus, Intent, SourceEvidence};
use crate::sched::Class;
use crate::state::Shared;

/// Open intents older than this are settled by the reconciler (longer than any source
/// statement may run).
pub const SETTLE_AFTER_MS: u64 = 10 * 60 * 1000;

type Applied = std::result::Result<(Changeset, Committed, Option<Value>), String>;

// ------------------------------------------------------------------ intents (control database)

#[allow(clippy::too_many_arguments)]
fn begin(state: &Shared, attempt: &str, workbook: &str, changeset: &str, kind: &str, w: &Writeback, actor: &str, digest: Option<&str>) -> Result<()> {
    state.auth.store.txn(|c| {
        c.execute(
            "INSERT INTO source_writebacks (attempt, workbook, changeset, kind, link_id, connection_id, space_id, source_table, actor, rows_digest, status, started_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'intent', ?)",
            params![attempt, workbook, changeset, kind, w.link.id, w.connection.id, w.connection.space_id, w.link.qualified(), actor, digest, crate::auth::now_ms() as i64],
        )?;
        Ok(())
    })
}

/// The source's transaction id, on the intent, before the source commits.
fn record_txid(state: &Shared, attempt: &str, txid: &str) -> Result<()> {
    state.auth.store.txn(|c| {
        let n = c.execute("UPDATE source_writebacks SET source_txid = ? WHERE attempt = ? AND status = 'intent'", params![txid, attempt])?;
        if n != 1 {
            bail!("the write-back intent {attempt} is gone");
        }
        Ok(())
    })
}

fn settle_row(state: &Shared, attempt: &str, status: &str, outcome: Option<&Value>, detail: Option<&str>) {
    let r = state.auth.store.txn(|c| {
        c.execute(
            "UPDATE source_writebacks SET status = ?, outcome = coalesce(?, outcome), detail = coalesce(?, detail), settled_at = ? WHERE attempt = ?",
            params![status, outcome.map(|o| o.to_string()), detail, crate::auth::now_ms() as i64, attempt],
        )?;
        Ok(())
    });
    if let Err(e) = r {
        tracing::error!("settling write-back attempt {attempt} as {status}: {e:#}");
    }
}

/// Settle an attempt only if it is still open.
fn settle_if_open(state: &Shared, attempt: &str, status: &str, detail: &str) {
    let _ = state.auth.store.txn(|c| {
        c.execute("UPDATE source_writebacks SET status = ?, detail = ?, settled_at = ? WHERE attempt = ? AND status = 'intent'", params![status, detail, crate::auth::now_ms() as i64, attempt])?;
        Ok(())
    });
}

/// Flag a link so the scheduler reads its source whole at once.
fn reconcile_link(state: &Shared, workbook: &str, link: &str) {
    let _ = state.auth.store.txn(|c| {
        c.execute("UPDATE source_links SET reconcile = true, next_refresh_at = ? WHERE workbook = ? AND link_id = ?", params![crate::auth::now_ms() as i64, workbook, link])?;
        Ok(())
    });
}

/// What a partial revert's attempt holds in place of the digest of the rows it writes. Its
/// marker or transaction at the source says that a part was taken back, never all of it.
const PARTIAL: &str = "partial";

/// Whether an attempt to revert this changeset in part may have reached the source (it is open,
/// or committed there and not here).
fn partly_reverted_at_source(state: &Shared, workbook: &str, changeset: &str) -> Result<bool> {
    state.auth.store.txn(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM source_writebacks WHERE workbook = ? AND changeset = ? AND kind = 'revert' AND rows_digest = ? AND status NOT IN ('applied', 'aborted')",
            params![workbook, changeset, PARTIAL],
            |r| r.get::<_, i64>(0),
        )? > 0)
    })
}

/// Open attempts of a changeset (`kind` apply or revert) with their source transaction ids.
fn open_attempts(state: &Shared, workbook: &str, changeset: &str, kind: &str) -> Result<Vec<(String, Option<String>)>> {
    state.auth.store.txn(|c| {
        let mut s = c.prepare("SELECT attempt, source_txid FROM source_writebacks WHERE workbook = ? AND changeset = ? AND kind = ? AND status = 'intent' ORDER BY started_at")?;
        let r = s.query_map(params![workbook, changeset, kind], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// The settled write of a changeset (`kind` apply or revert), as the review page shows it.
pub fn record(state: &Shared, workbook: &str, changeset: &str, kind: &str) -> Result<Option<Value>> {
    state.auth.store.txn(|c| {
        Ok(c.query_row(
            "SELECT attempt, source_table, source_txid, status, outcome, detail, settled_at, connection_id, link_id FROM source_writebacks
             WHERE workbook = ? AND changeset = ? AND kind = ? AND status IN ('applied', 'unreconciled') ORDER BY settled_at DESC LIMIT 1",
            params![workbook, changeset, kind],
            |r| {
                let outcome: Option<String> = r.get(4)?;
                let mut v = outcome.and_then(|o| serde_json::from_str::<Value>(&o).ok()).unwrap_or_else(|| json!({}));
                v["attempt"] = json!(r.get::<_, String>(0)?);
                v["table"] = json!(r.get::<_, String>(1)?);
                if v["transaction"].is_null() {
                    v["transaction"] = json!(r.get::<_, Option<String>>(2)?);
                }
                v["status"] = json!(r.get::<_, String>(3)?);
                v["detail"] = json!(r.get::<_, Option<String>>(5)?);
                v["at_ms"] = json!(r.get::<_, Option<i64>>(6)?);
                v["connection"] = json!(r.get::<_, String>(7)?);
                v["link"] = json!(r.get::<_, String>(8)?);
                Ok(v)
            },
        )
        .optional()?)
    })
}

// ------------------------------------------------------------------ the rows a write left

/// Where an earlier version kept the rows an applied write left at the source: a file in the
/// workbook's directory. They are now kept in the workbook itself (`_rf_writebacks`, written in
/// the apply's own transaction), so backups and realm moves carry them; the file is still read
/// for changes applied before.
fn legacy_images_file(state: &Shared, workbook: &str, changeset: &str) -> std::path::PathBuf {
    state.workbook_dir(workbook).join("writebacks").join(format!("{changeset}.json"))
}

fn load_legacy_images(path: &std::path::Path) -> Option<WritebackRows> {
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    WritebackRows::from_json(&v)
}

/// The rows an applied write left at the source, for its revert.
fn applied_images(state: &Shared, workbook: &str, wb: &Workbook, changeset: &str) -> Result<Option<WritebackRows>> {
    if let Some((_, Some(rows))) = wb.writeback_kept(changeset, "apply")? {
        return Ok(Some(rows));
    }
    Ok(load_legacy_images(&legacy_images_file(state, workbook, changeset)))
}

// ------------------------------------------------------------------ rows a change only read

/// Most rows of one linked table that a change's reads are checked on at the source; a larger
/// table is checked only in the workbook's copy (by the premise pins), and the receipt says so.
pub const READ_SET_MAX_ROWS: u64 = 100_000;

/// Whether `sql` names `table` (a word of it, or a quoted identifier), case aside.
fn names_table(sql: &str, table: &str) -> bool {
    let t = table.to_lowercase();
    let lower = sql.to_lowercase();
    lower.contains(&format!("\"{}\"", t.replace('"', "\"\""))) || lower.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == t)
}

/// The rows a pending change only read that live in linked tables of the source it writes to:
/// the tables its premises read (the agent's evidence) and the tables its operation names
/// (what the change was computed from, the written table included). Each is read from the
/// workbook's copy, whole, to be checked again inside the source transaction. Returns those
/// reads, and the tables that are checked only in the copy, with why.
fn reads_of(wb: &Workbook, cs: &Changeset, w: &Writeback) -> Result<(Vec<ReadRequest>, Vec<Value>)> {
    let links = wb.source_links()?;
    let mut tables: Vec<String> = cs.effect.premises.iter().flat_map(|p| p.tables.iter().map(|t| t.table.clone())).collect();
    let sql = match &cs.op {
        alephgrid_core::ChangeOp::SqlChange { sql, .. } | alephgrid_core::ChangeOp::CreateTableFromQuery { sql, .. } => Some(sql.as_str()),
        _ => None,
    };
    if let Some(sql) = sql {
        tables.extend(links.iter().filter(|l| names_table(sql, &l.table)).map(|l| l.table.clone()));
    }
    let mut seen = std::collections::BTreeSet::new();
    let (mut reads, mut unchecked) = (Vec::new(), Vec::new());
    for name in tables {
        let Some(link) = links.iter().find(|l| l.table.eq_ignore_ascii_case(&name)) else { continue };
        if !seen.insert(link.id.clone()) {
            continue;
        }
        let why = if link.connection != w.link.connection {
            Some("it comes from another connection, which cannot be locked in the same transaction".to_string())
        } else if link.view || !link.has_key() {
            Some("it is a view or has no primary key".to_string())
        } else {
            None
        };
        if let Some(why) = why {
            unchecked.push(json!({ "table": link.table, "source": link.qualified(), "why": why }));
            continue;
        }
        match wb.source_rows_text(link, READ_SET_MAX_ROWS)? {
            Some(rows) => {
                let cols = wb.columns(&link.table)?;
                let local_types = link.columns.iter().map(|c| cols.iter().find(|x| x.name == c.name).map(|x| x.sql_type.clone()).unwrap_or_else(|| "VARCHAR".into())).collect();
                reads.push(ReadRequest { link: link.clone(), local_types, rows, whole: true });
            }
            None => unchecked.push(json!({ "table": link.table, "source": link.qualified(), "why": format!("it has more than {READ_SET_MAX_ROWS} rows") })),
        }
    }
    Ok((reads, unchecked))
}

// ------------------------------------------------------------------ apply and revert

/// The marker key of a write: the changeset for its apply, `<changeset>:revert` for its revert.
fn marker_key(changeset: &str, kind: &str) -> String {
    if kind == "revert" { format!("{changeset}:revert") } else { changeset.to_string() }
}

/// Whether the source already holds this write (an attempt that committed before a crash):
/// its marker, or an open attempt whose transaction committed.
async fn already(state: &Shared, target: &mut AnyTarget, workbook: &str, changeset: &str, kind: &str, current: &str) -> Result<Option<Value>> {
    if let Some(txid) = target.applied(workbook, &marker_key(changeset, kind)).await? {
        return Ok(Some(json!({ "transaction": txid, "method": "already_applied", "evidence": "marker row", "recovered": true })));
    }
    for (attempt, txid) in open_attempts(state, workbook, changeset, kind)? {
        let Some(txid) = txid.filter(|_| attempt != current) else { continue };
        if target.status(&txid).await? == CommitStatus::Committed {
            return Ok(Some(json!({ "transaction": txid, "method": "already_applied", "evidence": "transaction status", "recovered": true, "recovered_attempt": attempt })));
        }
    }
    Ok(None)
}

/// Why a changeset's outcome is unknown, as people and agents read it.
pub fn unknown_reason(source: &str, transaction: &str) -> String {
    format!(
        "Outcome unknown: the connection to {source} was lost while it committed source transaction {transaction}, so whether the change reached the source is not known yet. It is never sent again automatically; the reconciler asks the source and settles it within minutes."
    )
}

/// The source evidence of a write an earlier attempt committed (found by its marker or its
/// transaction status): the commit id and how the ledger knows; the commit time and log
/// position were not seen by this attempt.
fn recovered_evidence(target: &AnyTarget, connection: &str, object: &str, workbook: &str, marker: &str, found: &Value) -> Value {
    let id = found["transaction"].as_str().unwrap_or("").to_string();
    let mut details = target.evidence_details();
    if !details.is_object() {
        details = json!({});
    }
    details["recovered"] = json!(true);
    SourceEvidence {
        target: target.kind().to_string(),
        connection: connection.to_string(),
        object: object.to_string(),
        commit_id: Some(id.clone()).filter(|s| !s.is_empty()),
        committed_at: None,
        log_position: None,
        snapshot: None,
        evidence: found["evidence"].as_str().unwrap_or("transaction status").to_string(),
        check: target.evidence_check(workbook, marker, &id),
        details,
    }
    .to_value()
}

/// The write target of a link, with the write credential (opened here, for this write only):
/// Postgres, or a kind of `connectors.rs`.
fn write_target(state: &Shared, wb: &Workbook, w: &Writeback) -> Result<AnyTarget> {
    super::connectors::write_target(state, wb, w)
}

/// The loud record of a source that committed while the workbook did not.
#[allow(clippy::too_many_arguments)]
fn source_committed(state: &Shared, workbook: &str, changeset: &str, actor: &str, attempt: &str, w: &Writeback, sc: &SourceCommitted, kind: &str) {
    tracing::error!(
        workbook,
        changeset,
        source = %w.link.qualified(),
        transaction = sc.source["transaction"].as_str().unwrap_or(""),
        "write-back ({kind}) committed at the source but the workbook could not record it: {}; the next refresh reconciles",
        sc.error
    );
    settle_row(state, attempt, "unreconciled", Some(&sc.source), Some(&sc.error));
    reconcile_link(state, workbook, &w.link.id);
    let detail = json!({ "changeset": changeset, "kind": kind, "source": w.link.qualified(), "transaction": sc.source["transaction"], "error": sc.error, "attempt": attempt });
    let _ = state.auth.store.audit(&crate::auth::store::Audit { actor, action: "writeback_unreconciled", org_id: None, space_id: Some(&w.connection.space_id), workbook: Some(workbook), denied: false, detail });
    state.auth.receipt(
        "change",
        Some(&w.connection.space_id),
        Some(workbook),
        actor,
        json!({ "changeset": changeset, "writeback": "unreconciled", "kind": kind, "attempt": attempt, "source": sc.source, "error": sc.error,
                "source_evidence": sc.source["source_evidence"],
                "replay": "the source committed this; the workbook did not. The next refresh brings the source's rows in." }),
    );
}

/// Apply a changeset (inside the workbook's write job): written back to its source first when
/// its target writes back, else the ordinary apply. `rt`: the server's runtime, to talk to the
/// source from this blocking job.
pub fn apply(state: &Shared, rt: &tokio::runtime::Handle, workbook: &str, wb: &mut Workbook, id: &str, actor: &str) -> Result<Applied> {
    let cs = wb.changeset(id)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
    let Some(w) = (if cs.state == "pending" { sources::writeback_for(state, workbook, wb, &cs.op)? } else { None }) else {
        return Ok(wb.apply_changeset(id, actor)?.map(|(c, k)| (c, k, None)));
    };
    // The rows the change only read, checked again in the source transaction (locked, or at
    // SERIALIZABLE when the owner chose it for this table). Postgres only: the other targets
    // check them in the workbook's copy (premise pins), and the receipt says so.
    let (reads, mut unchecked) = reads_of(wb, &cs, &w)?;
    if !w.connection.config.is_postgres() {
        let kind = w.link.kind.clone();
        unchecked.extend(reads.iter().map(|r| json!({ "table": r.link.table, "source": r.link.qualified(), "why": format!("a {kind} target checks the rows a change only read in the workbook's copy") })));
    }
    let reads = if w.connection.config.is_postgres() { reads } else { vec![] };
    let serializable = sources::control(&state.auth.store, workbook, &w.link.id)?.isolation.as_deref() == Some(sources::SERIALIZABLE);
    let mut target = write_target(state, wb, &w)?.with_reads(reads, serializable);
    let spec = w.link.writeback_spec(w.max_rows());
    // The digest of the rows the proposal's preview collected: what the person reviewed.
    let reviewed: Option<String> =
        state.auth.store.proposal(id).ok().flatten().filter(|p| p.workbook == workbook).and_then(|p| p.payload["source_digest"].as_str().filter(|d| !d.is_empty()).map(str::to_string));
    // The intent, before the source is touched.
    let attempt = crate::auth::random_id();
    begin(state, &attempt, workbook, id, "apply", &w, actor, reviewed.as_deref())?;
    let premises = cs.effect.premises.len();
    let (st, att, wbid, csid, table, handle, conn_id) = (state.clone(), attempt.clone(), workbook.to_string(), id.to_string(), w.link.qualified(), rt.clone(), w.connection.id.clone());
    let commit = Box::new(move |rows: &WritebackRows| -> Result<SourceWrite> {
        handle.block_on(async {
            // Exactly once: the source may hold this change already. The rows it left there
            // were not returned to this attempt; the reviewed rows stand in for them, so a
            // revert takes back only rows that still hold exactly what was reviewed.
            if let Some(mut v) = already(&st, &mut target, &wbid, &csid, "apply", &att).await? {
                v["source_evidence"] = recovered_evidence(&target, &conn_id, &table, &wbid, &csid, &v);
                return Ok(SourceWrite { record: v, images: Some(rows.clone()) });
            }
            let mut rec = |x: &str| record_txid(&st, &att, x);
            let mut intent = Intent { workbook: &wbid, changeset: &csid, attempt: &att, record: &mut rec };
            let done = target.apply(rows, reviewed.as_deref(), &mut intent).await?;
            let mut record = done.to_value(&table);
            // The source's own commit evidence, so an auditor can check the source directly.
            record["source_evidence"] = SourceEvidence::of_commit(target.kind(), &conn_id, &table, &done, target.evidence_details(), target.evidence_check(&wbid, &csid, &done.id)).to_value();
            // Which guards ran (docs/OPERATIONS.md): the effect digest, the
            // whole-row compare-and-set, the rows read checked at the source, the marker.
            record["guards"] = json!({
                "effect_digest": true, "compare_and_set": "whole row", "marker": done.marker,
                "isolation": if serializable { "serializable" } else { "read committed" },
                "premises_in_copy": premises, "reads_at_source": target.checked_reads(), "reads_in_copy_only": unchecked,
            });
            Ok(SourceWrite { record, images: Some(target_images(rows, &done)) })
        })
    });
    let out = wb.apply_changeset_writeback(id, actor, spec, commit);
    match out {
        Ok(Ok((c, k, mut v))) => {
            v["source"] = json!(w.writes_to());
            v["connection"] = json!(w.connection.id);
            v["attempt"] = json!(attempt);
            settle_row(state, &attempt, "applied", Some(&v), None);
            if let Some(prior) = v["recovered_attempt"].as_str() {
                settle_row(state, prior, "committed", None, Some(&format!("committed at the source; recorded in the workbook by attempt {attempt}")));
            }
            Ok(Ok((c, k, Some(v))))
        }
        Ok(Err(reason)) => {
            settle_row(state, &attempt, "aborted", None, Some(&reason));
            Ok(Err(reason))
        }
        Err(e) => {
            if let Some(sc) = e.chain().find_map(|c| c.downcast_ref::<SourceCommitted>()) {
                source_committed(state, workbook, id, actor, &attempt, &w, sc, "apply");
            } else if let Some(d) = in_doubt(&e) {
                // Outcome unknown: the source may or may not have committed. The changeset says
                // so and cannot be approved again (nothing is ever sent twice automatically);
                // the reconciler asks the source and settles it.
                tracing::warn!(workbook, changeset = id, attempt = %attempt, "write-back in doubt: {e:#}; the reconciler settles it");
                let reason = unknown_reason(&w.writes_to(), &d.0);
                wb.set_changeset_state(id, &["pending"], "unknown", Some(actor), Some(&reason))?;
                return Ok(Err(reason));
            } else {
                settle_row(state, &attempt, "aborted", None, Some(&crate::http::sentence(&format!("{e:#}"))));
            }
            Err(e)
        }
    }
}

/// Revert an applied changeset that was written back to its source (inside the workbook's
/// write job): a compensating change through the same path, each row taken back only where it
/// still holds what the change left (from the rows the source returned), at the source first,
/// then in the workbook. `None`: it was not written back; the caller reverts it as usual.
pub fn revert(state: &Shared, rt: &tokio::runtime::Handle, workbook: &str, wb: &mut Workbook, id: &str, actor: &str) -> Result<Option<(Changeset, Value)>> {
    let Some(rec) = record(state, workbook, id, "apply")? else { return Ok(None) };
    if rec["status"] != "applied" {
        bail!(crate::auth::conflict("this change reached the source but not the workbook; refresh the table instead of reverting it"));
    }
    let rows = applied_images(state, workbook, wb, id)?.ok_or_else(|| {
        crate::auth::conflict(format!(
            "this change was written to {} in source transaction {}, and the rows it left there were not kept, so it cannot be taken back here; propose the opposite change instead",
            rec["table"].as_str().unwrap_or("its source"),
            rec["transaction"].as_str().unwrap_or("?")
        ))
    })?;
    let link: SourceLink = wb.source_link(rec["link"].as_str().unwrap_or(""))?.ok_or_else(|| crate::auth::conflict("the table is no longer linked to its source, so the change cannot be taken back there"))?;
    let space = state.workbook_space(workbook)?;
    let connection = sources::connection_of(state, &space, &link.connection)?;
    let w = Writeback { link, connection };
    if partly_reverted_at_source(state, workbook, id)? {
        bail!(crate::auth::conflict("a part of this change may have been taken back at the source already, and the workbook does not have it; refresh the table, then propose the opposite change for the rest"));
    }
    let mut target = write_target(state, wb, &w)?;
    let attempt = crate::auth::random_id();
    begin(state, &attempt, workbook, id, "revert", &w, actor, Some(&rows_digest(&inverse(&rows))))?;
    let (st, att, wbid, csid, table, handle, conn_id) = (state.clone(), attempt.clone(), workbook.to_string(), id.to_string(), w.link.qualified(), rt.clone(), w.connection.id.clone());
    let commit = Box::new(move || -> Result<SourceWrite> {
        handle.block_on(async {
            let key = marker_key(&csid, "revert");
            if let Some(mut v) = already(&st, &mut target, &wbid, &csid, "revert", &att).await? {
                v["source_evidence"] = recovered_evidence(&target, &conn_id, &table, &wbid, &key, &v);
                return Ok(SourceWrite { record: v, images: None });
            }
            let mut rec = |x: &str| record_txid(&st, &att, x);
            let mut intent = Intent { workbook: &wbid, changeset: &key, attempt: &att, record: &mut rec };
            let back = inverse(&rows);
            let done = target.revert(&rows, &mut intent).await?;
            let mut record = done.to_value(&table);
            record["source_evidence"] = SourceEvidence::of_commit(target.kind(), &conn_id, &table, &done, target.evidence_details(), target.evidence_check(&wbid, &key, &done.id)).to_value();
            Ok(SourceWrite { record, images: Some(target_images(&back, &done)) })
        })
    });
    match wb.revert_changeset_writeback(id, actor, commit) {
        Ok((cs, mut v)) => {
            v["source"] = json!(w.writes_to());
            v["attempt"] = json!(attempt);
            settle_row(state, &attempt, "applied", Some(&v), None);
            if let Some(prior) = v["recovered_attempt"].as_str() {
                settle_row(state, prior, "committed", None, Some(&format!("committed at the source; recorded in the workbook by attempt {attempt}")));
            }
            Ok(Some((cs, v)))
        }
        Err(e) => {
            if let Some(sc) = e.chain().find_map(|c| c.downcast_ref::<SourceCommitted>()) {
                source_committed(state, workbook, id, actor, &attempt, &w, sc, "revert");
                return Err(e);
            }
            if in_doubt(&e).is_some() {
                tracing::warn!(workbook, changeset = id, attempt = %attempt, "write-back revert in doubt: {e:#}; the reconciler settles it");
                return Err(e);
            }
            let why = crate::http::sentence(&format!("{e:#}"));
            settle_row(state, &attempt, "aborted", None, Some(&why));
            if let Some(m) = e.chain().find_map(|c| c.downcast_ref::<SourceMoved>()) {
                bail!(crate::auth::conflict(format!("The rows this change wrote changed at the source since, so nothing was reverted, there or here. {}", m.0)));
            }
            Err(e)
        }
    }
}

/// A change written back to its source, as a revert needs it: where (the link and connection),
/// its key columns (workbook names) and the rows it left at the source. `None`: it was not
/// written back (or reached the source only).
struct WrittenBack {
    w: Writeback,
    rows: WritebackRows,
    key_columns: Vec<String>,
}

fn written_back(state: &Shared, workbook: &str, wb: &Workbook, id: &str) -> Result<Option<WrittenBack>> {
    let Some(rec) = record(state, workbook, id, "apply")? else { return Ok(None) };
    if rec["status"] != "applied" {
        bail!(crate::auth::conflict("this change reached the source but not the workbook; refresh the table instead of reverting it"));
    }
    let rows = applied_images(state, workbook, wb, id)?.ok_or_else(|| crate::auth::conflict("the rows this change left at its source were not kept, so it cannot be taken back there; propose the opposite change instead"))?;
    let link: SourceLink = wb.source_link(rec["link"].as_str().unwrap_or(""))?.ok_or_else(|| crate::auth::conflict("the table is no longer linked to its source, so the change cannot be taken back there"))?;
    let space = state.workbook_space(workbook)?;
    let connection = sources::connection_of(state, &space, &link.connection)?;
    let key_columns = link.columns.iter().filter(|c| c.key).map(|c| c.name.clone()).collect();
    Ok(Some(WrittenBack { w: Writeback { link, connection }, rows, key_columns }))
}

/// The keys (text, in key order) of rows a change wrote that no longer hold, at the source, what
/// it left there: a revert leaves them as they are. The source is checked without writing.
async fn moved_at_source(target: &mut AnyTarget, rows: &WritebackRows) -> Result<Vec<Vec<Option<String>>>> {
    let back = inverse(rows);
    let p = target.preview(&back).await?;
    Ok(p.moved.iter().filter_map(|&i| back.rows.get(i)).map(|r| r.key(&back.key).map(|v| v.map(str::to_string)).collect()).collect())
}

/// The three-way revert plan of an applied changeset (inside the workbook's job): the rows later
/// work left untouched and the conflicts per cell, here and, for a change written back to its
/// source, there too (rows that no longer hold what it left are conflicts `at_source`). Returns
/// the plan and the source, when it was written back.
pub fn revert_plan(state: &Shared, rt: &tokio::runtime::Handle, workbook: &str, wb: &Workbook, id: &str) -> Result<(alephgrid_core::RevertPlan, Option<String>)> {
    let Some(x) = written_back(state, workbook, wb, id)? else {
        return Ok((wb.changeset_revert_plan(id, &[], None)?, None));
    };
    let mut target = write_target(state, wb, &x.w)?;
    let moved = rt.block_on(moved_at_source(&mut target, &x.rows))?;
    let exclude = alephgrid_core::ExcludeKeys { columns: &x.key_columns, keys: &moved };
    Ok((wb.changeset_revert_plan(id, &x.key_columns, Some(&exclude))?, Some(x.w.writes_to())))
}

/// Revert by three-way merge (inside the workbook's job): take back only the rows of an applied
/// changeset that later work left untouched, here and at its source, exactly as in the plan with
/// `digest`; the conflicts stay as they are for a person. For a change written back, the
/// source's untouched rows are taken back first through the same intent, marker and
/// conditional writes as any revert (a row that moved since the plan refuses it all). Returns the
/// changeset, the plan and the source's record.
pub fn revert_partial(state: &Shared, rt: &tokio::runtime::Handle, workbook: &str, wb: &mut Workbook, id: &str, actor: &str, digest: &str) -> Result<(Changeset, alephgrid_core::RevertPlan, Option<Value>)> {
    let Some(x) = written_back(state, workbook, wb, id)? else {
        let left = usage_left(state, workbook, wb, id, &[], None);
        let done = wb.revert_changeset_partial(id, actor, digest, &[], None, None)?;
        give_back_part(state, &done.0, &left);
        return Ok(done);
    };
    let mut target = write_target(state, wb, &x.w)?;
    let moved = rt.block_on(moved_at_source(&mut target, &x.rows))?;
    let attempt = crate::auth::random_id();
    begin(state, &attempt, workbook, id, "revert", &x.w, actor, Some(PARTIAL))?;
    let (st, att, wbid, csid, table, handle, conn_id, rows, key) =
        (state.clone(), attempt.clone(), workbook.to_string(), id.to_string(), x.w.link.qualified(), rt.clone(), x.w.connection.id.clone(), x.rows.clone(), x.rows.key.clone());
    #[allow(clippy::type_complexity)]
    let commit: Box<dyn FnOnce(&[Vec<Option<String>>]) -> Result<SourceWrite>> = Box::new(move |kept: &[Vec<Option<String>>]| -> Result<SourceWrite> {
        // Only the rows taken back here: those whose key is not among the rows left as they are.
        let kept: std::collections::HashSet<&Vec<Option<String>>> = kept.iter().collect();
        let mut subset = rows.clone();
        subset.rows.retain(|r| !kept.contains(&r.key(&key).map(|v| v.map(str::to_string)).collect::<Vec<_>>()));
        if subset.rows.is_empty() {
            return Ok(SourceWrite { record: json!({ "table": table, "method": "nothing_at_source", "note": "every row it wrote at the source was changed since; nothing was taken back there" }), images: None });
        }
        handle.block_on(async {
            let mk = marker_key(&csid, "revert");
            let mut rec = |x: &str| record_txid(&st, &att, x);
            let mut intent = Intent { workbook: &wbid, changeset: &mk, attempt: &att, record: &mut rec };
            let back = inverse(&subset);
            let done = target.revert(&subset, &mut intent).await?;
            let mut record = done.to_value(&table);
            record["partial"] = json!({ "rows": subset.rows.len(), "left": rows.rows.len() - subset.rows.len() });
            record["source_evidence"] = SourceEvidence::of_commit(target.kind(), &conn_id, &table, &done, target.evidence_details(), target.evidence_check(&wbid, &mk, &done.id)).to_value();
            Ok(SourceWrite { record, images: Some(target_images(&back, &done)) })
        })
    });
    let exclude = alephgrid_core::ExcludeKeys { columns: &x.key_columns, keys: &moved };
    let left = usage_left(state, workbook, wb, id, &x.key_columns, Some(&exclude));
    match wb.revert_changeset_partial(id, actor, digest, &x.key_columns, Some(&exclude), Some(commit)) {
        Ok((cs, plan, source)) => {
            give_back_part(state, &cs, &left);
            let mut v = source.unwrap_or(Value::Null);
            v["source"] = json!(x.w.writes_to());
            v["attempt"] = json!(attempt);
            settle_row(state, &attempt, "applied", Some(&v), None);
            Ok((cs, plan, Some(v)))
        }
        Err(e) => {
            if let Some(sc) = e.chain().find_map(|c| c.downcast_ref::<SourceCommitted>()) {
                source_committed(state, workbook, id, actor, &attempt, &x.w, sc, "revert");
                return Err(e);
            }
            if in_doubt(&e).is_some() {
                tracing::warn!(workbook, changeset = id, attempt = %attempt, "write-back revert in doubt: {e:#}; the reconciler settles it");
                return Err(e);
            }
            settle_row(state, &attempt, "aborted", None, Some(&crate::http::sentence(&format!("{e:#}"))));
            if let Some(m) = e.chain().find_map(|c| c.downcast_ref::<SourceMoved>()) {
                bail!(crate::auth::conflict(format!("Rows changed at the source since the plan you saw, so nothing was reverted, there or here. Look at the revert again. {}", m.0)));
            }
            Err(e)
        }
    }
}

/// What the changeset would still use of its agent's exposure budgets after a partial revert now
/// (exposure.rs). Empty when it cannot be worked out: then all of it stays counted.
fn usage_left(state: &Shared, workbook: &str, wb: &Workbook, id: &str, key_columns: &[String], exclude: Option<&alephgrid_core::ExcludeKeys>) -> Vec<alephgrid_core::ValuationResult> {
    let work = || -> Result<Vec<alephgrid_core::ValuationResult>> {
        let Some(cs) = wb.changeset(id)? else { return Ok(Vec::new()) };
        let owners = super::exposure::owners_of_proposer(&state.auth.store, &cs.proposer)?;
        let budgets = super::exposure::budgets_of(&state.auth.store, &owners)?;
        wb.valuations_left(id, key_columns, exclude, &super::exposure::valuations(&budgets, workbook))
    };
    work().unwrap_or_else(|e| {
        tracing::warn!(workbook, changeset = id, "what a partial revert gives back of the exposure budgets is not known, so all of it stays counted: {e:#}");
        Vec::new()
    })
}

/// Give back to the budgets the part of a changeset that a partial revert took back. One
/// reverted whole gives everything back with its state.
fn give_back_part(state: &Shared, cs: &Changeset, left: &[alephgrid_core::ValuationResult]) {
    if cs.state != "partly_reverted" || left.is_empty() {
        return;
    }
    if let Err(e) = super::exposure::keep_left(&state.auth.store, &cs.id, left) {
        tracing::warn!(changeset = %cs.id, "a partial revert could not give back its part of the exposure budgets: {e:#}");
    }
}

/// What the review page says about where a change goes: "This writes to <source> on
/// approval", or that it changes only the workbook's copy of a linked table, and what was
/// written (and reverted) there.
pub fn review_view(state: &Shared, workbook: &str, link: Option<&SourceLink>, cs: &Changeset) -> Result<Value> {
    let written = record(state, workbook, &cs.id, "apply")?;
    let reverted = record(state, workbook, &cs.id, "revert")?;
    let Some(link) = link else {
        return Ok(written.map(|r| json!({ "written": r, "reverted": reverted })).unwrap_or(Value::Null));
    };
    let ctl = sources::control(&state.auth.store, workbook, &link.id)?;
    let space = state.workbook_space(workbook)?;
    let conn = lake::get(&state.auth.store, &link.connection)?.filter(|c| c.space_id == space);
    let source = format!("{}: {}", conn.as_ref().map(|c| c.name.as_str()).unwrap_or("a revoked connection"), link.qualified());
    // What the target promises, stated before approval (connectors::guarantee).
    let guarantee = super::connectors::guarantee(&link.kind);
    let mut v = json!({ "source": source, "table": link.table, "writes": ctl.writeback, "link": link.id, "kind": link.kind, "guarantee": guarantee });
    let txid = |r: &Value| r["transaction"].as_str().unwrap_or("?").to_string();
    v["note"] = json!(match (cs.state.as_str(), ctl.writeback, &written, &reverted) {
        (_, _, Some(w), Some(r)) => format!("Written to {source} in source transaction {}, then taken back there in transaction {}.", txid(w), txid(r)),
        (_, _, Some(w), None) if w["status"] == "applied" => format!("Written to {source} in source transaction {}.", txid(w)),
        (_, _, Some(w), None) => format!("Written to {source} in source transaction {}, but the workbook could not record it; the next refresh brings it in.", txid(w)),
        ("pending", true, _, _) => format!("This writes to {source} on approval; guarantee: {guarantee}."),
        ("pending", false, _, _) => format!("This changes the workbook's copy of {source} only; the next refresh replaces it with the source's rows."),
        _ => String::new(),
    });
    if let Some(r) = written {
        v["written"] = r;
    }
    if let Some(r) = reverted {
        v["reverted"] = r;
    }
    Ok(v)
}

// ------------------------------------------------------------------ the reconciler

struct OpenIntent {
    attempt: String,
    workbook: String,
    changeset: String,
    kind: String,
    link: String,
    connection: String,
    space: String,
    actor: String,
    txid: Option<String>,
    /// The source table (`schema.table`).
    table: String,
}

/// Intents with a transaction id recorded (the source was about to commit, or a commit was
/// lost in flight: outcome unknown) are asked about after this long, not [`SETTLE_AFTER_MS`].
/// Asking early is safe: a status still in progress waits, and recording runs on the
/// workbook's write lane after the original apply.
pub const ASK_IN_DOUBT_AFTER_MS: u64 = 60 * 1000;

/// How long a source may take to say what became of one intent. The source is not trusted to
/// keep its own limits.
const ASK_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);
/// Intents of one space asked about in one pass.
const PER_SPACE: usize = 5;
/// An intent that could not be settled is asked about again after this long, then after twice
/// as long each time, up to [`ASK_AGAIN_MAX_MS`].
const ASK_AGAIN_MS: u64 = 30 * 1000;
const ASK_AGAIN_MAX_MS: u64 = 60 * 60 * 1000;

/// What the reconciler of this process is doing: the spaces it is busy with, and the intents
/// that wait before they are asked about again (tries, not before). A restart asks at once.
#[derive(Default)]
pub struct Settling {
    busy: std::sync::Mutex<std::collections::HashSet<String>>,
    waiting: std::sync::Mutex<std::collections::HashMap<String, (u32, u64)>>,
}

/// A space the reconciler works on, until dropped.
struct Busy(std::sync::Arc<Settling>, String);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
    }
}

impl Settling {
    /// What to ask about now, of all `open` intents (oldest first): a few of each space that is
    /// not being worked on, without those that wait. So neither a space nor an intent that
    /// cannot be settled takes the place of another.
    fn pick(self: &std::sync::Arc<Self>, open: Vec<OpenIntent>, now: u64) -> Vec<(Busy, Vec<OpenIntent>)> {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let known: std::collections::HashSet<&str> = open.iter().map(|i| i.attempt.as_str()).collect();
        waiting.retain(|a, _| known.contains(a.as_str()));
        let mut spaces: std::collections::BTreeMap<String, Vec<OpenIntent>> = Default::default();
        for it in open {
            if waiting.get(&it.attempt).is_some_and(|(_, at)| *at > now) {
                continue;
            }
            let of = spaces.entry(it.space.clone()).or_default();
            if of.len() < PER_SPACE {
                of.push(it);
            }
        }
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        spaces.into_iter().filter(|(space, _)| busy.insert(space.clone())).map(|(space, its)| (Busy(self.clone(), space), its)).collect()
    }

    /// `attempt` could not be settled at `now`.
    fn wait(&self, attempt: &str, now: u64) {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let (tries, at) = waiting.entry(attempt.to_string()).or_default();
        *at = now + (ASK_AGAIN_MS << (*tries).min(16)).min(ASK_AGAIN_MAX_MS);
        *tries += 1;
    }
}

/// Open intents old enough to ask about, the oldest first.
fn stale_intents(state: &Shared, before: u64) -> Result<Vec<OpenIntent>> {
    let in_doubt = crate::auth::now_ms().saturating_sub(ASK_IN_DOUBT_AFTER_MS);
    state.auth.store.txn(|c| {
        let mut s = c.prepare(
            "SELECT attempt, workbook, changeset, kind, link_id, connection_id, space_id, actor, source_txid, source_table FROM source_writebacks
             WHERE status = 'intent' AND (started_at < ? OR (source_txid IS NOT NULL AND started_at < ?)) ORDER BY started_at",
        )?;
        let r = s.query_map(params![before as i64, in_doubt as i64], |r| {
            Ok(OpenIntent {
                attempt: r.get(0)?,
                workbook: r.get(1)?,
                changeset: r.get(2)?,
                kind: r.get(3)?,
                link: r.get(4)?,
                connection: r.get(5)?,
                space: r.get(6)?,
                actor: r.get(7)?,
                txid: r.get(8)?,
                table: r.get(9)?,
            })
        })?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// A link the reconciler only asks questions with (no columns needed).
fn bare_link(it: &OpenIntent) -> SourceLink {
    SourceLink {
        id: it.link.clone(),
        table: String::new(),
        connection: it.connection.clone(),
        kind: "postgres".into(),
        schema: String::new(),
        source_table: String::new(),
        view: false,
        columns: vec![],
        updated_column: None,
        snapshot: None,
        high_water: None,
        source_rows: 0,
        refreshed_at: 0,
        refreshed_by: String::new(),
        refresh_mode: String::new(),
        created_at: 0,
        created_by: String::new(),
        query: None,
    }
}

/// Did the open intent's write commit at the source? Asked with the read credential (Postgres)
/// or the write credential, whose own job and query history it is (the kinds of
/// `connectors.rs`).
async fn ask(state: &Shared, it: &OpenIntent) -> Result<CommitStatus> {
    let mut t = super::connectors::reconcile_target(state, &it.space, &it.connection, bare_link(it)).await?;
    if t.applied(&it.workbook, &marker_key(&it.changeset, &it.kind)).await?.is_some() {
        return Ok(CommitStatus::Committed);
    }
    match &it.txid {
        // The id is recorded before COMMIT is sent: without it, the source never committed.
        None => Ok(CommitStatus::Aborted),
        Some(x) => t.status(x).await,
    }
}

fn settled_receipt(state: &Shared, it: &OpenIntent, outcome: &str, detail: Value) {
    // What the source said, as evidence an auditor can check there.
    let evidence = SourceEvidence {
        target: "postgres".into(),
        connection: it.connection.clone(),
        object: it.table.clone(),
        commit_id: it.txid.clone(),
        committed_at: None,
        log_position: None,
        snapshot: None,
        evidence: match outcome {
            "aborted" => "transaction status: not committed",
            "unknown" => "the source no longer knows",
            _ => "marker row or transaction status: committed",
        }
        .into(),
        check: it.txid.as_ref().map(|x| format!("In the source database: SELECT xid FROM alephgrid.applied WHERE workbook = '{}' AND changeset = '{}' returns {x} if it committed.", it.workbook, marker_key(&it.changeset, &it.kind))),
        details: json!({ "recovered": true }),
    };
    state.auth.receipt(
        "decision",
        Some(&it.space),
        Some(&it.workbook),
        "reconciler",
        json!({ "action": "writeback_settled", "attempt": it.attempt, "changeset": it.changeset, "kind": it.kind, "outcome": outcome,
                "transaction": it.txid, "detail": detail, "recovered": true, "source_evidence": evidence.to_value() }),
    );
}

/// Move a changeset whose outcome was unknown to `to` (`pending`: nothing reached the source;
/// `failed`: it cannot be known), with `reason`, and the inbox index with it.
async fn reopen(state: &Shared, it: &OpenIntent, to: &str, reason: &str) {
    let (c, to2, why) = (it.changeset.clone(), to.to_string(), reason.to_string());
    let moved = super::changesets::on_workbook(state, &it.workbook, Class::Interactive, move |wb| wb.set_changeset_state(&c, &["unknown"], &to2, Some("reconciler"), Some(&why))).await;
    if matches!(moved, Ok(true)) {
        let (s, i, to2) = (state.clone(), it.changeset.clone(), to.to_string());
        let _ = tokio::task::spawn_blocking(move || s.auth.store.resettle_proposal(&i, &to2, "reconciler", Some(&json!({ "recovered": true })))).await;
        super::changesets::notify(state, &it.workbook, &it.changeset, to);
    }
}

/// Settle open write-back intents older than [`SETTLE_AFTER_MS`] (run with the refresh
/// schedule, so also soon after a start). Each space is worked on by itself, in the background:
/// a source that does not answer holds up neither the schedule nor another space.
pub async fn settle(state: &Shared) {
    let st = state.clone();
    let open = match tokio::task::spawn_blocking(move || stale_intents(&st, crate::auth::now_ms().saturating_sub(SETTLE_AFTER_MS))).await {
        Ok(Ok(v)) => v,
        _ => return,
    };
    for (busy, its) in state.settling.pick(open, crate::auth::now_ms()) {
        let state = state.clone();
        tokio::spawn(async move {
            let _busy = busy;
            for it in its {
                if state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                settle_one(&state, it).await;
            }
        });
    }
}

async fn settle_one(state: &Shared, it: OpenIntent) {
    // An earlier pass may have settled it after the list was read.
    let (st, attempt) = (state.clone(), it.attempt.clone());
    let open = tokio::task::spawn_blocking(move || {
        st.auth.store.txn(|c| Ok(c.query_row("SELECT count(*) FROM source_writebacks WHERE attempt = ? AND status = 'intent'", params![attempt], |r| r.get::<_, i64>(0))? > 0))
    });
    if !matches!(open.await, Ok(Ok(true))) {
        return;
    }
    let asked = tokio::time::timeout(ASK_WITHIN, ask(state, &it)).await.unwrap_or_else(|_| Err(anyhow::anyhow!("the source did not answer within {} s", ASK_WITHIN.as_secs())));
    match asked {
        Err(e) => {
            tracing::debug!("cannot settle write-back attempt {} yet: {e:#}", it.attempt);
            state.settling.wait(&it.attempt, crate::auth::now_ms());
        }
        Ok(status) => match status {
            CommitStatus::InProgress => state.settling.wait(&it.attempt, crate::auth::now_ms()),
            CommitStatus::Aborted => {
                let s2 = state.clone();
                let a = it.attempt.clone();
                let _ = tokio::task::spawn_blocking(move || settle_row(&s2, &a, "aborted", None, Some("settled by the reconciler: the source did not commit it"))).await;
                // An approval left with its outcome unknown goes back to waiting: nothing
                // reached the source, and a person approves it again (never automatically).
                if it.kind == "apply" {
                    reopen(state, &it, "pending", "The earlier approval did not reach the source (the reconciler asked it). Nothing was written; approve it again.").await;
                }
                settled_receipt(state, &it, "aborted", json!("the source did not commit it; the changeset stays as it was"));
            }
            CommitStatus::Unknown => {
                tracing::error!(workbook = %it.workbook, changeset = %it.changeset, attempt = %it.attempt, "the source no longer knows whether write-back transaction {:?} committed; reading the table again", it.txid);
                let (s2, a, w, l) = (state.clone(), it.attempt.clone(), it.workbook.clone(), it.link.clone());
                let _ = tokio::task::spawn_blocking(move || {
                    settle_row(&s2, &a, "unknown", None, Some("the source no longer knows whether it committed; the table is read again from the source"));
                    reconcile_link(&s2, &w, &l);
                })
                .await;
                if it.kind == "apply" {
                    reopen(state, &it, "failed", "The source no longer knows whether this change committed, and its marker row is gone. The table is read again from the source; check the source by hand and propose the change again if it is missing.").await;
                }
                settled_receipt(state, &it, "unknown", json!("the source no longer knows; the table is read again from the source"));
            }
            CommitStatus::Committed => {
                // Record it in the workbook now, exactly once: apply and revert find the
                // committed attempt and do not write the source again. A changeset the workbook
                // already records is done: its `_rf_changesets` row is the marker.
                let (s2, w, c, a, kind) = (state.clone(), it.workbook.clone(), it.changeset.clone(), it.actor.clone(), it.kind.clone());
                let rt = tokio::runtime::Handle::current();
                let finished = super::changesets::on_workbook(state, &it.workbook, Class::Bulk, move |wb| -> Result<Value> {
                    let cs = wb.changeset(&c)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
                    match (kind.as_str(), cs.state.as_str()) {
                        ("apply", "pending") | ("apply", "unknown") => {
                            wb.set_changeset_state(&c, &["unknown"], "pending", None, None)?;
                            Ok(match apply(&s2, &rt, &w, wb, &c, &a)? {
                                Ok((_, k, v)) => json!({ "recorded": true, "revision": k.revision, "source": v }),
                                Err(reason) => json!({ "recorded": false, "reason": reason }),
                            })
                        }
                        ("apply", "applied") | ("revert", "reverted") | ("revert", "partly_reverted") => Ok(json!({ "recorded": true, "already": true })),
                        ("revert", "applied") => Ok(match revert(&s2, &rt, &w, wb, &c, &a)? {
                            Some((_, v)) => json!({ "recorded": true, "source": v }),
                            None => json!({ "recorded": false, "reason": "no write-back to revert" }),
                        }),
                        (_, state) => Ok(json!({ "recorded": false, "reason": format!("the changeset is {state}") })),
                    }
                })
                .await;
                let recorded = finished.as_ref().ok().is_some_and(|v| v["recorded"] == true);
                if recorded && it.kind == "apply" {
                    let (s2, i) = (state.clone(), it.changeset.clone());
                    let _ = tokio::task::spawn_blocking(move || s2.auth.store.resettle_proposal(&i, "applied", "reconciler", Some(&json!({ "recovered": true })))).await;
                }
                if recorded {
                    let (s2, a) = (state.clone(), it.attempt.clone());
                    let _ = tokio::task::spawn_blocking(move || settle_if_open(&s2, &a, "committed", "committed at the source; recorded in the workbook by the reconciler")).await;
                } else {
                    let (s2, a, w, l, why) = (state.clone(), it.attempt.clone(), it.workbook.clone(), it.link.clone(), match &finished {
                        Ok(v) => v["reason"].as_str().unwrap_or("").to_string(),
                        Err(e) => format!("{e:#}"),
                    });
                    tracing::error!(workbook = %it.workbook, changeset = %it.changeset, "write-back committed at the source before a crash and could not be recorded in the workbook ({why}); reading the table again");
                    let _ = tokio::task::spawn_blocking(move || {
                        settle_row(&s2, &a, "unreconciled", None, Some(&format!("committed at the source; the workbook could not record it ({why}); the table is read again")));
                        reconcile_link(&s2, &w, &l);
                    })
                    .await;
                }
                if let Ok(h) = state.get(&it.workbook) {
                    let _ = h.events.send(crate::ws::Event::Resync { revision: None });
                }
                settled_receipt(state, &it, if recorded { "committed_recorded" } else { "committed_unreconciled" }, finished.unwrap_or_else(|e| json!({ "error": format!("{e:#}") })));
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intent(space: &str, attempt: &str) -> OpenIntent {
        let s = |x: &str| x.to_string();
        OpenIntent { attempt: s(attempt), workbook: s("w"), changeset: s("c"), kind: s("apply"), link: s("l"), connection: s("x"), space: s(space), actor: s("a"), txid: None, table: s("t") }
    }

    #[test]
    fn intents_that_cannot_be_settled_do_not_keep_others_waiting() {
        let settling = std::sync::Arc::new(Settling::default());
        // Thirty old ones of one space, then a newer one of the same space and one of another.
        let open = || (0..30).map(|i| intent("s1", &format!("old{i}"))).chain([intent("s1", "new"), intent("s2", "other")]).collect::<Vec<_>>();
        let names = |p: &[(Busy, Vec<OpenIntent>)], space: &str| p.iter().filter(|(b, _)| b.1 == space).flat_map(|(_, v)| v.iter().map(|i| i.attempt.clone())).collect::<Vec<_>>();
        let first = settling.pick(open(), 0);
        assert_eq!(names(&first, "s2"), ["other"], "each space has its own place");
        assert_eq!(names(&first, "s1").len(), PER_SPACE);
        // While a source keeps the pass over s1 waiting, s2 goes on.
        let (slow, rest): (Vec<_>, Vec<_>) = first.into_iter().partition(|(b, _)| b.1 == "s1");
        drop(rest);
        let second = settling.pick(open(), 0);
        assert!(names(&second, "s1").is_empty() && names(&second, "s2").len() == 1);
        drop((slow, second));
        // Each one that fails steps back, so the newest is reached.
        let mut seen = Vec::new();
        for _ in 0..7 {
            let picked = names(&settling.pick(open(), 0), "s1");
            picked.iter().for_each(|a| settling.wait(a, 0));
            seen.extend(picked);
        }
        assert!(seen.contains(&"new".to_string()), "{seen:?}");
        // They come back, later each time, and are forgotten once settled.
        assert_eq!(names(&settling.pick(open(), ASK_AGAIN_MS), "s1")[0], "old0");
        settling.wait("old0", ASK_AGAIN_MS);
        assert_eq!(names(&settling.pick(open(), 2 * ASK_AGAIN_MS), "s1")[0], "old1");
        settling.pick(vec![], 0);
        assert!(settling.waiting.lock().unwrap().is_empty());
    }

    #[test]
    fn rows_kept_in_a_file_by_an_earlier_version_still_read() {
        use alephgrid_core::sources::{RowChange, RowKind};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cs.json");
        let rows = WritebackRows {
            table: "orders".into(),
            columns: vec!["id".into(), "note".into()],
            key: vec![0],
            rows: vec![RowChange { kind: RowKind::Update, before: vec![Some("1".into()), None], after: vec![Some("1".into()), Some("x".into())] }],
        };
        std::fs::write(&path, rows.to_json().to_string()).unwrap();
        assert_eq!(load_legacy_images(&path), Some(rows));
        assert_eq!(load_legacy_images(&dir.path().join("none.json")), None);
    }

    #[test]
    fn an_operation_names_the_tables_it_reads() {
        assert!(names_table("UPDATE orders SET x = (SELECT max(y) FROM Customers)", "customers"));
        assert!(names_table("select * from \"Order Lines\"", "Order Lines"));
        assert!(!names_table("UPDATE orders_archive SET x = 1", "orders"));
    }

    #[test]
    fn a_revert_has_a_marker_of_its_own() {
        assert_eq!(marker_key("abc", "apply"), "abc");
        assert_eq!(marker_key("abc", "revert"), "abc:revert");
    }
}
