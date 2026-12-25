//! Approvals where people are (build list item 19).
//!
//! * **Notices**: when an agent proposes a change (and, if the owner wants, when it is
//!   decided), a space can post a notice to a Slack or Microsoft Teams incoming webhook and
//!   email the people who decide in the space. A notice carries the title the agent wrote,
//!   the workbook, row counts and a link to the review page; never rows or values.
//! * **Push approval** (OpenID CIBA style): an agent asks a named person to look at one of its
//!   changesets now: `POST /oauth/bc-authorize` (or the `request_approval` tool) with the
//!   person's email as `login_hint`, a short `binding_message` and the changeset (as
//!   `authorization_details`, RFC 9396, or `workbook` and `changeset`). The person is told by
//!   email and the space's channels, and sees the request in the app (`/approve/{id}`). The
//!   agent polls `POST /oauth/token` with `grant_type=urn:openid:params:grant-type:ciba`.
//!
//! A link never approves anything. It opens the review page, where the person signs in and
//! decides as always: a recent sign-in (step-up) or their passkey, the space's rules,
//! separation of duties. When the changeset is applied, the poll answers with the decision's
//! receipt; when it is rejected, withdrawn or goes stale, or the person declines the request,
//! with `access_denied`.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::auth::store::AgentConnection;
use crate::auth::{Cap, Principal};
use crate::http::{blocking, ApiResult};
use crate::state::Shared;

const SEAL_SLACK: &str = "approvals-slack";
const SEAL_TEAMS: &str = "approvals-teams";
/// Prefix of a push approval request's secret id.
pub const REQUEST_PREFIX: &str = "abr_";
/// The grant an agent polls with (OpenID CIBA).
pub const CIBA_GRANT: &str = "urn:openid:params:grant-type:ciba";
/// How long a request waits for the person, by default and at most (seconds).
const DEFAULT_EXPIRY: u64 = 600;
const MAX_EXPIRY: u64 = 86_400;
/// How often the agent may poll (seconds).
const INTERVAL: u64 = 5;
/// Requests one connection may have waiting.
const MAX_WAITING: usize = 10;
/// People one notice is emailed to at most.
const MAX_RECIPIENTS: usize = 50;

/// A channel as owners see it: set or not, and its host (the URL itself is a secret).
#[derive(Debug, Clone, Serialize, TS)]
pub struct ChannelState {
    pub host: String,
}

/// A space's approval channels.
#[derive(Debug, Clone, Default, Serialize, TS)]
pub struct ApprovalChannels {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub slack: Option<ChannelState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub teams: Option<ChannelState>,
    /// Email the people who decide in the space (needs the server's mail relay).
    pub email: bool,
    /// Agents may ask a named person to approve now (push approval).
    pub push: bool,
    /// Notices also when a change is decided, not only when it is proposed.
    pub on_decided: bool,
    /// Whether the server has a mail relay (`--smtp-host`).
    pub mail_relay: bool,
}

struct StoredChannels {
    view: ApprovalChannels,
    slack: Option<String>,
    teams: Option<String>,
}

fn channels(state: &Shared, space: &str) -> Result<StoredChannels> {
    #[allow(clippy::type_complexity)]
    let row: Option<(Option<String>, Option<String>, Option<String>, Option<String>, bool, bool, bool)> = state.auth.store.txn(|c| {
        Ok(c.query_row("SELECT slack_sealed, slack_host, teams_sealed, teams_host, email, push, on_decided FROM approval_channels WHERE space_id = ?", params![space], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
        })
        .optional()?)
    })?;
    let relay = super::settings().smtp.is_some();
    let Some((ss, sh, ts, th, email, push, on_decided)) = row else {
        return Ok(StoredChannels { view: ApprovalChannels { mail_relay: relay, ..Default::default() }, slack: None, teams: None });
    };
    let open = |sealed: Option<String>, purpose: &str| sealed.and_then(|s| state.auth.store.unseal(purpose, &s).ok()).map(|b| String::from_utf8_lossy(&b).into_owned());
    Ok(StoredChannels {
        view: ApprovalChannels { slack: sh.map(|host| ChannelState { host }), teams: th.map(|host| ChannelState { host }), email, push, on_decided, mail_relay: relay },
        slack: open(ss, SEAL_SLACK),
        teams: open(ts, SEAL_TEAMS),
    })
}

