//! Apply intents for the local path and their reconciler (docs/GOVERNED_SCALE_PLAN.md, track E,
//! "the workbook itself"; build list items 4 and 5).
//!
//! The control database (approvals, the inbox index, receipts) and a workbook file cannot commit
//! together: a DuckDB transaction writes one database. The changeset's own state commits with
//! the data in the workbook (`_rf_changesets`), so the workbook says by itself whether a change
//! landed; what a crash, a lost request or a panic between the two commits can lose is the
//! control side: the inbox entry's state and the receipt. So every apply and revert follows the
//! same order as a write-back (an outbox):
//!
//! 1. **Intent.** A row in `changeset_intents` (status `intent`: attempt, changeset, kind,
//!    who, the effect digest, the node and process) commits before the workbook job runs.
//!    A second apply or revert of the same changeset is refused while one is open.
//! 2. **Workbook transaction.** The change and its `_rf_changesets` row commit together: the
//!    workbook row is the marker.
//! 3. **Control side, then settle.** The inbox index and the receipt are written; the intent is
//!    settled with the outcome and the receipt's number.
//!
//! An apply whose outcome is ambiguous (the connection to a source was lost while it committed,
//! or the job ended in a panic) is marked `unknown`: it is never sent again automatically, the
//! review page and the inbox say "outcome unknown", and approving or reverting waits. The
//! reconciler ([`reconcile`], at start and every 30 seconds) settles every intent that is no
//! longer running: it reads the changeset in the workbook and writes what the control side
//! misses, flagged `recovered`: the inbox state and a receipt, never a second apply. An intent
//! whose source write is still open is left to the write-back reconciler (`writeback.rs`).

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use anyhow::{bail, Result};
use duckdb::params;
use serde_json::{json, Value};

use crate::sched::Class;
use crate::state::Shared;

/// How long after its job ended an intent of this process may stay open before the reconciler
/// settles it (the control side runs right after the job).
const GRACE_MS: u64 = 5_000;
/// Extra time an intent of another node gets beyond the job time limit before it is settled
/// here (that node may still be running it).
const OTHER_NODE_MS: u64 = 5 * 60 * 1000;

fn running() -> &'static Mutex<HashSet<String>> {
    static R: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Held by the workbook job of an attempt: while it lives, the attempt is running here. Move it
/// into the job's closure; it goes when the job ends (or never starts), even if the request that
/// started it was dropped.
pub struct Running(String);

impl Drop for Running {
    fn drop(&mut self) {
        running().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// This node's name (its cluster address, or `local`).
fn node(state: &Shared) -> String {
    state.config.cluster.as_ref().map(|c| c.node.clone()).unwrap_or_else(|| "local".into())
}

/// Record the intent to apply or revert (`kind`) a changeset, before its workbook job runs.
/// Refused while another apply or revert of it is running or its outcome is unknown, here or at
/// its source. Returns the attempt and the guard to move into the job.
pub fn begin(state: &Shared, workbook: &str, changeset: &str, kind: &str, space: Option<&str>, actor: &str, digest: Option<&str>) -> Result<(String, Running)> {
    let attempt = crate::auth::random_id();
    let (node, process) = (node(state), state.started_at_ms as i64);
    state.auth.store.txn(|c| {
        let open: i64 = c.query_row(
            "SELECT (SELECT count(*) FROM changeset_intents WHERE workbook = ? AND changeset = ? AND status IN ('intent', 'unknown'))
                  + (SELECT count(*) FROM source_writebacks WHERE workbook = ? AND changeset = ? AND status = 'intent')",
            params![workbook, changeset, workbook, changeset],
            |r| r.get(0),
        )?;
        if open > 0 {
            bail!(crate::auth::conflict(
                "An approval or revert of this change is still running, or its outcome is not known yet. It is never sent again automatically; the reconciler settles it within minutes, then you can act again."
            ));
        }
        c.execute(
            "INSERT INTO changeset_intents (attempt, workbook, changeset, kind, space_id, actor, digest, node, process, started_at, status) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'intent')",
            params![attempt, workbook, changeset, kind, space, actor, digest, node, process, crate::auth::now_ms() as i64],
        )?;
        Ok(())
    })?;
    running().lock().unwrap_or_else(|e| e.into_inner()).insert(attempt.clone());
    Ok((attempt.clone(), Running(attempt)))
}

/// Settle an attempt with the outcome the workbook recorded (`applied`, `stale`, `reverted`,
/// `not_applied`, `recovered`, …) and the receipt that records it.
pub fn settle(state: &Shared, attempt: &str, status: &str, detail: Option<&str>, receipt: Option<u64>) {
    let r = state.auth.store.txn(|c| {
        c.execute(
            "UPDATE changeset_intents SET status = ?, detail = coalesce(?, detail), receipt_seq = coalesce(?, receipt_seq), settled_at = ? WHERE attempt = ? AND status IN ('intent', 'unknown')",
            params![status, detail, receipt.map(|s| s as i64), crate::auth::now_ms() as i64, attempt],
        )?;
        Ok(())
    });
    if let Err(e) = r {
        tracing::error!("settling apply attempt {attempt} as {status}: {e:#}");
    }
}

/// Mark an attempt's outcome unknown (an ambiguous error): never sent again automatically; the
/// reconciler settles it.
pub fn mark_unknown(state: &Shared, attempt: &str, detail: &str) {
    let _ = state.auth.store.txn(|c| {
        c.execute("UPDATE changeset_intents SET status = 'unknown', detail = ? WHERE attempt = ? AND status = 'intent'", params![detail, attempt])?;
        Ok(())
    });
}

/// Whether an error leaves the outcome of an apply ambiguous: the connection to a source was
/// lost while it committed, or the job ended without saying how (a panic). Every other error
/// of an apply means nothing was committed (the workbook's transaction was rolled back).
pub fn ambiguous(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<super::targets::InDoubt>().is_some()) || format!("{e}").starts_with("internal error")
}

/// What an attempt whose job failed with `e` settles as: `unknown` when the outcome is
/// ambiguous, `failed` when the source took it and the workbook did not, else `not_applied`.
pub fn error_status(e: &anyhow::Error) -> &'static str {
    if ambiguous(e) {
        "unknown"
    } else if e.chain().any(|c| c.downcast_ref::<alephgrid_core::sources::SourceCommitted>().is_some()) {
        "failed"
    } else {
        "not_applied"
    }
}

