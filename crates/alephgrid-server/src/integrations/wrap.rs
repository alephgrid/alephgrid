//! The server side of `alephgrid wrap` (docs/INTEGRATIONS.md, "Wrap any MCP server").
//!
//! `alephgrid wrap` runs an MCP server as its child over stdio and sits between it and the
//! agent. It asks here before each tool call, with the token of a hook whose adapter is
//! `wrap` (`agw_<hook id>_<secret>`, shown once when the owner makes the hook). The hook's
//! rules and its own agent connection decide, exactly as for a gateway hook
//! ([`super::hooks`]): reads run in the child, writes the rules map become changesets, and
//! anything else is refused. The child never runs a write: after a person approves, the
//! server applies the change through its own change path (a workbook, or a linked table and
//! its write-back).
//!
//! * `POST /wrap/v1/tools`: how each of the child's tools is treated (for `tools/list` and
//!   `alephgrid wrap --dry-run`); runs nothing.
//! * `POST /wrap/v1/call`: the decision for one call; a write is proposed.
//! * `POST /wrap/v1/status`: a changeset this hook proposed.
//!
//! The child's tool annotations (`readOnlyHint`, `destructiveHint`) are inputs, never a
//! permission on their own: they only narrow what the owner's rules allow. An unlisted tool
//! runs only when the owner lets unlisted tools run *and* the child marks it read-only.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::adapters::{self, Call};
use super::hooks::{self, GatewayHook, HookRuleKind, HookRules};
use crate::auth::store::AgentConnection;
use crate::http::{ApiError, ApiResult};
use crate::state::Shared;

/// The start of a wrap token.
pub const TOKEN_PREFIX: &str = "agw_";
/// Most tools one listing classifies.
const MAX_TOOLS: usize = 1_000;

/// Whether the child marks a tool read-only (and not destructive).
pub fn read_only(annotations: &Value) -> bool {
    annotations.get("readOnlyHint") == Some(&Value::Bool(true)) && annotations.get("destructiveHint") != Some(&Value::Bool(true))
}

/// Whether the child says a tool may change data.
fn says_writes(annotations: &Value) -> bool {
    annotations.get("readOnlyHint") == Some(&Value::Bool(false)) || annotations.get("destructiveHint") == Some(&Value::Bool(true))
}

/// How a tool is treated before its arguments are known (pure: runs nothing).
///
/// `treatment` is `read`, `deny`, `sql` (reads run, writes become changesets), `append`,
/// `update` or `delete` (changesets). `writes` is true when calls may become changesets.
pub fn treatment(rules: &HookRules, name: &str, annotations: &Value) -> Value {
    let Some(rule) = rules.rules.iter().find(|r| hooks::matches(&r.tool, name)) else {
        return if !rules.allow_unmatched {
            json!({ "name": name, "treatment": "deny", "writes": false, "note": "no rule names this tool, so it is refused; the space's owner adds one" })
        } else if read_only(annotations) {
            json!({ "name": name, "treatment": "read", "writes": false, "note": "no rule names this tool; it runs because the owner lets unlisted tools run and the server marks it read-only" })
        } else {
            json!({ "name": name, "treatment": "deny", "writes": false, "note": "no rule names this tool and the server does not mark it read-only, so it is refused; the space's owner adds a rule" })
        };
    };
    let (kind, writes, note) = match rule.kind {
        HookRuleKind::Read => ("read", false, "runs in the wrapped server".to_string()),
        HookRuleKind::Deny => ("deny", false, rule.reason.clone().unwrap_or_else(|| "refused by the owner's rule".into())),
        HookRuleKind::Sql => ("sql", true, "SELECT runs in the wrapped server; INSERT, UPDATE and DELETE become a changeset; anything else is refused".into()),
        HookRuleKind::Append => ("append", true, "becomes a changeset that adds rows".into()),
        HookRuleKind::Update => ("update", true, "becomes a changeset that updates rows".into()),
        HookRuleKind::Delete => ("delete", true, "becomes a changeset that removes rows".into()),
    };
    let mut v = json!({ "name": name, "treatment": kind, "writes": writes, "rule": rule.tool, "note": note });
    if let Some(w) = &rule.workbook {
        v["workbook"] = json!(w);
    }
    if rule.kind == HookRuleKind::Read && says_writes(annotations) {
        v["warning"] = json!("the wrapped server says this tool may change data, and the owner's rule lets it run");
    }
    v
}

fn unauthorized() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, "this server does not recognize the wrap token".into(), None)
}

async fn resolve(state: &Shared, headers: &HeaderMap) -> ApiResult<(GatewayHook, AgentConnection)> {
    let (s, h) = (state.clone(), headers.clone());
    let found = tokio::task::spawn_blocking(move || hooks::by_wrap_token(&s, &h)).await;
    match found {
        Ok(Ok(Some((hook, conn)))) if conn.revoked_at.is_none() && conn.expires_at > crate::auth::now_ms() => Ok((hook, conn)),
        _ => Err(unauthorized()),
    }
}

#[derive(Deserialize)]
pub struct Tool {
    name: String,
    #[serde(default)]
    annotations: Value,
}

#[derive(Deserialize)]
pub struct ToolsBody {
    tools: Vec<Tool>,
}