/// `GET /api/spaces/{id}/approvals` (anyone with a role in the space reads; no secrets).
pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(space): Path<String>) -> ApiResult<Json<ApprovalChannels>> {
    Ok(Json(
        blocking(move || {
            state.auth.require_space(&p, &space, Cap::View)?;
            Ok(channels(&state, &space)?.view)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct PutBody {
    /// A Slack incoming webhook URL; `""` removes it; absent keeps it.
    #[serde(default)]
    slack_url: Option<String>,
    /// A Teams incoming webhook (or workflow) URL; `""` removes it; absent keeps it.
    #[serde(default)]
    teams_url: Option<String>,
    email: bool,
    push: bool,
    #[serde(default)]
    on_decided: bool,
}

/// `PUT /api/spaces/{id}/approvals` (space owners, recent sign-in).
pub async fn put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(space): Path<String>, Json(b): Json<PutBody>) -> ApiResult<Json<ApprovalChannels>> {
    let (state, p, space, sp) = blocking(move || {
        if !p.is_person() {
            bail!(crate::auth::forbidden("change approval channels with a token"));
        }
        let (sp, _) = state.auth.require_space(&p, &space, Cap::ManageMembers)?;
        state.auth.require_recent_auth(&p, "change approval channels")?;
        Ok((state, p, space, sp))
    })
    .await?;
    // The URLs are checked like lake endpoints before anything is stored.
    for (what, u) in [("the Slack webhook URL", &b.slack_url), ("the Teams webhook URL", &b.teams_url)] {
        if let Some(u) = u.as_deref().filter(|u| !u.is_empty()) {
            super::net::check(what, u).await?;
        }
    }
    Ok(Json(
        blocking(move || {
            if b.email && super::settings().smtp.is_none() {
                bail!(crate::auth::bad_request("email notices need the server's mail relay: the operator starts the server with --smtp-host and --smtp-from"));
            }
            let current = channels(&state, &space)?;
            let host = |u: &str| super::net::host_port("url", u).map(|(h, _, _)| h).unwrap_or_default();
            let seal = |u: &str, purpose: &str| state.auth.store.seal(purpose, u.as_bytes());
            let (slack_sealed, slack_host) = match b.slack_url.as_deref() {
                None => (current.slack.as_deref().map(|u| seal(u, SEAL_SLACK)).transpose()?, current.view.slack.map(|c| c.host)),
                Some("") => (None, None),
                Some(u) => (Some(seal(u, SEAL_SLACK)?), Some(host(u))),
            };
            let (teams_sealed, teams_host) = match b.teams_url.as_deref() {
                None => (current.teams.as_deref().map(|u| seal(u, SEAL_TEAMS)).transpose()?, current.view.teams.map(|c| c.host)),
                Some("") => (None, None),
                Some(u) => (Some(seal(u, SEAL_TEAMS)?), Some(host(u))),
            };
            state.auth.store.txn(|c| {
                c.execute("DELETE FROM approval_channels WHERE space_id = ?", params![space])?;
                c.execute(
                    "INSERT INTO approval_channels (space_id, slack_sealed, slack_host, teams_sealed, teams_host, email, push, on_decided, updated_by, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![space, slack_sealed, slack_host, teams_sealed, teams_host, b.email, b.push, b.on_decided, p.actor(), crate::auth::now_ms() as i64],
                )?;
                Ok(())
            })?;
            let view = channels(&state, &space)?.view;
            state.auth.audit(&p, "approval_channels_changed", Some(&sp.org_id), Some(&space), None, json!({ "slack": view.slack.as_ref().map(|c| &c.host), "teams": view.teams.as_ref().map(|c| &c.host), "email": view.email, "push": view.push, "on_decided": view.on_decided }));
            Ok(view)
        })
        .await?,
    ))
}

// ------------------------------------------------------------------ notices

/// Text from an agent made safe for Slack: no mentions, links or formatting of its own.
pub fn slack_text(s: &str) -> String {
    super::one_line(s, 300).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('`', "'")
}

/// Text from an agent made safe for an Adaptive Card text block: no links of its own.
pub fn card_text(s: &str) -> String {
    super::one_line(s, 300).replace('[', "(").replace(']', ")").replace('<', "‹").replace('>', "›")
}

/// "3 rows added to orders, 2 updated in stock".
pub fn effect_words(effect: Option<&Value>) -> String {
    let mut parts = Vec::new();
    for t in effect.and_then(Value::as_array).into_iter().flatten() {
        let table = t["table"].as_str().unwrap_or("?");
        let n = |k: &str| t[k].as_u64().unwrap_or(0);
        if t["created"].as_bool() == Some(true) {
            parts.push(format!("new table {table} ({} rows)", n("inserted")));
            continue;
        }
        for (k, verb) in [("inserted", "added to"), ("updated", "changed in"), ("deleted", "removed from")] {
            if n(k) > 0 {
                parts.push(format!("{} {} {verb} {table}", n(k), if n(k) == 1 { "row" } else { "rows" }));
            }
        }
    }
    if parts.is_empty() {
        "no rows".into()
    } else {
        parts.join(", ")
    }
}

/// A notice's words.
pub struct Notice {
    pub headline: String,
    /// Agent-written text (the title), shown quoted.
    pub title: String,
    pub detail: String,
    pub link: String,
    pub link_label: String,
}

fn slack_payload(n: &Notice) -> Value {
    let text = format!("{}: `{}`. {}", slack_text(&n.headline), slack_text(&n.title), slack_text(&n.detail));
    json!({
        "text": format!("{text} {}", n.link),
        "blocks": [
            { "type": "section", "text": { "type": "mrkdwn", "text": text } },
            { "type": "actions", "elements": [{ "type": "button", "text": { "type": "plain_text", "text": n.link_label }, "url": n.link }] },
            { "type": "context", "elements": [{ "type": "mrkdwn", "text": "The link opens the review page; deciding needs signing in there." }] },
        ],
    })
}

fn teams_payload(n: &Notice) -> Value {
    json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "content": {
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "type": "AdaptiveCard",
                "version": "1.4",
                "body": [
                    { "type": "TextBlock", "text": card_text(&n.headline), "weight": "Bolder", "wrap": true },
                    { "type": "TextBlock", "text": format!("“{}”", card_text(&n.title)), "wrap": true },
                    { "type": "TextBlock", "text": card_text(&n.detail), "wrap": true, "isSubtle": true },
                    { "type": "TextBlock", "text": "The link opens the review page; deciding needs signing in there.", "wrap": true, "isSubtle": true, "size": "Small" },
                ],
                "actions": [{ "type": "Action.OpenUrl", "title": n.link_label, "url": n.link }],
            },
        }],
    })
}

