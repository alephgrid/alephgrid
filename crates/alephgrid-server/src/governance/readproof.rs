//! Read proof on the server (docs/GOVERNED_SCALE_PLAN.md I1; the engine side is
//! `alephgrid_core::readproof`).
//!
//! * [`record`]: every pinned agent read of a workbook becomes a leaf of the connection's run,
//!   kept in the control database (`agent_reads`, so a run spans a cluster): the tool, the
//!   SHA-256 of the request, the revision, and per table the coverage, the row count and the
//!   SHA-256 of a compressed bitmap of the `_rf_id`s returned. The bitmaps are kept beside the
//!   leaf (row ids only, never a value) for [`KEEP_MS`].
//! * [`for_proposal`]: the run's newest [`MAX_LEAVES`] reads of the workbook, their Merkle root
//!   and what they covered. The root joins the changeset's digest inputs; the capture names
//!   rows the change updates or deletes that no read returned.
//! * [`cite`]: rows the agent cites as what it relied on ("because"), checked against the
//!   proof. A proposal citing a row its run never read is refused.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use base64::Engine;
use duckdb::params;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Store;
use alephgrid_core::readproof::{self as rp, CitedRows, Coverage, CoveredTable, LeafTable, ReadLeaf, ReadProof, ReadScope, RoaringTreemap, TableRead};

/// Reads one changeset commits to (the newest of its run in the workbook).
pub const MAX_LEAVES: i64 = 200;
/// Reads kept per run and workbook.
const MAX_KEPT: i64 = 1_000;
/// How long reads and their bitmaps are kept.
pub const KEEP_MS: u64 = 30 * 86_400_000;
/// Row ids a person's view of one read lists per table.
const SHOWN_IDS: u64 = 10_000;
/// Rows one proposal may cite.
pub const MAX_CITED: usize = 1_000;

/// Rows the agent cites, as the propose tools take them.
#[derive(Debug, Clone, Deserialize)]
pub struct Cite {
    pub table: String,
    pub ids: Vec<i64>,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// Record one read of `workbook` as the next leaf of the connection's run (blocking). `sources`
/// are the read's `[{table, data_rev}]`. Returns the leaf.
#[allow(clippy::too_many_arguments)]
pub fn record(store: &Store, connection: &str, run: &str, workbook: &str, tool: &str, request_sha256: &str, revision: u64, sources: &Value, reads: &[TableRead]) -> Result<ReadLeaf> {
    let revs: HashMap<String, u64> = sources
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s.get("table")?.as_str()?.to_lowercase(), s.get("data_rev").and_then(Value::as_u64).unwrap_or(0))))
        .collect();
    let mut tables = Vec::new();
    let mut bitmaps = BTreeMap::new();
    for t in reads {
        let (rows, sha) = if t.coverage == Coverage::Table {
            (0, String::new())
        } else {
            let bytes = rp::bitmap_bytes(&t.ids);
            let sha = rp::hex(&<sha2::Sha256 as sha2::Digest>::digest(&bytes));
            bitmaps.insert(t.table.clone(), b64().encode(&bytes));
            (t.ids.len(), sha)
        };
        tables.push(LeafTable { table: t.table.clone(), data_rev: revs.get(&t.table.to_lowercase()).copied().unwrap_or(0), coverage: t.coverage, rows, bitmap_sha256: sha });
    }
    let run: String = run.chars().take(64).collect();
    let now = crate::auth::now_ms();
    store.txn_retry(|c| {
        let seq: i64 = c.query_row(
            "SELECT coalesce(max(seq), 0) + 1 FROM agent_reads WHERE connection_id = ? AND run_id = ? AND workbook = ?",
            params![connection, run, workbook],
            |r| r.get(0),
        )?;
        let leaf = ReadLeaf { seq: seq as u64, tool: tool.to_string(), request_sha256: request_sha256.to_string(), revision, tables: tables.clone(), at_ms: now };
        c.execute(
            "INSERT INTO agent_reads (connection_id, run_id, workbook, seq, at_ms, leaf, leaf_hash, bitmaps) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![connection, run, workbook, seq, now as i64, serde_json::to_string(&leaf)?, rp::hex(&leaf.hash()), serde_json::to_string(&bitmaps)?],
        )?;
        c.execute(
            "DELETE FROM agent_reads WHERE connection_id = ? AND run_id = ? AND workbook = ? AND seq <= ?",
            params![connection, run, workbook, seq - MAX_KEPT],
        )?;
        if now.is_multiple_of(50) {
            c.execute("DELETE FROM agent_reads WHERE at_ms < ?", params![now.saturating_sub(KEEP_MS) as i64])?;
        }
        Ok(leaf)
    })
}

/// The reads a proposal commits to.
pub struct RunReads {
    pub run: String,
    pub leaves: Vec<ReadLeaf>,
    pub dropped: u64,
    pub scope: ReadScope,
    pub tables: Vec<CoveredTable>,
}

