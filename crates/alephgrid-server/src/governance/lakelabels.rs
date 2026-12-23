//! Column labels for lake sources (docs/GOVERNED_SCALE_PLAN.md C1, carried to lake
//! connections).
//!
//! A space owner labels columns of a lake connection by name (`public`, `internal`,
//! `confidential`, `restricted`, each with a mask: NULL, a keyed hash or the last four
//! characters), kept in the control database (`lake_labels`). A label applies to every source
//! of the connection with a column of that name. When an agent reads the connection
//! (`query_lake`), the reader binds `src` to a view that shows each column above the agent's
//! label through its mask, before the agent's query runs; the raw view is not reachable (the
//! SQL policy allows `src` only). The hash is keyed per connection, so equal values still give
//! equal hashes (joins and counts work) without showing the values. People's reads are not
//! masked.

use anyhow::{bail, Result};
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::Store;
use alephgrid_core::{Label, Mask};

/// Labels one connection may keep.
pub const MAX_LABELS: usize = 500;

/// One labelled column of a lake connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LakeLabel {
    pub column: String,
    pub label: Label,
    #[serde(default)]
    pub mask: Mask,
}

/// A column the reader masks, with how.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LakeMask {
    pub column: String,
    pub mask: Mask,
}

pub fn labels(store: &Store, connection: &str) -> Result<Vec<LakeLabel>> {
    store.txn(|c| {
        let mut s = c.prepare("SELECT column_name, label, mask FROM lake_labels WHERE connection_id = ? ORDER BY lower(column_name)")?;
        let rows = s.query_map(params![connection], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (column, label, mask) = row?;
            out.push(LakeLabel { column, label: Label::parse(&label).unwrap_or(Label::Restricted), mask: Mask::parse(&mask).unwrap_or(Mask::Null) });
        }
        Ok(out)
    })
}

/// Replace the labels of a connection (columns labelled `internal` with the NULL mask are the
/// default and are not kept).
pub fn set_labels(store: &Store, connection: &str, items: &[LakeLabel], by: &str) -> Result<()> {
    if items.len() > MAX_LABELS {
        bail!(crate::auth::bad_request(format!("a connection keeps at most {MAX_LABELS} labels")));
    }
    for i in items {
        if i.column.trim().is_empty() || i.column.chars().count() > 200 {
            bail!(crate::auth::bad_request("name each labelled column (at most 200 characters)"));
        }
    }
    let now = crate::auth::now_ms() as i64;
    // One label per column name (letter case ignored): the last one given wins.
    let mut keep: Vec<&LakeLabel> = Vec::new();
    for i in items.iter().rev() {
        if !keep.iter().any(|k| k.column.trim().eq_ignore_ascii_case(i.column.trim())) {
            keep.push(i);
        }
    }
    store.txn(|c| {
        c.execute("DELETE FROM lake_labels WHERE connection_id = ?", params![connection])?;
        for i in keep.iter().filter(|i| !(i.label == Label::Internal && i.mask == Mask::Null)) {
            c.execute(
                "INSERT INTO lake_labels (connection_id, column_name, label, mask, updated_by, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
                params![connection, i.column.trim(), i.label.as_str(), i.mask.as_str(), by, now],
            )?;
        }
        Ok(())
    })
}

/// The columns an agent reading up to `max` sees masked on `connection`.
pub fn masks_for(store: &Store, connection: &str, max: Label) -> Result<Vec<LakeMask>> {
    Ok(labels(store, connection)?.into_iter().filter(|l| l.label > max).map(|l| LakeMask { column: l.column, mask: l.mask }).collect())
}

/// The key a connection's hash masks use (a keyed hash of the connection under the server's
/// key, never stored).
pub fn mask_key(store: &Store, connection: &str) -> String {
    store.hash(&format!("lake-mask|{connection}"))
}