fn email_body(n: &Notice) -> String {
    format!("{}\n\n“{}”\n\n{}\n\n{}: {}\n\nThe link opens the review page. Deciding needs signing in there; nothing is approved by the link itself.\n", super::one_line(&n.headline, 300), super::one_line(&n.title, 300), super::one_line(&n.detail, 600), n.link_label, n.link)
}

/// Post a notice to the space's channels and email `recipients` (fire and forget).
fn send(state: &Shared, space: &str, n: Notice, recipients: Vec<String>) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    let (s, sp) = (state.clone(), space.to_string());
    rt.spawn(async move {
        let stored = {
            let (s2, sp2) = (s.clone(), sp.clone());
            match tokio::task::spawn_blocking(move || channels(&s2, &sp2)).await {
                Ok(Ok(c)) => c,
                _ => return,
            }
        };
        for (what, url, body) in [("Slack", stored.slack.clone(), slack_payload(&n)), ("Teams", stored.teams.clone(), teams_payload(&n))] {
            if let Some(u) = url {
                match super::net::post_json(what, &u, &[], body.to_string().as_bytes(), Duration::from_secs(10)).await {
                    Ok((status, _)) if (200..300).contains(&status) => {}
                    Ok((status, _)) => tracing::warn!("the {what} approval channel of space {sp} answered {status}"),
                    Err(e) => tracing::warn!("the {what} approval channel of space {sp}: {e:#}"),
                }
            }
        }
        if let Some(cfg) = super::settings().smtp {
            let subject = format!("{}: {}", n.headline, n.title);
            let body = email_body(&n);
            for to in recipients.iter().take(MAX_RECIPIENTS) {
                if let Err(e) = super::smtp::send(&cfg, to, &subject, &body).await {
                    tracing::warn!("emailing an approval notice of space {sp}: {e:#}");
                }
            }
        }
    });
}

fn workbook_name(state: &Shared, id: &str) -> String {
    crate::state::read_meta(&state.workbook_dir(id)).map(|m| m.name).unwrap_or_else(|_| id.to_string())
}

