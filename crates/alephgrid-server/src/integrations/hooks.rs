//! Pre-execution hooks (docs/INTEGRATIONS.md, build list item 16): a gateway that sits between
//! an agent and its tools calls `POST /hooks/{id}` before a tool runs. Alephgrid answers with
//! one of three decisions:
//!
//! * **allow**: a read (or a tool the owner lets through); the gateway runs the tool;
//! * **pending changeset**: a write the owner mapped to a workbook or linked table. It is
//!   proposed as a changeset by the hook's agent connection, exactly as `propose_sql_change` or
//!   `propose_append_rows` would (preview, masks, budgets, checks, approval rules), and the
//!   original tool call does not run. The agent is told the changeset id and that a person
//!   reviews it;
//! * **deny**: anything else, with a plain reason.
//!
//! The core here is the same for every gateway; [`super::adapters`] turns each gateway's
//! request into a [`Call`] and a [`Decision`] into its reply.
//!
//! Each hook belongs to one space and has its own agent connection (kind `hook`), acting for
//! the owner who made it: its scopes (read and propose), workbooks, column label, read and
//! exposure budgets all apply, and revoking the hook revokes the connection. A hook
//! authenticates with a shared secret (an HMAC of the body, or a bearer secret) or with a
//! client certificate a TLS proxy verified (RFC 9440 `Client-Cert`, opt-in by the operator).

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use super::adapters::{self, Call, Decision};
use crate::auth::store::AgentConnection;
use crate::auth::{Cap, Principal};
use crate::http::{blocking, ApiResult};
use crate::state::Shared;

/// How long a hook waits for a proposal's preview before it answers "being recorded, ask
/// again"; most gateways give a hook a few seconds.
pub const ANSWER_WITHIN: Duration = Duration::from_millis(4_000);
/// Largest hook request body.
pub const MAX_BODY: usize = 2 << 20;
/// How long a signed request may be old (HMAC with a timestamp).
const SIGNED_WINDOW_SECS: u64 = 300;

/// What a rule does with a matching tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HookRuleKind {
    /// Let it run (a read).
    Read,
    /// Refuse it, with the rule's reason.
    Deny,
    /// A SQL statement: reads run, `INSERT`, `UPDATE` and `DELETE` become a changeset,
    /// anything else is refused.
    Sql,
    /// Rows to add to a table: a changeset that appends them.
    Append,
    /// Values to set on the rows matching a key: a changeset with an `UPDATE`.
    Update,
    /// Rows matching a key to remove: a changeset with a `DELETE`.
    Delete,
}

/// One rule: which tool, what it means, and where its arguments are.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct HookRule {
    /// The tool's name as the gateway sends it; a trailing `*` matches every name with that
    /// beginning.
    pub tool: String,
    pub kind: HookRuleKind,
    /// The workbook its changes go to (every kind that writes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workbook: Option<String>,
    /// The table, when the tool always writes the same one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub table: Option<String>,
    /// Where the table name is in the arguments (a dotted path), when the tool names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub table_arg: Option<String>,
    /// Where the SQL is (`sql`); default `sql`, then `query`, then `statement`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sql_arg: Option<String>,
    /// Where the rows are (`append`): a list of objects, one object, or `{columns, rows}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rows_arg: Option<String>,
    /// Where the key is (`update`, `delete`): an object of column and value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub key_arg: Option<String>,
    /// Where the new values are (`update`): an object of column and value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub values_arg: Option<String>,
    /// `sql`: whether a read statement runs (default) or is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub allow_reads: Option<bool>,
    /// `deny`: what the agent is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

/// A hook's rules, in order (the first matching rule decides).
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct HookRules {
    pub rules: Vec<HookRule>,
    /// What happens to a tool no rule names: refused (default) or let through.
    #[serde(default)]
    pub allow_unmatched: bool,
}

/// How a gateway proves a request comes from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HookAuth {
    /// An HMAC-SHA256 of the body with a shared secret, in the gateway's signature header.
    Hmac,
    /// `Authorization: Bearer <secret>`.
    Bearer,
    /// A client certificate a TLS proxy verified, pinned by its SHA-256 fingerprint.
    Mtls,
}

impl HookAuth {
    fn as_str(self) -> &'static str {
        match self {
            HookAuth::Hmac => "hmac",
            HookAuth::Bearer => "bearer",
            HookAuth::Mtls => "mtls",
        }
    }
    fn parse(s: &str) -> Option<HookAuth> {
        Some(match s {
            "hmac" => HookAuth::Hmac,
            "bearer" => HookAuth::Bearer,
            "mtls" => HookAuth::Mtls,
            _ => return None,
        })
    }
}

/// A hook as owners see it (never its secret).
#[derive(Debug, Clone, Serialize, TS)]
pub struct GatewayHook {
    pub id: String,
    pub space_id: String,
    pub name: String,
    /// Which gateway's request shape it speaks (docs/INTEGRATIONS.md).
    pub adapter: String,
    pub auth: HookAuth,
    /// `mtls`: the pinned certificate's SHA-256 (hex).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cert_sha256: Option<String>,
    /// The agent connection its changesets are proposed by.
    pub connection_id: String,
    pub rules: HookRules,
    /// Where the gateway sends requests (needs `--public-url` to be absolute).
    pub url: String,
    pub created_by: String,
    #[ts(type = "number")]
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub revoked_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_used: Option<u64>,
}

struct Stored {
    hook: GatewayHook,
    secret_hash: Option<String>,
    secret_sealed: Option<String>,
}

const SEAL_PURPOSE: &str = "gateway-hook";

fn hook_url(state: &Shared, id: &str) -> String {
    format!("{}/hooks/{id}", state.auth.config.public_url.clone().unwrap_or_default().trim_end_matches('/'))
}

fn load(state: &Shared, id: &str) -> Result<Option<Stored>> {
    #[allow(clippy::type_complexity)]
    let row: Option<(String, String, String, String, String, Option<String>, Option<String>, Option<String>, String, String, String, i64, Option<i64>, Option<i64>)> = state.auth.store.txn(|c| {
        Ok(c.query_row(
            "SELECT id, space_id, name, adapter, auth, secret_hash, secret_sealed, cert_sha256, connection_id, rules, created_by, created_at, revoked_at, last_used FROM gateway_hooks WHERE id = ?",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?)),
        )
        .optional()?)
    })?;
    let Some((id, space_id, name, adapter, auth, secret_hash, secret_sealed, cert_sha256, connection_id, rules, created_by, created_at, revoked_at, last_used)) = row else { return Ok(None) };
    let url = hook_url(state, &id);
    Ok(Some(Stored {
        hook: GatewayHook {
            id,
            space_id,
            name,
            adapter,
            // An unknown stored method authenticates nothing (fail closed): read it as mTLS with no pin.
            auth: HookAuth::parse(&auth).unwrap_or(HookAuth::Mtls),
            cert_sha256,
            connection_id,
            rules: serde_json::from_str(&rules).unwrap_or_default(),
            url,
            created_by,
            created_at: created_at as u64,
            revoked_at: revoked_at.map(|v| v as u64),
            last_used: last_used.map(|v| v as u64),
        },
        secret_hash,
        secret_sealed,
    }))
}