/// The SQL that binds `src` to a masked view of `raw` (run inside the reader). `columns` are
/// the source's columns; a masked name it does not have is skipped. The key sits in a temporary
/// table the agent's query cannot name.
pub fn masked_view_sql(columns: &[String], masks: &[LakeMask]) -> Option<String> {
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let items: Vec<String> = masks
        .iter()
        .filter_map(|m| {
            let name = columns.iter().find(|c| c.eq_ignore_ascii_case(&m.column))?;
            let c = q(name);
            let expr = match m.mask {
                Mask::Null => format!("(CASE WHEN false THEN {c} END)"),
                Mask::Hash => format!("(CASE WHEN {c} IS NULL THEN NULL ELSE left(sha256((SELECT value FROM _rf_lake_key) || ':' || CAST({c} AS VARCHAR)), 16) END)"),
                Mask::Last4 => format!("(CASE WHEN {c} IS NULL THEN NULL WHEN length(CAST({c} AS VARCHAR)) <= 4 THEN '****' ELSE '****' || right(CAST({c} AS VARCHAR), 4) END)"),
            };
            Some(format!("{expr} AS {c}"))
        })
        .collect();
    (!items.is_empty()).then(|| format!("SELECT * REPLACE ({}) FROM _rf_src_raw", items.join(", ")))
}

pub mod routes {
    use axum::extract::{Path, State};
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
    use crate::http::{blocking, ApiResult};
    use crate::ops::{Mode, Risk};
    use crate::state::Shared;

    fn connection_of(state: &Shared, space: &str, conn: &str) -> anyhow::Result<crate::governance::lake::LakeConnection> {
        crate::governance::lake::get(&state.auth.store, conn)?.filter(|c| c.space_id == space).ok_or_else(|| crate::auth::not_found("connection not found"))
    }

    /// `GET /api/spaces/{id}/lake/{conn}/labels`: the connection's column labels.
    pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, conn)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        Ok(Json(
            blocking(move || {
                state.auth.require_space(&p, &id, Cap::View)?;
                let c = connection_of(&state, &id, &conn)?;
                Ok(json!({ "connection": c.id, "labels": super::labels(&state.auth.store, &c.id)? }))
            })
            .await?,
        ))
    }

    #[derive(Deserialize)]
    pub struct Body {
        labels: Vec<super::LakeLabel>,
    }

    /// `PUT /api/spaces/{id}/lake/{conn}/labels {labels: [{column, label, mask}]}` (owners,
    /// people only; a `decision` receipt).
    pub async fn put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, conn)): Path<(String, String)>, Json(b): Json<Body>) -> ApiResult<Json<Value>> {
        Ok(Json(
            blocking(move || {
                let (space, _) = state.auth.require_space(&p, &id, Cap::ManageSpace)?;
                crate::ops::authorize_risk(&p, Risk::Write, Mode::Commit)?;
                if !p.is_person() {
                    anyhow::bail!(crate::auth::forbidden("label lake columns: only a signed-in person can"));
                }
                let c = connection_of(&state, &id, &conn)?;
                super::set_labels(&state.auth.store, &c.id, &b.labels, &p.actor())?;
                let after = super::labels(&state.auth.store, &c.id)?;
                state.auth.audit(&p, "lake_labels_set", Some(&space.org_id), Some(&id), None, json!({ "connection": c.id, "labels": after.len() }));
                let mut v = json!({ "connection": c.id, "labels": after });
                if let Some(r) = state.auth.receipt("decision", Some(&id), None, &p.actor(), json!({ "action": "lake_labels_set", "connection": c.id, "labels": v["labels"] })) {
                    v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
                }
                Ok(v)
            })
            .await?,
        ))
    }
}

/// The agent-facing note when some columns were masked in a lake read.
pub fn note(masks: &[LakeMask]) -> Value {
    if masks.is_empty() {
        return Value::Null;
    }
    json!(format!("{} column(s) of this connection are masked for this agent connection: {}", masks.len(), masks.iter().map(|m| m.column.as_str()).collect::<Vec<_>>().join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_columns_the_source_has_are_masked() {
        let masks = vec![LakeMask { column: "SSN".into(), mask: Mask::Hash }, LakeMask { column: "missing".into(), mask: Mask::Null }];
        let sql = masked_view_sql(&["id".into(), "ssn".into()], &masks).unwrap();
        assert!(sql.contains("\"ssn\"") && !sql.contains("missing") && sql.contains("_rf_lake_key"), "{sql}");
        assert!(masked_view_sql(&["id".into()], &masks).is_none());
    }
}