/// Email the people a comment names, when the space sends its notices by email. The words of the
/// comment stay in the workbook.
pub fn comment_email(state: &Shared, space: &str, workbook: &str, from: &str, assigned: bool, recipients: Vec<String>) -> Result<()> {
    let Some(cfg) = super::settings().smtp.filter(|_| !recipients.is_empty()) else { return Ok(()) };
    if !channels(state, space)?.view.email {
        return Ok(());
    }
    let (from, name) = (super::one_line(from, 100), super::one_line(&workbook_name(state, workbook), 200));
    let subject = if assigned { format!("{from} assigned you a comment in “{name}”") } else { format!("{from} mentioned you in a comment in “{name}”") };
    let link = format!("{}/review?show=mentions", state.auth.config.public_url.clone().unwrap_or_default().trim_end_matches('/'));
    let body = format!("{subject}.\n\nRead it: {link}\n\nThe link opens Alephgrid, where you sign in.\n");
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return Ok(()) };
    rt.spawn(async move {
        for to in recipients.iter().take(MAX_RECIPIENTS) {
            if let Err(e) = super::smtp::send(&cfg, to, &subject, &body).await {
                tracing::warn!("emailing about a comment: {e:#}");
            }
        }
    });
    Ok(())
}

/// People who may decide on changesets of `space` (enabled users with an email).
fn deciders(state: &Shared, space: &crate::auth::Space) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for m in state.auth.store.org_members(&space.org_id)? {
        let Some(user) = state.auth.store.user(&m.user.id)? else { continue };
        if user.disabled || user.email.is_empty() {
            continue;
        }
        let p = Principal::User { user: std::sync::Arc::new(user.clone()), session: String::new(), expires_at: u64::MAX };
        if let Ok(Some(role)) = state.auth.space_role(&p, space) {
            if space.allows(role, Cap::Decide) {
                out.push((user.id.clone(), user.email.clone()));
            }
        }
    }
    Ok(out)
}

fn review_link(state: &Shared, workbook: &str, changeset: &str) -> String {
    format!("{}/review/{workbook}/{changeset}", state.auth.config.public_url.clone().unwrap_or_default().trim_end_matches('/'))
}

/// A changeset was proposed or decided: notices to the space's channels (fire and forget).
pub fn changeset_event(state: &Shared, workbook: &str, changeset: &str, cs_state: &str, title: Option<&str>, effect: Option<&Value>) {
    let (s, w, c, st, t, e) = (state.clone(), workbook.to_string(), changeset.to_string(), cs_state.to_string(), title.map(str::to_string), effect.cloned());
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    rt.spawn_blocking(move || {
        let Ok(space_id) = s.workbook_space(&w) else { return };
        let Ok(stored) = channels(&s, &space_id) else { return };
        let v = stored.view;
        let proposed = st == "pending";
        if !(v.slack.is_some() || v.teams.is_some() || v.email) || (!proposed && !v.on_decided) {
            return;
        }
        let Ok(Some(space)) = s.auth.store.space(&space_id) else { return };
        let name = workbook_name(&s, &w);
        let headline = if proposed { format!("Approval needed in “{name}”") } else { format!("A change in “{name}” is {st}") };
        let n = Notice {
            headline,
            title: t.unwrap_or_else(|| format!("changeset {c}")),
            detail: if proposed { format!("An agent proposed {}. Nothing has changed yet.", effect_words(e.as_ref())) } else { format!("Changeset {c}.") },
            link: review_link(&s, &w, &c),
            link_label: "Open the review".into(),
        };
        let recipients = if v.email && proposed { deciders(&s, &space).map(|d| d.into_iter().map(|(_, e)| e).collect()).unwrap_or_default() } else { Vec::new() };
        send(&s, &space_id, n, recipients);
    });
}

// ------------------------------------------------------------ push approval

/// A push approval request as its approver sees it.
#[derive(Debug, Clone, Serialize, TS)]
pub struct ApprovalRequest {
    pub id: String,
    pub workbook: String,
    pub workbook_name: String,
    pub changeset: String,
    /// The agent connection that asks.
    pub agent: String,
    /// The short text the agent shows on its side too, so the person knows it is the same request.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub binding_message: Option<String>,
    /// `pending`, `declined`, or what became of the changeset.
    pub status: String,
    #[ts(type = "number")]
    pub created_at: u64,
    #[ts(type = "number")]
    pub expires_at: u64,
    /// The review page.
    pub review_path: String,
}

struct StoredRequest {
    id: String,
    secret_hash: String,
    connection: String,
    space: String,
    workbook: String,
    changeset: String,
    approver: String,
    binding: Option<String>,
    status: String,
    created_at: u64,
    expires_at: u64,
    last_poll: Option<u64>,
}

const REQ_COLS: &str = "id, secret_hash, connection_id, space_id, workbook, changeset, approver, binding_message, status, created_at, expires_at, last_poll";

