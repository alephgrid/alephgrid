//! Controls evidence (docs/SECURITY.md, "Controls report"; plan D3): one report of who can
//! do what and what changed, for an access review or an audit.
//!
//! `GET /api/admin/controls` (instance admins) and `GET /api/orgs/{id}/controls`
//! (organization admins, that organization only), as JSON or, with `format=csv&section=…`,
//! one CSV per section:
//!
//! * `spaces`: each space with who decides on agent proposals and who publishes;
//! * `members`: each space's roles: direct grants, group grants, organization admins (owners
//!   of every space of their organization) and instance admins;
//! * `agents`: agent connections with scopes, the person each acts for, created, last used,
//!   expiry and state; `tokens`: service tokens likewise;
//! * `changes`: configuration changes from the audit log in the period (roles, spaces,
//!   tokens, agent connections, keys, single sign-on, provisioning, backups);
//! * `backups` (instance admins): the schedule, the last attempt, the backups on disk and
//!   every backup event of the period.
//!
//! Reading it is audited (`controls_report_read`).

use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::auth::store::AuditEvent;
use crate::auth::{MemberKind, OrgRole, Principal, SpaceRole};
use crate::http::{blocking, ApiResult};
use crate::state::Shared;

/// Default period of the configuration changes: the last 90 days.
const DEFAULT_DAYS: u64 = 90;
/// Most audit events per list.
const MAX_EVENTS: i64 = 10_000;

/// Audit actions that change configuration: who may do what, credentials, keys, sign-in,
/// provisioning, approval rules, checks and period locks, and backups (prefixes).
pub const CONFIG_ACTIONS: &[&str] = &[
    "space_", "organization_", "invitation_", "token_", "agent_connection_", "key_", "sso_", "scim_", "realm_", "lake_connection_", "backup_", "user_",
    "instance_admin_", "password_reset", "oauth_consent", "org_moved", "policy_", "check_", "period_",
];

/// The report sections a CSV can hold.
pub const SECTIONS: &[&str] = &["spaces", "members", "agents", "tokens", "changes", "backups"];

#[derive(Debug, Clone, Serialize, TS)]
pub struct ControlSpace {
    pub id: String,
    pub name: String,
    pub org_id: String,
    pub org_name: String,
    pub decide_role: SpaceRole,
    pub publish_role: SpaceRole,
    pub allow_self_approval: bool,
    pub workbooks: u32,
    /// Approval rules in force (track B3) and the digest over them; no rules: one person decides.
    pub policy_rules: u32,
    pub policy_digest: String,
}

/// One role someone holds in a space, and how.
#[derive(Debug, Clone, Serialize, TS)]
pub struct ControlMember {
    pub org_id: String,
    pub space_id: String,
    pub space_name: String,
    /// `user` or `group`.
    pub kind: String,
    /// A user id or a group name.
    pub principal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    pub role: SpaceRole,
    /// `space grant`, `group grant`, `organization admin` or `instance admin`.
    pub via: String,
    pub disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_login: Option<u64>,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct ControlAgent {
    pub id: String,
    pub name: String,
    pub space_id: String,
    pub space_name: String,
    /// `pat`, `oauth` or `key`.
    pub kind: String,
    pub scopes: Vec<String>,
    /// Workbooks it may read; absent: every workbook of the space.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workbooks: Option<Vec<String>>,
    pub created_by: String,
    /// The email of the person it acts for.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub on_behalf_of: Option<String>,
    pub created_at: u64,
    pub expires_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_used: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revoked_at: Option<u64>,
    /// `active`, `expired`, `revoked` or `suspended`.
    pub status: String,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct ControlToken {
    pub id: String,
    pub name: String,
    pub space_id: String,
    pub space_name: String,
    pub role: SpaceRole,
    pub created_by: String,
    pub created_at: u64,
    pub expires_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_used: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revoked_at: Option<u64>,
    /// `active`, `expired` or `revoked`.
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize, TS)]
pub struct ControlBackups {
    /// The schedule and the last attempt (instance admins).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<crate::backup::BackupStatus>,
    /// Complete backups in the backup directory, newest first.
    pub on_disk: Vec<crate::backup::BackupListing>,
    /// `backup_created`, `backup_failed` and `backup_deleted` events of the period, newest first.
    pub history: Vec<AuditEvent>,
}

/// The controls report.
#[derive(Debug, Clone, Serialize, TS)]
pub struct ControlsReport {
    pub generated_at_ms: u64,
    pub server_version: String,
    /// The organization it covers; absent: the whole server.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub org: Option<String>,
    /// The period of `configuration_changes` and backup history.
    pub from_ms: u64,
    pub to_ms: u64,
    pub spaces: Vec<ControlSpace>,
    pub members: Vec<ControlMember>,
    pub agent_connections: Vec<ControlAgent>,
    pub service_tokens: Vec<ControlToken>,
    /// Newest first.
    pub configuration_changes: Vec<AuditEvent>,
    pub backups: ControlBackups,
}

#[derive(Debug, Deserialize)]
pub struct ControlsQuery {
    /// `json` (default) or `csv`.
    #[serde(default)]
    pub format: Option<String>,
    /// With `csv`: one of [`SECTIONS`].
    #[serde(default)]
    pub section: Option<String>,
    #[serde(default)]
    pub from: Option<u64>,
    #[serde(default)]
    pub to: Option<u64>,
}

fn status_of(revoked: Option<u64>, expires: u64, suspended: bool, now: u64) -> &'static str {
    if revoked.is_some() {
        "revoked"
    } else if suspended {
        "suspended"
    } else if expires <= now {
        "expired"
    } else {
        "active"
    }
}

