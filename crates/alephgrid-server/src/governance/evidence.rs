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
//! * `log/`: a checkpoint of the receipt log that covers the period, the range proof that the
//!   period's receipts (stubs carry their leaf hashes) rebuild its root, and the sealed
//!   checkpoints of the period with their public anchors (docs/SECURITY.md, "Tamper evidence").
//! * `keys/`: the receipt, checkpoint and evidence keys and the root-signed list of keys.
//! * `manifest.json` (every file with its SHA-256, its Merkle root and its proof up to the
//!   pack's content id), `manifest.sig.json` (the evidence key's and the receipt key's signatures
//!   over the manifest's SHA-256), `manifest.cose`/`manifest.mldsa.cose` (the same as COSE_Sign1), `README.md` and
//!   `verify_receipts.py`. The pack is named by its content id (format 2; format 1 packs,
//!   signed by the receipt key, still verify).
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
pub const PACK_FORMAT: u32 = 2;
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
    if let Ok(v) = HeaderValue::from_str(&built.content_id) {
        h.insert("x-alephgrid-content-id", v);
    }
    Ok(res)
}

/// The receipt log in a pack (`log/`): a checkpoint covering receipts `first..=last`, the range
/// proof of that run, the checkpoint as COSE, and the sealed checkpoints made in the period
/// with their public anchors (each anchored checkpoint's text alone, the RFC 3161 response and
/// the OpenTimestamps file, so `openssl ts -verify` and `ots verify` can check them).
fn log_files(state: &Shared, l: &ledger::Ledger, w: &mut PackWriter, first: u64, last: u64, from: u64, to: u64) -> Result<Value> {
    use crate::governance::{anchors, tlog};
    let store = &state.auth.store;
    let cp = match tlog::published(store, state.config.witness_quorum)?.filter(|c| c.size >= last) {
        Some(c) => c,
        None => match tlog::latest(store)?.filter(|c| c.size >= last) {
            Some(c) => c,
            None => {
                tlog::checkpoint(store, l, false)?;
                tlog::latest(store)?.filter(|c| c.size >= last).ok_or_else(|| anyhow!("no checkpoint covers receipt {last}"))?
            }
        },
    };
    let range = store.txn(|c| tlog::range(c, first - 1, last, cp.size))?;
    let b64s = |v: &[alephgrid_auth::merkle::Hash]| v.iter().map(|h| alephgrid_auth::merkle::b64(h)).collect::<Vec<_>>();
    w.add("log/checkpoint.txt", cp.with_cosignatures().as_bytes())?;
    w.add_json("log/range.json", &json!({ "checkpoint_size": cp.size, "begin": range.begin, "end": range.end, "left": b64s(&range.left), "right": b64s(&range.right),
        "how": "leaf hashes of receipts begin+1..end (computed from full entries, carried by stubs), between left and right, rebuild the checkpoint's root (RFC 9162)" }))?;
    let text = alephgrid_auth::note::Note::parse(&cp.note)?.text;
    w.add_json("log/checkpoint.cose.json", &tlog::checkpoint_cose(l, &text)?)?;
    let mut sealed = Vec::new();
    for s in tlog::between(store, from, to, 1000)?.into_iter().filter(|c| c.sealed) {
        let stext = alephgrid_auth::note::Note::parse(&s.note)?.text;
        w.add(&format!("log/sealed/{}.txt", s.size), s.with_cosignatures().as_bytes())?;
        w.add(&format!("log/sealed/{}.checkpoint", s.size), stext.as_bytes())?;
        let mut files = Vec::new();
        for a in anchors::list(state, Some(s.size), 20)?.into_iter().filter(|a| a.state != "failed") {
            let Some(proof) = a.proof.as_deref() else { continue };
            use base64::Engine;
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(proof) else { continue };
            let name = match a.kind.as_str() {
                "rfc3161" => {
                    let n = format!("log/sealed/{}.tsr", s.size);
                    w.add(&n, &bytes)?;
                    n
                }
                "ots" => {
                    let digest: [u8; 32] = Sha256::digest(stext.as_bytes()).into();
                    let t = anchors::ots::Timestamp::parse(&bytes, &digest)?;
                    let n = format!("log/sealed/{}.checkpoint.{}.ots", s.size, a.id.rsplit('-').next().unwrap_or("0"));
                    w.add(&n, &anchors::ots::file(&digest, &t))?;
                    n
                }
                _ => continue,
            };
            files.push(json!({ "kind": a.kind, "service": a.service, "state": a.state, "file": name, "detail": a.detail }));
        }
        sealed.push(json!({ "size": s.size, "at_ms": s.at_ms, "note": format!("log/sealed/{}.txt", s.size), "checkpoint": format!("log/sealed/{}.checkpoint", s.size), "anchors": files }));
    }
    if !sealed.is_empty() {
        w.add_json("log/sealed/index.json", &json!({ "sealed": sealed,
            "verify": "openssl ts -verify -data <size>.checkpoint -in <size>.tsr -CAfile <the authority's CA>; ots verify -f <size>.checkpoint <size>.checkpoint.<n>.ots" }))?;
    }
    Ok(json!({ "origin": l.origin(), "checkpoint_size": cp.size, "range": [range.begin, range.end], "witnessed": cp.cosignatures.len(), "sealed_checkpoints": sealed.len() }))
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
    content_id: String,
}

/// A zip archive being written, with the SHA-256 and the Merkle root of every file for the
/// manifest (content addressing: each file can be checked alone against the pack's id).
struct PackWriter {
    zip: zip::ZipWriter<std::fs::File>,
    files: Vec<Value>,
}

/// Writes through to the archive while hashing (for files written in pieces).
struct Hashed<'a> {
    w: &'a mut zip::ZipWriter<std::fs::File>,
    h: alephgrid_auth::merkle::FileHasher,
}

impl Write for Hashed<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.w.write(buf)?;
        self.h.update(&buf[..n]);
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