fn req_row(r: &duckdb::Row) -> duckdb::Result<StoredRequest> {
    Ok(StoredRequest {
        id: r.get(0)?,
        secret_hash: r.get(1)?,
        connection: r.get(2)?,
        space: r.get(3)?,
        workbook: r.get(4)?,
        changeset: r.get(5)?,
        approver: r.get(6)?,
        binding: r.get(7)?,
        status: r.get(8)?,
        created_at: r.get::<_, i64>(9)? as u64,
        expires_at: r.get::<_, i64>(10)? as u64,
        last_poll: r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
    })
}

fn load_request(state: &Shared, id: &str) -> Result<Option<StoredRequest>> {
    state.auth.store.txn(|c| Ok(c.query_row(&format!("SELECT {REQ_COLS} FROM approval_requests WHERE id = ?"), params![id], req_row).optional()?))
}

/// What an agent asks for.
pub struct Ask {
    pub workbook: String,
    pub changeset: String,
    pub login_hint: String,
    pub binding_message: Option<String>,
    pub expiry: Option<u64>,
}

/// The error an agent gets for a person it may not ask (the same whatever the reason).
fn unknown_person() -> anyhow::Error {
    crate::auth::bad_request("unknown_user_id: no person by that email can decide on this changeset")
}

/// Record a push approval request and tell the person. Returns `(auth_req_id, expires_in)`.
pub async fn ask(state: &Shared, conn: &AgentConnection, a: Ask) -> Result<(String, u64)> {
    if !conn.has_scope("propose") {
        bail!(crate::auth::forbidden("ask for approval: this connection only reads"));
    }
    if a.binding_message.as_ref().is_some_and(|m| m.chars().count() > 64 || m.chars().any(char::is_control)) {
        bail!(crate::auth::bad_request("the binding message is one short line (at most 64 characters)"));
    }
    // The changeset must be this connection's and pending (anything else is "not found").
    let view = crate::governance::changesets::status(state, conn, &a.workbook, &a.changeset).await?;
    if view["state"].as_str() != Some("pending") {
        bail!(crate::auth::conflict(format!("changeset {} is {}; only a pending one can be put to a person", a.changeset, view["state"].as_str().unwrap_or("?"))));
    }
    let title = view["title"].as_str().unwrap_or("").to_string();
    let effect = view["effect"].clone();
    let (binding, workbook) = (a.binding_message.clone(), a.workbook.clone());
    let (s, c) = (state.clone(), conn.clone());
    let (id, secret, expires_in, approver_email, space) = tokio::task::spawn_blocking(move || -> Result<(String, String, u64, String, crate::auth::Space)> {
        let space = s.auth.store.space(&c.space_id)?.ok_or_else(|| anyhow!("the space vanished"))?;
        if !channels(&s, &space.id)?.view.push {
            bail!(crate::auth::forbidden("ask a person to approve now: push approval is off in this space (a space owner turns it on under Integrations)"));
        }
        let email = crate::auth::normalize_email(&a.login_hint).map_err(|_| unknown_person())?;
        let user = s.auth.store.user_by_email(&email)?.filter(|u| !u.disabled).ok_or_else(unknown_person)?;
        let p = Principal::User { user: std::sync::Arc::new(user.clone()), session: String::new(), expires_at: u64::MAX };
        let (sp, _) = s.require_workbook(&p, &a.workbook, Cap::Decide).map_err(|_| unknown_person())?;
        if sp.id != space.id || (c.on_behalf_of.as_deref() == Some(user.id.as_str()) && !space.allow_self_approval) {
            return Err(unknown_person());
        }
        let now = crate::auth::now_ms();
        let waiting: i64 = s.auth.store.txn(|cn| Ok(cn.query_row("SELECT count(*) FROM approval_requests WHERE connection_id = ? AND status = 'pending' AND expires_at > ?", params![c.id, now as i64], |r| r.get(0))?))?;
        if waiting as usize >= MAX_WAITING {
            bail!(crate::auth::conflict(format!("this connection has {waiting} approval requests waiting (at most {MAX_WAITING})")));
        }
        let expires_in = a.expiry.unwrap_or(DEFAULT_EXPIRY).clamp(60, MAX_EXPIRY);
        let (id, secret) = (crate::auth::random_id(), crate::auth::secret());
        s.auth.store.txn(|cn| {
            cn.execute(
                &format!("INSERT INTO approval_requests ({REQ_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, NULL)"),
                params![id, s.auth.store.hash(&secret), c.id, space.id, a.workbook, a.changeset, user.id, a.binding_message, now as i64, (now + expires_in * 1000) as i64],
            )?;
            Ok(())
        })?;
        let principal = Principal::Token { id: format!("agent-{}", c.id), name: c.name.clone(), space: c.space_id.clone(), role: crate::auth::SpaceRole::Viewer, expires_at: c.expires_at };
        s.auth.audit(&principal, "approval_requested", Some(&space.org_id), Some(&space.id), Some(&a.workbook), json!({ "request": id, "changeset": a.changeset, "approver": user.id }));
        Ok((id, secret, expires_in, user.email.clone(), space))
    })
    .await
    .map_err(|e| anyhow!("{e}"))??;
    let base = state.auth.config.public_url.clone().unwrap_or_default();
    let mut detail = format!("It proposes {}. Nothing has changed yet.", effect_words(Some(&effect)));
    if let Some(m) = &binding {
        detail.push_str(&format!(" The agent shows the code “{m}”; check it is the same."));
    }
    let n = Notice {
        headline: format!("{} asks you to approve a change in “{}”", conn.name, workbook_name(state, &workbook)),
        title,
        detail,
        link: format!("{}/approve/{id}", base.trim_end_matches('/')),
        link_label: "Open the request".into(),
    };
    send(state, &space.id, n, vec![approver_email]);
    Ok((format!("{REQUEST_PREFIX}{id}_{secret}"), expires_in))
}

