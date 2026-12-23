//! A changeset as RFC 9396 `authorization_details` (build list item 20).
//!
//! * **Out**: every changeset an agent proposes or looks at (and the push approval's answer)
//!   carries `authorization_details`: one object of type [`TYPE`] with `actions: ["apply"]`,
//!   the workbook, the changeset, the effect digest a person approves (or signs with a
//!   passkey), the base revision and the rows per table. It is exactly what a person's
//!   approval authorizes, in the standard shape other authorization servers and policy
//!   engines read.
//! * **In**: a client asking `/oauth/token` for an agent token (`client_credentials`, token
//!   exchange) may send `authorization_details` that narrow what the token may propose:
//!
//!   ```json
//!   [{ "type": "alephgrid_changeset", "actions": ["propose"], "workbooks": ["w1"],
//!      "tables": ["orders"], "kinds": ["sql_change", "append_rows"], "max_rows": 500 }]
//!   ```
//!
//!   The token response echoes what was granted. A proposal made with the token must fit one
//!   entry: its workbook, kind, the tables it touches and how many rows; otherwise it is
//!   refused (a proposal that turns out larger in its preview is withdrawn at once). Details
//!   only narrow: never more than the connection's own scopes and workbooks.

use anyhow::Result;
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::store::AgentConnection;
use crate::state::Shared;

/// The authorization details type of a changeset.
pub const TYPE: &str = "alephgrid_changeset";

/// Kinds of change a detail may name (as the changeset `op` names them).
pub const KINDS: &[&str] = &["sql_change", "create_table_from_query", "append_rows", "set_descriptions", "import_file", "batch"];

/// What a token may propose: one entry of `authorization_details`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Detail {
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// Where the token is used (this server's `/mcp`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locations: Vec<String>,
    /// Workbooks it may propose to; empty: the connection's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workbooks: Vec<String>,
    /// Tables it may change; empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<String>,
    /// Kinds of change; empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<String>,
    /// Rows one changeset may touch at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rows: Option<u64>,
}

/// The `op` kind of a change (its serde tag).
pub fn kind_of(op: &alephgrid_core::ChangeOp) -> String {
    serde_json::to_value(op).ok().and_then(|v| v.get("kind").and_then(Value::as_str).map(str::to_string)).unwrap_or_default()
}

/// Parse and check details a client asked for, against the connection they would narrow.
pub fn parse_request(text: &str, conn: &AgentConnection, mcp: &str) -> std::result::Result<Vec<Detail>, String> {
    let list: Vec<Detail> = serde_json::from_str(text).map_err(|e| format!("authorization_details: {e}"))?;
    if list.is_empty() || list.len() > 10 {
        return Err("authorization_details holds 1 to 10 entries".into());
    }
    for d in &list {
        if d.ty != TYPE {
            return Err(format!("authorization_details: this server understands the type {TYPE} only"));
        }
        if d.actions.iter().any(|a| a != "propose") {
            return Err("authorization_details: the only action an agent token can hold is propose (agents never apply changes)".into());
        }
        if !conn.has_scope("propose") {
            return Err("authorization_details: this agent's grant only reads".into());
        }
        if d.locations.iter().any(|l| l != mcp) {
            return Err(format!("authorization_details: the location is {mcp}"));
        }
        if let Some(allowed) = &conn.workbooks {
            if let Some(w) = d.workbooks.iter().find(|w| !allowed.contains(w)) {
                return Err(format!("authorization_details: workbook {w} is not in this agent's grant"));
            }
        }
        if let Some(k) = d.kinds.iter().find(|k| !KINDS.contains(&k.as_str())) {
            return Err(format!("authorization_details: unknown kind {k:?} (one of {})", KINDS.join(", ")));
        }
        if d.workbooks.len() > 100 || d.tables.len() > 100 {
            return Err("authorization_details: at most 100 workbooks and 100 tables per entry".into());
        }
    }
    Ok(list)
}

