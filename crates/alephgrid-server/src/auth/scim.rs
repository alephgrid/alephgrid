//! SCIM 2.0 provisioning (RFC 7643, RFC 7644; backlog EA.14.6, open core per
//! docs/decisions/0001-auth-election.md Q7).
//!
//! An identity provider creates, updates and deactivates people here, and keeps group
//! memberships in step, so that leaving the company ends access without anyone touching
//! Alephgrid. It authenticates with a SCIM token (`ags_…`) that an instance admin makes once
//! (`POST /api/admin/scim/token`); only its keyed hash is stored.
//!
//! Mapping:
//! * `User.userName` (or the primary email) is the person's email; `displayName` or
//!   `name.formatted` their name; `externalId` is kept; `active=false` disables the person,
//!   which ends their sessions and suspends their agents. `DELETE` also only disables:
//!   history and receipts keep naming them.
//! * New people join the default organization as members, with no space roles until a
//!   membership or a group grant gives them one.
//! * `Group.displayName` is a group name, the same names group grants use. Members of a SCIM
//!   group carry it in their groups; a later single sign-on does not overwrite the groups of a
//!   person SCIM manages.

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use duckdb::{params, OptionalExt};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::Shared;

const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const LIST_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
const ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
const PATCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
pub const TOKEN_PREFIX: &str = "ags_";
const TOKEN_SETTING: &str = "scim.token_hash";
const MAX_PAGE: usize = 200;

fn scim_error(status: StatusCode, detail: &str) -> Response {
    (status, [(header::CONTENT_TYPE, "application/scim+json")], Json(json!({ "schemas": [ERROR_SCHEMA], "status": status.as_u16().to_string(), "detail": detail }))).into_response()
}

fn scim_json(status: StatusCode, v: Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/scim+json")], Json(v)).into_response()
}

/// Whether the request carries the SCIM token.
fn authorized(state: &Shared, headers: &HeaderMap) -> bool {
    let Ok(Some(token)) = super::bearer(headers) else { return false };
    let Some(secret) = token.strip_prefix(TOKEN_PREFIX) else { return false };
    match state.auth.store.setting(TOKEN_SETTING) {
        Ok(Some(stored)) => state.auth.store.verify(secret, &stored),
        _ => false,
    }
}

macro_rules! guard {
    ($state:expr, $headers:expr) => {
        if !authorized(&$state, &$headers) {
            return scim_error(StatusCode::UNAUTHORIZED, "a SCIM token is required (Authorization: Bearer ags_…)");
        }
    };
}

fn base(state: &Shared) -> String {
    format!("{}/scim/v2", state.auth.config.public_url.clone().unwrap_or_default())
}

fn user_json(state: &Shared, u: &super::User, external: Option<String>, groups: &[(String, String)]) -> Value {
    json!({
        "schemas": [USER_SCHEMA],
        "id": u.id,
        "externalId": external,
        "userName": u.email,
        "displayName": u.name,
        "name": { "formatted": u.name },
        "emails": [{ "value": u.email, "primary": true, "type": "work" }],
        "active": !u.disabled,
        "groups": groups.iter().map(|(id, name)| json!({ "value": id, "display": name, "$ref": format!("{}/Groups/{id}", base(state)) })).collect::<Vec<_>>(),
        "meta": { "resourceType": "User", "created": iso(u.created_at), "location": format!("{}/Users/{}", base(state), u.id) }
    })
}