/// Settle `attempt` after its job failed (see [`error_status`]; call it from an async context
/// with a blocking task).
pub async fn settle_error(state: &Shared, attempt: &str, e: &anyhow::Error) {
    let (s, a, status, why) = (state.clone(), attempt.to_string(), error_status(e), crate::http::sentence(&format!("{e:#}")));
    let _ = tokio::task::spawn_blocking(move || {
        if status == "unknown" {
            mark_unknown(&s, &a, &why);
        } else {
            settle(&s, &a, status, Some(&why), None);
        }
    })
    .await;
}

/// An apply or revert of this changeset that is running or whose outcome is unknown, here or at
/// its source, as the review page and the inbox show it; `None` when there is none.
pub fn open_for(state: &Shared, workbook: &str, changeset: &str) -> Result<Option<Value>> {
    state.auth.store.txn(|c| {
        let local: Option<(String, String, String, i64, Option<String>)> = c
            .query_row(
                "SELECT kind, status, actor, started_at, detail FROM changeset_intents WHERE workbook = ? AND changeset = ? AND status IN ('intent', 'unknown') ORDER BY started_at DESC LIMIT 1",
                params![workbook, changeset],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .ok();
        let source: Option<(String, String, i64, Option<String>, String)> = c
            .query_row(
                "SELECT kind, actor, started_at, source_txid, source_table FROM source_writebacks WHERE workbook = ? AND changeset = ? AND status = 'intent' ORDER BY started_at DESC LIMIT 1",
                params![workbook, changeset],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .ok();
        Ok(match (local, source) {
            (None, None) => None,
            (l, s) => {
                let unknown = l.as_ref().is_some_and(|x| x.1 == "unknown") || s.as_ref().is_some_and(|x| x.3.is_some());
                let (kind, by, since) = match (&l, &s) {
                    (Some(x), _) => (x.0.clone(), x.2.clone(), x.3),
                    (None, Some(x)) => (x.0.clone(), x.1.clone(), x.2),
                    _ => unreachable!(),
                };
                Some(json!({
                    "kind": kind, "status": if unknown { "unknown" } else { "running" }, "by": by, "since": since,
                    "detail": l.and_then(|x| x.4), "source": s.as_ref().map(|x| x.4.clone()), "transaction": s.and_then(|x| x.3),
                }))
            }
        })
    })
}

/// `(workbook, changeset)` of every apply or revert that is running or whose outcome is
/// unknown, for the inbox.
pub fn open_keys(state: &Shared) -> Result<HashSet<(String, String)>> {
    state.auth.store.txn(|c| {
        let mut s = c.prepare(
            "SELECT workbook, changeset FROM changeset_intents WHERE status IN ('intent', 'unknown')
             UNION SELECT workbook, changeset FROM source_writebacks WHERE status = 'intent'",
        )?;
        let r = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(r.collect::<duckdb::Result<HashSet<_>>>()?)
    })
}

// ------------------------------------------------------------------ the reconciler

struct Open {
    attempt: String,
    workbook: String,
    changeset: String,
    kind: String,
    space: Option<String>,
    actor: String,
    node: String,
    process: u64,
    started_at: u64,
    status: String,
}

fn open_intents(state: &Shared) -> Result<Vec<Open>> {
    state.auth.store.txn(|c| {
        let mut s = c.prepare(
            "SELECT attempt, workbook, changeset, kind, space_id, actor, node, process, started_at, status FROM changeset_intents
             WHERE status IN ('intent', 'unknown') ORDER BY started_at LIMIT 50",
        )?;
        let r = s.query_map([], |r| {
            Ok(Open {
                attempt: r.get(0)?,
                workbook: r.get(1)?,
                changeset: r.get(2)?,
                kind: r.get(3)?,
                space: r.get(4)?,
                actor: r.get(5)?,
                node: r.get(6)?,
                process: r.get::<_, i64>(7)?.max(0) as u64,
                started_at: r.get::<_, i64>(8)?.max(0) as u64,
                status: r.get(9)?,
            })
        })?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Whether the reconciler may settle `it` now: its job is not running on this process, and
/// another node's intent waited past that node's job time limit.
fn settleable(state: &Shared, it: &Open, now: u64) -> bool {
    let age = now.saturating_sub(it.started_at);
    if it.node == node(state) && it.process == state.started_at_ms {
        return !running().lock().unwrap_or_else(|e| e.into_inner()).contains(&it.attempt) && age > GRACE_MS;
    }
    if it.node == node(state) {
        // An earlier run of this server: its jobs are gone.
        return true;
    }
    age > state.config.job_timeout.as_millis() as u64 + OTHER_NODE_MS
}

fn source_open(state: &Shared, workbook: &str, changeset: &str) -> bool {
    state
        .auth
        .store
        .txn(|c| Ok(c.query_row("SELECT count(*) FROM source_writebacks WHERE workbook = ? AND changeset = ? AND status = 'intent'", params![workbook, changeset], |r| r.get::<_, i64>(0))?))
        .map(|n| n > 0)
        .unwrap_or(true)
}

/// What the workbook says about a changeset: the changeset and the record of its write to a
/// source, if it was written back.
type WorkbookSide = (alephgrid_core::Changeset, Option<Value>);

/// The receipt the control side misses for a changeset the workbook settled, written by the
/// reconciler and flagged `recovered`. Returns its number.
fn recovered_receipt(state: &Shared, it: &Open, cs: &alephgrid_core::Changeset, source: Option<&Value>) -> Option<u64> {
    let (kind, also) = match cs.state.as_str() {
        "applied" => ("change", None),
        s => ("decision", Some(format!("\"state\":{}", serde_json::to_string(s).ok()?))),
    };
    if let Ok(Some((seq, _, _))) = super::ledger::changeset_receipt(&state.auth.store, &it.workbook, &cs.id, kind, also.as_deref()) {
        return Some(seq);
    }
    let body = json!({
        "changeset": cs.id, "state": cs.state, "proposer": cs.proposer, "decided_by": cs.decided_by, "requested_by": it.actor, "attempt": it.attempt,
        "base_revision": cs.effect.base_revision, "applied_revision": cs.applied_revision, "digest": cs.effect.digest,
        "tables": alephgrid_core::changeset::effect_summary(&cs.effect), "op": cs.op, "reason": cs.reason,
        "source": source, "source_evidence": source.map(|s| s["source_evidence"].clone()),
        "recovered": true,
        "replay": "written by the reconciler from the workbook's own record (_rf_changesets), after the control side of this decision was lost",
    });
    state.auth.receipt(kind, it.space.as_deref(), Some(&it.workbook), "reconciler", body).map(|r| r.seq)
}

/// Settle one open intent from what its workbook says.
async fn settle_one(state: &Shared, it: &Open) -> Result<()> {
    let (c, kind) = (it.changeset.clone(), it.kind.clone());
    let side: WorkbookSide = super::changesets::on_workbook(state, &it.workbook, Class::Interactive, move |wb| {
        let cs = wb.changeset(&c)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
        let source = wb.writeback_kept(&c, if kind == "revert" { "revert" } else { "apply" })?.map(|k| k.0);
        Ok((cs, source))
    })
    .await?;
    let (cs, source) = side;
    // What the workbook recorded for this attempt, and whether the control side needs it.
    let landed = match (it.kind.as_str(), cs.state.as_str()) {
        ("apply", "applied") | ("apply", "stale") | ("apply", "failed") => true,
        ("revert", "reverted") | ("revert", "partly_reverted") => true,
        // A source write still open, or left in doubt: the write-back reconciler settles the
        // workbook first.
        (_, "unknown") => return Ok(()),
        _ => false,
    };
    if !landed {
        let (s, a) = (state.clone(), it.attempt.clone());
        tokio::task::spawn_blocking(move || settle(&s, &a, "not_applied", Some("the workbook did not record it; nothing was changed"), None)).await?;
        tracing::info!(workbook = %it.workbook, changeset = %it.changeset, attempt = %it.attempt, "settled an open {} intent: nothing was changed", it.kind);
        return Ok(());
    }
    let (s, i, st, by, reason) = (state.clone(), cs.id.clone(), cs.state.clone(), cs.decided_by.clone().unwrap_or_else(|| it.actor.clone()), cs.reason.clone());
    let reindexed = tokio::task::spawn_blocking(move || s.auth.store.resettle_proposal(&i, &st, &by, Some(&json!({ "reason": reason, "recovered": true })))).await??;
    let (s, it2, cs2, src) = (state.clone(), clone_open(it), cs.clone(), source.clone());
    let receipt = tokio::task::spawn_blocking(move || recovered_receipt(&s, &it2, &cs2, src.as_ref())).await?;
    if let (Some(space), true) = (&it.space, reindexed) {
        match cs.state.as_str() {
            "applied" => super::trust::label_changeset(state, space, &it.workbook, &cs, "approved"),
            "reverted" | "partly_reverted" => super::trust::label_changeset(state, space, &it.workbook, &cs, "reverted"),
            _ => {}
        }
    }
    let (s, a, st) = (state.clone(), it.attempt.clone(), cs.state.clone());
    tokio::task::spawn_blocking(move || settle(&s, &a, "recovered", Some(&format!("the workbook recorded it as {st}; the reconciler wrote what the control side missed")), receipt)).await?;
    super::changesets::notify(state, &it.workbook, &cs.id, &cs.state);
    tracing::warn!(workbook = %it.workbook, changeset = %it.changeset, attempt = %it.attempt, "recovered the control side of an {} the workbook recorded as {}", it.kind, cs.state);
    Ok(())
}

fn clone_open(it: &Open) -> Open {
    Open {
        attempt: it.attempt.clone(),
        workbook: it.workbook.clone(),
        changeset: it.changeset.clone(),
        kind: it.kind.clone(),
        space: it.space.clone(),
        actor: it.actor.clone(),
        node: it.node.clone(),
        process: it.process,
        started_at: it.started_at,
        status: it.status.clone(),
    }
}

/// One pass: settle every open intent that is no longer running (see the module docs).
pub async fn reconcile(state: &Shared) {
    let s = state.clone();
    let open = match tokio::task::spawn_blocking(move || open_intents(&s)).await {
        Ok(Ok(v)) => v,
        _ => return,
    };
    let now = crate::auth::now_ms();
    for it in open {
        if !settleable(state, &it, now) {
            continue;
        }
        let (s, w, c) = (state.clone(), it.workbook.clone(), it.changeset.clone());
        if tokio::task::spawn_blocking(move || source_open(&s, &w, &c)).await.unwrap_or(true) {
            // The write-back reconciler asks the source first; meanwhile the outcome is unknown.
            if it.status == "intent" {
                let (s, a) = (state.clone(), it.attempt.clone());
                let _ = tokio::task::spawn_blocking(move || mark_unknown(&s, &a, "the write to the source is not settled yet")).await;
            }
            continue;
        }
        if let Err(e) = settle_one(state, &it).await {
            if e.chain().any(|c| c.downcast_ref::<crate::runtime::RuntimeFailure>().is_some_and(|f| f.kind == crate::runtime::FailureKind::OwnedElsewhere)) {
                continue;
            }
            tracing::debug!("cannot settle apply attempt {} yet: {e:#}", it.attempt);
        }
    }
}

/// Run the reconciler at start and every 30 seconds until shutdown.
pub fn start(state: &Shared) -> tokio::task::JoinHandle<()> {
    let s = state.clone();
    tokio::spawn(async move {
        loop {
            reconcile(&s).await;
            for _ in 0..6 {
                if s.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attempt_runs_while_its_guard_lives() {
        running().lock().unwrap().insert("t-attempt".into());
        let g = Running("t-attempt".into());
        assert!(running().lock().unwrap().contains("t-attempt"));
        drop(g);
        assert!(!running().lock().unwrap().contains("t-attempt"));
    }

    #[test]
    fn only_a_lost_commit_or_a_panic_leaves_the_outcome_unknown() {
        let lost = anyhow::Error::new(alephgrid_core::sources::SourceUnavailable("lost".into())).context(super::super::targets::InDoubt("42".into()));
        assert!(ambiguous(&lost));
        assert!(ambiguous(&anyhow::anyhow!("internal error: task panicked")));
        assert!(!ambiguous(&anyhow::Error::new(alephgrid_core::sources::SourceUnavailable("connection refused".into()))));
        assert!(!ambiguous(&anyhow::anyhow!("this changeset is applied; only a pending one can be applied")));
    }
}
