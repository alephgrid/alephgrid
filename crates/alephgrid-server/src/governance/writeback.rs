//! The ledger side of governed write-back (docs/GOVERNED_SCALE_PLAN.md E2): intents, apply,
//! compensating revert and the reconciler.
//!
//! The control database, a workbook file and a source cannot commit together, and most targets
//! have no prepare phase, so there is no two-phase commit. Every write follows one order
//! instead (an outbox):
//!
//! 1. **Intent.** A row in `source_writebacks` (status `intent`: attempt id, changeset, kind,
//!    who, the reviewed rows' digest) commits in the control database before the source is
//!    touched.
//! 2. **Source transaction.** Its idempotency marker (when the owner made `alephgrid.applied`),
//!    row locks in key order, the conditional writes, and, before `COMMIT`, its transaction id
//!    recorded on the intent ([`Intent::record`]). Then `COMMIT`.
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

use anyhow::{bail, Context, Result};
use duckdb::{params, OptionalExt};
use serde_json::{json, Value};

use alephgrid_core::sources::{RowChange, RowKind, SourceCommitted, SourceMoved, WritebackRows};
use alephgrid_core::{Changeset, Committed, SourceLink, Workbook};

use super::lake::{self, LakeConfig};
use super::postgres::PostgresTarget;
use super::sources::{self, Writeback, WRITEBACK_MAX_ROWS};
use super::targets::{inverse, rows_digest, target_images, ChangeTarget, CommitStatus, InDoubt, Intent};
use crate::sched::Class;
use crate::state::Shared;

/// Open intents older than this are settled by the reconciler (longer than any source
/// statement may run).
pub const SETTLE_AFTER_MS: u64 = 10 * 60 * 1000;

type Applied = std::result::Result<(Changeset, Committed, Option<Value>), String>;

// ------------------------------------------------------------------ intents (control database)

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

/// Where the rows an applied write left at the source are kept, for a revert: in the
/// workbook's own directory, so they go wherever it goes and are never served.
fn images_file(state: &Shared, workbook: &str, changeset: &str) -> std::path::PathBuf {
    state.workbook_dir(workbook).join("writebacks").join(format!("{changeset}.json"))
}

