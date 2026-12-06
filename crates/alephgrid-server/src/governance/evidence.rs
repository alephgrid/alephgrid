//! Evidence packs for auditors (docs/SECURITY.md, "Evidence packs"; plan D2).
//!
//! `GET /api/workbooks/{id}/evidence?from=MS&to=MS` and `GET /api/spaces/{id}/evidence` give
//! owners and auditors one zip archive for a period:
//!
//! * `receipts/chain.jsonl`: every receipt written in the period, in order. Receipts of this
//!   workbook (or space) are in full; the others are stubs that carry only the chain links and
//!   the signature, so the segment can be checked for gaps without showing anything else.
//! * `keys/receipts.pub.json`: the public keys that verify them (Ed25519 and ML-DSA-65).
//! * `changesets/<workbook>.json`: changesets created or decided in the period, as stored,
//!   with their effects, redline samples and any check results recorded on them.
//! * `decisions.json`: agent proposals and their decisions, approvals under approval rules
//!   (`changeset_approvals`), and the audit events of decisions.
//! * `history/<workbook>.json`, `audit.jsonl`, `members.json`, `people.json`, `agents.json`.
//! * `checks_and_locks/<workbook>/`: the workbook's `_rf_checks` and `_rf_period_locks` (with
//!   each lock's proof), and `verified_now.json`: every lock verified and every check run when
//!   the pack is made. Check results at proposal and apply are in `effect.checks`.
//! * `policy/approval_rules.json`: the space's approval rules in force now and when the period
//!   began, and each change in it (from their receipts); other per-space policy tables too.
//! * `manifest.json` (every file with its SHA-256) and `manifest.sig.json` (the receipt key's
//!   signature over the manifest's SHA-256), `README.md` and `verify_receipts.py`.
//!
//! `alephgrid evidence verify PACK.zip` checks a pack offline. Exporting a pack is audited
//! (`evidence_exported`) and leaves a receipt (`evidence`) naming the manifest's digest.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::{Cap, Principal, Space};
use crate::governance::ledger::{self, ChainEntry};
use crate::http::{blocking, ApiResult};
use crate::state::{Shared, Work};

/// The pack layout this version writes.
pub const PACK_FORMAT: u32 = 1;
/// Most receipts one pack's chain segment may hold; a longer period is refused.
pub const MAX_SEGMENT: u64 = 500_000;
/// Most items per list (changesets, history, audit events, rows of a record table).
pub const LIMIT: usize = 100_000;
/// Default period when none is given: the last 90 days.
const DEFAULT_DAYS: u64 = 90;
/// The prefix of the statement the receipt key signs over the manifest.
pub const STATEMENT: &str = "alephgrid-evidence\n";

#[derive(Debug, Deserialize)]
pub struct PeriodQuery {
    /// Start of the period (ms since the epoch, inclusive). Default: 90 days before `to`.
    #[serde(default)]
    pub from: Option<u64>,
    /// End of the period (ms, inclusive). Default: now.
    #[serde(default)]
    pub to: Option<u64>,
}

impl PeriodQuery {
    fn period(&self) -> Result<(u64, u64)> {
        let to = self.to.unwrap_or_else(crate::auth::now_ms);
        let from = self.from.unwrap_or_else(|| to.saturating_sub(DEFAULT_DAYS * 86_400_000));
        if from > to {
            bail!(crate::auth::bad_request("the period starts after it ends"));
        }
        Ok((from, to))
    }
}

/// What a pack covers.
struct Scope {
    space: Space,
    /// `(id, name)` of each workbook.
    workbooks: Vec<(String, String)>,
    /// The whole space (not one workbook).
    whole_space: bool,
}

/// `GET /api/workbooks/{id}/evidence?from=&to=` (owners and auditors).
pub async fn workbook_pack(State(state): State<Shared>, Extension(p): Extension<Principal>, UrlPath(id): UrlPath<String>, Query(q): Query<PeriodQuery>) -> ApiResult<Response> {
    let (from, to) = q.period()?;
    let (s, pp, w) = (state.clone(), p.clone(), id.clone());
    let scope = blocking(move || {
        let (space, _) = s.require_workbook(&pp, &w, Cap::Audit)?;
        let name = s.list()?.into_iter().find(|l| l.meta.id == w).map(|l| l.meta.name).unwrap_or_default();
        Ok(Scope { space, workbooks: vec![(w, name)], whole_space: false })
    })
    .await?;
    pack(state, p, scope, from, to).await
}

/// `GET /api/spaces/{id}/evidence?from=&to=` (owners and auditors): every workbook of the space.
pub async fn space_pack(State(state): State<Shared>, Extension(p): Extension<Principal>, UrlPath(id): UrlPath<String>, Query(q): Query<PeriodQuery>) -> ApiResult<Response> {
    let (from, to) = q.period()?;
    let (s, pp) = (state.clone(), p.clone());
    let scope = blocking(move || {
        let (space, _) = s.auth.require_space(&pp, &id, Cap::Audit)?;
        let workbooks = s.list()?.into_iter().filter(|l| l.meta.space == space.id).map(|l| (l.meta.id, l.meta.name)).collect();
        Ok(Scope { space, workbooks, whole_space: true })
    })
    .await?;
    pack(state, p, scope, from, to).await
}