fn list_of(state: &Shared, space: &str) -> Result<Vec<GatewayHook>> {
    let ids: Vec<String> = state.auth.store.txn(|c| {
        let mut s = c.prepare("SELECT id FROM gateway_hooks WHERE space_id = ? AND revoked_at IS NULL ORDER BY created_at DESC")?;
        let rows = s.query_map(params![space], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let mut out = Vec::new();
    for id in ids {
        if let Some(s) = load(state, &id)? {
            out.push(s.hook);
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ rules

/// The value at a dotted path of the arguments (`a.b.0.c`).
pub fn at<'a>(args: &'a Value, path: &str) -> Option<&'a Value> {
    let mut v = args;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        v = match v {
            Value::Object(m) => m.get(part)?,
            Value::Array(a) => a.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(v)
}

pub(super) fn matches(pattern: &str, tool: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => tool.starts_with(prefix),
        None => pattern == tool,
    }
}

/// Check rules an owner gave: known kinds with what they need, workbooks of this space.
fn validate(state: &Shared, space: &str, rules: &HookRules) -> Result<Vec<String>> {
    if rules.rules.len() > 100 {
        bail!(crate::auth::bad_request("a hook has at most 100 rules"));
    }
    let mut workbooks: Vec<String> = Vec::new();
    for (i, r) in rules.rules.iter().enumerate() {
        let n = i + 1;
        if r.tool.trim().is_empty() || r.tool.len() > 200 {
            bail!(crate::auth::bad_request(format!("rule {n}: name the tool (1 to 200 characters; a trailing * matches a beginning)")));
        }
        let writes = matches!(r.kind, HookRuleKind::Sql | HookRuleKind::Append | HookRuleKind::Update | HookRuleKind::Delete);
        if writes {
            let Some(w) = r.workbook.as_deref() else { bail!(crate::auth::bad_request(format!("rule {n}: a rule that writes names the workbook its changes go to"))) };
            if state.workbook_space(w).ok().as_deref() != Some(space) {
                bail!(crate::auth::bad_request(format!("rule {n}: workbook {w} is not in this space")));
            }
            if !workbooks.iter().any(|x| x == w) {
                workbooks.push(w.to_string());
            }
        }
        if matches!(r.kind, HookRuleKind::Append | HookRuleKind::Update | HookRuleKind::Delete) && r.table.is_none() && r.table_arg.is_none() {
            bail!(crate::auth::bad_request(format!("rule {n}: give the table, or where the tool names it (table_arg)")));
        }
        if matches!(r.kind, HookRuleKind::Update | HookRuleKind::Delete) && r.key_arg.is_none() {
            bail!(crate::auth::bad_request(format!("rule {n}: give where the key is (key_arg)")));
        }
        if r.kind == HookRuleKind::Update && r.values_arg.is_none() {
            bail!(crate::auth::bad_request(format!("rule {n}: give where the new values are (values_arg)")));
        }
        if r.reason.as_ref().is_some_and(|x| x.chars().count() > 500) {
            bail!(crate::auth::bad_request(format!("rule {n}: keep the reason under 500 characters")));
        }
    }
    Ok(workbooks)
}

/// What a SQL statement is, as far as a hook needs to know.
#[derive(Debug, PartialEq, Eq)]
pub enum SqlClass {
    Read,
    /// `INSERT`, `UPDATE`, `DELETE` (or a statement that holds one).
    Write,
    /// Anything else (schema changes, grants, settings, several statements), with what it is.
    Other(String),
}

/// The words of a SQL text outside quotes and comments, upper case, and whether a `;` comes
/// before the end.
fn words(sql: &str) -> (Vec<String>, bool) {
    let b: Vec<char> = sql.chars().collect();
    let (mut i, mut out, mut cur, mut several) = (0usize, Vec::new(), String::new(), false);
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(cur.to_ascii_uppercase());
            cur.clear();
        }
    };
    while i < b.len() {
        let c = b[i];
        if c == '-' && b.get(i + 1) == Some(&'-') {
            flush(&mut cur, &mut out);
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'*') {
            flush(&mut cur, &mut out);
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if c == '\'' || c == '"' || c == '`' {
            flush(&mut cur, &mut out);
            i += 1;
            while i < b.len() {
                if b[i] == c {
                    if b.get(i + 1) == Some(&c) {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        if c == '$' {
            // A dollar-quoted string ($$ … $$ or $tag$ … $tag$).
            let mut j = i + 1;
            while j < b.len() && (b[j].is_alphanumeric() || b[j] == '_') {
                j += 1;
            }
            if b.get(j) == Some(&'$') {
                flush(&mut cur, &mut out);
                let tag: String = b[i..=j].iter().collect();
                let rest: String = b[j + 1..].iter().collect();
                match rest.find(&tag) {
                    Some(end) => i = j + 1 + rest[..end].chars().count() + tag.chars().count(),
                    None => i = b.len(),
                }
                continue;
            }
        }
        if c == ';' {
            flush(&mut cur, &mut out);
            if b[i + 1..].iter().any(|x| !x.is_whitespace()) {
                several = true;
            }
            i += 1;
            continue;
        }
        if c.is_alphanumeric() || c == '_' {
            cur.push(c);
        } else {
            flush(&mut cur, &mut out);
        }
        i += 1;
    }
    flush(&mut cur, &mut out);
    (out, several)
}

/// Read, write or something else (never runs anything).
pub fn classify_sql(sql: &str) -> SqlClass {
    let (w, several) = words(sql);
    if several {
        return SqlClass::Other("several statements".into());
    }
    let Some(first) = w.first() else { return SqlClass::Other("an empty statement".into()) };
    const OTHER: &[&str] = &["CREATE", "DROP", "ALTER", "TRUNCATE", "GRANT", "REVOKE", "COPY", "CALL", "DO", "EXECUTE", "SET", "RESET", "VACUUM", "ATTACH", "DETACH", "INSTALL", "LOAD", "PRAGMA", "COMMENT", "LOCK", "REINDEX", "CLUSTER", "REFRESH", "IMPORT", "EXPORT", "PREPARE", "DEALLOCATE", "LISTEN", "NOTIFY", "BEGIN", "COMMIT", "ROLLBACK", "SAVEPOINT", "START"];
    let mut write = false;
    for (i, x) in w.iter().enumerate() {
        let prev = if i > 0 { w[i - 1].as_str() } else { "" };
        match x.as_str() {
            // `SELECT … FOR UPDATE` / `FOR NO KEY UPDATE` lock rows; they are reads with a lock.
            "UPDATE" if prev == "FOR" || prev == "KEY" => {}
            // `ON CONFLICT … DO UPDATE` belongs to an INSERT.
            "UPDATE" if prev == "DO" => write = true,
            "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "UPSERT" | "REPLACE" if i == 0 || prev != "ON" => write = true,
            k if OTHER.contains(&k) && (i == 0 || prev == "AS" || prev == "(") => return SqlClass::Other(k.to_string()),
            _ => {}
        }
    }
    if write {
        return SqlClass::Write;
    }
    match first.as_str() {
        "SELECT" | "WITH" | "VALUES" | "TABLE" | "SHOW" | "EXPLAIN" | "DESCRIBE" | "SUMMARIZE" | "FROM" => SqlClass::Read,
        other => SqlClass::Other(other.to_string()),
    }
}

fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// A JSON value as a typed `$name` parameter (None: SQL NULL).
fn param(name: &str, v: &Value) -> alephgrid_core::QueryParam {
    use alephgrid_core::ParamType as T;
    let (ty, value) = match v {
        Value::Null => (T::Text, None),
        Value::Bool(b) => (T::Boolean, Some(b.to_string())),
        Value::Number(n) if n.is_i64() || n.is_u64() => (T::Integer, Some(n.to_string())),
        Value::Number(n) => (T::Double, Some(n.to_string())),
        Value::String(s) => (T::Text, Some(s.clone())),
        other => (T::Text, Some(other.to_string())),
    };
    alephgrid_core::QueryParam { name: name.to_string(), ty, value }
}

/// `"col" = $k0 AND …` (or `IS NULL`) for a key object.
fn condition(key: &serde_json::Map<String, Value>, params: &mut Vec<alephgrid_core::QueryParam>) -> Result<String> {
    if key.is_empty() {
        bail!("the key is empty: a change through a hook names the rows it touches");
    }
    let mut parts = Vec::new();
    for (i, (col, v)) in key.iter().enumerate() {
        if v.is_null() {
            parts.push(format!("{} IS NULL", ident(col)));
        } else {
            let n = format!("k{i}");
            parts.push(format!("{} = ${n}", ident(col)));
            params.push(param(&n, v));
        }
    }
    Ok(parts.join(" AND "))
}

/// Rows from a tool's arguments: a list of objects, one object, or `{columns, rows}`. From
/// objects, the columns come in the order they first appear, each object's keys in name order
/// (a JSON object has no order, and the parsed arguments keep none).
fn rows_of(v: &Value) -> Result<(Vec<String>, Vec<Vec<Value>>)> {
    if let (Some(cols), Some(rows)) = (v.get("columns").and_then(Value::as_array), v.get("rows").and_then(Value::as_array)) {
        let columns: Vec<String> = cols.iter().map(|c| c.as_str().map(str::to_string).ok_or_else(|| anyhow!("columns are names"))).collect::<Result<_>>()?;
        let rows: Vec<Vec<Value>> = rows.iter().map(|r| r.as_array().cloned().ok_or_else(|| anyhow!("each row is a list of values"))).collect::<Result<_>>()?;
        return Ok((columns, rows));
    }
    let objects: Vec<&serde_json::Map<String, Value>> = match v {
        Value::Array(a) => a.iter().map(|r| r.as_object().ok_or_else(|| anyhow!("each row is an object of column and value"))).collect::<Result<_>>()?,
        Value::Object(o) => vec![o],
        _ => bail!("the rows are a list of objects, one object, or {{columns, rows}}"),
    };
    let mut columns: Vec<String> = Vec::new();
    for o in &objects {
        for k in o.keys() {
            if !columns.iter().any(|c| c == k) {
                columns.push(k.clone());
            }
        }
    }
    let rows = objects.iter().map(|o| columns.iter().map(|c| o.get(c).cloned().unwrap_or(Value::Null)).collect()).collect();
    Ok((columns, rows))
}

/// What a rule makes of a call.
#[derive(Debug)]
pub enum Plan {
    Allow,
    Deny(String),
    Propose { workbook: String, op: alephgrid_core::ChangeOp, what: String },
}

fn table_of(r: &HookRule, args: &Value) -> Result<String> {
    if let Some(t) = &r.table {
        return Ok(t.clone());
    }
    let path = r.table_arg.as_deref().unwrap_or("table");
    at(args, path).and_then(Value::as_str).map(str::to_string).filter(|t| !t.trim().is_empty()).ok_or_else(|| anyhow!("the tool's arguments name no table at {path:?}"))
}

/// The plan for a call under the hook's rules (pure: runs nothing).
pub fn plan(rules: &HookRules, call: &Call) -> Plan {
    let Some(rule) = rules.rules.iter().find(|r| matches(&r.tool, &call.tool)) else {
        return if rules.allow_unmatched {
            Plan::Allow
        } else {
            Plan::Deny(format!("Alephgrid has no rule for the tool {:?}; the space's owner decides which tools run and which become changesets", one(&call.tool)))
        };
    };
    match plan_rule(rule, call) {
        Ok(p) => p,
        Err(e) => Plan::Deny(format!("{e:#}")),
    }
}

fn one(s: &str) -> String {
    super::one_line(s, 120)
}

fn plan_rule(r: &HookRule, call: &Call) -> Result<Plan> {
    let wb = || r.workbook.clone().ok_or_else(|| anyhow!("this rule names no workbook"));
    Ok(match r.kind {
        HookRuleKind::Read => Plan::Allow,
        HookRuleKind::Deny => Plan::Deny(r.reason.clone().unwrap_or_else(|| format!("the tool {:?} is not allowed here", one(&call.tool)))),
        HookRuleKind::Sql => {
            let sql = match &r.sql_arg {
                Some(p) => at(&call.args, p).and_then(Value::as_str),
                None => ["sql", "query", "statement"].iter().find_map(|k| at(&call.args, k).and_then(Value::as_str)),
            }
            .ok_or_else(|| anyhow!("the tool's arguments hold no SQL text where the rule says"))?;
            match classify_sql(sql) {
                SqlClass::Read if r.allow_reads.unwrap_or(true) => Plan::Allow,
                SqlClass::Read => Plan::Deny("reads through this tool are not allowed here".into()),
                SqlClass::Write => Plan::Propose { workbook: wb()?, op: alephgrid_core::ChangeOp::SqlChange { sql: sql.to_string(), params: Vec::new() }, what: "a SQL change".into() },
                SqlClass::Other(k) => Plan::Deny(format!(
                    "Alephgrid takes INSERT, UPDATE and DELETE on one table as a changeset for a person to approve; {} is refused here (schema changes and other statements go through your own change process)",
                    k.to_lowercase()
                )),
            }
        }
        HookRuleKind::Append => {
            let table = table_of(r, &call.args)?;
            let path = r.rows_arg.as_deref().unwrap_or("rows");
            let v = at(&call.args, path).ok_or_else(|| anyhow!("the tool's arguments hold no rows at {path:?}"))?;
            let (columns, rows) = rows_of(v)?;
            if rows.is_empty() {
                bail!("there are no rows to add");
            }
            if rows.len() > alephgrid_core::changeset::MAX_APPEND_ROWS {
                bail!("add at most {} rows at once", alephgrid_core::changeset::MAX_APPEND_ROWS);
            }
            Plan::Propose { workbook: wb()?, what: format!("{} new rows in {table}", rows.len()), op: alephgrid_core::ChangeOp::AppendRows { table, columns, rows } }
        }
        HookRuleKind::Update | HookRuleKind::Delete => {
            let table = table_of(r, &call.args)?;
            let kp = r.key_arg.as_deref().unwrap_or("key");
            let key = at(&call.args, kp).and_then(Value::as_object).ok_or_else(|| anyhow!("the tool's arguments hold no key object at {kp:?}"))?;
            let mut params = Vec::new();
            let cond = condition(key, &mut params)?;
            if r.kind == HookRuleKind::Delete {
                return Ok(Plan::Propose { workbook: wb()?, what: format!("removing rows of {table}"), op: alephgrid_core::ChangeOp::SqlChange { sql: format!("DELETE FROM {} WHERE {cond}", ident(&table)), params } });
            }
            let vp = r.values_arg.as_deref().unwrap_or("values");
            let values = at(&call.args, vp).and_then(Value::as_object).ok_or_else(|| anyhow!("the tool's arguments hold no values object at {vp:?}"))?;
            if values.is_empty() {
                bail!("there are no values to set");
            }
            let mut sets = Vec::new();
            for (i, (col, v)) in values.iter().enumerate() {
                let n = format!("v{i}");
                sets.push(format!("{} = ${n}", ident(col)));
                params.push(param(&n, v));
            }
            Plan::Propose { workbook: wb()?, what: format!("an update of {table}"), op: alephgrid_core::ChangeOp::SqlChange { sql: format!("UPDATE {} SET {} WHERE {cond}", ident(&table), sets.join(", ")), params } }
        }
    })
}

// ------------------------------------------------------------ authentication

/// Whether the request proves it comes from the hook's gateway.
fn authenticated(stored: &Stored, state: &Shared, headers: &HeaderMap, query: Option<&str>, body: &[u8]) -> bool {
    match stored.hook.auth {
        HookAuth::Bearer => {
            // Gateways that send no headers of ours put the secret in the hook URL (`?key=`).
            let from_url = || {
                if !adapters::key_in_url(&stored.hook.adapter) {
                    return None;
                }
                query?.split('&').find_map(|kv| kv.strip_prefix("key=")).map(percent_decode)
            };
            let secret = match crate::auth::bearer(headers) {
                Ok(Some(s)) => s.to_string(),
                Ok(None) => match from_url() {
                    Some(s) => s,
                    None => return false,
                },
                Err(_) => return false,
            };
            stored.secret_hash.as_deref().is_some_and(|h| state.auth.store.verify(&secret, h))
        }
        HookAuth::Hmac => {
            let Some(sealed) = stored.secret_sealed.as_deref() else { return false };
            let Ok(secret) = state.auth.store.unseal(SEAL_PURPOSE, sealed) else { return false };
            match adapters::signature(&stored.hook.adapter, headers, body, &secret) {
                adapters::Signed::Valid { replay_key, at } => {
                    let now = crate::auth::now_ms() / 1000;
                    if let Some(t) = at {
                        if t + SIGNED_WINDOW_SECS < now || t > now + 60 {
                            return false;
                        }
                    }
                    // A signed request is accepted once (gateways retry with a new signature
                    // or the same body; the same body maps to the same changeset anyway).
                    match replay_key {
                        Some(k) => state.auth.store.use_once("hook", &format!("{} {k}", stored.hook.id), (now + 2 * SIGNED_WINDOW_SECS) * 1000).unwrap_or(false),
                        None => true,
                    }
                }
                adapters::Signed::Invalid => false,
            }
        }
        HookAuth::Mtls => {
            let Some(name) = super::settings().client_cert_header else { return false };
            let Some(pin) = stored.hook.cert_sha256.as_deref() else { return false };
            let Some(v) = headers.get(name.as_str()).and_then(|v| v.to_str().ok()) else { return false };
            client_cert_sha256(v).is_some_and(|fp| crate::auth::same(&fp, &pin.to_ascii_lowercase()))
        }
    }
}

/// The SHA-256 (hex) of a certificate forwarded as RFC 9440 `Client-Cert: :<base64 DER>:` (or
/// URL-encoded PEM, as some proxies send).
pub fn client_cert_sha256(v: &str) -> Option<String> {
    use base64::Engine;
    let t = v.trim();
    let der = if let Some(b) = t.strip_prefix(':').and_then(|x| x.strip_suffix(':')) {
        base64::engine::general_purpose::STANDARD.decode(b).ok()?
    } else {
        let pem = percent_decode(t);
        let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect::<Vec<_>>().join("");
        base64::engine::general_purpose::STANDARD.decode(body.trim()).ok()?
    };
    if der.is_empty() {
        return None;
    }
    Some(alephgrid_auth::hex(&Sha256::digest(&der)))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            let hex = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hex(b[i + 1]) * 16 + hex(b[i + 2]));
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ------------------------------------------------------------------ the call

/// The connection as the principal it acts with (at most a viewer), or why it may not act.
fn principal_of(state: &Shared, conn: &AgentConnection) -> Result<Principal> {
    if conn.revoked_at.is_some() || conn.expires_at <= crate::auth::now_ms() {
        bail!(crate::auth::refused("this hook's agent connection was revoked or expired; the space's owner makes a new hook"));
    }
    let role = crate::governance::scopes::agent_authority(&state.auth, conn)?;
    Ok(Principal::Token { id: format!("agent-{}", conn.id), name: conn.name.clone(), space: conn.space_id.clone(), role, expires_at: conn.expires_at })
}

/// A stable operation id for a gateway call: its own id when it sends one, else the call's
/// content within the hour (so a retry finds the same changeset).
fn operation_id(hook: &str, call: &Call) -> String {
    let key = match &call.call_id {
        Some(id) => format!("{hook}\nid\n{id}"),
        None => format!("{hook}\n{}\n{}\n{}", call.tool, call.args, crate::auth::now_ms() / 3_600_000),
    };
    format!("hook-{}", &alephgrid_auth::hex(&Sha256::digest(key.as_bytes()))[..40])
}

/// Propose the plan's change as the hook's connection, the way the MCP proposal tools do.
async fn propose(state: &Shared, hook: &GatewayHook, conn: &AgentConnection, call: &Call, workbook: String, op: alephgrid_core::ChangeOp, what: String) -> Result<Value> {
    {
        let (s, c, w) = (state.clone(), conn.clone(), workbook.clone());
        tokio::task::spawn_blocking(move || -> Result<()> {
            let p = principal_of(&s, &c)?;
            if !c.has_scope("propose") {
                bail!(crate::auth::forbidden("propose changes: this hook's connection only reads"));
            }
            if c.workbooks.as_ref().is_some_and(|l| !l.iter().any(|x| x == &w)) || s.workbook_space(&w).ok().as_deref() != Some(c.space_id.as_str()) {
                bail!(crate::auth::not_found(format!("workbook {w} not found")));
            }
            s.require_workbook(&p, &w, Cap::View)?;
            Ok(())
        })
        .await
        .map_err(|e| anyhow!("{e}"))??;
    }
    // A proposal may not use a column masked for the connection (C1).
    {
        let (s, w, o, label) = (state.clone(), workbook.clone(), op.clone(), conn.max_label);
        tokio::task::spawn_blocking(move || s.get(&w)?.read_blocking(crate::state::ReadFor::agent(&s), |r| r.check_proposal(label, &o))).await.map_err(|e| anyhow!("{e}"))??;
    }
    let who = [call.user.as_deref().map(|u| format!("for {}", one(u))), call.agent.as_deref().map(|a| format!("agent {}", one(a)))].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let title = super::one_line(&format!("{} through {}: {what}", call.tool, hook.name), 200);
    let mut rationale = format!("Proposed by the gateway hook “{}” ({}) when the tool {:?} was called", hook.name, hook.adapter, one(&call.tool));
    if !who.is_empty() {
        rationale.push_str(&format!(" {who}"));
    }
    if let Some(id) = &call.call_id {
        rationale.push_str(&format!("; call {}", one(id)));
    }
    if let Some(t) = &call.trace {
        rationale.push_str(&format!("; trace {}", one(t)));
    }
    rationale.push_str(". The tool did not run.");
    // Runs live in the control database (shared by every node).
    let taint = {
        let (s, c) = (state.clone(), conn.id.clone());
        tokio::task::spawn_blocking(move || crate::governance::runs::taint_of(&s.auth.store, &c)).await?
    };
    let p = crate::governance::changesets::Proposal {
        op,
        title,
        rationale,
        operation_id: Some(operation_id(&hook.id, call)),
        supersedes: None,
        run: call.trace.as_deref().map(|t| super::one_line(t, 64)),
        taint,
        because: vec![],
    };
    crate::governance::changesets::propose(state, conn, &workbook, p).await
}

/// The decision for a parsed call.
pub async fn decide(state: &Shared, hook: &GatewayHook, conn: &AgentConnection, call: &Call) -> Decision {
    match plan(&hook.rules, call) {
        Plan::Allow => {
            // Reads still need the connection to be allowed to act now.
            let (s, c) = (state.clone(), conn.clone());
            match tokio::task::spawn_blocking(move || principal_of(&s, &c)).await {
                Ok(Ok(_)) => Decision::Allow,
                Ok(Err(e)) => Decision::Deny(crate::http::sentence(&format!("{e:#}"))),
                Err(e) => Decision::Deny(e.to_string()),
            }
        }
        Plan::Deny(reason) => Decision::Deny(crate::http::sentence(&reason)),
        Plan::Propose { workbook, op, what } => {
            let (s, h, c, k, w) = (state.clone(), hook.clone(), conn.clone(), call.clone(), workbook.clone());
            let task = tokio::spawn(async move { propose(&s, &h, &c, &k, w, op, what).await });
            match tokio::time::timeout(ANSWER_WITHIN, task).await {
                Ok(Ok(Ok(v))) => pending(state, &workbook, v),
                Ok(Ok(Err(e))) => Decision::Deny(crate::http::sentence(&format!("this change was not recorded: {e:#}"))),
                Ok(Err(e)) => Decision::Deny(format!("This change was not recorded: {e}")),
                // The preview goes on; the same call again finds the changeset it records.
                Err(_) => Decision::Deny("This change is being previewed and recorded as a changeset; nothing has changed. Send the same call again in a few seconds to get its changeset id.".into()),
            }
        }
    }
}

fn pending(state: &Shared, workbook: &str, mut v: Value) -> Decision {
    // The change as RFC 9396 authorization details, for the gateway's own records.
    super::authz::annotate(state, &mut v);
    let id = v["changeset"].as_str().unwrap_or("").to_string();
    let cs_state = v["state"].as_str().unwrap_or("pending").to_string();
    let base = state.auth.config.public_url.clone().unwrap_or_default();
    let review_url = format!("{}/review/{workbook}/{id}", base.trim_end_matches('/'));
    let message = match cs_state.as_str() {
        "applied" => format!("Applied as changeset {id}: the space's approval rule approves changes like this one. The tool itself did not run. A person can still revert it at {review_url}."),
        "pending" => format!("Pending changeset {id}: nothing has changed. The tool did not run; a person reviews the change at {review_url} and approves or rejects it."),
        other => format!("Changeset {id} is {other}; nothing has changed and the tool did not run. See {review_url}."),
    };
    Decision::Pending { changeset: id, workbook: workbook.to_string(), state: cs_state, review_url, message, view: v }
}

/// `POST /hooks/{id}`: a gateway asks before a tool runs.
pub async fn call(State(state): State<Shared>, Path(id): Path<String>, RawQuery(query): RawQuery, headers: HeaderMap, body: Bytes) -> Response {
    handle(state, id, None, query, headers, body).await
}

/// `POST /hooks/{id}/{phase}`: gateways that post each hook point to its own path (`/pre`,
/// `/post`, `/access`). Only `pre` decides; the others are let through.
pub async fn call_phase(State(state): State<Shared>, Path((id, phase)): Path<(String, String)>, RawQuery(query): RawQuery, headers: HeaderMap, body: Bytes) -> Response {
    handle(state, id, Some(phase), query, headers, body).await
}

/// `GET /hooks/{id}/{phase}`: gateways that poll a health path get an answer (it says
/// nothing about the hook, which may not exist).
pub async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn handle(state: Shared, id: String, phase: Option<String>, query: Option<String>, headers: HeaderMap, body: Bytes) -> Response {
    if body.len() > MAX_BODY {
        return (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({ "error": "the request is too large" }))).into_response();
    }
    let unauthorized = || (StatusCode::UNAUTHORIZED, Json(json!({ "error": "this hook does not recognize the request's credentials" }))).into_response();
    let (s, i, h, b, q) = (state.clone(), id.clone(), headers.clone(), body.clone(), query.clone());
    let found = tokio::task::spawn_blocking(move || -> Result<Option<(GatewayHook, AgentConnection)>> {
        let Some(stored) = load(&s, &i)? else { return Ok(None) };
        if stored.hook.revoked_at.is_some() || !authenticated(&stored, &s, &h, q.as_deref(), &b) {
            return Ok(None);
        }
        let Some((conn, _)) = s.auth.store.agent(&stored.hook.connection_id)? else { return Ok(None) };
        s.auth.store.txn(|c| {
            c.execute("UPDATE gateway_hooks SET last_used = ? WHERE id = ?", params![crate::auth::now_ms() as i64, stored.hook.id])?;
            Ok(())
        })?;
        Ok(Some((stored.hook, conn)))
    })
    .await;
    // Unknown, revoked or unauthenticated hooks look the same.
    let Ok(Ok(Some((hook, conn)))) = found else { return unauthorized() };
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("the request is not JSON: {e}") }))).into_response(),
    };
    if phase.as_deref().is_some_and(|p| p != "pre") {
        return adapters::answer(&hook.adapter, &parsed, None, &Decision::Allow);
    }
    let call = match adapters::parse(&hook.adapter, &parsed, &headers) {
        Ok(Some(c)) => c,
        // Not a tool call (a listing, a response phase): nothing to decide.
        Ok(None) => return adapters::answer(&hook.adapter, &parsed, None, &Decision::Allow),
        Err(why) => return adapters::answer(&hook.adapter, &parsed, None, &Decision::Deny(why)),
    };
    let decision = decide_recorded(&state, &hook, &conn, &call, &headers).await;
    adapters::answer(&hook.adapter, &parsed, Some(&call), &decision)
}

/// The wrap hook a request's token names (`agw_<id>_<secret>`), with its agent connection;
/// `None` when the token is unknown, wrong or revoked (they look the same).
pub(super) fn by_wrap_token(state: &Shared, headers: &HeaderMap) -> Result<Option<(GatewayHook, AgentConnection)>> {
    let Ok(Some(token)) = crate::auth::bearer(headers) else { return Ok(None) };
    let Some(id) = token.strip_prefix(super::wrap::TOKEN_PREFIX).and_then(|r| r.get(..16)).filter(|id| id.chars().all(|c| c.is_ascii_hexdigit())) else { return Ok(None) };
    let Some(stored) = load(state, id)? else { return Ok(None) };
    if stored.hook.adapter != "wrap" || stored.hook.revoked_at.is_some() || !authenticated(&stored, state, headers, None, b"") {
        return Ok(None);
    }
    let Some((conn, _)) = state.auth.store.agent(&stored.hook.connection_id)? else { return Ok(None) };
    state.auth.store.txn(|c| {
        c.execute("UPDATE gateway_hooks SET last_used = ? WHERE id = ?", params![crate::auth::now_ms() as i64, stored.hook.id])?;
        Ok(())
    })?;
    Ok(Some((stored.hook, conn)))
}

/// [`decide`], with its span, metric, the connection's activity and the audit log.
pub(super) async fn decide_recorded(state: &Shared, hook: &GatewayHook, conn: &AgentConnection, call: &Call, headers: &HeaderMap) -> Decision {
    let (state, hook, conn, call) = (state.clone(), hook.clone(), conn.clone(), call.clone());
    let started = std::time::Instant::now();
    // An OpenTelemetry span of the decision (when export is on), in the gateway's trace.
    let span = super::otel::enabled().then(|| {
        let parent = headers.get("traceparent").and_then(|v| v.to_str().ok()).or(call.trace.as_deref()).and_then(super::otel::parse_traceparent);
        let mut s = super::otel::Span::start(format!("hook {}", call.tool), super::otel::Kind::Server, parent);
        s.str("gen_ai.operation.name", "execute_tool").str("gen_ai.tool.name", call.tool.clone()).str("gen_ai.agent.id", conn.id.clone()).str("gen_ai.agent.name", conn.name.clone()).str("alephgrid.hook.id", hook.id.clone()).str("alephgrid.hook.adapter", hook.adapter.clone());
        if let Some(c) = &call.call_id {
            s.str("gen_ai.tool.call.id", c.clone());
        }
        s
    });
    let decision = decide(&state, &hook, &conn, &call).await;
    if let Some(mut s) = span {
        s.str("alephgrid.hook.decision", decision.kind());
        match &decision {
            Decision::Pending { view, .. } => {
                super::otel::annotate(&mut s, view);
                if let Some(cs) = view["changeset"].as_str() {
                    super::otel::remember(&format!("changeset:{cs}"), s.ctx);
                }
            }
            Decision::Deny(r) => {
                s.fail(super::one_line(r, 300));
            }
            Decision::Allow => {}
        }
        s.end();
    }
    state.metrics.inc("alephgrid_hook_decisions_total", &[("decision", decision.kind())]);
    // The connection's activity and the audit log: what the gateway asked and the answer.
    {
        let (s, c, h, k, d) = (state.clone(), conn.clone(), hook.clone(), call.clone(), decision.clone());
        let ms = started.elapsed().as_millis() as u64;
        tokio::task::spawn_blocking(move || {
            let wb = match &d {
                Decision::Pending { workbook, .. } => Some(workbook.clone()),
                _ => None,
            };
            let mut detail = json!({ "hook": h.id, "adapter": h.adapter, "tool": k.tool, "decision": d.kind(), "ms": ms });
            if let Some(x) = &k.call_id {
                detail["call"] = json!(x);
            }
            if let Some(x) = &k.user {
                detail["user"] = json!(x);
            }
            if let Some(x) = &k.trace {
                detail["trace"] = json!(x);
            }
            match &d {
                Decision::Pending { changeset, state, .. } => {
                    detail["changeset"] = json!(changeset);
                    detail["state"] = json!(state);
                }
                Decision::Deny(r) => detail["reason"] = json!(r),
                Decision::Allow => {}
            }
            let ok = !matches!(d, Decision::Deny(_));
            let _ = s.auth.store.log_agent(&c.id, &format!("hook:{}", super::one_line(&k.tool, 80)), wb.as_deref(), ok, &detail);
            if let Ok(p) = principal_of(&s, &c) {
                let org = s.auth.store.space(&c.space_id).ok().flatten().map(|x| x.org_id);
                s.auth.audit(&p, "agent_hook_call", org.as_deref(), Some(&c.space_id), wb.as_deref(), detail);
            }
        });
    }
    decision
}

// ------------------------------------------------------------ managing hooks

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
    adapter: String,
    auth: HookAuth,
    #[serde(default)]
    cert_sha256: Option<String>,
    /// The gateway's own signing secret, for gateways that make it (HMAC); otherwise one is made.
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    rules: HookRules,
    /// How long its connection lasts (1 to 366 days; default 90).
    #[serde(default)]
    days: Option<u64>,
    /// The highest column label its connection reads (default `internal`).
    #[serde(default)]
    max_label: Option<alephgrid_core::Label>,
}