/// Before a proposal: whether one entry allows this workbook and kind (and, for appends and
/// new tables, the table). `None`: no details on the token, anything the scopes allow.
pub fn check_before(details: Option<&[Detail]>, workbook: &str, op: &alephgrid_core::ChangeOp) -> std::result::Result<(), String> {
    let Some(list) = details else { return Ok(()) };
    let kind = kind_of(op);
    let table = match op {
        alephgrid_core::ChangeOp::AppendRows { table, .. } => Some(table.as_str()),
        alephgrid_core::ChangeOp::CreateTableFromQuery { name, .. } => Some(name.as_str()),
        _ => None,
    };
    let appended = match op {
        alephgrid_core::ChangeOp::AppendRows { rows, .. } => Some(rows.len() as u64),
        _ => None,
    };
    let fits = list.iter().any(|d| {
        (d.workbooks.is_empty() || d.workbooks.iter().any(|w| w == workbook))
            && (d.kinds.is_empty() || d.kinds.contains(&kind))
            && table.is_none_or(|t| d.tables.is_empty() || d.tables.iter().any(|x| x.eq_ignore_ascii_case(t)))
            && appended.is_none_or(|n| d.max_rows.is_none_or(|m| n <= m))
    });
    if fits {
        Ok(())
    } else {
        Err(format!("this token's authorization_details do not cover a {kind} change in workbook {workbook}"))
    }
}

/// Whether a change must be previewed before it is proposed to know if the details cover it:
/// limits on tables or rows, for a change whose tables or size are known only by running it.
pub fn needs_preview(details: &[Detail], op: &alephgrid_core::ChangeOp) -> bool {
    let limited = details.iter().any(|d| !d.tables.is_empty() || d.max_rows.is_some());
    limited && !matches!(op, alephgrid_core::ChangeOp::AppendRows { .. } | alephgrid_core::ChangeOp::SetDescriptions { .. })
}

/// After the preview: whether one entry allows the tables it touches and its size.
pub fn check_after(details: Option<&[Detail]>, workbook: &str, kind: &str, view: &Value) -> std::result::Result<(), String> {
    let Some(list) = details else { return Ok(()) };
    let effect = view["effect"].as_array().cloned().unwrap_or_default();
    let tables: Vec<String> = effect.iter().filter_map(|t| t["table"].as_str().map(str::to_string)).collect();
    let rows: u64 = effect.iter().map(|t| ["inserted", "updated", "deleted"].iter().map(|k| t[*k].as_u64().unwrap_or(0)).sum::<u64>()).sum();
    let fits = list.iter().any(|d| {
        (d.workbooks.is_empty() || d.workbooks.iter().any(|w| w == workbook))
            && (d.kinds.is_empty() || d.kinds.iter().any(|k| k == kind))
            && (d.tables.is_empty() || tables.iter().all(|t| d.tables.iter().any(|x| x.eq_ignore_ascii_case(t))))
            && d.max_rows.is_none_or(|m| rows <= m)
    });
    if fits {
        Ok(())
    } else {
        Err(format!("this change touches {rows} rows of {}, which this token's authorization_details do not cover", tables.join(", ")))
    }
}

/// A changeset view (as `changesets::view` makes it) as one authorization details object.
pub fn of_changeset_view(state: &Shared, view: &Value) -> Value {
    let base = state.auth.config.public_url.clone().unwrap_or_default();
    let base = base.trim_end_matches('/');
    let workbook = view["workbook"].as_str().unwrap_or("");
    let changeset = view["changeset"].as_str().unwrap_or("");
    json!({
        "type": TYPE,
        "actions": ["apply"],
        "locations": [format!("{base}/review/{workbook}/{changeset}")],
        "workbook": workbook,
        "changeset": changeset,
        "kind": view["op"]["kind"],
        "digest": view["digest"],
        "base_revision": view["base_revision"],
        "tables": view["effect"],
        "state": view["state"],
    })
}

/// Add `authorization_details` to a changeset reply (one view, or a list of them).
pub fn annotate(state: &Shared, v: &mut Value) {
    match v {
        Value::Array(list) => {
            for x in list.iter_mut() {
                annotate(state, x);
            }
        }
        Value::Object(_) if v.get("changeset").is_some() && v.get("digest").is_some() => {
            let d = of_changeset_view(state, v);
            v["authorization_details"] = json!([d]);
        }
        _ => {}
    }
}