fn save_images(path: &std::path::Path, rows: &WritebackRows) {
    let doc = json!({
        "table": rows.table, "columns": rows.columns, "key": rows.key,
        "rows": rows.rows.iter().map(|r| json!({ "kind": r.kind, "before": r.before, "after": r.after })).collect::<Vec<_>>(),
    });
    let written = (|| -> Result<()> {
        std::fs::create_dir_all(path.parent().context("no directory")?)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&doc)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(e) = written {
        tracing::warn!("keeping the rows of a write-back at {} (needed to revert it): {e:#}", path.display());
    }
}

fn load_images(path: &std::path::Path) -> Option<WritebackRows> {
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let image = |x: &Value| -> Vec<Option<String>> { x.as_array().map(|a| a.iter().map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default() };
    let rows = v["rows"]
        .as_array()?
        .iter()
        .map(|r| {
            let kind: RowKind = serde_json::from_value(r["kind"].clone()).ok()?;
            Some(RowChange { kind, before: image(&r["before"]), after: image(&r["after"]) })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(WritebackRows {
        table: v["table"].as_str().unwrap_or("").to_string(),
        columns: v["columns"].as_array()?.iter().filter_map(|c| c.as_str().map(str::to_string)).collect(),
        key: v["key"].as_array()?.iter().filter_map(|k| k.as_u64().map(|k| k as usize)).collect(),
        rows,
    })
}

// ------------------------------------------------------------------ apply and revert

/// The marker key of a write: the changeset for its apply, `<changeset>:revert` for its revert.
fn marker_key(changeset: &str, kind: &str) -> String {
    if kind == "revert" { format!("{changeset}:revert") } else { changeset.to_string() }
}

/// Whether the source already holds this write (an attempt that committed before a crash):
/// its marker, or an open attempt whose transaction committed.
async fn already(state: &Shared, target: &mut PostgresTarget, workbook: &str, changeset: &str, kind: &str, current: &str) -> Result<Option<Value>> {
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

/// The write target of a link, with the write credential (opened here, for this write only).
fn write_target(state: &Shared, wb: &Workbook, w: &Writeback) -> Result<PostgresTarget> {
    let user = match &w.connection.config {
        LakeConfig::Postgres { write_user: Some(u), .. } => u.clone(),
        _ => bail!(crate::auth::conflict("the connection has no write user")),
    };
    let secret = lake::write_secret(&state.auth.store, &w.connection.id)?.ok_or_else(|| crate::auth::conflict("the connection has no write credential"))?;
    let cols = wb.columns(&w.link.table)?;
    let local_types: Vec<String> = w.link.columns.iter().map(|c| cols.iter().find(|x| x.name == c.name).map(|x| x.sql_type.clone()).unwrap_or_else(|| "VARCHAR".into())).collect();
    Ok(PostgresTarget::new(w.connection.config.clone(), user, secret.secret.clone(), w.link.clone(), local_types, false))
}

/// The loud record of a source that committed while the workbook did not.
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
    let mut target = write_target(state, wb, &w)?;
    let spec = w.link.writeback_spec(WRITEBACK_MAX_ROWS);
    // The digest of the rows the proposal's preview collected: what the person reviewed.
    let reviewed: Option<String> =
        state.auth.store.proposal(id).ok().flatten().filter(|p| p.workbook == workbook).and_then(|p| p.payload["source_digest"].as_str().filter(|d| !d.is_empty()).map(str::to_string));
    // The intent, before the source is touched.
    let attempt = crate::auth::random_id();
    begin(state, &attempt, workbook, id, "apply", &w, actor, reviewed.as_deref())?;
    let (st, att, wbid, csid, table, handle, images) = (state.clone(), attempt.clone(), workbook.to_string(), id.to_string(), w.link.qualified(), rt.clone(), images_file(state, workbook, id));
    let commit = Box::new(move |rows: &WritebackRows| -> Result<Value> {
        handle.block_on(async {
            // Exactly once: the source may hold this change already.
            if let Some(v) = already(&st, &mut target, &wbid, &csid, "apply", &att).await? {
                return Ok(v);
            }
            let mut rec = |x: &str| record_txid(&st, &att, x);
            let mut intent = Intent { workbook: &wbid, changeset: &csid, attempt: &att, record: &mut rec };
            let done = target.apply(rows, reviewed.as_deref(), &mut intent).await?;
            save_images(&images, &target_images(rows, &done));
            Ok(done.to_value(&table))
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
            } else if e.chain().any(|c| c.downcast_ref::<InDoubt>().is_some()) {
                tracing::warn!(workbook, changeset = id, attempt = %attempt, "write-back in doubt: {e:#}; the reconciler settles it");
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
    let rows = load_images(&images_file(state, workbook, id)).ok_or_else(|| {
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
    let mut target = write_target(state, wb, &w)?;
    let attempt = crate::auth::random_id();
    begin(state, &attempt, workbook, id, "revert", &w, actor, Some(&rows_digest(&inverse(&rows))))?;
    let (st, att, wbid, csid, table, handle) = (state.clone(), attempt.clone(), workbook.to_string(), id.to_string(), w.link.qualified(), rt.clone());
    let commit = Box::new(move || -> Result<Value> {
        handle.block_on(async {
            if let Some(v) = already(&st, &mut target, &wbid, &csid, "revert", &att).await? {
                return Ok(v);
            }
            let key = marker_key(&csid, "revert");
            let mut rec = |x: &str| record_txid(&st, &att, x);
            let mut intent = Intent { workbook: &wbid, changeset: &key, attempt: &att, record: &mut rec };
            Ok(target.revert(&rows, &mut intent).await?.to_value(&table))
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
            if e.chain().any(|c| c.downcast_ref::<InDoubt>().is_some()) {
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
    let mut v = json!({ "source": source, "table": link.table, "writes": ctl.writeback, "link": link.id });
    let txid = |r: &Value| r["transaction"].as_str().unwrap_or("?").to_string();
    v["note"] = json!(match (cs.state.as_str(), ctl.writeback, &written, &reverted) {
        (_, _, Some(w), Some(r)) => format!("Written to {source} in source transaction {}, then taken back there in transaction {}.", txid(w), txid(r)),
        (_, _, Some(w), None) if w["status"] == "applied" => format!("Written to {source} in source transaction {}.", txid(w)),
        (_, _, Some(w), None) => format!("Written to {source} in source transaction {}, but the workbook could not record it; the next refresh brings it in.", txid(w)),
        ("pending", true, _, _) => format!("This writes to {source} on approval."),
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
}

fn stale_intents(state: &Shared, before: u64) -> Result<Vec<OpenIntent>> {
    state.auth.store.txn(|c| {
        let mut s = c.prepare(
            "SELECT attempt, workbook, changeset, kind, link_id, connection_id, space_id, actor, source_txid FROM source_writebacks
             WHERE status = 'intent' AND started_at < ? ORDER BY started_at LIMIT 20",
        )?;
        let r = s.query_map(params![before as i64], |r| {
            Ok(OpenIntent { attempt: r.get(0)?, workbook: r.get(1)?, changeset: r.get(2)?, kind: r.get(3)?, link: r.get(4)?, connection: r.get(5)?, space: r.get(6)?, actor: r.get(7)?, txid: r.get(8)? })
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
    }
}

/// Did the open intent's write commit at the source? Asked with the read credential.
async fn ask(state: &Shared, it: &OpenIntent) -> Result<CommitStatus> {
    let (s, sp, c) = (state.clone(), it.space.clone(), it.connection.clone());
    let (conn, secret) = tokio::task::spawn_blocking(move || -> Result<_> {
        let conn = sources::connection_of(&s, &sp, &c)?;
        let secret = lake::secret(&s.auth.store, &conn.id)?;
        Ok((conn, secret))
    })
    .await??;
    let user = match &conn.config {
        LakeConfig::Postgres { user, .. } => user.clone(),
        _ => bail!("not a Postgres connection"),
    };
    let mut t = PostgresTarget::new(conn.config.clone(), user, secret.and_then(|s| s.secret), bare_link(it), vec![], true);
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
    state.auth.receipt(
        "decision",
        Some(&it.space),
        Some(&it.workbook),
        "reconciler",
        json!({ "action": "writeback_settled", "attempt": it.attempt, "changeset": it.changeset, "kind": it.kind, "outcome": outcome,
                "transaction": it.txid, "detail": detail, "recovered": true }),
    );
}

/// Settle open write-back intents older than [`SETTLE_AFTER_MS`] (run with the refresh
/// schedule, so also soon after a start).
pub async fn settle(state: &Shared) {
    let st = state.clone();
    let open = match tokio::task::spawn_blocking(move || stale_intents(&st, crate::auth::now_ms().saturating_sub(SETTLE_AFTER_MS))).await {
        Ok(Ok(v)) => v,
        _ => return,
    };
    for it in open {
        let status = match ask(state, &it).await {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!("cannot settle write-back attempt {} yet: {e:#}", it.attempt);
                continue;
            }
        };
        match status {
            CommitStatus::InProgress => {}
            CommitStatus::Aborted => {
                let s2 = state.clone();
                let a = it.attempt.clone();
                let _ = tokio::task::spawn_blocking(move || settle_row(&s2, &a, "aborted", None, Some("settled by the reconciler: the source did not commit it"))).await;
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
                settled_receipt(state, &it, "unknown", json!("the source no longer knows; the table is read again from the source"));
            }
            CommitStatus::Committed => {
                // Record it in the workbook now, exactly once: apply and revert find the
                // committed attempt and do not write the source again.
                let (s2, w, c, a, kind) = (state.clone(), it.workbook.clone(), it.changeset.clone(), it.actor.clone(), it.kind.clone());
                let rt = tokio::runtime::Handle::current();
                let finished = super::changesets::on_workbook(state, &it.workbook, Class::Bulk, move |wb| -> Result<Value> {
                    let cs = wb.changeset(&c)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
                    match (kind.as_str(), cs.state.as_str()) {
                        ("apply", "pending") => Ok(match apply(&s2, &rt, &w, wb, &c, &a)? {
                            Ok((_, k, v)) => json!({ "recorded": true, "revision": k.revision, "source": v }),
                            Err(reason) => json!({ "recorded": false, "reason": reason }),
                        }),
                        ("revert", "applied") => Ok(match revert(&s2, &rt, &w, wb, &c, &a)? {
                            Some((_, v)) => json!({ "recorded": true, "source": v }),
                            None => json!({ "recorded": false, "reason": "no write-back to revert" }),
                        }),
                        (_, state) => Ok(json!({ "recorded": false, "reason": format!("the changeset is {state}") })),
                    }
                })
                .await;
                let recorded = finished.as_ref().ok().is_some_and(|v| v["recorded"] == true);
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_rows_read_back_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w").join("cs.json");
        let rows = WritebackRows {
            table: "orders".into(),
            columns: vec!["id".into(), "note".into()],
            key: vec![0],
            rows: vec![
                RowChange { kind: RowKind::Update, before: vec![Some("1".into()), None], after: vec![Some("1".into()), Some("tab\there".into())] },
                RowChange { kind: RowKind::Delete, before: vec![Some("2".into()), Some("x".into())], after: vec![] },
            ],
        };
        save_images(&path, &rows);
        assert_eq!(load_images(&path), Some(rows));
    }

    #[test]
    fn a_revert_has_a_marker_of_its_own() {
        assert_eq!(marker_key("abc", "apply"), "abc");
        assert_eq!(marker_key("abc", "revert"), "abc:revert");
    }
}
