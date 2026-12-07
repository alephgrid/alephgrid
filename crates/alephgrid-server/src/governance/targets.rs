//! Change targets: where an approved change is written (docs/GOVERNED_SCALE_PLAN.md,
//! "Change targets").
//!
//! The ledger and its control layer do not depend on what holds the data. Whatever the
//! system of record is (a Postgres table today; a warehouse table, a SaaS record store or
//! the local workbook itself later), it is reached through one small interface,
//! [`ChangeTarget`]:
//!
//! * [`ChangeTarget::describe`]: its columns, key and a snapshot marker (where it is now).
//! * [`ChangeTarget::preview`]: check reviewed rows against it without writing anything: the
//!   digest of the rows ([`rows_digest`]) and which of them moved.
//! * [`ChangeTarget::apply`]: write the rows in one unit of work, each only if its
//!   before-image still holds (optimistic concurrency against what was reviewed), all or
//!   nothing, and together with an idempotency marker when the target allows one; returns
//!   the target's own commit id and the rows as the target holds them now ([`TargetCommit`]).
//!   Before it commits, it hands its commit id to the ledger ([`Intent::record`]), so no
//!   source change ever exists that the ledger cannot name.
//! * [`ChangeTarget::revert`]: take an applied change back with a compensating change through
//!   the same path: the [`inverse`] rows, each written only where every cell still equals the
//!   value the apply left.
//! * [`ChangeTarget::applied`] and [`ChangeTarget::status`]: what the reconciler asks after a
//!   crash: does the target hold this changeset's marker, and did this commit id commit.
//!
//! The ledger side of one write is an intent (outbox) row in the control database, written
//! before the target is touched and settled after (`sources.rs`). That makes every write
//! applied at most once and either receipted or settled by the reconciler.
//!
//! The rows are [`WritebackRows`]: every changed row by key with its before- and after-image
//! as text, produced by the preview of the operation (today the workbook's capture,
//! `alephgrid_core::sources`). A target never sees the operation, only its rows, so the same
//! review, digest and receipt work for every target. Errors keep their meaning across
//! targets: [`SourceMoved`] (a row changed since review: the changeset goes stale),
//! `SourceUnavailable` (cannot reach it now: the changeset stays pending), anything else
//! (it failed).

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

use alephgrid_core::sources::{RowChange, RowKind, SourceMoved, WritebackRows};

/// A target's shape now.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetShape {
    /// `(name, type, key)` per column, in the target's order.
    pub columns: Vec<(String, String, bool)>,
    /// Where the target is now (a Postgres snapshot, a table version, a record store's
    /// system modstamp), if it has such a marker.
    pub snapshot: Option<String>,
}

/// What a dry run against the target found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetPreview {
    /// [`rows_digest`] of the rows checked.
    pub digest: String,
    /// Positions (in the rows) of rows whose before-image no longer holds, or whose new key
    /// is already taken.
    pub moved: Vec<usize>,
    /// Rows checked (a target may check only the first ones of a large change).
    pub checked: usize,
}

/// Whether a commit id the ledger recorded committed at the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitStatus {
    Committed,
    Aborted,
    InProgress,
    /// The target no longer knows (its status was discarded).
    Unknown,
}

/// What an apply or a revert committed at the target.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetCommit {
    /// The target's own id of the commit (a Postgres transaction id, a warehouse query id, a
    /// record store's job id).
    pub id: String,
    /// When the target committed it (its clock, ISO 8601), if it says.
    pub at: Option<String>,
    pub inserted: u64,
    pub updated: u64,
    pub deleted: u64,
    /// How it was written (`row_by_row`, `temp_table`, `already_applied`, …).
    pub method: String,
    /// [`rows_digest`] of the rows written (the reviewed rows).
    pub digest: String,
    /// The digest of the rows as the target returned them after the change (its own text).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returned_digest: Option<String>,
    /// An idempotency marker was committed with the change.
    pub marker: bool,
    /// A log position at or after the commit (Postgres: the WAL position right after it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_position: Option<String>,
    /// Per row of the input, the row as the target holds it after the change, in the target's
    /// own text (for a delete: the row as it was deleted). `None` when not returned.
    #[serde(skip)]
    pub images: Vec<Option<Vec<Option<String>>>>,
    /// The target's own evidence beyond the commit id (a Snowflake query id per statement and
    /// a Time Travel check of the before-state, a BigQuery job's statistics, Salesforce record
    /// ids); `evidence` in it names what the ledger holds. Null when there is none.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub details: Value,
}