fn iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// `(external id, SCIM groups as (id, name))` of a user.
#[allow(clippy::type_complexity)]
fn scim_extra(state: &Shared, user: &str) -> anyhow::Result<(Option<String>, Vec<(String, String)>)> {
    state.auth.store.txn(|c| {
        let ext: Option<String> = c.query_row("SELECT scim_external_id FROM users WHERE id = ?", params![user], |r| r.get(0)).optional()?.flatten();
        let mut s = c.prepare("SELECT g.id, g.display_name FROM scim_group_members m JOIN scim_groups g ON g.id = m.group_id WHERE m.user_id = ? ORDER BY g.display_name")?;
        let groups = s.query_map(params![user], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
        Ok((ext, groups))
    })
}

/// Recompute a person's groups from the SCIM groups they are in.
fn sync_groups(c: &duckdb::Connection, user: &str) -> anyhow::Result<()> {
    let mut s = c.prepare("SELECT g.display_name FROM scim_group_members m JOIN scim_groups g ON g.id = m.group_id WHERE m.user_id = ? ORDER BY 1")?;
    let names = s.query_map(params![user], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<Vec<_>>>()?;
    c.execute("UPDATE users SET groups = ?, scim_managed = true WHERE realm_id = 'default' AND id = ?", params![serde_json::to_string(&names)?, user])?;
    Ok(())
}

// ------------------------------------------------------------------ discovery

pub async fn service_provider_config(State(state): State<Shared>, headers: HeaderMap) -> Response {
    guard!(state, headers);
    scim_json(StatusCode::OK, json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
        "patch": { "supported": true },
        "bulk": { "supported": false, "maxOperations": 0, "maxPayloadSize": 0 },
        "filter": { "supported": true, "maxResults": MAX_PAGE },
        "changePassword": { "supported": false },
        "sort": { "supported": false },
        "etag": { "supported": false },
        "authenticationSchemes": [{ "type": "oauthbearertoken", "name": "SCIM token", "description": "Authorization: Bearer ags_…" }]
    }))
}

pub async fn resource_types(State(state): State<Shared>, headers: HeaderMap) -> Response {
    guard!(state, headers);
    scim_json(StatusCode::OK, json!({ "schemas": [LIST_SCHEMA], "totalResults": 2, "Resources": [
        { "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"], "id": "User", "name": "User", "endpoint": "/Users", "schema": USER_SCHEMA },
        { "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"], "id": "Group", "name": "Group", "endpoint": "/Groups", "schema": GROUP_SCHEMA }
    ] }))
}

pub async fn schemas(State(state): State<Shared>, headers: HeaderMap) -> Response {
    guard!(state, headers);
    scim_json(StatusCode::OK, json!({ "schemas": [LIST_SCHEMA], "totalResults": 2, "Resources": [
        { "id": USER_SCHEMA, "name": "User", "attributes": ["userName", "displayName", "name", "emails", "active", "externalId", "groups"] },
        { "id": GROUP_SCHEMA, "name": "Group", "attributes": ["displayName", "members", "externalId"] }
    ] }))
}

// ------------------------------------------------------------------ filters

/// The one filter form identity providers send: `attr eq "value"`.
fn eq_filter(filter: &str) -> Option<(String, String)> {
    let (attr, rest) = filter.trim().split_once(' ')?;
    let (op, value) = rest.trim().split_once(' ')?;
    if !op.eq_ignore_ascii_case("eq") {
        return None;
    }
    let v = value.trim().strip_prefix('"')?.strip_suffix('"')?;
    Some((attr.to_string(), v.replace("\\\"", "\"")))
}

#[derive(Deserialize)]
pub struct ListQuery {
    filter: Option<String>,
    #[serde(rename = "startIndex")]
    start_index: Option<usize>,
    count: Option<usize>,
}

// ------------------------------------------------------------------ users