/// Audit events in the period whose action starts with one of `prefixes`, newest first.
fn events(state: &Shared, org: Option<&str>, prefixes: &[&str], from: u64, to: u64) -> Result<Vec<AuditEvent>> {
    let filter = prefixes.iter().map(|p| format!("starts_with(action, {})", alephgrid_core::sql::lit(p))).collect::<Vec<_>>().join(" OR ");
    state.auth.flush_audit();
    state.auth.store.txn(|c| {
        let mut s = c.prepare(&format!(
            "SELECT seq, at_ms, actor, action, org_id, space_id, workbook, outcome, detail FROM audit
             WHERE at_ms BETWEEN ? AND ? AND (? IS NULL OR org_id = ?) AND ({filter}) ORDER BY seq DESC LIMIT ?"
        ))?;
        let rows = s.query_map(duckdb::params![from as i64, to as i64, org, org, MAX_EVENTS], |r| {
            let detail: String = r.get(8)?;
            Ok(AuditEvent {
                seq: r.get::<_, i64>(0)? as u64,
                at: r.get::<_, i64>(1)? as u64,
                actor: r.get(2)?,
                action: r.get(3)?,
                org_id: r.get(4)?,
                space_id: r.get(5)?,
                workbook: r.get(6)?,
                outcome: r.get(7)?,
                detail: serde_json::from_str(&detail).unwrap_or(serde_json::Value::Null),
            })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Build the report: the whole server (`org` None) or one organization.
pub fn report(state: &Shared, org: Option<&str>, from: u64, to: u64) -> Result<ControlsReport> {
    let store = &state.auth.store;
    let now = crate::auth::now_ms();
    let orgs: BTreeMap<String, String> = store.orgs()?.into_iter().map(|o| (o.id, o.name)).collect();
    let spaces: Vec<crate::auth::Space> = store.spaces()?.into_iter().filter(|s| org.is_none_or(|o| s.org_id == o)).collect();
    let space_names: BTreeMap<String, String> = spaces.iter().map(|s| (s.id.clone(), s.name.clone())).collect();
    let listings = state.list()?;
    let mut users: BTreeMap<String, Option<crate::auth::User>> = BTreeMap::new();
    let mut user = |id: &str| -> Option<crate::auth::User> { users.entry(id.to_string()).or_insert_with(|| store.user(id).ok().flatten()).clone() };
    let instance_admins: Vec<String> = store.txn(|c| {
        let mut s = c.prepare("SELECT id FROM users WHERE realm_id = 'default' AND instance_admin ORDER BY email")?;
        let rows = s.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let mut org_admins: BTreeMap<String, Vec<crate::auth::store::OrgMember>> = BTreeMap::new();
    let mut members = Vec::new();
    let mut out_spaces = Vec::new();
    for s in &spaces {
        let policy = crate::governance::policy::rules(store, &s.id)?;
        out_spaces.push(ControlSpace {
            id: s.id.clone(),
            name: s.name.clone(),
            org_id: s.org_id.clone(),
            org_name: orgs.get(&s.org_id).cloned().unwrap_or_default(),
            decide_role: s.decide_role,
            publish_role: s.publish_role,
            allow_self_approval: s.allow_self_approval,
            workbooks: listings.iter().filter(|l| l.meta.space == s.id).count() as u32,
            policy_rules: policy.rules.len() as u32,
            policy_digest: policy.digest,
        });
        let row = |kind: &str, principal: &str, role: SpaceRole, via: &str, u: Option<&crate::auth::User>| ControlMember {
            org_id: s.org_id.clone(),
            space_id: s.id.clone(),
            space_name: s.name.clone(),
            kind: kind.into(),
            principal: principal.into(),
            email: u.map(|u| u.email.clone()),
            name: u.map(|u| u.name.clone()),
            role,
            via: via.into(),
            disabled: u.is_some_and(|u| u.disabled),
            last_login: u.and_then(|u| u.last_login),
        };
        for (kind, principal, role) in store.space_grants(&s.id)? {
            match kind {
                MemberKind::User => {
                    let u = user(&principal);
                    members.push(row("user", &principal, role, "space grant", u.as_ref()));
                }
                MemberKind::Group => members.push(row("group", &principal, role, "group grant", None)),
            }
        }
        if !org_admins.contains_key(&s.org_id) {
            let admins = store.org_members(&s.org_id)?.into_iter().filter(|m| m.role == OrgRole::Admin).collect();
            org_admins.insert(s.org_id.clone(), admins);
        }
        for m in &org_admins[&s.org_id] {
            let u = user(&m.user.id);
            members.push(row("user", &m.user.id, SpaceRole::Owner, "organization admin", u.as_ref()));
        }
        for id in &instance_admins {
            let u = user(id);
            members.push(row("user", id, SpaceRole::Owner, "instance admin", u.as_ref()));
        }
    }
    let mut agents = Vec::new();
    for a in store.agents()? {
        let Some(space_name) = space_names.get(&a.space_id) else { continue };
        let on_behalf_of = a.on_behalf_of.as_deref().map(|id| user(id).map(|u| u.email).unwrap_or_else(|| format!("user:{id}")));
        agents.push(ControlAgent {
            status: status_of(a.revoked_at, a.expires_at, a.suspended_reason.is_some(), now).into(),
            id: a.id,
            name: a.name,
            space_id: a.space_id,
            space_name: space_name.clone(),
            kind: a.kind,
            scopes: a.scopes,
            workbooks: a.workbooks,
            created_by: a.created_by,
            on_behalf_of,
            created_at: a.created_at,
            expires_at: a.expires_at,
            last_used: a.last_used,
            revoked_at: a.revoked_at,
        });
    }
    let mut tokens = Vec::new();
    for s in &spaces {
        for t in store.tokens_of_space(&s.id)? {
            tokens.push(ControlToken {
                status: status_of(t.revoked_at, t.expires_at, t.creator_disabled, now).into(),
                id: t.id,
                name: t.name,
                space_id: t.space_id,
                space_name: s.name.clone(),
                role: t.role,
                created_by: t.created_by,
                created_at: t.created_at,
                expires_at: t.expires_at,
                last_used: t.last_used,
                revoked_at: t.revoked_at,
            });
        }
    }
    let configuration_changes = events(state, org, CONFIG_ACTIONS, from, to)?;
    let backups = if org.is_none() {
        ControlBackups {
            status: Some(state.backup_status.lock().unwrap().clone()),
            on_disk: crate::backup::list(&crate::backup::root(&state.config)).unwrap_or_default(),
            history: events(state, None, &["backup_"], from, to)?,
        }
    } else {
        ControlBackups::default()
    };
    Ok(ControlsReport {
        generated_at_ms: now,
        server_version: env!("CARGO_PKG_VERSION").into(),
        org: org.map(str::to_string),
        from_ms: from,
        to_ms: to,
        spaces: out_spaces,
        members,
        agent_connections: agents,
        service_tokens: tokens,
        configuration_changes,
        backups,
    })
}

/// A CSV field: quoted when it holds a comma, quote or line break; a leading `=`, `+`, `-` or
/// `@` is prefixed with `'` so a spreadsheet does not run it as a formula.
fn field(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn time(ms: Option<u64>) -> String {
    ms.map(crate::governance::ledger::chrono_like).unwrap_or_default()
}

fn opt(s: &Option<String>) -> String {
    s.clone().unwrap_or_default()
}

/// One section of the report as CSV (a header line, then one line per row).
pub fn csv(r: &ControlsReport, section: &str) -> Result<String> {
    let (head, rows): (&[&str], Vec<Vec<String>>) = match section {
        "spaces" => (
            &["space_id", "space", "org_id", "organization", "decide_role", "publish_role", "allow_self_approval", "workbooks", "policy_rules", "policy_digest"],
            r.spaces
                .iter()
                .map(|s| {
                    vec![
                        s.id.clone(), s.name.clone(), s.org_id.clone(), s.org_name.clone(), s.decide_role.as_str().into(), s.publish_role.as_str().into(),
                        s.allow_self_approval.to_string(), s.workbooks.to_string(), s.policy_rules.to_string(), s.policy_digest.clone(),
                    ]
                })
                .collect(),
        ),
        "members" => (
            &["space_id", "space", "kind", "principal", "email", "name", "role", "via", "disabled", "last_login"],
            r.members.iter().map(|m| vec![m.space_id.clone(), m.space_name.clone(), m.kind.clone(), m.principal.clone(), opt(&m.email), opt(&m.name), m.role.as_str().into(), m.via.clone(), m.disabled.to_string(), time(m.last_login)]).collect(),
        ),
        "agents" => (
            &["connection_id", "name", "space_id", "space", "kind", "scopes", "workbooks", "created_by", "acts_for", "created_at", "expires_at", "last_used", "revoked_at", "status"],
            r.agent_connections
                .iter()
                .map(|a| {
                    vec![
                        a.id.clone(), a.name.clone(), a.space_id.clone(), a.space_name.clone(), a.kind.clone(), a.scopes.join(" "),
                        a.workbooks.as_ref().map(|w| w.join(" ")).unwrap_or_else(|| "all".into()), a.created_by.clone(), opt(&a.on_behalf_of),
                        time(Some(a.created_at)), time(Some(a.expires_at)), time(a.last_used), time(a.revoked_at), a.status.clone(),
                    ]
                })
                .collect(),
        ),
        "tokens" => (
            &["token_id", "name", "space_id", "space", "role", "created_by", "created_at", "expires_at", "last_used", "revoked_at", "status"],
            r.service_tokens
                .iter()
                .map(|t| vec![t.id.clone(), t.name.clone(), t.space_id.clone(), t.space_name.clone(), t.role.as_str().into(), t.created_by.clone(), time(Some(t.created_at)), time(Some(t.expires_at)), time(t.last_used), time(t.revoked_at), t.status.clone()])
                .collect(),
        ),
        "changes" | "backups" => (
            &["seq", "at", "actor", "action", "org_id", "space_id", "workbook", "outcome", "detail"],
            (if section == "changes" { &r.configuration_changes } else { &r.backups.history })
                .iter()
                .map(|e| vec![e.seq.to_string(), time(Some(e.at)), e.actor.clone(), e.action.clone(), opt(&e.org_id), opt(&e.space_id), opt(&e.workbook), e.outcome.clone(), e.detail.to_string()])
                .collect(),
        ),
        other => bail!(crate::auth::bad_request(format!("unknown section {other:?}: one of {}", SECTIONS.join(", ")))),
    };
    let mut out = head.join(",");
    out.push('\n');
    for row in rows {
        out.push_str(&row.iter().map(|f| field(f)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    Ok(out)
}

fn respond(state: &Shared, p: &Principal, org: Option<&str>, q: &ControlsQuery) -> Result<Response> {
    let to = q.to.unwrap_or_else(crate::auth::now_ms);
    let from = q.from.unwrap_or_else(|| to.saturating_sub(DEFAULT_DAYS * 86_400_000));
    if from > to {
        bail!(crate::auth::bad_request("the period starts after it ends"));
    }
    let r = report(state, org, from, to)?;
    let format = q.format.as_deref().unwrap_or("json");
    let day = crate::governance::ledger::chrono_like(r.generated_at_ms)[..10].to_string();
    let (body, kind, name) = match format {
        "json" => (serde_json::to_string_pretty(&r)?, "application/json", format!("alephgrid-controls-{day}.json")),
        "csv" => {
            let section = q.section.as_deref().ok_or_else(|| crate::auth::bad_request(format!("a CSV holds one section: add section= one of {}", SECTIONS.join(", "))))?;
            (csv(&r, section)?, "text/csv; charset=utf-8", format!("alephgrid-controls-{section}-{day}.csv"))
        }
        other => bail!(crate::auth::bad_request(format!("format is json or csv, not {other:?}"))),
    };
    state.auth.audit(p, "controls_report_read", org, None, None, json!({ "format": format, "section": q.section, "from_ms": from, "to_ms": to }));
    let mut res = body.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(res)
}

/// `GET /api/admin/controls[?format=json|csv&section=&from=&to=]` (instance admins).
pub async fn instance(State(state): State<Shared>, Extension(p): Extension<Principal>, Query(q): Query<ControlsQuery>) -> ApiResult<Response> {
    blocking(move || {
        state.auth.require_instance_admin(&p)?;
        respond(&state, &p, None, &q)
    })
    .await
}

/// `GET /api/orgs/{id}/controls[?…]` (organization admins): that organization only, without
/// the server's backups.
pub async fn org(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(org): Path<String>, Query(q): Query<ControlsQuery>) -> ApiResult<Response> {
    blocking(move || {
        state.auth.require_org_admin(&p, &org)?;
        respond(&state, &p, Some(&org), &q)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_fields_are_quoted_and_formulas_neutralized() {
        assert_eq!(field("plain"), "plain");
        assert_eq!(field("a,b"), "\"a,b\"");
        assert_eq!(field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(field("=HYPERLINK(1)"), "'=HYPERLINK(1)");
        assert_eq!(field("-1"), "'-1");
    }

    #[test]
    fn statuses() {
        assert_eq!(status_of(None, 10, false, 5), "active");
        assert_eq!(status_of(None, 10, false, 10), "expired");
        assert_eq!(status_of(Some(1), 10, false, 5), "revoked");
        assert_eq!(status_of(None, 10, true, 5), "suspended");
    }
}