impl TargetCommit {
    /// As receipts and the review page show it.
    pub fn to_value(&self, table: &str) -> Value {
        let mut v = serde_json::json!({ "transaction": self.id, "committed_at": self.at, "inserted": self.inserted, "updated": self.updated, "deleted": self.deleted,
                            "method": self.method, "rows_digest": self.digest, "returned_digest": self.returned_digest, "marker": self.marker,
                            "log_position": self.log_position, "table": table,
                            "evidence": if self.marker { "marker row and transaction id" } else { "transaction id" } });
        if !self.details.is_null() {
            if let Some(e) = self.details.get("evidence") {
                v["evidence"] = e.clone();
            }
            v["details"] = self.details.clone();
        }
        v
    }
}

/// The connection went while the target committed: the commit id (recorded in the ledger
/// before) may or may not have committed. The intent stays open and the reconciler settles
/// it by asking the target ([`ChangeTarget::status`], [`ChangeTarget::applied`]).
#[derive(Debug)]
pub struct InDoubt(pub String);

impl std::fmt::Display for InDoubt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "in doubt: transaction {} may have committed at the source", self.0)
    }
}

impl std::error::Error for InDoubt {}

/// The [`InDoubt`] in `e`, if any. It is attached with `.context(InDoubt(..))`, which
/// [`anyhow::Error::chain`] does not show as itself (the chain holds the context wrapper and
/// then its source), so look it up with anyhow's own downcast too.
pub fn in_doubt(e: &anyhow::Error) -> Option<&InDoubt> {
    e.downcast_ref::<InDoubt>().or_else(|| e.chain().find_map(|c| c.downcast_ref::<InDoubt>()))
}

/// The ledger's side of one write: which changeset and attempt it is, and where the target
/// reports its commit id before it commits. An error from `record` makes the target roll
/// back: nothing commits there that the ledger has not named.
pub struct Intent<'a> {
    pub workbook: &'a str,
    pub changeset: &'a str,
    pub attempt: &'a str,
    pub record: &'a mut dyn FnMut(&str) -> Result<()>,
}

/// Where approved changes are written. One implementation per kind of system of record;
/// `postgres::PostgresTarget` is the first.
#[allow(async_fn_in_trait)]
pub trait ChangeTarget {
    /// `postgres`, later `snowflake`, `bigquery`, `databricks`, `salesforce`, `workbook`.
    fn kind(&self) -> &'static str;

    /// The target's columns, key and snapshot marker now.
    async fn describe(&mut self) -> Result<TargetShape>;

    /// Check `rows` against the target without writing: their digest and which moved.
    async fn preview(&mut self, rows: &WritebackRows) -> Result<TargetPreview>;

    /// The commit id under which the target holds this changeset's idempotency marker, if it
    /// keeps markers and holds one.
    async fn applied(&mut self, workbook: &str, changeset: &str) -> Result<Option<String>>;

    /// Whether `commit_id` committed.
    async fn status(&mut self, commit_id: &str) -> Result<CommitStatus>;

    /// Write `rows`, each only if its before-image still holds, all or nothing, with a marker
    /// for `intent` where the target allows one. With `reviewed`, the rows must have that
    /// digest (what a person reviewed), or nothing is written ([`SourceMoved`]).
    async fn apply(&mut self, rows: &WritebackRows, reviewed: Option<&str>, intent: &mut Intent<'_>) -> Result<TargetCommit>;

    /// Take back `applied` (the rows an apply wrote, as [`target_images`] gives them) with a
    /// compensating change through the same path.
    async fn revert(&mut self, applied: &WritebackRows, intent: &mut Intent<'_>) -> Result<TargetCommit> {
        self.apply(&inverse(applied), None, intent).await
    }

    /// Facts particular to this target that a receipt's [`SourceEvidence::details`] keeps (a
    /// server version, a database, an account or project); nothing by default.
    fn evidence_details(&self) -> Value {
        Value::Null
    }

    /// How an auditor checks commit `commit_id` of `changeset` at the target itself, apart
    /// from the ledger, in words; `None` when the target offers no such check.
    fn evidence_check(&self, _workbook: &str, _changeset: &str, _commit_id: &str) -> Option<String> {
        None
    }
}

/// What a receipt keeps of a commit at (or a read of) an external target, so an auditor can
/// check the target directly and tamper evidence rests on two systems, not one. The same fields
/// for every target; [`SourceEvidence::details`] holds what is particular to one. Receipts that
/// touched a target carry it as `source_evidence`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceEvidence {
    /// `postgres`, later `snowflake`, `bigquery`, `salesforce`.
    pub target: String,
    /// The connection it was reached through (a lake connection id).
    pub connection: String,
    /// What was written or read (`schema.table`, an object name).
    pub object: String,
    /// The target's own id of the commit: a Postgres transaction id (`xid8`), a warehouse query
    /// or job id, a record store's request id.
    pub commit_id: Option<String>,
    /// When the target committed it, by its own clock (ISO 8601).
    pub committed_at: Option<String>,
    /// A log position at or after the commit (Postgres: the WAL position).
    pub log_position: Option<String>,
    /// Where a read saw the target (a snapshot marker, a table version).
    pub snapshot: Option<String>,
    /// How the ledger knows: `marker row and transaction id`, `transaction status`,
    /// `snapshot marker and row count`.
    pub evidence: String,
    /// How to check it at the target, in words.
    pub check: Option<String>,
    pub details: Value,
}