/// `POST /wrap/v1/tools`: how each tool is treated.
pub async fn tools(State(state): State<Shared>, headers: HeaderMap, Json(b): Json<ToolsBody>) -> ApiResult<Json<Value>> {
    let (hook, _) = resolve(&state, &headers).await?;
    if b.tools.len() > MAX_TOOLS {
        return Err(ApiError(StatusCode::BAD_REQUEST, format!("list at most {MAX_TOOLS} tools"), None));
    }
    let list: Vec<Value> = b.tools.iter().map(|t| treatment(&hook.rules, &t.name, &t.annotations)).collect();
    Ok(Json(json!({ "hook": hook.name, "space": hook.space_id, "tools": list })))
}

#[derive(Deserialize)]
pub struct CallBody {
    tool: String,
    #[serde(default)]
    arguments: Value,
    #[serde(default)]
    annotations: Value,
    /// The wrap process's session (becomes the changeset's run).
    #[serde(default)]
    session: Option<String>,
    /// The wrapped server's name, for the record.
    #[serde(default)]
    server: Option<String>,
}

/// `POST /wrap/v1/call`: the decision for one tool call (the generic hook answer:
/// `decision` is `allow`, `deny` or `pending`, with `message` and the changeset).
pub async fn call(State(state): State<Shared>, headers: HeaderMap, Json(b): Json<CallBody>) -> Response {
    let (mut hook, conn) = match resolve(&state, &headers).await {
        Ok(x) => x,
        Err(e) => return e.into_response(),
    };
    if b.tool.trim().is_empty() {
        return ApiError(StatusCode::BAD_REQUEST, "name the tool".into(), None).into_response();
    }
    // Annotations only narrow: an unlisted tool the child does not mark read-only is refused
    // even when the owner lets unlisted tools run.
    if !hook.rules.rules.iter().any(|r| hooks::matches(&r.tool, &b.tool)) && !read_only(&b.annotations) {
        hook.rules.allow_unmatched = false;
    }
    let call = Call {
        tool: b.tool.clone(),
        args: if b.arguments.is_object() { b.arguments.clone() } else { json!({}) },
        // No call id: a retry of the same call within the hour finds the same changeset.
        call_id: None,
        user: None,
        agent: Some(super::one_line(&format!("alephgrid wrap{}", b.server.as_deref().map(|s| format!(" ({s})")).unwrap_or_default()), 120)),
        trace: b.session.as_deref().map(|s| super::one_line(s, 64)),
    };
    let decision = hooks::decide_recorded(&state, &hook, &conn, &call, &headers).await;
    adapters::answer("wrap", &json!({}), Some(&call), &decision)
}

#[derive(Deserialize)]
pub struct StatusBody {
    changeset: String,
    #[serde(default)]
    workbook: Option<String>,
}

/// `POST /wrap/v1/status`: a changeset this hook proposed (else "not found").
pub async fn status(State(state): State<Shared>, headers: HeaderMap, Json(b): Json<StatusBody>) -> ApiResult<Json<Value>> {
    let (hook, conn) = resolve(&state, &headers).await?;
    let mut workbooks: Vec<String> = match b.workbook {
        Some(w) => vec![w],
        None => hook.rules.rules.iter().filter_map(|r| r.workbook.clone()).collect(),
    };
    // Only workbooks the hook's connection may propose to hold its changesets.
    workbooks.retain(|w| conn.workbooks.as_ref().is_none_or(|l| l.contains(w)));
    workbooks.sort();
    workbooks.dedup();
    for w in workbooks {
        if let Ok(mut v) = crate::governance::changesets::status(&state, &conn, &w, &b.changeset).await {
            let base = state.auth.config.public_url.clone().unwrap_or_default();
            v["review_url"] = json!(format!("{}/review/{w}/{}", base.trim_end_matches('/'), b.changeset));
            v["workbook"] = json!(w);
            return Ok(Json(v));
        }
    }
    Err(ApiError(StatusCode::NOT_FOUND, "no such changeset".into(), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(v: Value) -> HookRules {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn tools_are_treated_by_rules_and_annotations_only_narrow() {
        let r = rules(json!({ "rules": [
            { "tool": "query", "kind": "read" },
            { "tool": "execute_sql", "kind": "sql", "workbook": "wb1" },
            { "tool": "drop_*", "kind": "deny", "reason": "no drops" },
        ] }));
        let t = treatment(&r, "query", &json!({ "readOnlyHint": true }));
        assert_eq!((t["treatment"].as_str(), t["writes"].as_bool()), (Some("read"), Some(false)));
        assert!(t.get("warning").is_none());
        // A read rule over a tool the server says writes: it runs, with a warning.
        assert!(treatment(&r, "query", &json!({ "destructiveHint": true }))["warning"].is_string());
        let t = treatment(&r, "execute_sql", &json!({ "readOnlyHint": true }));
        assert_eq!((t["treatment"].as_str(), t["writes"].as_bool(), t["workbook"].as_str()), (Some("sql"), Some(true), Some("wb1")));
        assert_eq!(treatment(&r, "drop_table", &json!({}))["note"], "no drops");
        // Unlisted: refused, whatever the server claims.
        assert_eq!(treatment(&r, "other", &json!({ "readOnlyHint": true }))["treatment"], "deny");
        // The owner lets unlisted tools run: only those the server marks read-only.
        let open = rules(json!({ "rules": [], "allow_unmatched": true }));
        assert_eq!(treatment(&open, "list", &json!({ "readOnlyHint": true }))["treatment"], "read");
        assert_eq!(treatment(&open, "list", &json!({ "readOnlyHint": true, "destructiveHint": true }))["treatment"], "deny");
        assert_eq!(treatment(&open, "write", &json!({}))["treatment"], "deny");
        assert_eq!(treatment(&open, "write", &Value::Null)["treatment"], "deny");
    }
}