impl RunReads {
    /// The proof a changeset carries, with what the capture found (`captured`: root and unread
    /// rows) and the rows the agent cited.
    pub fn proof(&self, captured: Option<ReadProof>, because: Vec<CitedRows>) -> ReadProof {
        let mut p = captured.unwrap_or_default();
        p.root = self.scope.root.clone();
        p.run = self.run.clone();
        p.leaves = self.leaves.clone();
        p.dropped = self.dropped;
        p.tables = self.tables.clone();
        p.because = because;
        p
    }
}

/// The run's newest reads of `workbook`, in order, their root and their coverage (blocking).
pub fn for_proposal(store: &Store, connection: &str, run: &str, workbook: &str) -> Result<RunReads> {
    let run: String = run.chars().take(64).collect();
    let (rows, total): (Vec<(String, String)>, i64) = store.txn(|c| {
        let total: i64 = c.query_row("SELECT count(*) FROM agent_reads WHERE connection_id = ? AND run_id = ? AND workbook = ?", params![connection, run, workbook], |r| r.get(0))?;
        let mut s = c.prepare(
            "SELECT leaf, bitmaps FROM (SELECT leaf, bitmaps, seq FROM agent_reads WHERE connection_id = ? AND run_id = ? AND workbook = ? ORDER BY seq DESC LIMIT ?) ORDER BY seq",
        )?;
        let rows = s.query_map(params![connection, run, workbook, MAX_LEAVES], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((rows.collect::<duckdb::Result<Vec<_>>>()?, total))
    })?;
    let mut leaves = Vec::with_capacity(rows.len());
    let mut coverage: HashMap<String, Option<RoaringTreemap>> = HashMap::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for (leaf, bitmaps) in rows {
        let leaf: ReadLeaf = serde_json::from_str(&leaf)?;
        let maps: BTreeMap<String, String> = serde_json::from_str(&bitmaps).unwrap_or_default();
        for t in &leaf.tables {
            let key = t.table.to_lowercase();
            names.entry(key.clone()).or_insert_with(|| t.table.clone());
            if t.coverage == Coverage::Table {
                coverage.insert(key, None);
                continue;
            }
            // A bitmap that is gone or does not match its leaf counts for nothing.
            let ids = maps.get(&t.table).and_then(|b| b64().decode(b).ok()).filter(|b| rp::hex(&<sha2::Sha256 as sha2::Digest>::digest(b)) == t.bitmap_sha256).and_then(|b| rp::bitmap_from(&b).ok());
            match (coverage.get_mut(&key), ids) {
                (Some(None), _) => {}
                (Some(Some(have)), Some(ids)) => *have |= ids,
                (None, Some(ids)) => {
                    coverage.insert(key, Some(ids));
                }
                (None, None) => {
                    coverage.insert(key, Some(RoaringTreemap::new()));
                }
                (Some(Some(_)), None) => {}
            }
        }
        leaves.push(leaf);
    }
    let tables = names
        .iter()
        .map(|(k, name)| match coverage.get(k) {
            Some(Some(ids)) => CoveredTable { table: name.clone(), whole: false, rows: ids.len() },
            _ => CoveredTable { table: name.clone(), whole: true, rows: 0 },
        })
        .collect();
    let root = rp::root_of(&leaves);
    Ok(RunReads { run, dropped: (total.max(0) as u64).saturating_sub(leaves.len() as u64), leaves, scope: ReadScope { root, coverage: Some(coverage) }, tables })
}

/// Check cited rows against what the run read.
pub fn cite(scope: &ReadScope, because: &[Cite]) -> Vec<CitedRows> {
    because
        .iter()
        .filter(|c| !c.table.trim().is_empty() && !c.ids.is_empty())
        .map(|c| {
            let mut ids = c.ids.clone();
            ids.sort_unstable();
            ids.dedup();
            let unread = ids.iter().copied().filter(|id| !scope.read(c.table.trim(), *id)).collect();
            CitedRows { table: c.table.trim().to_string(), ids, unread }
        })
        .collect()
}

/// The citations' refusal, if any cited row was never read.
pub fn refuse_unread_citations(cited: &[CitedRows]) -> Result<()> {
    let bad: Vec<String> = cited
        .iter()
        .filter(|c| !c.unread.is_empty())
        .map(|c| format!("{} row{} {}", c.table, if c.unread.len() == 1 { "" } else { "s" }, c.unread.iter().take(10).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")))
        .collect();
    if bad.is_empty() {
        return Ok(());
    }
    anyhow::bail!(crate::auth::bad_request(format!(
        "this change cites rows its run never read ({}); nothing was recorded. Read those rows first (preview_table, or a query that returns them), or leave them out of because",
        bad.join("; ")
    )))
}

/// The proof as listings, receipts and agents read it: no leaves, no bitmaps.
pub fn summary(p: Option<&ReadProof>) -> Value {
    match p {
        None => Value::Null,
        Some(p) => json!({ "root": p.root, "run": p.run, "reads": p.leaves.len(), "dropped": p.dropped, "tables": p.tables, "unread": p.unread, "because": p.because }),
    }
}

/// The proof of a changeset for people: every leaf, whether the root recomputes from the
/// leaves, each leaf's inclusion proof, and the row ids of each read while they are kept (at
/// most [`SHOWN_IDS`] per table).
pub fn people_view(store: &Store, connection: &str, workbook: &str, p: &ReadProof) -> Result<Value> {
    let hashes: Vec<[u8; 32]> = p.leaves.iter().map(ReadLeaf::hash).collect();
    let root = rp::hex(&rp::root(&hashes));
    let kept: HashMap<i64, String> = store.txn(|c| {
        let mut s = c.prepare("SELECT seq, bitmaps FROM agent_reads WHERE connection_id = ? AND run_id = ? AND workbook = ?")?;
        let rows = s.query_map(params![connection, p.run, workbook], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.collect::<duckdb::Result<HashMap<_, _>>>()?)
    })?;
    let leaves: Vec<Value> = p
        .leaves
        .iter()
        .enumerate()
        .map(|(i, leaf)| {
            let maps: BTreeMap<String, String> = kept.get(&(leaf.seq as i64)).and_then(|m| serde_json::from_str(m).ok()).unwrap_or_default();
            let tables: Vec<Value> = leaf
                .tables
                .iter()
                .map(|t| {
                    let ids = maps
                        .get(&t.table)
                        .and_then(|b| b64().decode(b).ok())
                        .filter(|b| rp::hex(&<sha2::Sha256 as sha2::Digest>::digest(b)) == t.bitmap_sha256)
                        .and_then(|b| rp::bitmap_from(&b).ok())
                        .map(|m| m.iter().take(SHOWN_IDS as usize).collect::<Vec<u64>>());
                    json!({ "table": t.table, "coverage": t.coverage, "rows": t.rows, "data_rev": t.data_rev, "bitmap_sha256": t.bitmap_sha256, "ids": ids })
                })
                .collect();
            let proof: Vec<String> = rp::inclusion_proof(&hashes, i).iter().map(|h| rp::hex(h)).collect();
            json!({ "seq": leaf.seq, "tool": leaf.tool, "request_sha256": leaf.request_sha256, "revision": leaf.revision, "at_ms": leaf.at_ms,
                    "leaf_hash": rp::hex(&hashes[i]), "inclusion_proof": proof, "tables": tables })
        })
        .collect();
    Ok(json!({ "root": p.root, "recomputed_root": root, "verified": root == p.root, "run": p.run, "dropped": p.dropped,
               "tables": p.tables, "unread": p.unread, "because": p.because, "leaves": leaves,
               "method": "Each leaf is SHA-256(0x00 || its JSON); nodes are SHA-256(0x01 || left || right), split at the largest power of two below the size (RFC 9162). Row bitmaps are roaring bitmaps of _rf_id; their SHA-256 is in the leaf." }))
}

/// `GET /api/workbooks/{id}/changesets/{changeset}/reads`: the read proof of a changeset, for
/// people who may view the workbook.
pub async fn route(
    axum::extract::State(state): axum::extract::State<crate::state::Shared>,
    axum::Extension(p): axum::Extension<crate::auth::Principal>,
    axum::extract::Path((id, cs)): axum::extract::Path<(String, String)>,
) -> crate::http::ApiResult<axum::Json<Value>> {
    let (s, pp, w) = (state.clone(), p.clone(), id.clone());
    crate::http::blocking(move || s.require_workbook(&pp, &w, crate::auth::Cap::View).map(|_| ())).await?;
    let c = super::changesets::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| wb.changeset(&cs)?.ok_or_else(|| crate::auth::not_found("no such changeset"))).await?;
    let Some(proof) = c.effect.reads.clone() else {
        return Ok(axum::Json(json!({ "root": null, "note": "This change was proposed without a read proof." })));
    };
    let connection = c.proposer.strip_prefix("agent:").unwrap_or(&c.proposer).to_string();
    let (s, w) = (state.clone(), id.clone());
    Ok(axum::Json(crate::http::blocking(move || people_view(&s.auth.store, &connection, &w, &proof)).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_are_checked_against_what_was_read() {
        let mut cov = HashMap::new();
        cov.insert("orders".to_string(), Some([1u64, 2, 3].into_iter().collect::<RoaringTreemap>()));
        let scope = ReadScope { root: String::new(), coverage: Some(cov) };
        let cited = cite(&scope, &[Cite { table: "Orders".into(), ids: vec![3, 2, 9, 9] }]);
        assert_eq!(cited[0].ids, vec![2, 3, 9]);
        assert_eq!(cited[0].unread, vec![9]);
        assert!(refuse_unread_citations(&cited).is_err());
        assert!(refuse_unread_citations(&cite(&scope, &[Cite { table: "orders".into(), ids: vec![1] }])).is_ok());
    }
}