impl SourceEvidence {
    /// The evidence of a commit `c` to `object` through `connection`.
    /// The commit's own `details` (a target's query ids, job statistics, record ids) go into
    /// `details.commit`, and its `evidence`, when it names one, is the evidence class.
    pub fn of_commit(target: &str, connection: &str, object: &str, c: &TargetCommit, details: Value, check: Option<String>) -> SourceEvidence {
        let mut details = if details.is_null() { serde_json::json!({}) } else { details };
        let mut evidence = if c.marker { "marker row and transaction id" } else { "transaction id" }.to_string();
        if !c.details.is_null() {
            if let Some(e) = c.details.get("evidence").and_then(Value::as_str) {
                evidence = e.to_string();
            }
            if details.is_object() {
                details["commit"] = c.details.clone();
            }
        }
        SourceEvidence {
            target: target.to_string(),
            connection: connection.to_string(),
            object: object.to_string(),
            commit_id: Some(c.id.clone()),
            committed_at: c.at.clone(),
            log_position: c.log_position.clone(),
            snapshot: None,
            evidence,
            check,
            details,
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// SHA-256 over the rows in order: kind, then every value of the before- and after-image
/// (NULL apart from any text). The same rows give the same digest on every target.
pub fn rows_digest(rows: &WritebackRows) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    let mut put = |s: &[u8]| {
        h.update((s.len() as u64).to_le_bytes());
        h.update(s);
    };
    for c in &rows.columns {
        put(c.as_bytes());
    }
    for k in &rows.key {
        put(&k.to_le_bytes());
    }
    for r in &rows.rows {
        put(match r.kind {
            RowKind::Insert => b"i",
            RowKind::Update => b"u",
            RowKind::Delete => b"d",
        });
        for image in [&r.before, &r.after] {
            put(&(image.len() as u64).to_le_bytes());
            for v in image {
                match v {
                    None => put(b"\x00null"),
                    Some(s) => put(format!("v{s}").as_bytes()),
                }
            }
        }
    }
    alephgrid_auth::hex(&h.finalize())
}

/// The rows as the target holds them after an apply: each after-image replaced by the image
/// the target returned (with its defaults and its own text), each delete's before-image by
/// the row as it was deleted. What a revert must find to take the change back.
pub fn target_images(rows: &WritebackRows, commit: &TargetCommit) -> WritebackRows {
    let mut out = rows.clone();
    for (r, image) in out.rows.iter_mut().zip(commit.images.iter()) {
        if let Some(img) = image {
            match r.kind {
                RowKind::Delete => r.before = img.clone(),
                _ => r.after = img.clone(),
            }
        }
    }
    out
}

/// The compensating change of `rows`: inserts become deletes of the inserted rows, deletes
/// become inserts of the deleted rows, updates go back from after to before. Applied with the
/// usual conditions, it takes the change back only where every cell still holds the value the
/// change left.
pub fn inverse(rows: &WritebackRows) -> WritebackRows {
    let back = rows
        .rows
        .iter()
        .rev()
        .map(|r| match r.kind {
            RowKind::Insert => RowChange { kind: RowKind::Delete, before: r.after.clone(), after: vec![] },
            RowKind::Delete => RowChange { kind: RowKind::Insert, before: vec![], after: r.before.clone() },
            RowKind::Update => RowChange { kind: RowKind::Update, before: r.after.clone(), after: r.before.clone() },
        })
        .collect();
    WritebackRows { table: rows.table.clone(), columns: rows.columns.clone(), key: rows.key.clone(), rows: back }
}

/// Refuse rows that are not the reviewed ones.
pub fn check_reviewed(rows: &WritebackRows, reviewed: Option<&str>) -> Result<String> {
    let digest = rows_digest(rows);
    if let Some(want) = reviewed {
        if want != digest {
            anyhow::bail!(SourceMoved(
                "The rows this change writes are not the ones that were reviewed. Nothing was written, there or here. Ask for the change again.".into()
            ));
        }
    }
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Option<String> {
        Some(v.into())
    }

    fn rows() -> WritebackRows {
        WritebackRows {
            table: "t".into(),
            columns: vec!["id".into(), "v".into()],
            key: vec![0],
            rows: vec![
                RowChange { kind: RowKind::Update, before: vec![s("1"), s("a")], after: vec![s("1"), s("b")] },
                RowChange { kind: RowKind::Insert, before: vec![], after: vec![s("2"), None] },
                RowChange { kind: RowKind::Delete, before: vec![s("3"), s("c")], after: vec![] },
            ],
        }
    }

    #[test]
    fn the_inverse_takes_each_row_back_and_twice_is_the_change_again() {
        let r = rows();
        let back = inverse(&r);
        assert_eq!(back.rows[0], RowChange { kind: RowKind::Insert, before: vec![], after: vec![s("3"), s("c")] });
        assert_eq!(back.rows[1], RowChange { kind: RowKind::Delete, before: vec![s("2"), None], after: vec![] });
        assert_eq!(back.rows[2], RowChange { kind: RowKind::Update, before: vec![s("1"), s("b")], after: vec![s("1"), s("a")] });
        assert_eq!(inverse(&back), r);
    }

    #[test]
    fn a_revert_starts_from_what_the_target_returned() {
        let r = rows();
        let commit = TargetCommit {
            id: "7".into(),
            at: None,
            inserted: 1,
            updated: 1,
            deleted: 1,
            method: "row_by_row".into(),
            digest: rows_digest(&r),
            returned_digest: None,
            marker: false,
            log_position: None,
            // The insert's NULL was the source's default; the delete returned its row.
            images: vec![Some(vec![s("1"), s("b")]), Some(vec![s("2"), s("dflt")]), Some(vec![s("3"), s("c ")])],
            details: Value::Null,
        };
        let held = target_images(&r, &commit);
        assert_eq!(held.rows[1].after, vec![s("2"), s("dflt")]);
        assert_eq!(held.rows[2].before, vec![s("3"), s("c ")]);
        let back = inverse(&held);
        assert_eq!(back.rows[1], RowChange { kind: RowKind::Delete, before: vec![s("2"), s("dflt")], after: vec![] });
    }

    #[test]
    fn source_evidence_has_the_same_fields_for_every_target() {
        let c = TargetCommit {
            id: "4711".into(),
            at: Some("2026-12-06T10:00:00.000Z".into()),
            inserted: 0,
            updated: 1,
            deleted: 0,
            method: "row_by_row".into(),
            digest: "d".into(),
            returned_digest: None,
            marker: true,
            log_position: Some("0/16B3748".into()),
            images: vec![],
            details: Value::Null,
        };
        let e = SourceEvidence::of_commit("postgres", "conn1", "public.orders", &c, serde_json::json!({ "server_version": 160004 }), Some("ask the source".into())).to_value();
        assert_eq!(e["commit_id"], "4711");
        assert_eq!(e["log_position"], "0/16B3748");
        assert_eq!(e["evidence"], "marker row and transaction id");
        for k in ["target", "connection", "object", "commit_id", "committed_at", "log_position", "snapshot", "evidence", "check", "details"] {
            assert!(e.get(k).is_some(), "{k}");
        }
    }

    #[test]
    fn the_digest_tells_null_from_text_and_rows_apart() {
        let a = rows();
        let mut b = rows();
        b.rows[1].after[1] = s("");
        assert_ne!(rows_digest(&a), rows_digest(&b));
        let mut c = rows();
        c.rows.swap(0, 2);
        assert_ne!(rows_digest(&a), rows_digest(&c));
        assert_eq!(rows_digest(&a), rows_digest(&rows()));
        assert!(check_reviewed(&a, Some(&rows_digest(&a))).is_ok());
        assert!(check_reviewed(&a, Some(&rows_digest(&b))).unwrap_err().downcast_ref::<SourceMoved>().is_some());
    }
}