fn file_record(path: &str, (root, sha, n): (alephgrid_auth::merkle::Hash, alephgrid_auth::merkle::Hash, u64)) -> Value {
    json!({ "path": path, "sha256": alephgrid_auth::hex(&sha), "bytes": n, "root": alephgrid_auth::hex(&root) })
}

impl PackWriter {
    fn add(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        self.zip.start_file(path, options(false))?;
        self.zip.write_all(bytes)?;
        let mut h = alephgrid_auth::merkle::FileHasher::default();
        h.update(bytes);
        self.files.push(file_record(path, h.finish()));
        Ok(())
    }

    fn add_json(&mut self, path: &str, v: &impl serde::Serialize) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(v)?;
        bytes.push(b'\n');
        self.add(path, &bytes)
    }

    /// Write a file line by line: `f` gets a writer; the digests are recorded when it returns.
    fn add_streamed<T>(&mut self, path: &str, f: impl FnOnce(&mut Hashed) -> Result<T>) -> Result<T> {
        self.zip.start_file(path, options(true))?;
        let mut w = Hashed { w: &mut self.zip, h: Default::default() };
        let out = f(&mut w)?;
        let h = std::mem::take(&mut w.h);
        self.files.push(file_record(path, h.finish()));
        Ok(out)
    }

    /// Sort the files by path, and give each its inclusion proof in the pack's tree; returns
    /// the content id (the tree's root, hex).
    fn address(&mut self) -> String {
        self.files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
        let entries: Vec<String> = self
            .files
            .iter()
            .map(|f| alephgrid_auth::merkle::file_entry(f["path"].as_str().unwrap_or(""), f["bytes"].as_u64().unwrap_or(0), &alephgrid_auth::merkle::unhex_hash(f["root"].as_str().unwrap_or("")).unwrap_or_default()))
            .collect();
        let (root, proofs) = alephgrid_auth::merkle::content_id(&entries);
        for (i, (f, p)) in self.files.iter_mut().zip(proofs).enumerate() {
            f["index"] = json!(i);
            f["proof"] = json!(p.iter().map(|h| alephgrid_auth::merkle::b64(h)).collect::<Vec<_>>());
        }
        alephgrid_auth::hex(&root)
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

        // Keys: one set per use, and the list of them signed by the root key.
        let ledger_key = state.auth.ledger.as_ref();
        match ledger_key {
            Some(l) => {
                w.add_json("keys/receipts.pub.json", &l.public())?;
                w.add_json("keys/log.pub.json", &l.log_public())?;
                w.add_json("keys/evidence.pub.json", &l.evidence_public())?;
                match l.manifest() {
                    Ok(m) => w.add_json("keys/signing-keys.json", &m)?,
                    Err(e) => notes.push(format!("the signed list of keys could not be made: {e:#}")),
                }
            }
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
                        // Key rotations are about the server's keys, not anyone's data: always
                        // in full, so a change of key in the chain can be checked.
                        let mine = r.workbook.as_deref().is_some_and(|wb| ids.contains(wb)) || (of_space && (scope.whole_space || r.workbook.is_none())) || r.kind == "key";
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
                            ChainEntry::stub_with_leaf(r)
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

        // The receipt log: a checkpoint that covers the segment, the hashes left and right of
        // it (the segment's leaves, stubs included, rebuild the checkpoint's root), and each
        // sealed checkpoint of the period with its public anchors.
        let mut log_summary = Value::Null;
        if let (Some((first, last)), Some(l)) = (segment, ledger_key) {
            match log_files(state, l, &mut w, first, last, from, to) {
                Ok(v) => log_summary = v,
                Err(e) => notes.push(format!("the receipt log could not be added: {e:#}")),
            }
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
        // Exposure budgets (F3): every budget of the space's connections and of the people
        // they act for, what each used in its window now, and every usage row by changeset.
        let exposure = crate::governance::exposure::space_usage(store, &scope.space.id)?;
        w.add_json(
            "policy/exposure_usage.json",
            &json!({ "space": scope.space.id, "owners": exposure,
                "note": "Owner is an agent connection id, or person:<user id> for budgets of a person agents act for. A usage row counts while its changeset is pending or applied; rejected, withdrawn, stale, failed and reverted changes give their share back." }),
        )?;
        // Trust and approver scorecards for the period (G2).
        let trust = crate::governance::trust::policy(store, &scope.space.id)?;
        let cards = crate::governance::trust::scorecards(store, &scope.space.id, from)?;
        w.add_json("policy/trust_and_approvers.json", &json!({ "space": scope.space.id, "trust_policy": trust, "approvers_since_period_start": cards }))?;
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

        // The manifest, then the signature over its digest. The pack is named by its content
        // id: the Merkle root over every file's entry (path, size, the file's own root).
        let content_id = w.address();
        let generated = crate::auth::now_ms();
        let manifest = json!({
            "content_id": content_id,
            "log": log_summary,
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
            // Signed by the evidence key (Ed25519 and ML-DSA-65), apart from the receipt key.
            let statement = format!("{STATEMENT}{digest}");
            // The receipt key signs it too, so that key alone is enough to trust the pack's others.
            let sig = l.sign_pack(&statement)?;
            w.zip.start_file("manifest.sig.json", options(false))?;
            w.zip.write_all(&serde_json::to_vec_pretty(&sig)?)?;
            // The same as COSE_Sign1 messages over manifest.json (detached payload).
            use alephgrid_auth::cbor::Value as C;
            for (key, kid) in l.evidence_cose() {
                let protected = vec![
                    (C::int(alephgrid_auth::cose::H_CTY), C::text("application/json")),
                    (C::int(alephgrid_auth::cose::H_KID), C::Bytes(kid.as_bytes().to_vec())),
                    (C::int(alephgrid_auth::cose::H_CWT), C::Map(vec![(C::int(alephgrid_auth::cose::CWT_ISS), C::text(l.origin())), (C::int(alephgrid_auth::cose::CWT_SUB), C::text(&format!("evidence/{content_id}")))])),
                ];
                let m = alephgrid_auth::cose::Sign1::sign(&key, protected, vec![], &manifest_bytes, true)?;
                let name = if key.alg() == alephgrid_auth::cose::ALG_ML_DSA_65 { "manifest.mldsa.cose" } else { "manifest.cose" };
                w.zip.start_file(name, options(false))?;
                w.zip.write_all(&m.encode())?;
            }
        }
        w.zip.finish()?;

        // Record that this pack was given out.
        let workbook = (!scope.whole_space).then(|| scope.workbooks[0].0.clone());
        let detail = json!({ "from_ms": from, "to_ms": to, "manifest_sha256": digest, "workbooks": ids.len(), "receipts": receipts });
        state.auth.audit(p, "evidence_exported", Some(&scope.space.org_id), Some(&scope.space.id), workbook.as_deref(), detail.clone());
        let receipt = state.auth.receipt("evidence", Some(&scope.space.id), workbook.as_deref(), &p.actor(), json!({ "manifest_sha256": digest, "content_id": content_id, "from_ms": from, "to_ms": to, "scope": if scope.whole_space { "space" } else { "workbook" } })).map(|r| r.seq);
        let day = |ms: u64| ledger::chrono_like(ms)[..10].to_string();
        let label = if scope.whole_space { format!("space-{}", scope.space.id) } else { format!("workbook-{}", scope.workbooks[0].0) };
        let filename = format!("alephgrid-evidence-{label}-{}-to-{}-{content_id}.zip", day(from), day(to));
        let file = std::fs::File::open(&path)?;
        Ok(Built { file, filename, receipt, content_id })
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
| `manifest.json` | What the pack covers, counts, notes, its content id, and every other file with its SHA-256, its own Merkle root and its proof |
| `manifest.sig.json` | The evidence key signs `alephgrid-evidence\n` + the SHA-256 of `manifest.json` (Ed25519 and ML-DSA-65). The receipt key signs the same, under `receipts` |
| `manifest.cose`, `manifest.mldsa.cose` | The same signatures as COSE_Sign1 messages (RFC 9052) over `manifest.json` |
| `keys/` | The public keys: receipts, checkpoints (`log.pub.json`, with the C2SP verifier key), evidence, and `signing-keys.json`: every key and its use, signed by the root key (SLH-DSA) |
| `receipts/chain.jsonl` | Every receipt written in the period, in order. Receipts of this scope are in full; others are stubs with only their number, `prev`, `hash`, Ed25519 signature and leaf hash |
| `log/checkpoint.txt` | A checkpoint of the receipt log that covers the period (C2SP signed note, with witness cosignatures) |
| `log/range.json` | The hashes left and right of the period's receipts in the log's Merkle tree |
| `log/sealed/` | Sealed checkpoints made in the period (also signed with ML-DSA-65 and SLH-DSA) and their public anchors: RFC 3161 time-stamp responses (`.tsr`) and OpenTimestamps proofs (`.ots`) |
| `changesets/<workbook>.json` | Changesets created or decided in the period, as stored: the operation, the effect with redline samples, state, who decided and when, and any check results |
| `decisions.json` | Agent proposals and their decisions, approvals given under approval rules (each bound to the effect digest approved), and the audit events of decisions |
| `history/<workbook>.json` | Every committed change in the period: revision, who, what (the workbook keeps its newest 10,000) |
| `checks_and_locks/<workbook>/…` | The workbook's checks and period locks with their proofs, and `verified_now.json`: each lock verified and each check run when the pack was made |
| `policy/approval_rules.json` | The space's approval rules in force now and when the period began, and every change in the period, with digests |
| `audit.jsonl` | The audit log of this scope in the period |
| `members.json`, `people.json`, `agents.json` | Who had which role when the pack was made; the people and agents the pack names |
| `verify_receipts.py` | A checker that needs only Python 3 (and the `cryptography` package for signatures) |

## How the receipts work

Each receipt holds `body` (canonical JSON of what happened), `prev` (the hash of the receipt before
it) and `hash = SHA-256(prev + "\n" + body)`. `sig` is an Ed25519 signature over the text of
`hash`; `pq_sig` is an ML-DSA-65 signature over it with the context `alephgrid-receipt`. Removing,
reordering or editing any receipt breaks the chain.

Every receipt is also a leaf of the receipt log, an RFC 9162 Merkle tree: the leaf is the canonical
JSON of `{{at_ms, hash, ids, kind, seq, type: "alephgrid-receipt/v2"}}`, where `ids` is the hex SHA-256
of `alephgrid-leaf-ids/v1`, a newline, the receipt's `id_salt`, a newline and the canonical JSON
`{{actor, space_id, workbook}}`. Receipts without `id_salt` (written before it existed) have the leaf
`{{actor, at_ms, hash, kind, seq, space_id, type: "alephgrid-receipt/v1", workbook}}`. A
checkpoint names the tree's size and root and is signed by the checkpoint key; witnesses the
customer runs cosign only checkpoints consistent with those they saw before. The period's leaves,
with the hashes in `log/range.json`, rebuild the checkpoint's root: the receipts here are exactly
those the log committed to, and anyone holding a later checkpoint can ask for a consistency proof.

## Content addressing

The pack's content id (`content_id` in the manifest, and in the file name) is the Merkle root over
one entry per file, `path + "\n" + bytes + "\n" + root + "\n"`, in path order. A file's `root` is
the Merkle root over its 64 KiB chunks. Any single file can be checked alone: hash it into its root,
then follow its `proof` to the content id, which the evidence key signs through the manifest.

## How to verify

1. **Trust the keys first.** Compare `keys/` with the server's `/.well-known/alephgrid/` documents,
   or with copies you kept earlier, and check `keys/signing-keys.json` against the root key.
2. **With Alephgrid:** `alephgrid evidence verify <this zip> [--keys signing-keys.json | --public-key receipts.pub]`. It checks
   the manifest signatures (Ed25519, ML-DSA-65, COSE), every file and the content id, the receipt
   chain, the range proof against the checkpoint, the checkpoint's signature and the anchors.
   `--only <path>` checks one file alone.
3. **Without Alephgrid:** unzip, then `python3 verify_receipts.py`. It checks every file against the
   manifest and the content id, the chain, the range proof against the checkpoint, and, with
   `pip install cryptography`, the Ed25519 signatures of the manifest, the receipts and the
   checkpoint.
4. **Public anchors:** `openssl ts -verify -data log/sealed/<size>.checkpoint -in log/sealed/<size>.tsr
   -CAfile <the authority's CA>`; `ots verify -f log/sealed/<size>.checkpoint log/sealed/<size>.checkpoint.<n>.ots`.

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

Checks every file against manifest.json and the pack's content id, the receipt chain in
receipts/chain.jsonl (numbers, links and hashes), and that the period's receipts rebuild the root
of the checkpoint in log/checkpoint.txt. With the `cryptography` package it also checks the
Ed25519 signatures of the manifest, of every receipt and of the checkpoint. Exits 1 when anything
is wrong.
"""
import base64
import hashlib
import json
import os
import sys

root = os.path.dirname(os.path.abspath(__file__))


def path(p):
    return os.path.join(root, *p.split("/"))


def H(b):
    return hashlib.sha256(b).digest()


def leaf(b):
    return H(b"\x00" + b)


def node(l, r):
    return H(b"\x01" + l + r)


def file_digests(p):
    whole, leaves = hashlib.sha256(), []
    with open(p, "rb") as f:
        while True:
            chunk = f.read(65536)
            if not chunk:
                break
            whole.update(chunk)
            leaves.append(leaf(chunk))
    return whole.hexdigest(), mth(leaves).hex()


def mth(hashes):
    """RFC 9162 root over leaf hashes."""
    if not hashes:
        return H(b"")
    if len(hashes) == 1:
        return hashes[0]
    k = 1
    while k * 2 < len(hashes):
        k *= 2
    return node(mth(hashes[:k]), mth(hashes[k:]))


def compact_root(left, leaves, right_sizes, right):
    """Rebuild a root from the subtree hashes left of a run, the run's leaves, and the aligned
    subtrees right of it (largest first on the left)."""
    stack = []  # (size, hash)
    size = 0
    for bit, h in left:
        stack.append((bit, h))
        size += bit
    def push(count, h):
        nonlocal size
        cur = (count, h)
        while stack and stack[-1][0] == cur[0]:
            s, top = stack.pop()
            cur = (s * 2, node(top, cur[1]))
        stack.append(cur)
        size += count
    for h in leaves:
        push(1, h)
    for count, h in zip(right_sizes, right):
        push(count, h)
    h = stack[-1][1]
    for _, l in reversed(stack[:-1]):
        h = node(l, h)
    return h


def cover(begin, end):
    out, at = [], begin
    while at < end:
        p = 1 << ((end - at).bit_length() - 1)
        align = p if at == 0 else (at & -at)
        p = min(align, p)
        out.append(p)
        at += p
    return out


problems = []
with open(path("manifest.json"), "rb") as f:
    manifest_bytes = f.read()
manifest = json.loads(manifest_bytes)
entries = []
for entry in manifest["files"]:
    p = path(entry["path"])
    if not os.path.isfile(p):
        problems.append("missing: " + entry["path"])
        continue
    sha, froot = file_digests(p)
    if sha != entry["sha256"]:
        problems.append("changed: " + entry["path"])
    if "root" in entry:
        if froot != entry["root"]:
            problems.append("its Merkle root does not match: " + entry["path"])
        entries.append(leaf(("%s\n%d\n%s\n" % (entry["path"], entry["bytes"], entry["root"])).encode()))
if "content_id" in manifest:
    if mth(entries).hex() != manifest["content_id"]:
        problems.append("the files do not add up to the pack's content id")

Ed25519PublicKey = None
try:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
except ImportError:
    print("note: `cryptography` is not installed; signatures are not checked")


def key(hex_or_none):
    if Ed25519PublicKey is None or not hex_or_none:
        return None
    return Ed25519PublicKey.from_public_bytes(bytes.fromhex(hex_or_none))


def signed(public, sig, data):
    if public is None:
        return True
    try:
        public.verify(sig, data)
        return True
    except Exception:
        return False


def load(name):
    try:
        with open(path(name)) as f:
            return json.load(f)
    except FileNotFoundError:
        return None


receipt_keys = load("keys/receipts.pub.json") or {}
ring = {}
for doc in [receipt_keys] + list(receipt_keys.get("previous", [])):
    if doc.get("public_key"):
        ring[doc.get("kid")] = key(doc["public_key"])

if os.path.isfile(path("manifest.sig.json")):
    with open(path("manifest.sig.json")) as f:
        sig = json.load(f)
    statement = b"alephgrid-evidence\n" + hashlib.sha256(manifest_bytes).hexdigest().encode()
    signer = (load("keys/evidence.pub.json") or {}) if sig.get("key") == "evidence" else receipt_keys
    if sig.get("statement", "").encode() != statement:
        problems.append("manifest.sig.json signs another manifest")
    elif not signed(key(signer.get("public_key")), bytes.fromhex(sig["sig"]), statement):
        problems.append("the manifest signature does not verify")
else:
    problems.append("missing: manifest.sig.json")

count = full = 0
prev = expected = None
first = None
leaves = []
chain = path("receipts/chain.jsonl")
if os.path.isfile(chain):
    with open(chain, encoding="utf-8") as f:
        for line in f:
            if not line.strip():
                continue
            e = json.loads(line)
            n = e["seq"]
            if expected is None:
                expected, prev, first = n, e["prev"], n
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
                if e.get("id_salt") is not None:
                    ids = json.dumps({"actor": e.get("actor"), "space_id": e.get("space_id"), "workbook": e.get("workbook")},
                                     sort_keys=True, separators=(",", ":"), ensure_ascii=False)
                    ids = hashlib.sha256(("alephgrid-leaf-ids/v1\n" + e["id_salt"] + "\n" + ids).encode("utf-8")).hexdigest()
                    entry = {"at_ms": e.get("at_ms"), "hash": e["hash"], "ids": ids, "kind": e.get("kind"), "seq": n, "type": "alephgrid-receipt/v2"}
                else:
                    entry = {"actor": e.get("actor"), "at_ms": e.get("at_ms"), "hash": e["hash"], "kind": e.get("kind"), "seq": n,
                             "space_id": e.get("space_id"), "type": "alephgrid-receipt/v1", "workbook": e.get("workbook")}
                if leaves is not None: leaves.append(leaf(json.dumps(entry, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")))
            elif "leaf_hash" in e and leaves is not None:
                leaves.append(bytes.fromhex(e["leaf_hash"]))
            else:
                leaves = None  # a stub from before the log: the run cannot be rebuilt
            public = ring.get(e["kid"]) if ring else None
            if Ed25519PublicKey is not None and ring and e["kid"] not in ring:
                problems.append("entry %d: signed with an unknown key %s" % (n, e["kid"]))
            elif not signed(public, bytes.fromhex(e["sig"]), e["hash"].encode()):
                problems.append("entry %d: the signature does not verify" % n)
            prev, expected, count = e["hash"], n + 1, count + 1

checked_log = False
rng = load("log/range.json")
if rng and os.path.isfile(path("log/checkpoint.txt")) and leaves is not None and count:
    with open(path("log/checkpoint.txt"), encoding="utf-8") as f:
        note = f.read()
    text, _, sigs = note.rpartition("\n\n")
    text += "\n"
    origin, size, root_b64 = text.split("\n")[:3]
    want = base64.b64decode(root_b64)
    b = lambda xs: [base64.b64decode(x) for x in xs]
    left_sizes = [1 << i for i in reversed(range(64)) if rng["begin"] & (1 << i)]
    got = compact_root(list(zip(left_sizes, b(rng["left"]))), leaves, cover(rng["end"], int(size)), b(rng["right"]))
    if int(size) != rng["checkpoint_size"] or rng["begin"] != first - 1 or rng["end"] != first - 1 + count:
        problems.append("log/range.json is for another run of receipts or another checkpoint")
    elif got != want:
        problems.append("the period's receipts do not rebuild the checkpoint's root")
    else:
        checked_log = True
    log_keys = load("keys/log.pub.json") or {}
    pk = (log_keys.get("ed25519") or {}).get("public_key")
    if pk and Ed25519PublicKey is not None:
        kid = hashlib.sha256(origin.encode() + b"\n\x01" + bytes.fromhex(pk)).digest()[:4]
        ok = False
        for line in sigs.splitlines():
            if not line.startswith("— "):
                continue
            name, _, s = line[2:].partition(" ")
            raw = base64.b64decode(s)
            if name == origin and raw[:4] == kid and signed(key(pk), raw[4:], text.encode()):
                ok = True
        if not ok:
            problems.append("the checkpoint is not signed by the log key")

print("%d file(s) checked, %d receipt(s) in the chain (%d in full)%s" % (len(manifest["files"]), count, full,
      ", the log's checkpoint rebuilt from them" if checked_log else ""))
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
    pub format: u64,
    pub files: usize,
    pub receipts: usize,
    pub receipts_in_full: usize,
    pub pq_checked: usize,
    /// The content id, when the pack has one and its files add up to it.
    pub content_id: Option<String>,
    /// The size of the log checkpoint the period's receipts rebuilt.
    pub checkpoint: Option<u64>,
    /// Signatures checked besides the receipts' (manifest, COSE, checkpoints, key list).
    pub signatures: usize,
    pub anchors: usize,
    pub problems: Vec<String>,
    pub notes: Vec<String>,
}

fn key_hex(doc: &Value) -> Option<String> {
    doc["public_key"].as_str().map(str::to_string)
}

/// The files of a pack that hold keys.
const KEY_FILES: [&str; 4] = ["keys/receipts.pub.json", "keys/evidence.pub.json", "keys/log.pub.json", "keys/signing-keys.json"];

/// Which key a pack's manifest was found to be signed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignedBy {
    Receipts,
    Evidence,
}

/// Whether the key `given` (a key document with its retired keys, or a hex key) signed this
/// manifest, as the receipt key or as the evidence key. The manifest names every key file with
/// its SHA-256, so a key that signed it vouches for the other keys in the pack. Returns the
/// document of the key that signed. A post-quantum key in that document must have signed too
/// (packs signed by one key only may predate those signatures).
fn vouched(given: &Value, sig: &Value, statement: &str) -> Option<(SignedBy, Value)> {
    let mut docs = vec![given];
    docs.extend(given["previous"].as_array().into_iter().flatten());
    let own = if sig["key"] == "evidence" { SignedBy::Evidence } else { SignedBy::Receipts };
    [(SignedBy::Receipts, &sig["receipts"]), (own, sig)].into_iter().find_map(|(by, s)| {
        docs.iter().find_map(|d| {
            let k = key_hex(d).or_else(|| d.as_str().map(str::to_string))?;
            ledger::verify_statement(&k, statement.as_bytes(), s["sig"].as_str()?).ok()?;
            if let Some(pq) = d["pq"]["public_key"].as_str() {
                match s["pq_sig"].as_str() {
                    Some(h) => alephgrid_auth::pq::verify(&alephgrid_auth::unhex(pq)?, ledger::EVIDENCE_CONTEXT, statement.as_bytes(), &alephgrid_auth::unhex(h)?).then_some(())?,
                    None if sig["receipts"].is_null() => {}
                    None => return None,
                }
            }
            Some((by, (*d).clone()))
        })
    })
}

/// Check one file alone against the manifest: its SHA-256, its Merkle root, and its proof up
/// to the content id. The other files need not be present.
fn check_one(src: &mut Source, manifest: &Value, name: &str, report: &mut PackReport) -> Result<()> {
    let f = manifest["files"].as_array().into_iter().flatten().find(|f| f["path"] == name).ok_or_else(|| anyhow!("the manifest lists no file {name:?}"))?;
    let bytes = src.read(name)?.ok_or_else(|| anyhow!("{name} is not in the pack"))?;
    let (root, sha, n) = alephgrid_auth::merkle::file_root(&bytes[..])?;
    if Some(alephgrid_auth::hex(&sha).as_str()) != f["sha256"].as_str() {
        report.problems.push(format!("changed: {name}"));
    }
    if let (Some(id), Some(r)) = (manifest["content_id"].as_str(), f["root"].as_str()) {
        if alephgrid_auth::hex(&root) != r {
            report.problems.push(format!("{name}: its Merkle root does not match"));
        }
        let proof: Vec<_> = f["proof"].as_array().into_iter().flatten().map(|h| alephgrid_auth::merkle::unb64_hash(h.as_str().unwrap_or(""))).collect::<Result<_>>()?;
        let entry = alephgrid_auth::merkle::file_entry(name, n, &root);
        let total = manifest["files"].as_array().map(|a| a.len()).unwrap_or(0) as u64;
        if !alephgrid_auth::merkle::verify_inclusion(&alephgrid_auth::merkle::leaf_hash(entry.as_bytes()), f["index"].as_u64().unwrap_or(u64::MAX), total, &proof, &alephgrid_auth::merkle::unhex_hash(id)?) {
            report.problems.push(format!("{name}: its proof does not lead to the content id"));
        } else {
            report.content_id = Some(id.to_string());
        }
    }
    report.files = 1;
    Ok(())
}

/// Check a pack: the manifest's signatures (with the keys given, else the pack's own; a single
/// key given must have signed the manifest, which vouches for the pack's other keys), every
/// file's SHA-256 and Merkle root and the content id, the receipt chain, the period's receipts
/// against the log's checkpoint, and the anchors. Packs of format 1 (signed with the receipt key,
/// before the log existed) are checked as they were made. With `only`, one file alone.
pub fn verify_pack(path: &Path, public: Option<&str>) -> Result<PackReport> {
    verify_pack_with(path, public, None, None)
}

/// [`verify_pack`] with a trusted key list (`signing-keys.json`) and, with `only`, one file alone.
pub fn verify_pack_with(path: &Path, public: Option<&str>, keys_doc: Option<&Value>, only: Option<&str>) -> Result<PackReport> {
    let mut src = Source::open(path)?;
    let mut report = PackReport::default();
    let manifest_bytes = src.read("manifest.json")?.ok_or_else(|| anyhow!("no manifest.json: not an evidence pack"))?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes).context("unreadable manifest.json")?;
    if manifest["pack"] != "alephgrid-evidence" {
        bail!("manifest.json is not an evidence pack's");
    }
    report.format = manifest["format"].as_u64().unwrap_or(0);
    if report.format > PACK_FORMAT as u64 {
        bail!("pack format {} needs a newer Alephgrid", manifest["format"]);
    }
    let read_json = |src: &mut Source, name: &str| -> Result<Value> {
        Ok(match src.read(name)? {
            Some(b) => serde_json::from_slice(&b)?,
            None => Value::Null,
        })
    };
    // Keys: given (a receipts.pub document or hex, or a signed key list), else the pack's own.
    let pack_receipts = read_json(&mut src, "keys/receipts.pub.json")?;
    let pack_evidence = read_json(&mut src, "keys/evidence.pub.json")?;
    let pack_log = read_json(&mut src, "keys/log.pub.json")?;
    let given = public.map(ledger::key_doc).transpose()?;
    let digest = sha_hex(&manifest_bytes);
    let statement = format!("{STATEMENT}{digest}");
    let pack_sig = src.read("manifest.sig.json")?;
    // One key given: it must have signed the manifest. The pack's own word for its other keys
    // is worth nothing, since whoever forges a pack writes that too.
    let mut signed_by = None;
    if let (None, Some(g)) = (keys_doc, &given) {
        let sig = pack_sig.as_deref().map(serde_json::from_slice::<Value>).transpose()?.unwrap_or(Value::Null);
        signed_by = vouched(g, &sig, &statement);
        if signed_by.is_none() {
            report.problems.push("the key you gave did not sign this pack, so the evidence and log keys in it are not proven; a pack made by 0.5.1 or earlier needs --keys (the server's signing-keys.json)".into());
        }
        for name in KEY_FILES {
            let Some(b) = src.read(name)? else { continue };
            let listed = manifest["files"].as_array().into_iter().flatten().any(|f| f["path"] == name && f["sha256"].as_str() == Some(sha_hex(&b).as_str()));
            if !listed {
                report.problems.push(format!("{name} is not the file the manifest names"));
            }
        }
    }
    let evidence_given = matches!(signed_by, Some((SignedBy::Evidence, _)));
    let (receipts_doc, evidence_doc, log_doc) = match (keys_doc, &given) {
        (Some(k), _) => (k["keys"]["receipts"].clone(), k["keys"]["evidence"].clone(), k["keys"]["checkpoints"].clone()),
        (None, Some(_)) if evidence_given => (pack_receipts.clone(), pack_evidence.clone(), pack_log.clone()),
        (None, Some(g)) => (g.clone(), pack_evidence.clone(), pack_log.clone()),
        (None, None) => {
            report.notes.push("checked with the keys inside the pack; pass --keys (the server's signing-keys.json) or --public-key to trust them".into());
            (pack_receipts.clone(), pack_evidence.clone(), pack_log.clone())
        }
    };
    if let (Some(g), Some(pk)) = (given.as_ref().and_then(|g| key_hex(g).or(g.as_str().map(str::to_string))), key_hex(&pack_receipts)) {
        let retired = given.iter().flat_map(|g| g["previous"].as_array().into_iter().flatten()).any(|d| key_hex(d).as_deref() == Some(pk.as_str()));
        if g.trim() != pk && !retired && !evidence_given {
            report.problems.push("the pack's keys/receipts.pub.json is not the key you gave".into());
        }
    }
    if keys_doc.is_some() && key_hex(&pack_evidence).is_some() && key_hex(&pack_evidence) != key_hex(&evidence_doc) {
        report.problems.push("the pack's evidence key is not the one in the key list".into());
    }
    // The manifest's signature: the evidence key from format 2, the receipt key before.
    match pack_sig {
        Some(b) => {
            let sig: Value = serde_json::from_slice(&b)?;
            let signer = match &signed_by {
                _ if sig["key"] == "evidence" => &evidence_doc,
                Some((SignedBy::Receipts, d)) => d,
                _ => &receipts_doc,
            };
            if sig["statement"].as_str() != Some(statement.as_str()) {
                report.problems.push("manifest.sig.json signs another manifest".into());
            } else {
                match key_hex(signer).or_else(|| signer.as_str().map(str::to_string)) {
                    Some(k) => match ledger::verify_statement(&k, statement.as_bytes(), sig["sig"].as_str().unwrap_or("")) {
                        Ok(()) => report.signatures += 1,
                        Err(e) => report.problems.push(format!("the manifest signature: {e:#}")),
                    },
                    None => report.problems.push("no public key to check the manifest signature with".into()),
                }
                if let (Some(pk), Some(s)) = (signer["pq"]["public_key"].as_str().and_then(alephgrid_auth::unhex), sig["pq_sig"].as_str().and_then(alephgrid_auth::unhex)) {
                    let ctx: &[u8] = if sig["key"] == "evidence" { ledger::EVIDENCE_CONTEXT } else { b"alephgrid-evidence" };
                    if alephgrid_auth::pq::verify(&pk, ctx, statement.as_bytes(), &s) {
                        report.signatures += 1;
                    } else {
                        report.problems.push("the manifest's ML-DSA-65 signature does not verify".into());
                    }
                }
            }
        }
        None => report.problems.push("no manifest.sig.json: the manifest is not signed".into()),
    }
    for (name, field) in [("manifest.cose", "public_key"), ("manifest.mldsa.cose", "pq")] {
        let Some(b) = src.read(name)? else { continue };
        let pk = if field == "pq" { evidence_doc["pq"]["public_key"].as_str() } else { evidence_doc["public_key"].as_str() };
        match (alephgrid_auth::cose::Sign1::decode(&b), pk.and_then(alephgrid_auth::unhex)) {
            (Ok(m), Some(pk)) => match m.verify(&pk, Some(&manifest_bytes)) {
                Ok(()) => report.signatures += 1,
                Err(e) => report.problems.push(format!("{name}: {e:#}")),
            },
            (Err(e), _) => report.problems.push(format!("{name}: {e:#}")),
            (_, None) => report.notes.push(format!("{name}: no evidence key to check it with")),
        }
    }
    if let Some(k) = keys_doc {
        match crate::governance::signing::verify_manifest(k, None) {
            Ok(()) => report.signatures += 1,
            Err(e) => report.problems.push(format!("the key list: {e:#}")),
        }
    }
    if let Some(name) = only {
        check_one(&mut src, &manifest, name, &mut report)?;
        return Ok(report);
    }
    // Every file, and the content id over them.
    let mut entries = Vec::new();
    for f in manifest["files"].as_array().cloned().unwrap_or_default() {
        let name = f["path"].as_str().unwrap_or("");
        report.files += 1;
        match src.read(name)? {
            None => report.problems.push(format!("missing: {name}")),
            Some(b) => {
                let (root, sha, n) = alephgrid_auth::merkle::file_root(&b[..])?;
                if Some(alephgrid_auth::hex(&sha).as_str()) != f["sha256"].as_str() {
                    report.problems.push(format!("changed: {name}"));
                }
                if let Some(r) = f["root"].as_str() {
                    if alephgrid_auth::hex(&root) != r {
                        report.problems.push(format!("{name}: its Merkle root does not match"));
                    }
                    entries.push(alephgrid_auth::merkle::file_entry(name, n, &root));
                }
            }
        }
    }
    if let Some(id) = manifest["content_id"].as_str() {
        if alephgrid_auth::hex(&alephgrid_auth::merkle::content_id(&entries).0) == id {
            report.content_id = Some(id.to_string());
        } else {
            report.problems.push("the files do not add up to the pack's content id".into());
        }
    }
    // The chain, and the log's checkpoint rebuilt from the period's leaves.
    let mut segment: Vec<ChainEntry> = Vec::new();
    if let Some(chain) = src.read("receipts/chain.jsonl")? {
        let text = String::from_utf8(chain).context("receipts/chain.jsonl is not UTF-8")?;
        segment = text.lines().filter(|l| !l.trim().is_empty()).enumerate().map(|(i, l)| serde_json::from_str(l).with_context(|| format!("receipts/chain.jsonl line {}", i + 1))).collect::<Result<_>>()?;
        if !segment.is_empty() {
            let ring = match ledger::Keyring::from_doc(&receipts_doc) {
                Ok(r) => r,
                Err(e) => {
                    report.problems.push(format!("receipt keys: {e:#}"));
                    return Ok(report);
                }
            };
            match ledger::verify_segment_ring(&segment, &ring) {
                Ok(r) => {
                    report.receipts = r.full + r.stubs;
                    report.receipts_in_full = r.full;
                    report.pq_checked = r.pq_checked;
                }
                Err(e) => report.problems.push(format!("receipts: {e:#}")),
            }
            // Every key rotation carries the root key's signature. The root keys are those of
            // the list given, else of the list in the pack (vouched for with the other keys).
            let list = match keys_doc {
                Some(k) => k.clone(),
                None => read_json(&mut src, "keys/signing-keys.json")?,
            };
            let mut roots = crate::governance::signing::roots_of(&list);
            let rotations: Vec<&ChainEntry> = segment.iter().filter(|e| e.kind.as_deref() == Some("key")).collect();
            if roots.is_empty() && !rotations.is_empty() {
                report.notes.push("the pack has no list of keys, so the root key's signatures on its key rotations were not checked".into());
            }
            let known = !roots.is_empty();
            for e in rotations.into_iter().filter(|_| known) {
                match crate::governance::signing::check_rotation_receipt(e.seq, e.body.as_deref().unwrap_or(""), &mut roots) {
                    Ok(()) => {}
                    Err(e) => report.problems.push(format!("receipts: {e:#}")),
                }
            }
        }
    }
    if let (Some(note_bytes), Value::Object(_)) = (src.read("log/checkpoint.txt")?, read_json(&mut src, "log/range.json")?) {
        let range = read_json(&mut src, "log/range.json")?;
        let checked = (|| -> Result<u64> {
            let note = alephgrid_auth::note::Note::parse(std::str::from_utf8(&note_bytes)?)?;
            let cp = alephgrid_auth::note::Checkpoint::parse(&note.text)?;
            let hashes = |k: &str| -> Result<Vec<alephgrid_auth::merkle::Hash>> { range[k].as_array().into_iter().flatten().map(|h| alephgrid_auth::merkle::unb64_hash(h.as_str().unwrap_or(""))).collect() };
            let r = alephgrid_auth::merkle::Range { begin: range["begin"].as_u64().unwrap_or(0), end: range["end"].as_u64().unwrap_or(0), size: cp.size, left: hashes("left")?, right: hashes("right")? };
            let first = segment.first().map(|e| e.seq).ok_or_else(|| anyhow!("no receipts"))?;
            if r.begin != first - 1 || r.end != first - 1 + segment.len() as u64 {
                bail!("log/range.json is for another run of receipts");
            }
            let leaves = segment.iter().map(ChainEntry::leaf).collect::<Result<Vec<_>>>()?;
            if r.root(leaves)? != cp.root {
                bail!("the period's receipts do not rebuild the checkpoint's root");
            }
            report.signatures += crate::governance::selfcheck::verify_checkpoint(&note, &log_doc, false)? as usize;
            Ok(cp.size)
        })();
        match checked {
            Ok(size) => report.checkpoint = Some(size),
            Err(e) => report.problems.push(format!("the receipt log: {e:#}")),
        }
    } else if report.format >= 2 && !segment.is_empty() {
        report.problems.push("a format 2 pack with receipts has no log checkpoint".into());
    }
    // Sealed checkpoints and their anchors.
    let index = read_json(&mut src, "log/sealed/index.json")?;
    for s in index["sealed"].as_array().into_iter().flatten() {
        let (Some(note_bytes), Some(text)) = (src.read(s["note"].as_str().unwrap_or(""))?, src.read(s["checkpoint"].as_str().unwrap_or(""))?) else {
            report.problems.push(format!("sealed checkpoint {}: files missing", s["size"]));
            continue;
        };
        let res = (|| -> Result<usize> {
            let note = alephgrid_auth::note::Note::parse(std::str::from_utf8(&note_bytes)?)?;
            if note.text.as_bytes() != text.as_slice() {
                bail!("its .checkpoint file is not its text");
            }
            let mut n = crate::governance::selfcheck::verify_checkpoint(&note, &log_doc, true)? as usize;
            for a in s["anchors"].as_array().into_iter().flatten() {
                let bytes = src.read(a["file"].as_str().unwrap_or(""))?.ok_or_else(|| anyhow!("anchor file missing"))?;
                let digest: [u8; 32] = Sha256::digest(&text).into();
                match a["kind"].as_str() {
                    Some("rfc3161") => {
                        crate::governance::anchors::check_token(&bytes, &digest, None)?;
                    }
                    Some("ots") => {
                        let (d, _) = crate::governance::anchors::ots::parse_file(&bytes)?;
                        if d != digest {
                            bail!("an OpenTimestamps file is for another checkpoint");
                        }
                    }
                    _ => continue,
                }
                n += 1;
                report.anchors += 1;
            }
            Ok(n)
        })();
        match res {
            Ok(n) => report.signatures += n,
            Err(e) => report.problems.push(format!("sealed checkpoint {}: {e:#}", s["size"])),
        }
    }
    Ok(report)
}

/// `alephgrid evidence verify PACK [--public-key HEX_OR_FILE] [--keys signing-keys.json] [--only PATH] [--json]`.
pub fn command(args: Vec<String>) -> Result<()> {
    let usage = "usage: alephgrid evidence verify PACK [--keys FILE] [--public-key HEX_OR_FILE] [--only PATH] [--json]\n  PACK: the zip archive, or the directory it was unzipped into\n  --keys: the server's signing-keys.json (/.well-known/alephgrid/signing-keys.json) you trust\n  --public-key: the receipt key you trust, or the evidence key (the hex, or the receipts.pub or evidence.pub document); it must have signed the pack, and vouches for the pack's other keys\n  --only: check one file alone against the manifest and the content id\n  default keys: the pack's own";
    let mut it = args.into_iter();
    if it.next().as_deref() != Some("verify") {
        bail!(usage);
    }
    let rest: Vec<String> = it.collect();
    let flag = |name: &str| rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1)).cloned();
    let key = flag("--public-key");
    let keys = flag("--keys").map(|f| -> Result<Value> { Ok(serde_json::from_str(&std::fs::read_to_string(&f).with_context(|| format!("reading {f}"))?)?) }).transpose()?;
    let only = flag("--only");
    let values: Vec<String> = ["--public-key", "--keys", "--only"].iter().filter_map(|f| flag(f)).collect();
    let pack = rest.iter().find(|a| !a.starts_with("--") && !values.contains(a)).ok_or_else(|| anyhow!(usage))?;
    let report = verify_pack_with(Path::new(pack), key.as_deref(), keys.as_ref(), only.as_deref())?;
    if rest.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        match &only {
            Some(name) => println!("{name}: checked alone against the manifest{}", report.content_id.as_deref().map(|c| format!(" and the content id {c}")).unwrap_or_default()),
            None => {
                println!("{} file(s) checked against the manifest{}", report.files, report.content_id.as_deref().map(|c| format!("; they add up to the content id {c}")).unwrap_or_default());
                println!("{} receipt(s) in the chain, {} in full, {} with the post-quantum signature checked", report.receipts, report.receipts_in_full, report.pq_checked);
                if let Some(c) = report.checkpoint {
                    println!("the period's receipts rebuild the root of log checkpoint {c}");
                }
                if report.anchors > 0 {
                    println!("{} public anchor(s) checked", report.anchors);
                }
            }
        }
        println!("{} other signature(s) checked (manifest, COSE, checkpoints, key list)", report.signatures);
        for n in &report.notes {
            println!("note: {n}");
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