pub async fn list_users(State(state): State<Shared>, headers: HeaderMap, Query(q): Query<ListQuery>) -> Response {
    guard!(state, headers);
    let s = state.clone();
    let out = crate::http::blocking(move || {
        let filter = q.filter.as_deref().map(|f| eq_filter(f).ok_or_else(|| anyhow::anyhow!(super::Denied::BadRequest("only filters of the form attribute eq \"value\" are supported".into())))).transpose()?;
        let ids: Vec<String> = s.auth.store.txn(|c| {
            let (sql, arg): (&str, Option<String>) = match &filter {
                None => ("SELECT id FROM users WHERE realm_id = 'default' ORDER BY created_at", None),
                Some((a, v)) if a.eq_ignore_ascii_case("userName") || a.eq_ignore_ascii_case("emails.value") || a.eq_ignore_ascii_case("emails") => {
                    ("SELECT id FROM users WHERE realm_id = 'default' AND email = ? ORDER BY created_at", Some(v.to_lowercase()))
                }
                Some((a, v)) if a.eq_ignore_ascii_case("externalId") => ("SELECT id FROM users WHERE realm_id = 'default' AND scim_external_id = ? ORDER BY created_at", Some(v.clone())),
                Some((a, v)) if a.eq_ignore_ascii_case("id") => ("SELECT id FROM users WHERE realm_id = 'default' AND id = ?", Some(v.clone())),
                Some((a, _)) => anyhow::bail!(super::Denied::BadRequest(format!("filtering on {a} is not supported"))),
            };
            let mut st = c.prepare(sql)?;
            let rows = match &arg {
                Some(v) => st.query_map(params![v], |r| r.get(0))?.collect::<duckdb::Result<Vec<String>>>()?,
                None => st.query_map([], |r| r.get(0))?.collect::<duckdb::Result<Vec<String>>>()?,
            };
            Ok(rows)
        })?;
        let total = ids.len();
        let start = q.start_index.unwrap_or(1).max(1);
        let count = q.count.unwrap_or(100).min(MAX_PAGE);
        let mut resources = Vec::new();
        for id in ids.iter().skip(start - 1).take(count) {
            if let Some(u) = s.auth.store.user(id)? {
                let (ext, groups) = scim_extra(&s, id)?;
                resources.push(user_json(&s, &u, ext, &groups));
            }
        }
        Ok(json!({ "schemas": [LIST_SCHEMA], "totalResults": total, "startIndex": start, "itemsPerPage": resources.len(), "Resources": resources }))
    })
    .await;
    match out {
        Ok(v) => scim_json(StatusCode::OK, v),
        Err(e) => scim_error(e.0, &e.1),
    }
}

pub async fn get_user(State(state): State<Shared>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    guard!(state, headers);
    let s = state.clone();
    let out = crate::http::blocking(move || {
        let u = s.auth.store.user(&id)?.ok_or_else(|| anyhow::anyhow!(super::Denied::NotFound("no such user".into())))?;
        let (ext, groups) = scim_extra(&s, &id)?;
        Ok(user_json(&s, &u, ext, &groups))
    })
    .await;
    match out {
        Ok(v) => scim_json(StatusCode::OK, v),
        Err(e) => scim_error(e.0, &e.1),
    }
}

fn email_of(v: &Value) -> Option<String> {
    let primary = v["emails"].as_array().and_then(|a| a.iter().find(|e| e["primary"].as_bool() == Some(true)).or_else(|| a.first())).and_then(|e| e["value"].as_str());
    v["userName"].as_str().filter(|u| u.contains('@')).or(primary).map(|e| e.trim().to_lowercase())
}

fn name_of(v: &Value) -> Option<String> {
    v["displayName"]
        .as_str()
        .or(v["name"]["formatted"].as_str())
        .map(str::to_string)
        .or_else(|| match (v["name"]["givenName"].as_str(), v["name"]["familyName"].as_str()) {
            (Some(g), Some(f)) => Some(format!("{g} {f}")),
            (Some(g), None) => Some(g.to_string()),
            _ => None,
        })
        .map(|n| n.trim().chars().take(120).collect())
}

/// An attribute's own name: SCIM names ignore case, and may carry the User schema in front.
fn plain_name(name: &str) -> &str {
    match name.get(..USER_SCHEMA.len()) {
        Some(p) if p.eq_ignore_ascii_case(USER_SCHEMA) => name[USER_SCHEMA.len()..].trim_start_matches(':'),
        _ => name,
    }
}

/// `active` as identity providers send it: a boolean, or "true"/"false" in any case.
fn active_value(v: &Value) -> anyhow::Result<bool> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::String(s) if s.trim().eq_ignore_ascii_case("true") => Ok(true),
        Value::String(s) if s.trim().eq_ignore_ascii_case("false") => Ok(false),
        _ => anyhow::bail!(super::Denied::BadRequest("active must be true or false".into())),
    }
}

/// The `active` of a user representation; None when it says nothing about it. A form that is
/// not understood is an error: answering 200 would tell the provider that access has ended.
fn active_of(v: &Value) -> anyhow::Result<Option<bool>> {
    let mut found = None;
    for (k, value) in v.as_object().into_iter().flatten() {
        let said = match plain_name(k) {
            // The attributes grouped under the schema's name.
            "" if value.is_object() => active_of(value)?,
            n if n.eq_ignore_ascii_case("active") => Some(active_value(value)?),
            _ => None,
        };
        if said.is_some() && found.is_some() && said != found {
            anyhow::bail!(super::Denied::BadRequest("active is given twice with different values".into()));
        }
        found = said.or(found);
    }
    Ok(found)
}