async fn pack(state: Shared, p: Principal, scope: Scope, from: u64, to: u64) -> ApiResult<Response> {
    // Each workbook's own evidence, read on a reader connection. A workbook of a space that
    // cannot be opened is named in the notes; one asked for by itself fails the request.
    let mut per = Vec::new();
    let mut unread = Vec::new();
    for (id, name) in &scope.workbooks {
        let read = async {
            let h = {
                let (s, w) = (state.clone(), id.clone());
                blocking(move || s.get(&w)).await?
            };
            let ev = h
                .run(crate::http::http_job(crate::sched::Class::Bulk, &state), None, None, Work::Read(Box::new(move |r: &alephgrid_core::Reader| r.evidence(from, to, LIMIT))))
                .await
                .map_err(crate::http::ApiError::from)?;
            // Period locks, each verified now against its proof, and what the checks say now
            // (track B). Best effort: a failure is written into the pack, not raised.
            let controls = h
                .run(crate::http::http_job(crate::sched::Class::Bulk, &state), None, None, Work::Write(Box::new(move |wb: &mut alephgrid_core::Workbook| Ok(workbook_controls(wb)))))
                .await
                .unwrap_or_else(|e| json!({ "error": format!("{e:#}") }));
            Ok::<_, crate::http::ApiError>((ev, controls))
        };
        match read.await {
            Ok((ev, controls)) => per.push((id.clone(), name.clone(), ev, controls)),
            Err(e) if scope.whole_space => unread.push(format!("workbook {id} ({name}) could not be read and is left out: {}", e.1)),
            Err(e) => return Err(e),
        }
    }
    let s = state.clone();
    let built = blocking(move || write_pack(&s, &p, &scope, from, to, per, unread)).await?;
    let file = tokio::fs::File::from_std(built.file);
    let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(file));
    let mut res = (StatusCode::OK, body).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", built.filename)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if let Some(seq) = built.receipt {
        if let Ok(v) = HeaderValue::from_str(&seq.to_string()) {
            h.insert("x-alephgrid-receipt", v);
        }
    }
    Ok(res)
}

/// A workbook's period locks, each with a verification run now (do the locked rows still
/// match the proof taken when the period was locked?), and its checks run now.
fn workbook_controls(wb: &mut alephgrid_core::Workbook) -> Value {
    let locks = match wb.period_locks() {
        Ok(locks) => locks
            .into_iter()
            .map(|l| match wb.verify_period_lock(&l.id) {
                Ok(Some(v)) => json!({ "lock": l, "verification": v }),
                Ok(None) => json!({ "lock": l, "verification": null }),
                Err(e) => json!({ "lock": l, "verification_error": format!("{e:#}") }),
            })
            .collect::<Vec<_>>(),
        Err(e) => return json!({ "error": format!("{e:#}") }),
    };
    let checks = match wb.run_checks() {
        Ok(r) => json!(r),
        Err(e) => json!({ "error": format!("{e:#}") }),
    };
    json!({ "verified_at_ms": crate::auth::now_ms(), "locks": locks, "checks_now": checks })
}

struct Built {
    /// The finished archive, open for reading; its directory entry is already removed.
    file: std::fs::File,
    filename: String,
    receipt: Option<u64>,
}

/// A zip archive being written, with the SHA-256 of every file for the manifest.
struct PackWriter {
    zip: zip::ZipWriter<std::fs::File>,
    files: Vec<Value>,
}

/// Writes through to the archive while hashing (for files written in pieces).
struct Hashed<'a> {
    w: &'a mut zip::ZipWriter<std::fs::File>,
    h: Sha256,
    n: u64,
}

impl Write for Hashed<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.w.write(buf)?;
        self.h.update(&buf[..n]);
        self.n += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.w.flush()
    }
}

fn options(large: bool) -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(large)
}

fn sha_hex(bytes: &[u8]) -> String {
    alephgrid_auth::hex(&Sha256::digest(bytes))
}

impl PackWriter {
    fn add(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        self.zip.start_file(path, options(false))?;
        self.zip.write_all(bytes)?;
        self.files.push(json!({ "path": path, "sha256": sha_hex(bytes), "bytes": bytes.len() }));
        Ok(())
    }

    fn add_json(&mut self, path: &str, v: &impl serde::Serialize) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(v)?;
        bytes.push(b'\n');
        self.add(path, &bytes)
    }

    /// Write a file line by line: `f` gets a writer; the digest is recorded when it returns.
    fn add_streamed<T>(&mut self, path: &str, f: impl FnOnce(&mut Hashed) -> Result<T>) -> Result<T> {
        self.zip.start_file(path, options(true))?;
        let mut w = Hashed { w: &mut self.zip, h: Sha256::new(), n: 0 };
        let out = f(&mut w)?;
        let (sum, n) = (alephgrid_auth::hex(&w.h.finalize()), w.n);
        self.files.push(json!({ "path": path, "sha256": sum, "bytes": n }));
        Ok(out)
    }
}

/// The ids behind `user:<id>` and `agent:<id>` actors.
#[derive(Default)]
struct Names {
    users: BTreeSet<String>,
    agents: BTreeSet<String>,
}

impl Names {
    fn note(&mut self, who: &str) {
        if let Some(u) = who.strip_prefix("user:") {
            self.users.insert(u.to_string());
        } else if let Some(a) = who.strip_prefix("agent:") {
            self.agents.insert(a.to_string());
        }
    }

    fn note_value(&mut self, v: &Value) {
        if let Some(s) = v.as_str() {
            self.note(s);
        }
    }
}

/// Decisions among audit actions.
fn is_decision(action: &str) -> bool {
    action.starts_with("changeset_") || action.starts_with("agent_proposal_") || action == "lake_publish_decided" || action == "space_decisions_changed"
}