/// The details an `ago_` access token was issued with, if any.
pub fn for_token(state: &Shared, token_id: &str) -> Result<Option<Vec<Detail>>> {
    let text: Option<Option<String>> = state.auth.store.txn(|c| Ok(c.query_row("SELECT authorization_details FROM oauth_tokens WHERE id = ?", params![token_id], |r| r.get(0)).optional()?))?;
    Ok(text.flatten().and_then(|t| serde_json::from_str(&t).ok()))
}

/// Record the details a just-issued access token holds.
pub fn attach(state: &Shared, access_token: &str, details: &[Detail]) -> Result<()> {
    let id = access_token.strip_prefix(crate::auth::oauth::ACCESS_PREFIX).and_then(|r| r.split_once('_')).map(|(i, _)| i.to_string()).ok_or_else(|| anyhow::anyhow!("not an access token"))?;
    state.auth.store.txn(|c| {
        c.execute("UPDATE oauth_tokens SET authorization_details = ? WHERE id = ?", params![serde_json::to_string(details)?, id])?;
        Ok(())
    })
}

/// The id of an `ago_` token (its first part), if it is one.
pub fn token_id(token: &str) -> Option<String> {
    token.strip_prefix(crate::auth::oauth::ACCESS_PREFIX).and_then(|r| r.split_once('_')).map(|(i, _)| i.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> AgentConnection {
        AgentConnection {
            id: "c".into(), name: "n".into(), space_id: "s".into(), workbooks: Some(vec!["w1".into(), "w2".into()]), created_by: "user:u".into(), created_at: 0, expires_at: u64::MAX,
            revoked_at: None, last_used: None, kind: "key".into(), scopes: vec!["read".into(), "propose".into()], on_behalf_of: Some("u".into()), suspended_reason: None,
            max_label: alephgrid_core::Label::Internal, read_rows_per_day: None, read_bytes_per_day: None,
        }
    }

    #[test]
    fn requested_details_only_narrow() {
        let mcp = "https://g.example/mcp";
        assert!(parse_request(r#"[{"type":"alephgrid_changeset","actions":["propose"],"workbooks":["w1"],"max_rows":10}]"#, &conn(), mcp).is_ok());
        assert!(parse_request(r#"[{"type":"alephgrid_changeset","actions":["apply"]}]"#, &conn(), mcp).is_err());
        assert!(parse_request(r#"[{"type":"alephgrid_changeset","workbooks":["w9"]}]"#, &conn(), mcp).is_err());
        assert!(parse_request(r#"[{"type":"payment_initiation"}]"#, &conn(), mcp).is_err());
        assert!(parse_request(r#"[{"type":"alephgrid_changeset","surprise":1}]"#, &conn(), mcp).is_err());
        assert!(parse_request(r#"[{"type":"alephgrid_changeset","locations":["https://elsewhere/mcp"]}]"#, &conn(), mcp).is_err());
    }

    #[test]
    fn proposals_must_fit_an_entry() {
        let d = vec![Detail { ty: TYPE.into(), actions: vec!["propose".into()], locations: vec![], workbooks: vec!["w1".into()], tables: vec!["orders".into()], kinds: vec!["append_rows".into(), "sql_change".into()], max_rows: Some(5) }];
        let append = alephgrid_core::ChangeOp::AppendRows { table: "orders".into(), columns: vec![], rows: vec![] };
        assert!(check_before(Some(&d), "w1", &append).is_ok());
        assert!(check_before(Some(&d), "w2", &append).is_err());
        let other = alephgrid_core::ChangeOp::AppendRows { table: "stock".into(), columns: vec![], rows: vec![] };
        assert!(check_before(Some(&d), "w1", &other).is_err());
        assert!(check_before(None, "w9", &other).is_ok());
        let small = json!({ "effect": [{ "table": "orders", "inserted": 2, "updated": 0, "deleted": 0 }] });
        let big = json!({ "effect": [{ "table": "orders", "inserted": 2, "updated": 9, "deleted": 0 }] });
        assert!(check_after(Some(&d), "w1", "sql_change", &small).is_ok());
        assert!(check_after(Some(&d), "w1", "sql_change", &big).is_err());
    }
}