/// Disable or enable a person; disabling ends their sessions and drops cached agent tokens.
fn set_active(state: &Shared, user: &str, active: bool) -> anyhow::Result<()> {
    state.auth.store.set_disabled(user, !active)?;
    state.auth.bump();
    Ok(())
}

pub async fn create_user(State(state): State<Shared>, headers: HeaderMap, Json(v): Json<Value>) -> Response {
    guard!(state, headers);
    let s = state.clone();
    let out = crate::http::blocking(move || {
        let email = email_of(&v).ok_or_else(|| anyhow::anyhow!(super::Denied::BadRequest("userName or a primary email is required".into())))?;
        let email = super::normalize_email(&email)?;
        if s.auth.store.user_by_email(&email)?.is_some() {
            return Ok(Err((StatusCode::CONFLICT, format!("a user with the email {email} exists"))));
        }
        let active = active_of(&v)?;
        let name = name_of(&v).unwrap_or_else(|| email.split('@').next().unwrap_or("").to_string());
        let id = super::random_id();
        let default_org = s.auth.store.setting("default_org")?;
        let ext = v["externalId"].as_str().map(str::to_string);
        s.auth.store.txn(|c| {
            super::Store::create_user(c, &id, &email, &name, None, None, &[], false)?;
            c.execute("UPDATE users SET scim_external_id = ?, scim_managed = true WHERE id = ?", params![ext, id])?;
            if let Some(org) = &default_org {
                super::Store::set_org_role(c, org, &id, super::OrgRole::Member)?;
            }
            Ok(())
        })?;
        if active == Some(false) {
            set_active(&s, &id, false)?;
        }
        s.auth.audit(&super::Principal::Local, "scim_user_created", default_org.as_deref(), None, None, json!({ "user": id }));
        let u = s.auth.store.user(&id)?.ok_or_else(|| anyhow::anyhow!("the new user is missing"))?;
        Ok(Ok(user_json(&s, &u, ext, &[])))
    })
    .await;
    match out {
        Ok(Ok(v)) => scim_json(StatusCode::CREATED, v),
        Ok(Err((st, m))) => scim_error(st, &m),
        Err(e) => scim_error(e.0, &e.1),
    }
}

/// Apply a full or partial user representation. One that leaves `active` out, full or not,
/// neither disables nor enables the person.
fn apply_user(state: &Shared, id: &str, v: &Value, full: bool) -> anyhow::Result<()> {
    let active = active_of(v)?;
    let u = state.auth.store.user(id)?.ok_or_else(|| anyhow::anyhow!(super::Denied::NotFound("no such user".into())))?;
    if let Some(name) = name_of(v) {
        if name != u.name && !name.is_empty() {
            state.auth.store.set_user_name(id, &name)?;
        }
    }
    if let Some(email) = email_of(v) {
        let email = super::normalize_email(&email)?;
        if email != u.email {
            if state.auth.store.user_by_email(&email)?.is_some() {
                anyhow::bail!(super::Denied::Conflict(format!("a user with the email {email} exists")));
            }
            state.auth.store.txn(|c| {
                c.execute("UPDATE users SET email = ? WHERE realm_id = 'default' AND id = ?", params![email, id])?;
                Ok(())
            })?;
        }
    }
    if v.get("externalId").is_some() || full {
        let ext = v["externalId"].as_str().map(str::to_string);
        state.auth.store.txn(|c| {
            c.execute("UPDATE users SET scim_external_id = ?, scim_managed = true WHERE id = ?", params![ext, id])?;
            Ok(())
        })?;
    }
    if let Some(a) = active.filter(|a| *a == u.disabled) {
        set_active(state, id, a)?;
    }
    Ok(())
}

pub async fn replace_user(State(state): State<Shared>, headers: HeaderMap, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    guard!(state, headers);
    user_change(state, id, move |s, id| apply_user(s, id, &v, true)).await
}