/// Audit events of the scope in the period, oldest first.
fn audit_events(state: &Shared, scope: &Scope, from: u64, to: u64) -> Result<Vec<crate::auth::store::AuditEvent>> {
    let (column, key) = if scope.whole_space { ("space_id", scope.space.id.clone()) } else { ("workbook", scope.workbooks[0].0.clone()) };
    state.auth.store.txn(|c| {
        let mut s = c.prepare(&format!(
            "SELECT seq, at_ms, actor, action, org_id, space_id, workbook, outcome, detail FROM audit WHERE at_ms BETWEEN ? AND ? AND {column} = ? ORDER BY seq LIMIT ?"
        ))?;
        let rows = s.query_map(duckdb::params![from as i64, to as i64, key, LIMIT as i64], |r| {
            let detail: String = r.get(8)?;
            Ok(crate::auth::store::AuditEvent {
                seq: r.get::<_, i64>(0)? as u64,
                at: r.get::<_, i64>(1)? as u64,
                actor: r.get(2)?,
                action: r.get(3)?,
                org_id: r.get(4)?,
                space_id: r.get(5)?,
                workbook: r.get(6)?,
                outcome: r.get(7)?,
                detail: serde_json::from_str(&detail).unwrap_or(Value::Null),
            })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Approvals recorded under `require` rules for the scope's workbooks in the period, oldest
/// first. Empty when there are none (or the control database has no such table).
fn approvals(state: &Shared, ids: &BTreeSet<String>, from: u64, to: u64) -> Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = ids.iter().map(|i| alephgrid_core::sql::lit(i)).collect::<Vec<_>>().join(", ");
    let rows = state.auth.store.txn(|c| {
        let mut s = c.prepare(&format!(
            "SELECT workbook, changeset, approver, role, digest, rule_id, at_ms FROM changeset_approvals
             WHERE workbook IN ({list}) AND at_ms BETWEEN ? AND ? ORDER BY at_ms, changeset, approver LIMIT ?"
        ))?;
        let rows = s.query_map(duckdb::params![from as i64, to as i64, LIMIT as i64], |r| {
            Ok(json!({ "workbook": r.get::<_, String>(0)?, "changeset": r.get::<_, String>(1)?, "approver": r.get::<_, String>(2)?, "role": r.get::<_, String>(3)?,
                "digest": r.get::<_, String>(4)?, "rule": r.get::<_, Option<String>>(5)?, "at_ms": r.get::<_, i64>(6)? }))
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    });
    Ok(rows.unwrap_or_default())
}

/// The space's approval rules as they stood when the period began (the newest change before
/// it, or null: the default) and every change in the period, from the receipts their changes
/// left (`policy_rules_changed`, with each rule and the digest of the list).
fn policy_versions(state: &Shared, space: &str, from: u64, to: u64) -> Result<(Value, Vec<Value>)> {
    let read = |sql: &str, params: &[&dyn duckdb::ToSql]| -> Result<Vec<Value>> {
        state.auth.store.txn(|c| {
            let mut s = c.prepare(sql)?;
            let rows = s.query_map(params, |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
            let mut out = Vec::new();
            for row in rows {
                let (seq, at, actor, body) = row?;
                let b: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                out.push(json!({ "receipt_seq": seq, "at_ms": at, "actor": actor, "digest": b["digest"], "previous_digest": b["previous_digest"], "rules": b["rules"] }));
            }
            Ok(out)
        })
    };
    let filter = "space_id = ? AND workbook IS NULL AND contains(body, '\"action\":\"policy_rules_changed\"')";
    let before = read(&format!("SELECT seq, at_ms, actor, body FROM receipts WHERE {filter} AND at_ms < ? ORDER BY seq DESC LIMIT 1"), &[&space, &(from as i64)])?;
    let during = read(&format!("SELECT seq, at_ms, actor, body FROM receipts WHERE {filter} AND at_ms BETWEEN ? AND ? ORDER BY seq LIMIT 1000"), &[&space, &(from as i64), &(to as i64)])?;
    Ok((before.into_iter().next().unwrap_or(Value::Null), during))
}

/// Tables of the control database about policy, checks or locks that are kept per space
/// (they have a `space_id` column), with this space's rows. Columns that could hold a secret
/// are left out. Nothing when there are none.
fn policy_tables(state: &Shared, space: &str) -> Vec<(String, Vec<Value>)> {
    let names: Vec<String> = state
        .auth
        .store
        .txn(|c| {
            let mut s = c.prepare(
                "SELECT DISTINCT t.table_name FROM duckdb_tables() t JOIN duckdb_columns() c
                   ON c.database_name = t.database_name AND c.schema_name = t.schema_name AND c.table_name = t.table_name
                 WHERE NOT t.temporary AND c.column_name = 'space_id'
                   AND (contains(t.table_name, 'polic') OR contains(t.table_name, 'check') OR contains(t.table_name, 'lock')) AND t.table_name NOT IN ('policy_rules', 'changeset_approvals')
                 ORDER BY t.table_name",
            )?;
            let rows = s.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for name in names {
        let rows = state.auth.store.txn(|c| {
            let mut s = c.prepare(&format!("SELECT CAST(to_json(t) AS VARCHAR) FROM {} t WHERE space_id = ? LIMIT ?", alephgrid_core::sql::ident(&name)))?;
            let rows = s.query_map(duckdb::params![space, LIMIT as i64], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        });
        let Ok(rows) = rows else { continue };
        let rows: Vec<Value> = rows
            .iter()
            .filter_map(|r| serde_json::from_str::<Value>(r).ok())
            .map(|mut v| {
                if let Some(o) = v.as_object_mut() {
                    o.retain(|k, _| !["hash", "secret", "sealed", "token", "password"].iter().any(|bad| k.contains(bad)));
                }
                v
            })
            .collect();
        out.push((name, rows));
    }
    out
}

fn write_pack(
    state: &Shared,
    p: &Principal,
    scope: &Scope,
    from: u64,
    to: u64,
    per: Vec<(String, String, alephgrid_core::evidence::WorkbookEvidence, Value)>,
    mut notes: Vec<String>,
) -> Result<Built> {
    let store = &state.auth.store;
    let ids: BTreeSet<String> = scope.workbooks.iter().map(|(id, _)| id.clone()).collect();
    let mut names = Names::default();
    // The chain segment covering the period, refused when it is too long.
    let segment = ledger::seq_range(store, from, to)?;
    if let Some((first, last)) = segment {
        if last - first + 1 > MAX_SEGMENT {
            bail!(crate::auth::bad_request(format!("the period holds {} receipts; choose a shorter one (at most {MAX_SEGMENT})", last - first + 1)));
        }
    }
    let dir = state.config.data_dir.join(crate::state::EXPORTS).join(format!("evidence-{}", crate::auth::random_id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("pack.zip");
    let result = (|| -> Result<Built> {
        let mut w = PackWriter { zip: zip::ZipWriter::new(std::fs::File::create(&path)?), files: Vec::new() };

        // Keys.
        let ledger_key = state.auth.ledger.as_ref();
        match ledger_key {
            Some(l) => w.add_json("keys/receipts.pub.json", &l.public())?,
            None => notes.push("this server has no receipt key: no receipts and no signature".into()),
        }

        // Receipts.
        let mut receipts = json!({ "first_seq": null, "last_seq": null, "in_scope": 0, "stubs": 0 });
        let mut applied_receipts: BTreeSet<String> = BTreeSet::new();
        if let (Some((first, last)), Some(_)) = (segment, ledger_key) {
            let (n_full, n_stub) = w.add_streamed("receipts/chain.jsonl", |out| {
                let (mut full, mut stubs) = (0u64, 0u64);
                let mut after = first - 1;
                'outer: loop {
                    let batch = ledger::entries(store, after, 10_000)?;
                    if batch.is_empty() {
                        break;
                    }
                    for r in &batch {
                        if r.seq > last {
                            break 'outer;
                        }
                        // The scope's workbooks, and the space's own receipts (approval rule
                        // changes, space-level reads), which govern every workbook in it.
                        let of_space = r.space_id.as_deref() == Some(scope.space.id.as_str());
                        let mine = r.workbook.as_deref().is_some_and(|wb| ids.contains(wb)) || (of_space && (scope.whole_space || r.workbook.is_none()));
                        let entry = if mine {
                            full += 1;
                            names.note(&r.actor);
                            if r.kind == "change" {
                                if let Some(c) = serde_json::from_str::<Value>(&r.body).ok().and_then(|b| b["changeset"].as_str().map(str::to_string)) {
                                    applied_receipts.insert(c);
                                }
                            }
                            ChainEntry::full(r)
                        } else {
                            stubs += 1;
                            ChainEntry::stub(r)
                        };
                        serde_json::to_writer(&mut *out, &entry)?;
                        out.write_all(b"\n")?;
                        after = r.seq;
                    }
                }
                Ok((full, stubs))
            })?;
            receipts = json!({ "first_seq": first, "last_seq": last, "in_scope": n_full, "stubs": n_stub,
                "kid": ledger_key.map(|l| l.kid().to_string()), "pq_kid": ledger_key.map(|l| l.pq_kid().to_string()) });
        } else if segment.is_none() {
            notes.push("no receipts were written in this period".into());
        }

        // Each workbook: changesets, history, checks and locks.
        let mut workbooks = Vec::new();
        let mut changeset_count = 0usize;
        let mut applied_without_receipt = 0usize;
        for (id, name, ev, controls) in &per {
            for c in &ev.changesets {
                names.note_value(&c["proposer"]);
                names.note_value(&c["decided_by"]);
                if c["state"] == "applied" && c["id"].as_str().is_some_and(|i| !applied_receipts.contains(i)) && c["decided_at"].as_u64().is_some_and(|t| t >= from && t <= to) {
                    applied_without_receipt += 1;
                }
            }
            for h in &ev.history {
                if let Some(a) = &h.actor {
                    names.note(a);
                }
            }
            let changesets: Vec<Value> = ev
                .changesets
                .iter()
                .map(|c| {
                    let summary = serde_json::from_value::<alephgrid_core::Effect>(c["effect"].clone()).map(|e| alephgrid_core::changeset::effect_summary(&e)).unwrap_or(Value::Null);
                    json!({ "record": c, "effect_summary": summary, "review_link": format!("/review/{id}/{}", c["id"].as_str().unwrap_or("")) })
                })
                .collect();
            changeset_count += changesets.len();
            w.add_json(&format!("changesets/{id}.json"), &json!({ "workbook": id, "name": name, "changesets": changesets }))?;
            w.add_json(&format!("history/{id}.json"), &json!({ "workbook": id, "name": name, "revision": ev.revision, "changes": ev.history }))?;
            for (table, rows) in &ev.records {
                w.add_json(&format!("checks_and_locks/{id}/{table}.json"), &json!({ "workbook": id, "table": table, "rows": rows }))?;
            }
            w.add_json(&format!("checks_and_locks/{id}/verified_now.json"), &json!({ "workbook": id, "name": name, "controls": controls }))?;
            if controls["locks"].as_array().is_some_and(|l| l.iter().any(|v| v["verification"]["intact"] == false)) {
                notes.push(format!("workbook {id}: a locked period's rows no longer match their proof; see checks_and_locks/{id}/verified_now.json"));
            }
            if ev.truncated {
                notes.push(format!("workbook {id}: a list stopped at {LIMIT} items; choose a shorter period for all of them"));
            }
            workbooks.push(json!({ "id": id, "name": name, "revision": ev.revision, "changesets": ev.changesets.len(), "changes": ev.history.len(),
                "record_tables": ev.records.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>() }));
        }
        if per.iter().all(|(_, _, ev, _)| ev.records.is_empty()) {
            notes.push("no workbook keeps check or lock tables; check results recorded on changesets are in changesets/".into());
        }
        if applied_without_receipt > 0 {
            notes.push(format!("{applied_without_receipt} changeset(s) applied in the period have no change receipt in it (applied before receipts existed, or the receipt could not be written: see the server log)"));
        }

        // Decisions: agent proposals of the scope's workbooks, and the audit events of decisions.
        let agents_all = store.agents()?;
        let mut proposals = Vec::new();
        for a in agents_all.iter().filter(|a| a.space_id == scope.space.id) {
            for prop in store.proposals(&a.id)? {
                let in_period = (prop.created_at >= from && prop.created_at <= to) || prop.decided_at.is_some_and(|t| t >= from && t <= to);
                if ids.contains(&prop.workbook) && in_period {
                    names.agents.insert(a.id.clone());
                    if let Some(d) = &prop.decided_by {
                        names.note(d);
                    }
                    proposals.push(prop);
                }
            }
        }
        proposals.sort_by_key(|p| p.created_at);
        let audit = audit_events(state, scope, from, to)?;
        if audit.len() >= LIMIT {
            notes.push(format!("the audit log stopped at {LIMIT} events; choose a shorter period for all of them"));
        }
        for e in &audit {
            names.note(&e.actor);
        }
        let decisions: Vec<&crate::auth::store::AuditEvent> = audit.iter().filter(|e| is_decision(&e.action)).collect();
        // Approvals under `require` rules (track B3), each bound to the effect digest approved.
        let approvals = approvals(state, &ids, from, to)?;
        for a in &approvals {
            names.note_value(&a["approver"]);
        }
        w.add_json("decisions.json", &json!({ "proposals": proposals, "approvals": approvals, "audit": decisions }))?;
        w.add_streamed("audit.jsonl", |out| {
            for e in &audit {
                serde_json::to_writer(&mut *out, e)?;
                out.write_all(b"\n")?;
            }
            Ok(())
        })?;

        // The approval policy: the rules in force now, the version in force when the period
        // began, and every change in it (each change is also a receipt in the chain).
        let now = crate::governance::policy::rules(store, &scope.space.id)?;
        let (at_start, changes) = policy_versions(state, &scope.space.id, from, to)?;
        for c in &changes {
            names.note_value(&c["actor"]);
        }
        w.add_json(
            "policy/approval_rules.json",
            &json!({ "space": scope.space.id, "in_force_now": now, "in_force_at_start": at_start, "changes_in_period": changes,
                "note": "No rules means the default: one person with the space's deciding role decides, and not the person the agent acts for unless the space allows it." }),
        )?;
        // Other policy tables, when the control database keeps them per space.
        let policy = policy_tables(state, &scope.space.id);
        for (table, rows) in &policy {
            w.add_json(&format!("policy/{table}.json"), &json!({ "space": scope.space.id, "table": table, "rows": rows }))?;
        }

        // Who: the space's members now, and the people and agents this pack names.
        let mut members = Vec::new();
        for (kind, principal, role) in store.space_grants(&scope.space.id)? {
            if kind == crate::auth::MemberKind::User {
                names.users.insert(principal.clone());
            }
            members.push(json!({ "kind": kind, "principal": principal, "role": role, "via": "space grant" }));
        }
        for m in store.org_members(&scope.space.org_id)? {
            if m.role == crate::auth::OrgRole::Admin {
                names.users.insert(m.user.id.clone());
                members.push(json!({ "kind": "user", "principal": m.user.id, "role": "owner", "via": "organization admin" }));
            }
        }
        w.add_json("members.json", &json!({ "space": { "id": scope.space.id, "name": scope.space.name, "decide_role": scope.space.decide_role, "allow_self_approval": scope.space.allow_self_approval }, "as_of_ms": crate::auth::now_ms(), "members": members }))?;
        let mut people = BTreeMap::new();
        for u in &names.users {
            if let Some(user) = store.user(u)? {
                people.insert(u.clone(), json!({ "name": user.name, "email": user.email, "disabled": user.disabled }));
            }
        }
        w.add_json("people.json", &people)?;
        let agents: Vec<Value> = agents_all
            .iter()
            .filter(|a| names.agents.contains(&a.id) && a.space_id == scope.space.id)
            .map(|a| json!({ "id": a.id, "name": a.name, "kind": a.kind, "scopes": a.scopes, "workbooks": a.workbooks, "on_behalf_of": a.on_behalf_of, "created_by": a.created_by, "created_at": a.created_at, "expires_at": a.expires_at, "revoked_at": a.revoked_at }))
            .collect();
        w.add_json("agents.json", &agents)?;

        // How to check it.
        w.add("README.md", readme(scope, from, to).as_bytes())?;
        w.add("verify_receipts.py", VERIFY_PY.as_bytes())?;

        // The manifest, then the signature over its digest.
        let generated = crate::auth::now_ms();
        let manifest = json!({
            "pack": "alephgrid-evidence",
            "format": PACK_FORMAT,
            "scope": { "kind": if scope.whole_space { "space" } else { "workbook" }, "space": { "id": scope.space.id, "name": scope.space.name, "org_id": scope.space.org_id }, "workbooks": workbooks },
            "period": { "from_ms": from, "to_ms": to, "from": ledger::chrono_like(from), "to": ledger::chrono_like(to) },
            "generated_at_ms": generated,
            "generated_at": ledger::chrono_like(generated),
            "generated_by": p.actor(),
            "server": state.auth.config.public_url,
            "server_version": env!("CARGO_PKG_VERSION"),
            "receipts": receipts,
            "counts": { "changesets": changeset_count, "proposals": proposals.len(), "audit_events": audit.len(), "decisions": decisions.len(), "policy_tables": policy.len() },
            "notes": notes,
            "files": w.files,
        });
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        let digest = sha_hex(&manifest_bytes);
        w.zip.start_file("manifest.json", options(false))?;
        w.zip.write_all(&manifest_bytes)?;
        if let Some(l) = ledger_key {
            let statement = format!("{STATEMENT}{digest}");
            let sig = json!({ "statement": statement, "alg": ledger::ALG, "kid": l.kid(), "sig": l.sign_hex(statement.as_bytes()),
                "pq_alg": ledger::PQ_ALG, "pq_kid": l.pq_kid(), "pq_sig": l.pq_sign_hex(b"alephgrid-evidence", statement.as_bytes()).ok() });
            w.zip.start_file("manifest.sig.json", options(false))?;
            w.zip.write_all(&serde_json::to_vec_pretty(&sig)?)?;
        }
        w.zip.finish()?;

        // Record that this pack was given out.
        let workbook = (!scope.whole_space).then(|| scope.workbooks[0].0.clone());
        let detail = json!({ "from_ms": from, "to_ms": to, "manifest_sha256": digest, "workbooks": ids.len(), "receipts": receipts });
        state.auth.audit(p, "evidence_exported", Some(&scope.space.org_id), Some(&scope.space.id), workbook.as_deref(), detail.clone());
        let receipt = state.auth.receipt("evidence", Some(&scope.space.id), workbook.as_deref(), &p.actor(), json!({ "manifest_sha256": digest, "from_ms": from, "to_ms": to, "scope": if scope.whole_space { "space" } else { "workbook" } })).map(|r| r.seq);
        let day = |ms: u64| ledger::chrono_like(ms)[..10].to_string();
        let label = if scope.whole_space { format!("space-{}", scope.space.id) } else { format!("workbook-{}", scope.workbooks[0].0) };
        let filename = format!("alephgrid-evidence-{label}-{}-to-{}.zip", day(from), day(to));
        let file = std::fs::File::open(&path)?;
        Ok(Built { file, filename, receipt })
    })();
    // The open file stays readable after its directory entry is gone.
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn readme(scope: &Scope, from: u64, to: u64) -> String {
    let n = scope.workbooks.len();
    let what = if scope.whole_space { format!("the space \"{}\" ({n} workbook{})", scope.space.name, if n == 1 { "" } else { "s" }) } else { format!("the workbook \"{}\" in the space \"{}\"", scope.workbooks[0].1, scope.space.name) };
    format!(
        r#"# Alephgrid evidence pack

This archive is the evidence for {what}, from {} to {} (UTC).

## What is here

| File | What |
| --- | --- |
| `manifest.json` | What the pack covers, counts, notes, and every other file with its SHA-256 |
| `manifest.sig.json` | The server's receipt key signs `alephgrid-evidence\n` + the SHA-256 of `manifest.json` |
| `keys/receipts.pub.json` | The public receipt keys: Ed25519 (`public_key`) and ML-DSA-65 (`pq.public_key`) |
| `receipts/chain.jsonl` | Every receipt written in the period, in order. Receipts of this scope are in full; others are stubs with only their number, `prev`, `hash` and Ed25519 signature |
| `changesets/<workbook>.json` | Changesets created or decided in the period, as stored: the operation, the effect with redline samples (rows added, changed before and after, deleted), state, who decided and when, and any check results |
| `decisions.json` | Agent proposals and their decisions, approvals given under approval rules (each bound to the effect digest approved), and the audit events of decisions |
| `history/<workbook>.json` | Every committed change in the period: revision, who, what (the workbook keeps its newest 10,000) |
| `checks_and_locks/<workbook>/…` | The workbook's checks (`_rf_checks`) and period locks with their proofs (`_rf_period_locks`), and `verified_now.json`: each lock verified when the pack was made (do the locked rows still match the proof?) and what each check says now. Check results at proposal and apply are in each changeset's `effect.checks` |
| `policy/approval_rules.json` | The space's approval rules in force now and when the period began, and every change in the period, with digests |
| `audit.jsonl` | The audit log of this scope in the period |
| `members.json`, `people.json`, `agents.json` | Who had which role when the pack was made; the people and agents the pack names |
| `verify_receipts.py` | A checker that needs only Python 3 (and the `cryptography` package for signatures) |

## How the receipts work

Each receipt holds `body` (canonical JSON of what happened), `prev` (the hash of the receipt before
it) and `hash = SHA-256(prev + "\n" + body)`. `sig` is an Ed25519 signature over the text of
`hash`; `pq_sig` is an ML-DSA-65 signature over it with the context `alephgrid-receipt`. Removing,
reordering or editing any receipt breaks the chain. A stub cannot be recomputed from its body (it
has none), but it is linked and signed, so nothing can be dropped from or slipped into the period.

## How to verify

1. **Trust the key first.** Compare `keys/receipts.pub.json` with the key the server publishes at
   `/.well-known/alephgrid/receipts.pub`, or with a copy you kept earlier. Everything below only
   proves the pack was signed by whoever holds that key.
2. **With Alephgrid:** `alephgrid evidence verify <this zip> [--public-key receipts.pub.json]`.
   It checks the manifest signature, every file's SHA-256, and the receipt chain (links, hashes,
   Ed25519 and ML-DSA-65 signatures).
3. **Without Alephgrid:** unzip, then `python3 verify_receipts.py`. It checks every file against
   the manifest, the links and hashes of the chain, and, with `pip install cryptography`, the
   Ed25519 signatures of the manifest and of every receipt.
4. **By hand:** `sha256sum` each file and compare with `manifest.json`; for a receipt, compute
   `sha256(prev + "\n" + body)` and compare with `hash`, and check that each `prev` equals the
   `hash` of the line before.

An applied changeset has a `change` receipt whose body names it (`changeset`), with its effect
digest (`digest`), the revisions and who decided. Compare them with `changesets/`. Locking or
unlocking a period, and changing the approval rules, leave `decision` receipts: a lock's receipt
holds its proof (the digest over the locked rows), which `verified_now.json` recomputes. The
server answers the same check at `GET /api/workbooks/<workbook>/locks/<lock>/verify`.
"#,
        ledger::chrono_like(from),
        ledger::chrono_like(to)
    )
}

const VERIFY_PY: &str = r#"#!/usr/bin/env python3
"""Check an Alephgrid evidence pack with Python 3 alone: run it in the unzipped pack.

Checks every file against manifest.json, and the receipt chain in receipts/chain.jsonl (numbers,
links and hashes). With the `cryptography` package it also checks the Ed25519 signatures of the
manifest and of every receipt. Exits 1 when anything is wrong.
"""
import hashlib
import json
import os
import sys

root = os.path.dirname(os.path.abspath(__file__))


def path(p):
    return os.path.join(root, *p.split("/"))


def sha256_file(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


problems = []
with open(path("manifest.json"), "rb") as f:
    manifest_bytes = f.read()
manifest = json.loads(manifest_bytes)
for entry in manifest["files"]:
    p = path(entry["path"])
    if not os.path.isfile(p):
        problems.append("missing: " + entry["path"])
    elif sha256_file(p) != entry["sha256"]:
        problems.append("changed: " + entry["path"])

public = None
try:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
    with open(path("keys/receipts.pub.json")) as f:
        public = Ed25519PublicKey.from_public_bytes(bytes.fromhex(json.load(f)["public_key"]))
except ImportError:
    print("note: `cryptography` is not installed; signatures are not checked")
except FileNotFoundError:
    problems.append("missing: keys/receipts.pub.json")


def signed(sig_hex, data):
    if public is None:
        return True
    try:
        public.verify(bytes.fromhex(sig_hex), data)
        return True
    except Exception:
        return False


if os.path.isfile(path("manifest.sig.json")):
    with open(path("manifest.sig.json")) as f:
        sig = json.load(f)
    statement = b"alephgrid-evidence\n" + hashlib.sha256(manifest_bytes).hexdigest().encode()
    if sig.get("statement", "").encode() != statement:
        problems.append("manifest.sig.json signs another manifest")
    elif not signed(sig["sig"], statement):
        problems.append("the manifest signature does not verify")
else:
    problems.append("missing: manifest.sig.json")

count = full = 0
prev = expected = None
chain = path("receipts/chain.jsonl")
if os.path.isfile(chain):
    with open(chain, encoding="utf-8") as f:
        for line in f:
            if not line.strip():
                continue
            e = json.loads(line)
            n = e["seq"]
            if expected is None:
                expected, prev = n, e["prev"]
                if n == 1 and prev != "genesis":
                    problems.append("entry 1 does not start the chain")
            if n != expected:
                problems.append("entry %d: expected %d (missing or reordered)" % (n, expected))
                break
            if e["prev"] != prev:
                problems.append("entry %d: does not link to the entry before it" % n)
            if "body" in e:
                full += 1
                if hashlib.sha256((e["prev"] + "\n" + e["body"]).encode("utf-8")).hexdigest() != e["hash"]:
                    problems.append("entry %d: its contents do not match its hash" % n)
            if not signed(e["sig"], e["hash"].encode()):
                problems.append("entry %d: the signature does not verify" % n)
            prev, expected, count = e["hash"], n + 1, count + 1

print("%d file(s) checked, %d receipt(s) in the chain (%d in full)" % (len(manifest["files"]), count, full))
for p in problems:
    print("PROBLEM: " + p)
sys.exit(1 if problems else 0)
"#;

// ------------------------------------------------------------------ verify (offline)

/// The files of a pack: a zip archive or the directory it was unzipped into.
enum Source {
    Zip(zip::ZipArchive<std::fs::File>),
    Dir(PathBuf),
}

impl Source {
    fn open(path: &Path) -> Result<Source> {
        if path.is_dir() {
            return Ok(Source::Dir(path.to_path_buf()));
        }
        let f = std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Source::Zip(zip::ZipArchive::new(f).context("not a zip archive")?))
    }

    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        if name.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
            bail!("unsafe file name {name:?} in the manifest");
        }
        match self {
            Source::Dir(d) => match std::fs::read(d.join(name)) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            },
            Source::Zip(z) => match z.by_name(name) {
                Ok(mut f) => {
                    let mut b = Vec::new();
                    f.read_to_end(&mut b)?;
                    Ok(Some(b))
                }
                Err(zip::result::ZipError::FileNotFound) => Ok(None),
                Err(e) => Err(e.into()),
            },
        }
    }
}

/// What checking a pack found.
#[derive(Debug, Default, serde::Serialize)]
pub struct PackReport {
    pub files: usize,
    pub receipts: usize,
    pub receipts_in_full: usize,
    pub pq_checked: usize,
    pub problems: Vec<String>,
}

/// Check a pack: the manifest's signature (with `public` when given, else the key in the
/// pack), every file's SHA-256, and the receipt chain.
pub fn verify_pack(path: &Path, public: Option<&str>) -> Result<PackReport> {
    let mut src = Source::open(path)?;
    let mut report = PackReport::default();
    let manifest_bytes = src.read("manifest.json")?.ok_or_else(|| anyhow!("no manifest.json: not an evidence pack"))?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes).context("unreadable manifest.json")?;
    if manifest["pack"] != "alephgrid-evidence" {
        bail!("manifest.json is not an evidence pack's");
    }
    if manifest["format"].as_u64().unwrap_or(0) > PACK_FORMAT as u64 {
        bail!("pack format {} needs a newer Alephgrid", manifest["format"]);
    }
    // The key: given, or the pack's own.
    let keys: Value = match src.read("keys/receipts.pub.json")? {
        Some(b) => serde_json::from_slice(&b)?,
        None => Value::Null,
    };
    let (ed, pq) = match public {
        Some(given) => {
            let text = if Path::new(given).exists() { std::fs::read_to_string(given)? } else { given.to_string() };
            match serde_json::from_str::<Value>(&text) {
                Ok(v) => (v["public_key"].as_str().map(str::to_string), v["pq"]["public_key"].as_str().map(str::to_string)),
                Err(_) => (Some(text.trim().to_string()), None),
            }
        }
        None => (keys["public_key"].as_str().map(str::to_string), keys["pq"]["public_key"].as_str().map(str::to_string)),
    };
    if public.is_some() && keys["public_key"].as_str().is_some() && keys["public_key"].as_str() != ed.as_deref() {
        report.problems.push("the pack's keys/receipts.pub.json is not the key you gave".into());
    }
    let digest = sha_hex(&manifest_bytes);
    match (src.read("manifest.sig.json")?, &ed) {
        (Some(b), Some(key)) => {
            let sig: Value = serde_json::from_slice(&b)?;
            let statement = format!("{STATEMENT}{digest}");
            if sig["statement"].as_str() != Some(statement.as_str()) {
                report.problems.push("manifest.sig.json signs another manifest".into());
            } else if let Err(e) = ledger::verify_statement(key, statement.as_bytes(), sig["sig"].as_str().unwrap_or("")) {
                report.problems.push(format!("the manifest signature: {e}"));
            }
        }
        (None, _) => report.problems.push("no manifest.sig.json: the manifest is not signed".into()),
        (_, None) => report.problems.push("no public key to check signatures with".into()),
    }
    for f in manifest["files"].as_array().cloned().unwrap_or_default() {
        let name = f["path"].as_str().unwrap_or("");
        report.files += 1;
        match src.read(name)? {
            None => report.problems.push(format!("missing: {name}")),
            Some(b) if Some(sha_hex(&b).as_str()) != f["sha256"].as_str() => report.problems.push(format!("changed: {name}")),
            Some(_) => {}
        }
    }
    if let (Some(chain), Some(key)) = (src.read("receipts/chain.jsonl")?, &ed) {
        let text = String::from_utf8(chain).context("receipts/chain.jsonl is not UTF-8")?;
        let entries: Vec<ChainEntry> = text.lines().filter(|l| !l.trim().is_empty()).enumerate().map(|(i, l)| serde_json::from_str(l).with_context(|| format!("receipts/chain.jsonl line {}", i + 1))).collect::<Result<_>>()?;
        if !entries.is_empty() {
            match ledger::verify_segment(&entries, key, pq.as_deref()) {
                Ok(r) => {
                    report.receipts = r.full + r.stubs;
                    report.receipts_in_full = r.full;
                    report.pq_checked = r.pq_checked;
                }
                Err(e) => report.problems.push(format!("receipts: {e}")),
            }
        }
    }
    Ok(report)
}

/// `alephgrid evidence verify PACK [--public-key HEX_OR_FILE] [--json]`.
pub fn command(args: Vec<String>) -> Result<()> {
    let usage = "usage: alephgrid evidence verify PACK [--public-key HEX_OR_FILE] [--json]\n  PACK: the zip archive, or the directory it was unzipped into\n  --public-key: the receipt key you trust (the hex, or the receipts.pub document); default: the pack's own";
    let mut it = args.into_iter();
    if it.next().as_deref() != Some("verify") {
        bail!(usage);
    }
    let rest: Vec<String> = it.collect();
    let flag = |name: &str| rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1)).cloned();
    let key = flag("--public-key");
    let pack = rest.iter().find(|a| !a.starts_with("--") && Some(a.as_str()) != key.as_deref()).ok_or_else(|| anyhow!(usage))?;
    let report = verify_pack(Path::new(pack), key.as_deref())?;
    if rest.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{} file(s) checked against the manifest", report.files);
        println!("{} receipt(s) in the chain, {} in full, {} with the post-quantum signature checked", report.receipts, report.receipts_in_full, report.pq_checked);
        if key.is_none() {
            println!("note: checked with the key inside the pack; pass --public-key with the key the server publishes to trust it");
        }
        for p in &report.problems {
            println!("PROBLEM: {p}");
        }
    }
    if !report.problems.is_empty() {
        bail!("the evidence pack failed verification ({} problem(s))", report.problems.len());
    }
    println!("the evidence pack is complete, unchanged and signed");
    Ok(())
}