/// The RFC 9396 entry naming a changeset in a request: `(workbook, changeset)`.
fn changeset_of_details(details: &str) -> Result<(String, String)> {
    let v: Value = serde_json::from_str(details).map_err(|_| crate::auth::bad_request("invalid_authorization_details: not JSON"))?;
    let list = v.as_array().ok_or_else(|| crate::auth::bad_request("invalid_authorization_details: a list of objects"))?;
    let [one] = list.as_slice() else { bail!(crate::auth::bad_request("invalid_authorization_details: name exactly one changeset")) };
    if one["type"].as_str() != Some(super::authz::TYPE) {
        bail!(crate::auth::bad_request(format!("invalid_authorization_details: the type is {}", super::authz::TYPE)));
    }
    let w = one["workbook"].as_str().ok_or_else(|| crate::auth::bad_request("invalid_authorization_details: workbook is missing"))?;
    let c = one["changeset"].as_str().ok_or_else(|| crate::auth::bad_request("invalid_authorization_details: changeset is missing"))?;
    Ok((w.to_string(), c.to_string()))
}

#[derive(Deserialize)]
pub struct BcForm {
    login_hint: Option<String>,
    binding_message: Option<String>,
    authorization_details: Option<String>,
    workbook: Option<String>,
    changeset: Option<String>,
    requested_expiry: Option<u64>,
}

fn oauth_error(status: StatusCode, err: &str, desc: &str) -> Response {
    (status, [(axum::http::header::CACHE_CONTROL, "no-store")], Json(json!({ "error": err, "error_description": desc }))).into_response()
}

/// `POST /oauth/bc-authorize` (form): an agent, with its own token, asks a person.
pub async fn bc_authorize(State(state): State<Shared>, extensions: axum::http::Extensions, headers: HeaderMap, Form(f): Form<BcForm>) -> Response {
    let peer = extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let (s, h) = (state.clone(), headers.clone());
    let conn = match tokio::task::spawn_blocking(move || crate::mcp::agent_connection_at(&s, &h, peer, "POST", "/oauth/bc-authorize", &[])).await {
        Ok(Ok(c)) => c,
        _ => return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "authenticate with the agent's token (Authorization: Bearer or DPoP)"),
    };
    let Some(hint) = f.login_hint.clone() else { return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "login_hint (the person's email) is required") };
    let target = match (&f.authorization_details, &f.workbook, &f.changeset) {
        (Some(d), _, _) => changeset_of_details(d),
        (None, Some(w), Some(c)) => Ok((w.clone(), c.clone())),
        _ => Err(crate::auth::bad_request("name the changeset: authorization_details, or workbook and changeset")),
    };
    let (workbook, changeset) = match target {
        Ok(t) => t,
        Err(e) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", &format!("{e:#}")),
    };
    match ask(&state, &conn, Ask { workbook, changeset, login_hint: hint, binding_message: f.binding_message.clone(), expiry: f.requested_expiry }).await {
        Ok((id, expires_in)) => (StatusCode::OK, [(axum::http::header::CACHE_CONTROL, "no-store")], Json(json!({ "auth_req_id": id, "expires_in": expires_in, "interval": INTERVAL }))).into_response(),
        Err(e) => {
            let text = format!("{e:#}");
            let code = if text.starts_with("unknown_user_id") { "unknown_user_id" } else if text.contains("push approval is off") { "access_denied" } else { "invalid_request" };
            oauth_error(StatusCode::BAD_REQUEST, code, &text)
        }
    }
}