fn owner_of(state: &Shared, p: &Principal, space: &str) -> Result<crate::auth::Space> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("manage gateway hooks with a token"));
    }
    Ok(state.auth.require_space(p, space, Cap::ManageMembers)?.0)
}

/// `GET /api/spaces/{id}/hooks` (space owners).
pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(space): Path<String>) -> ApiResult<Json<Vec<GatewayHook>>> {
    Ok(Json(
        blocking(move || {
            owner_of(&state, &p, &space)?;
            list_of(&state, &space)
        })
        .await?,
    ))
}

fn check_fingerprint(fp: Option<&str>) -> Result<Option<String>> {
    let Some(fp) = fp else { return Ok(None) };
    let clean: String = fp.chars().filter(|c| *c != ':' && !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    if clean.len() != 64 || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!(crate::auth::bad_request("the certificate fingerprint is its SHA-256: 64 hex digits (colons allowed)"));
    }
    Ok(Some(clean))
}

/// `POST /api/spaces/{id}/hooks` (space owners, recent sign-in): make a hook and its agent
/// connection. The secret is shown once.
pub async fn create(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(space): Path<String>, Json(b): Json<CreateBody>) -> ApiResult<Json<Value>> {
    Ok(Json(
        blocking(move || {
            let sp = owner_of(&state, &p, &space)?;
            state.auth.require_recent_auth(&p, "make a gateway hook")?;
            let name = b.name.trim();
            if name.is_empty() || name.chars().count() > 80 {
                bail!(crate::auth::bad_request("name the hook after its gateway (1 to 80 characters)"));
            }
            if !adapters::ADAPTERS.contains(&b.adapter.as_str()) {
                bail!(crate::auth::bad_request(format!("the gateway is one of {}", adapters::ADAPTERS.join(", "))));
            }
            let cert = check_fingerprint(b.cert_sha256.as_deref())?;
            if b.auth == HookAuth::Mtls {
                if cert.is_none() {
                    bail!(crate::auth::bad_request("a hook that authenticates with a client certificate pins its SHA-256 fingerprint"));
                }
                if super::settings().client_cert_header.is_none() {
                    bail!(crate::auth::bad_request("client certificates need a TLS proxy that forwards them: the operator starts the server with --hook-client-cert-header"));
                }
            }
            if b.adapter == "wrap" && b.auth != HookAuth::Bearer {
                bail!(crate::auth::bad_request("a wrap hook authenticates with its token (auth \"bearer\")"));
            }
            if b.auth == HookAuth::Hmac && !adapters::signs(&b.adapter) {
                bail!(crate::auth::bad_request(format!("the {} gateway does not sign its requests; use a bearer secret or a client certificate", b.adapter)));
            }
            let workbooks = validate(&state, &space, &b.rules)?;
            let days = b.days.unwrap_or(90).clamp(1, crate::auth::MAX_TOKEN_DAYS);
            let conn_id = crate::auth::random_id();
            let hook_id = crate::auth::random_id();
            let list = if workbooks.is_empty() { None } else { Some(workbooks) };
            let conn = state.auth.store.create_agent_scoped(&conn_id, "", &format!("{name} (gateway hook)"), &space, list.as_deref(), &p.actor(), crate::auth::now_ms() + days * 86_400_000, &["read", "propose"])?;
            if let Some(l) = b.max_label {
                state.auth.store.set_agent_limits(&conn_id, l, conn.read_rows_per_day, conn.read_bytes_per_day)?;
            }
            let pasted = b.secret.as_deref().map(str::trim).filter(|x| !x.is_empty());
            if let Some(x) = pasted {
                if b.auth != HookAuth::Hmac || x.chars().count() < 16 || x.chars().count() > 512 || x.chars().any(char::is_control) {
                    bail!(crate::auth::bad_request("a pasted secret is the gateway's own signing secret (HMAC hooks), 16 to 512 characters"));
                }
            } else if b.auth == HookAuth::Hmac && adapters::gateway_makes_secret(&b.adapter) {
                bail!(crate::auth::bad_request(format!("the {} gateway makes the signing secret: paste it here", b.adapter)));
            }
            // A wrap token names its hook (`agw_<id>_<secret>`), so `alephgrid wrap` needs no hook id.
            let secret = match pasted {
                Some(x) => x.to_string(),
                None if b.adapter == "wrap" => format!("{}{hook_id}_{}", super::wrap::TOKEN_PREFIX, crate::auth::secret()),
                None => crate::auth::secret(),
            };
            let (hash, sealed) = match b.auth {
                HookAuth::Bearer => (Some(state.auth.store.hash(&secret)), None),
                HookAuth::Hmac => (None, Some(state.auth.store.seal(SEAL_PURPOSE, secret.as_bytes())?)),
                HookAuth::Mtls => (None, None),
            };
            state.auth.store.txn(|c| {
                c.execute("UPDATE agent_connections SET kind = 'hook' WHERE id = ?", params![conn_id])?;
                c.execute(
                    "INSERT INTO gateway_hooks (id, space_id, name, adapter, auth, secret_hash, secret_sealed, cert_sha256, connection_id, rules, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![hook_id, space, name, b.adapter, b.auth.as_str(), hash, sealed, cert, conn_id, serde_json::to_string(&b.rules)?, p.actor(), crate::auth::now_ms() as i64],
                )?;
                Ok(())
            })?;
            state.auth.bump();
            state.auth.audit(&p, "gateway_hook_created", Some(&sp.org_id), Some(&space), None, json!({ "hook": hook_id, "connection": conn_id, "adapter": b.adapter, "auth": b.auth.as_str(), "rules": b.rules.rules.len() }));
            let hook = load(&state, &hook_id)?.ok_or_else(|| anyhow!("the hook vanished"))?.hook;
            let mut out = json!({ "hook": hook, "setup": adapters::setup_note(&b.adapter, b.auth.as_str()) });
            if b.auth != HookAuth::Mtls && pasted.is_none() {
                out["secret"] = json!(secret);
            }
            Ok(out)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct UpdateBody {
    rules: HookRules,
}

fn managed(state: &Shared, p: &Principal, space: &str, id: &str) -> Result<GatewayHook> {
    owner_of(state, p, space)?;
    load(state, id)?.map(|s| s.hook).filter(|h| h.space_id == space && h.revoked_at.is_none()).ok_or_else(|| crate::auth::not_found("hook not found"))
}

/// `PUT /api/spaces/{id}/hooks/{hook}`: replace the rules (space owners, recent sign-in).
pub async fn update(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((space, id)): Path<(String, String)>, Json(b): Json<UpdateBody>) -> ApiResult<Json<GatewayHook>> {
    Ok(Json(
        blocking(move || {
            let hook = managed(&state, &p, &space, &id)?;
            state.auth.require_recent_auth(&p, "change a gateway hook")?;
            let workbooks = validate(&state, &space, &b.rules)?;
            let list = if workbooks.is_empty() { None } else { Some(serde_json::to_string(&workbooks)?) };
            state.auth.store.txn(|c| {
                c.execute("UPDATE gateway_hooks SET rules = ? WHERE id = ?", params![serde_json::to_string(&b.rules)?, id])?;
                c.execute("UPDATE agent_connections SET workbooks = ? WHERE id = ?", params![list, hook.connection_id])?;
                Ok(())
            })?;
            state.auth.bump();
            let org = state.auth.store.space(&space)?.map(|s| s.org_id);
            state.auth.audit(&p, "gateway_hook_changed", org.as_deref(), Some(&space), None, json!({ "hook": id, "rules": b.rules.rules.len() }));
            Ok(load(&state, &id)?.ok_or_else(|| anyhow!("the hook vanished"))?.hook)
        })
        .await?,
    ))
}

/// `DELETE /api/spaces/{id}/hooks/{hook}`: revoke the hook and its connection.
pub async fn revoke(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((space, id)): Path<(String, String)>) -> ApiResult<StatusCode> {
    blocking(move || {
        let hook = managed(&state, &p, &space, &id)?;
        state.auth.store.txn(|c| {
            c.execute("UPDATE gateway_hooks SET revoked_at = ? WHERE id = ?", params![crate::auth::now_ms() as i64, id])?;
            Ok(())
        })?;
        state.auth.store.revoke_agent(&hook.connection_id)?;
        state.auth.bump();
        let org = state.auth.store.space(&space)?.map(|s| s.org_id);
        state.auth.audit(&p, "gateway_hook_revoked", org.as_deref(), Some(&space), None, json!({ "hook": id, "connection": hook.connection_id }));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: &str, args: Value) -> Call {
        Call { tool: tool.into(), args, call_id: None, user: None, agent: None, trace: None }
    }

    #[test]
    fn sql_is_classified_without_running_it() {
        assert_eq!(classify_sql("SELECT * FROM t WHERE a = 'DELETE'"), SqlClass::Read);
        assert_eq!(classify_sql("  -- note\n with x as (select 1) select * from x"), SqlClass::Read);
        assert_eq!(classify_sql("select * from t for update"), SqlClass::Read);
        assert_eq!(classify_sql("UPDATE t SET a = 1 WHERE id = 2"), SqlClass::Write);
        assert_eq!(classify_sql("insert into t values (1) on conflict (id) do update set a = 2"), SqlClass::Write);
        assert_eq!(classify_sql("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d"), SqlClass::Write);
        assert_eq!(classify_sql("DROP TABLE t"), SqlClass::Other("DROP".into()));
        assert_eq!(classify_sql("select 1; drop table t"), SqlClass::Other("several statements".into()));
        assert_eq!(classify_sql("select $$; drop table t$$"), SqlClass::Read);
        assert_eq!(classify_sql("update t set a = 1;"), SqlClass::Write);
    }

    #[test]
    fn rules_map_tools_to_plans() {
        let rules: HookRules = serde_json::from_value(json!({ "rules": [
            { "tool": "execute_sql", "kind": "sql", "workbook": "w1", "sql_arg": "query" },
            { "tool": "insert_*", "kind": "append", "workbook": "w1", "table_arg": "table", "rows_arg": "rows" },
            { "tool": "update_row", "kind": "update", "workbook": "w1", "table": "orders", "key_arg": "where", "values_arg": "set" },
            { "tool": "list_tables", "kind": "read" }
        ] })).unwrap();
        assert!(matches!(plan(&rules, &call("list_tables", json!({}))), Plan::Allow));
        assert!(matches!(plan(&rules, &call("execute_sql", json!({ "query": "select 1" }))), Plan::Allow));
        assert!(matches!(plan(&rules, &call("execute_sql", json!({ "query": "truncate t" }))), Plan::Deny(_)));
        assert!(matches!(plan(&rules, &call("send_email", json!({}))), Plan::Deny(_)));
        match plan(&rules, &call("execute_sql", json!({ "query": "delete from t where id = 3" }))) {
            Plan::Propose { workbook, op: alephgrid_core::ChangeOp::SqlChange { sql, .. }, .. } => {
                assert_eq!(workbook, "w1");
                assert_eq!(sql, "delete from t where id = 3");
            }
            other => panic!("{other:?}"),
        }
        match plan(&rules, &call("insert_orders", json!({ "table": "orders", "rows": [{ "id": 1, "a": "x" }, { "id": 2, "b": true }] }))) {
            Plan::Propose { op: alephgrid_core::ChangeOp::AppendRows { table, columns, rows }, .. } => {
                assert_eq!(table, "orders");
                assert_eq!(columns, vec!["a", "id", "b"]);
                assert_eq!(rows[1], vec![Value::Null, json!(2), json!(true)]);
            }
            other => panic!("{other:?}"),
        }
        match plan(&rules, &call("update_row", json!({ "where": { "id": 7, "region": null }, "set": { "status": "shipped" } }))) {
            Plan::Propose { op: alephgrid_core::ChangeOp::SqlChange { sql, params }, .. } => {
                assert_eq!(sql, "UPDATE \"orders\" SET \"status\" = $v0 WHERE \"id\" = $k0 AND \"region\" IS NULL");
                assert_eq!(params.len(), 2);
                assert_eq!(params[0].name, "k0");
                assert_eq!(params[0].ty, alephgrid_core::ParamType::Integer);
            }
            other => panic!("{other:?}"),
        }
        let open = HookRules { rules: vec![], allow_unmatched: true };
        assert!(matches!(plan(&open, &call("anything", json!({}))), Plan::Allow));
    }

    #[test]
    fn forwarded_certificates_are_fingerprinted() {
        use base64::Engine;
        let der = b"not really a certificate";
        let want = alephgrid_auth::hex(&Sha256::digest(der));
        let rfc = format!(":{}:", base64::engine::general_purpose::STANDARD.encode(der));
        assert_eq!(client_cert_sha256(&rfc).unwrap(), want);
        let pem = format!("-----BEGIN%20CERTIFICATE-----%0A{}%0A-----END%20CERTIFICATE-----", base64::engine::general_purpose::STANDARD.encode(der));
        assert_eq!(client_cert_sha256(&pem).unwrap(), want);
    }

    #[test]
    fn operation_ids_are_stable_per_call() {
        let mut c = call("t", json!({ "a": 1 }));
        c.call_id = Some("abc".into());
        assert_eq!(operation_id("h", &c), operation_id("h", &c));
        assert!(operation_id("h", &c).len() <= 64);
        let mut d = c.clone();
        d.call_id = Some("abd".into());
        assert_ne!(operation_id("h", &c), operation_id("h", &d));
    }
}
