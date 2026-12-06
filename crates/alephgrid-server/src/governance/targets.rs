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
//!   nothing; returns the target's own commit id ([`TargetCommit`]).
//! * [`ChangeTarget::revert`]: take an applied change back with a compensating change: the
//!   [`inverse`] rows, each conditional on the after-image the apply left.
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
    /// How it was written (`row_by_row`, `temp_table`, …).
    pub method: String,
    /// [`rows_digest`] of the rows written.
    pub digest: String,
}

impl TargetCommit {
    /// As receipts and the review page show it.
    pub fn to_value(&self, table: &str) -> Value {
        serde_json::json!({ "transaction": self.id, "committed_at": self.at, "inserted": self.inserted, "updated": self.updated, "deleted": self.deleted,
                            "method": self.method, "rows_digest": self.digest, "table": table })
    }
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

    /// Write `rows`, each only if its before-image still holds, all or nothing. With
    /// `reviewed`, the rows must have that digest (what a person reviewed), or nothing is
    /// written ([`SourceMoved`]).
    async fn apply(&mut self, rows: &WritebackRows, reviewed: Option<&str>) -> Result<TargetCommit>;

    /// Take back `applied` (the rows an apply wrote) with a compensating change.
    async fn revert(&mut self, applied: &WritebackRows) -> Result<TargetCommit> {
        self.apply(&inverse(applied), None).await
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

/// The compensating change of `rows`: inserts become deletes of the inserted rows, deletes
/// become inserts of the deleted rows, updates go back from after to before. Applied with the
/// usual conditions, it takes the change back only where nothing else touched those rows.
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