/// The CIBA grant at `/oauth/token`: the decision, or why there is none yet.
pub async fn ciba_token(state: &Shared, auth_req_id: &str) -> std::result::Result<Value, (&'static str, String)> {
    let Some((id, secret)) = auth_req_id.strip_prefix(REQUEST_PREFIX).and_then(|r| r.split_once('_')) else { return Err(("invalid_grant", "not an auth_req_id of this server".into())) };
    let (s, i) = (state.clone(), id.to_string());
    let req = match tokio::task::spawn_blocking(move || load_request(&s, &i)).await {
        Ok(Ok(Some(r))) if state.auth.store.verify(secret, &r.secret_hash) => r,
        _ => return Err(("invalid_grant", "unknown auth_req_id".into())),
    };
    let now = crate::auth::now_ms();
    if req.status == "declined" {
        return Err(("access_denied", "the person declined the request".into()));
    }
    // Polling faster than the interval slows the agent down (RFC CIBA §11).
    if req.last_poll.is_some_and(|t| now < t + INTERVAL * 1000) {
        let (s, i) = (state.clone(), req.id.clone());
        let _ = tokio::task::spawn_blocking(move || s.auth.store.txn(|c| Ok(c.execute("UPDATE approval_requests SET last_poll = ? WHERE id = ?", params![now as i64, i])?))).await;
        return Err(("slow_down", format!("poll at most every {INTERVAL} seconds")));
    }
    {
        let (s, i) = (state.clone(), req.id.clone());
        let _ = tokio::task::spawn_blocking(move || s.auth.store.txn(|c| Ok(c.execute("UPDATE approval_requests SET last_poll = ? WHERE id = ?", params![now as i64, i])?))).await;
    }
    let conn = {
        let (s, c) = (state.clone(), req.connection.clone());
        match tokio::task::spawn_blocking(move || s.auth.store.agent(&c)).await {
            Ok(Ok(Some((c, _)))) if c.revoked_at.is_none() => c,
            _ => return Err(("access_denied", "the agent connection was revoked".into())),
        }
    };
    let view = match crate::governance::changesets::status(state, &conn, &req.workbook, &req.changeset).await {
        Ok(v) => v,
        Err(_) => return Err(("access_denied", "the changeset is gone".into())),
    };
    match view["state"].as_str().unwrap_or("") {
        "applied" => {
            let (s, w, c) = (state.clone(), req.workbook.clone(), req.changeset.clone());
            let receipt = tokio::task::spawn_blocking(move || crate::governance::ledger::changeset_receipt(&s.auth.store, &w, &c, "change", None)).await.ok().and_then(|r| r.ok()).flatten();
            let mut details = super::authz::of_changeset_view(state, &view);
            if let (Some((seq, hash, kid)), Some(d)) = (&receipt, details.as_object_mut()) {
                d.insert("receipt".into(), json!({ "seq": seq, "hash": hash, "kid": kid }));
            }
            Ok(json!({
                // No new authority is issued: the "token" is the signed receipt of the decision.
                "access_token": receipt.as_ref().map(|r| r.1.clone()).unwrap_or_else(|| view["digest"].as_str().unwrap_or("").to_string()),
                "token_type": "N_A",
                "issued_token_type": "urn:alephgrid:params:token-type:decision-receipt",
                "expires_in": 0,
                "authorization_details": [details],
            }))
        }
        "pending" if now >= req.expires_at => Err(("expired_token", "the request expired before the person decided; ask again".into())),
        "pending" => Err(("authorization_pending", "the person has not decided yet".into())),
        other => Err(("access_denied", format!("the changeset is {other}"))),
    }
}

fn to_view(state: &Shared, r: StoredRequest, status: String) -> ApprovalRequest {
    let agent = state.auth.store.agent(&r.connection).ok().flatten().map(|(c, _)| c.name).unwrap_or_else(|| "An agent".into());
    ApprovalRequest {
        review_path: format!("/review/{}/{}", r.workbook, r.changeset),
        workbook_name: workbook_name(state, &r.workbook),
        id: r.id,
        workbook: r.workbook,
        changeset: r.changeset,
        agent,
        binding_message: r.binding,
        status,
        created_at: r.created_at,
        expires_at: r.expires_at,
    }
}