/// The partial user representations a PatchOp asks for, one per operation. Attributes this
/// server does not keep are passed over; anything about `active` it cannot follow is an error.
fn patch_parts(v: &Value) -> anyhow::Result<Vec<Value>> {
    let bad = |m: &str| anyhow::anyhow!(super::Denied::BadRequest(m.into()));
    let ops = v["Operations"].as_array().filter(|a| !a.is_empty()).ok_or_else(|| bad("a PatchOp needs Operations"))?;
    let mut parts = Vec::new();
    for op in ops {
        let path = match &op["path"] {
            Value::Null => None,
            Value::String(p) => Some(plain_name(p.trim())).filter(|p| !p.is_empty()),
            _ => return Err(bad("path must be text")),
        };
        // `active`, and forms such as `active[…]` or `active.value`.
        let about_active = path.is_some_and(|p| p.split(['[', '.', ' ']).next().is_some_and(|n| n.eq_ignore_ascii_case("active")));
        match op["op"].as_str().unwrap_or("").to_ascii_lowercase().as_str() {
            "add" | "replace" => {}
            "remove" if about_active => return Err(bad("active cannot be removed; replace it with true or false")),
            "remove" => continue,
            _ => return Err(bad("op must be add, replace or remove")),
        }
        let value = &op["value"];
        let partial = match path {
            None if value.is_object() => value.clone(),
            None => return Err(bad("an operation without a path needs an object of attributes")),
            Some(p) => {
                let mut obj = json!({});
                match p {
                    p if p.eq_ignore_ascii_case("active") => obj["active"] = value.clone(),
                    _ if about_active => return Err(bad("the path of active is just active")),
                    "displayName" | "userName" | "externalId" | "emails" => obj[p] = value.clone(),
                    p if p.starts_with("name.") => obj["name"][&p[5..]] = value.clone(),
                    p if p.starts_with("emails[") => obj["emails"] = json!([{ "value": value, "primary": true }]),
                    _ => {}
                }
                obj
            }
        };
        active_of(&partial)?;
        parts.push(partial);
    }
    Ok(parts)
}

/// RFC 7644 §3.5.2 PATCH: `replace`/`add` of `active`, `displayName`, `userName`, `emails`,
/// `externalId`, `name.*`, with or without a path (Entra and Okta send both forms).
pub async fn patch_user(State(state): State<Shared>, headers: HeaderMap, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    guard!(state, headers);
    user_change(state, id, move |s, id| {
        if !v["schemas"].as_array().is_some_and(|a| a.iter().any(|x| x == PATCH_SCHEMA)) {
            anyhow::bail!(super::Denied::BadRequest("expected a PatchOp".into()));
        }
        // All of it is read before any of it is applied.
        for partial in patch_parts(&v)? {
            apply_user(s, id, &partial, false)?;
        }
        Ok(())
    })
    .await
}

/// `DELETE /Users/{id}`: the person is disabled, not erased (history keeps naming them).
pub async fn delete_user(State(state): State<Shared>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    guard!(state, headers);
    let s = state.clone();
    let out = crate::http::blocking(move || {
        s.auth.store.user(&id)?.ok_or_else(|| anyhow::anyhow!(super::Denied::NotFound("no such user".into())))?;
        set_active(&s, &id, false)?;
        s.auth.store.txn(|c| {
            c.execute("DELETE FROM scim_group_members WHERE user_id = ?", params![id])?;
            sync_groups(c, &id)
        })?;
        s.auth.audit(&super::Principal::Local, "scim_user_deleted", None, None, None, json!({ "user": id }));
        Ok(())
    })
    .await;
    match out {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => scim_error(e.0, &e.1),
    }
}

async fn user_change(state: Shared, id: String, f: impl FnOnce(&Shared, &str) -> anyhow::Result<()> + Send + 'static) -> Response {
    let s = state.clone();
    let out = crate::http::blocking(move || {
        f(&s, &id)?;
        s.auth.audit(&super::Principal::Local, "scim_user_updated", None, None, None, json!({ "user": id }));
        let u = s.auth.store.user(&id)?.ok_or_else(|| anyhow::anyhow!(super::Denied::NotFound("no such user".into())))?;
        let (ext, groups) = scim_extra(&s, &id)?;
        Ok(user_json(&s, &u, ext, &groups))
    })
    .await;
    match out {
        Ok(v) => scim_json(StatusCode::OK, v),
        Err(e) => scim_error(e.0, &e.1),
    }
}