/// `GET /api/approval-requests`: requests waiting for the signed-in person.
pub async fn mine(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Vec<ApprovalRequest>>> {
    Ok(Json(
        blocking(move || {
            let Some(user) = p.user_id().map(str::to_string) else { return Ok(Vec::new()) };
            let now = crate::auth::now_ms() as i64;
            let rows: Vec<StoredRequest> = state.auth.store.txn(|c| {
                let mut s = c.prepare(&format!("SELECT {REQ_COLS} FROM approval_requests WHERE approver = ? AND status = 'pending' AND expires_at > ? ORDER BY created_at DESC LIMIT 100"))?;
                let rows = s.query_map(params![user, now], req_row)?;
                Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
            })?;
            Ok(rows.into_iter().map(|r| to_view(&state, r, "pending".into())).collect())
        })
        .await?,
    ))
}

fn for_approver(state: &Shared, p: &Principal, id: &str) -> Result<StoredRequest> {
    let r = load_request(state, id)?.ok_or_else(|| crate::auth::not_found("request not found"))?;
    if p.user_id() != Some(r.approver.as_str()) {
        bail!(crate::auth::not_found("request not found"));
    }
    let _ = &r.space;
    Ok(r)
}

/// `GET /api/approval-requests/{id}` (its approver).
pub async fn one(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<ApprovalRequest>> {
    let r = { let (s, pp, i) = (state.clone(), p.clone(), id.clone()); blocking(move || for_approver(&s, &pp, &i)).await? };
    let status = if r.status != "pending" {
        r.status.clone()
    } else if crate::auth::now_ms() >= r.expires_at {
        "expired".into()
    } else {
        // What became of the changeset, read as the person.
        let (s, w, c) = (state.clone(), r.workbook.clone(), r.changeset.clone());
        crate::governance::changesets::on_workbook(&s, &w, crate::sched::Class::Interactive, move |wb| Ok(wb.changeset(&c)?.map(|x| x.state).unwrap_or_else(|| "gone".into()))).await.unwrap_or_else(|_| "pending".into())
    };
    let s = state.clone();
    Ok(Json(blocking(move || Ok(to_view(&s, r, status))).await?))
}

/// `POST /api/approval-requests/{id}/decline` (its approver): the agent's poll answers
/// `access_denied`; the changeset stays pending for others.
pub async fn decline(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    blocking(move || {
        let r = for_approver(&state, &p, &id)?;
        state.auth.store.txn(|c| {
            c.execute("UPDATE approval_requests SET status = 'declined', decided_at = ? WHERE id = ? AND status = 'pending'", params![crate::auth::now_ms() as i64, r.id])?;
            Ok(())
        })?;
        let org = state.auth.store.space(&r.space)?.map(|s| s.org_id);
        state.auth.audit(&p, "approval_request_declined", org.as_deref(), Some(&r.space), Some(&r.workbook), json!({ "request": r.id, "changeset": r.changeset }));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_text_cannot_mention_or_link_in_channels() {
        assert_eq!(slack_text("<!channel> see <http://x|here> `code`"), "&lt;!channel&gt; see &lt;http://x|here&gt; 'code'");
        assert_eq!(card_text("[click](http://evil)"), "(click)(http://evil)");
    }

    #[test]
    fn effects_read_as_words() {
        let e = json!([{ "table": "orders", "created": false, "inserted": 3, "updated": 1, "deleted": 0 }, { "table": "t2", "created": true, "inserted": 5 }]);
        assert_eq!(effect_words(Some(&e)), "3 rows added to orders, 1 row changed in orders, new table t2 (5 rows)");
        assert_eq!(effect_words(None), "no rows");
    }

    #[test]
    fn details_name_exactly_one_changeset() {
        let ok = format!(r#"[{{"type":"{}","workbook":"w","changeset":"c"}}]"#, super::super::authz::TYPE);
        assert_eq!(changeset_of_details(&ok).unwrap(), ("w".into(), "c".into()));
        assert!(changeset_of_details("[]").is_err());
        assert!(changeset_of_details(r#"[{"type":"other","workbook":"w","changeset":"c"}]"#).is_err());
    }

    #[test]
    fn notices_link_to_review_and_say_links_do_not_approve() {
        let n = Notice { headline: "Approval needed".into(), title: "Fix <stock>".into(), detail: "3 rows".into(), link: "https://g.example/review/w/c".into(), link_label: "Open the review".into() };
        let s = slack_payload(&n);
        assert_eq!(s["blocks"][1]["elements"][0]["url"], "https://g.example/review/w/c");
        assert!(s["blocks"][0]["text"]["text"].as_str().unwrap().contains("&lt;stock&gt;"));
        let t = teams_payload(&n);
        assert_eq!(t["attachments"][0]["content"]["actions"][0]["url"], "https://g.example/review/w/c");
        assert!(email_body(&n).contains("nothing is approved by the link itself"));
    }
}