// ------------------------------------------------------------------ groups

fn group_json(state: &Shared, c: &duckdb::Connection, id: &str) -> anyhow::Result<Option<Value>> {
    let Some((name, ext, created)): Option<(String, Option<String>, i64)> =
        c.query_row("SELECT display_name, external_id, created_at FROM scim_groups WHERE id = ?", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?
    else {
        return Ok(None);
    };
    let mut s = c.prepare("SELECT m.user_id, u.email FROM scim_group_members m JOIN users u ON u.id = m.user_id WHERE m.group_id = ? ORDER BY u.email")?;
    let members = s.query_map(params![id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
    Ok(Some(json!({
        "schemas": [GROUP_SCHEMA],
        "id": id,
        "externalId": ext,
        "displayName": name,
        "members": members.iter().map(|(u, e)| json!({ "value": u, "display": e, "$ref": format!("{}/Users/{u}", base(state)) })).collect::<Vec<_>>(),
        "meta": { "resourceType": "Group", "created": iso(created as u64), "location": format!("{}/Groups/{id}", base(state)) }
    })))
}

fn set_members(c: &duckdb::Connection, group: &str, add: &[String], remove: &[String], replace: bool) -> anyhow::Result<Vec<String>> {
    let mut touched: Vec<String> = Vec::new();
    if replace {
        let mut s = c.prepare("SELECT user_id FROM scim_group_members WHERE group_id = ?")?;
        touched.extend(s.query_map(params![group], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<Vec<_>>>()?);
        c.execute("DELETE FROM scim_group_members WHERE group_id = ?", params![group])?;
    }
    for u in remove {
        c.execute("DELETE FROM scim_group_members WHERE group_id = ? AND user_id = ?", params![group, u])?;
        touched.push(u.clone());
    }
    for u in add {
        let exists: i64 = c.query_row("SELECT count(*) FROM users WHERE realm_id = 'default' AND id = ?", params![u], |r| r.get(0))?;
        if exists == 0 {
            anyhow::bail!(super::Denied::BadRequest(format!("no user {u}")));
        }
        c.execute("INSERT INTO scim_group_members SELECT ?, ? WHERE NOT EXISTS (SELECT 1 FROM scim_group_members WHERE group_id = ? AND user_id = ?)", params![group, u, group, u])?;
        touched.push(u.clone());
    }
    touched.sort();
    touched.dedup();
    for u in &touched {
        sync_groups(c, u)?;
    }
    Ok(touched)
}

fn member_ids(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|m| m["value"].as_str().map(str::to_string)).collect()
}

pub async fn list_groups(State(state): State<Shared>, headers: HeaderMap, Query(q): Query<ListQuery>) -> Response {
    guard!(state, headers);
    let s = state.clone();
    let out = crate::http::blocking(move || {
        let filter = q.filter.as_deref().and_then(eq_filter);
        s.auth.store.txn(|c| {
            let ids: Vec<String> = match &filter {
                Some((a, v)) if a.eq_ignore_ascii_case("displayName") => c.prepare("SELECT id FROM scim_groups WHERE display_name = ?")?.query_map(params![v], |r| r.get(0))?.collect::<duckdb::Result<_>>()?,
                Some((a, v)) if a.eq_ignore_ascii_case("externalId") => c.prepare("SELECT id FROM scim_groups WHERE external_id = ?")?.query_map(params![v], |r| r.get(0))?.collect::<duckdb::Result<_>>()?,
                _ => c.prepare("SELECT id FROM scim_groups ORDER BY display_name")?.query_map([], |r| r.get(0))?.collect::<duckdb::Result<_>>()?,
            };
            let start = q.start_index.unwrap_or(1).max(1);
            let count = q.count.unwrap_or(100).min(MAX_PAGE);
            let mut res = Vec::new();
            for id in ids.iter().skip(start - 1).take(count) {
                if let Some(g) = group_json(&s, c, id)? {
                    res.push(g);
                }
            }
            Ok(json!({ "schemas": [LIST_SCHEMA], "totalResults": ids.len(), "startIndex": start, "itemsPerPage": res.len(), "Resources": res }))
        })
    })
    .await;
    match out {
        Ok(v) => scim_json(StatusCode::OK, v),
        Err(e) => scim_error(e.0, &e.1),
    }
}

pub async fn get_group(State(state): State<Shared>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    guard!(state, headers);
    let s = state.clone();
    let out = crate::http::blocking(move || s.auth.store.txn(|c| group_json(&s, c, &id))).await;
    match out {
        Ok(Some(v)) => scim_json(StatusCode::OK, v),
        Ok(None) => scim_error(StatusCode::NOT_FOUND, "no such group"),
        Err(e) => scim_error(e.0, &e.1),
    }
}

fn group_name(v: &Value) -> anyhow::Result<String> {
    let n = v["displayName"].as_str().map(str::trim).unwrap_or("");
    if n.is_empty() || n.len() > 256 {
        anyhow::bail!(super::Denied::BadRequest("displayName must be 1 to 256 characters".into()));
    }
    Ok(n.to_string())
}

pub async fn create_group(State(state): State<Shared>, headers: HeaderMap, Json(v): Json<Value>) -> Response {
    guard!(state, headers);
    let s = state.clone();
    let out = crate::http::blocking(move || {
        let name = group_name(&v)?;
        let id = super::random_id();
        let g = s.auth.store.txn(|c| {
            let n: i64 = c.query_row("SELECT count(*) FROM scim_groups WHERE display_name = ?", params![name], |r| r.get(0))?;
            if n > 0 {
                anyhow::bail!(super::Denied::Conflict(format!("a group named {name} exists")));
            }
            c.execute("INSERT INTO scim_groups VALUES (?, ?, ?, ?)", params![id, name, v["externalId"].as_str(), super::now_ms() as i64])?;
            set_members(c, &id, &member_ids(&v["members"]), &[], false)?;
            group_json(&s, c, &id)
        })?;
        s.auth.bump();
        s.auth.audit(&super::Principal::Local, "scim_group_created", None, None, None, json!({ "group": id, "name": name }));
        Ok(g.unwrap_or(Value::Null))
    })
    .await;
    match out {
        Ok(v) => scim_json(StatusCode::CREATED, v),
        Err(e) => scim_error(e.0, &e.1),
    }
}

pub async fn replace_group(State(state): State<Shared>, headers: HeaderMap, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    guard!(state, headers);
    group_change(state, id, move |c, id| {
        let name = group_name(&v)?;
        c.execute("UPDATE scim_groups SET display_name = ?, external_id = ? WHERE id = ?", params![name, v["externalId"].as_str(), id])?;
        set_members(c, id, &member_ids(&v["members"]), &[], true)?;
        Ok(())
    })
    .await
}

pub async fn patch_group(State(state): State<Shared>, headers: HeaderMap, Path(id): Path<String>, Json(v): Json<Value>) -> Response {
    guard!(state, headers);
    group_change(state, id, move |c, id| {
        for op in v["Operations"].as_array().into_iter().flatten() {
            let kind = op["op"].as_str().unwrap_or("").to_ascii_lowercase();
            let path = op["path"].as_str().unwrap_or("");
            match (kind.as_str(), path) {
                ("add", "members") | ("add", "") => set_members(c, id, &member_ids(if path.is_empty() { &op["value"]["members"] } else { &op["value"] }), &[], false).map(|_| ())?,
                ("replace", "members") => set_members(c, id, &member_ids(&op["value"]), &[], true).map(|_| ())?,
                ("remove", "members") => {
                    let ids = member_ids(&op["value"]);
                    if ids.is_empty() {
                        set_members(c, id, &[], &[], true)?;
                    } else {
                        set_members(c, id, &[], &ids, false)?;
                    }
                }
                ("remove", p) if p.starts_with("members[value eq ") => {
                    let u = p.trim_start_matches("members[value eq ").trim_end_matches(']').trim_matches('"').to_string();
                    set_members(c, id, &[], &[u], false)?;
                }
                ("replace", "displayName") | ("replace", "") => {
                    let name = op["value"].as_str().map(str::to_string).or_else(|| op["value"]["displayName"].as_str().map(str::to_string));
                    if let Some(n) = name {
                        c.execute("UPDATE scim_groups SET display_name = ? WHERE id = ?", params![n.trim(), id])?;
                        let mut s = c.prepare("SELECT user_id FROM scim_group_members WHERE group_id = ?")?;
                        let users = s.query_map(params![id], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<Vec<_>>>()?;
                        for u in users {
                            sync_groups(c, &u)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    })
    .await
}

pub async fn delete_group(State(state): State<Shared>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    guard!(state, headers);
    let s = state.clone();
    let out = crate::http::blocking(move || {
        s.auth.store.txn(|c| {
            set_members(c, &id, &[], &[], true)?;
            if c.execute("DELETE FROM scim_groups WHERE id = ?", params![id])? == 0 {
                anyhow::bail!(super::Denied::NotFound("no such group".into()));
            }
            Ok(())
        })?;
        s.auth.bump();
        s.auth.audit(&super::Principal::Local, "scim_group_deleted", None, None, None, json!({ "group": id }));
        Ok(())
    })
    .await;
    match out {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => scim_error(e.0, &e.1),
    }
}

async fn group_change(state: Shared, id: String, f: impl FnOnce(&duckdb::Connection, &str) -> anyhow::Result<()> + Send + 'static) -> Response {
    let s = state.clone();
    let out = crate::http::blocking(move || {
        let g = s.auth.store.txn(|c| {
            let n: i64 = c.query_row("SELECT count(*) FROM scim_groups WHERE id = ?", params![id], |r| r.get(0))?;
            if n == 0 {
                anyhow::bail!(super::Denied::NotFound("no such group".into()));
            }
            f(c, &id)?;
            group_json(&s, c, &id)
        })?;
        // Group grants may have changed what people can reach.
        s.auth.bump();
        s.auth.audit(&super::Principal::Local, "scim_group_updated", None, None, None, json!({ "group": id }));
        Ok(g.unwrap_or(Value::Null))
    })
    .await;
    match out {
        Ok(v) => scim_json(StatusCode::OK, v),
        Err(e) => scim_error(e.0, &e.1),
    }
}

// ------------------------------------------------------------------ the token

/// `POST /api/admin/scim/token` (instance admins, recent sign-in): a new SCIM token, shown
/// once; the previous one stops working.
pub async fn new_token(State(state): State<Shared>, axum::Extension(p): axum::Extension<super::Principal>) -> crate::http::ApiResult<Json<Value>> {
    let out = crate::http::blocking(move || {
        state.auth.require_instance_admin(&p)?;
        state.auth.require_recent_auth(&p, "making a SCIM token")?;
        let secret = super::secret();
        let h = state.auth.store.hash(&secret);
        state.auth.store.txn(|c| super::Store::set_setting(c, TOKEN_SETTING, &h))?;
        state.auth.audit(&p, "scim_token_created", None, None, None, json!({}));
        Ok(json!({ "token": format!("{TOKEN_PREFIX}{secret}"), "base_url": base(&state) }))
    })
    .await?;
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    #[test]
    fn active_is_read_in_every_form_providers_send_and_refused_in_others() {
        use serde_json::json;
        let urn = super::USER_SCHEMA;
        for (v, want) in [
            (json!({ "active": false }), Some(false)),
            (json!({ "active": "False" }), Some(false)),
            (json!({ "Active": "TRUE" }), Some(true)),
            (json!({ format!("{urn}:active"): "false" }), Some(false)),
            (json!({ urn: { "active": false } }), Some(false)),
            (json!({ "displayName": "Ann" }), None),
        ] {
            assert_eq!(super::active_of(&v).unwrap(), want, "{v}");
        }
        for v in [json!({ "active": 0 }), json!({ "active": null }), json!({ "active": "no" }), json!({ "active": [{ "value": "False" }] }), json!({ "active": true, "Active": false })] {
            assert!(super::active_of(&v).is_err(), "{v}");
        }
    }

    #[test]
    fn filters_and_dates() {
        assert_eq!(super::eq_filter("userName eq \"Ann@X.com\""), Some(("userName".into(), "Ann@X.com".into())));
        assert_eq!(super::eq_filter("userName co \"a\""), None);
        assert_eq!(super::iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::iso(1_700_000_000_000), "2023-11-14T22:13:20Z");
    }
}
