//! Links that open one workbook for whoever holds them (docs/TEAMS.md, "Share by link").
//!
//! An owner makes a link that lets its holder view, comment on or edit one workbook until it
//! expires or is stopped. The secret in it is kept only as a keyed hash. Opening the link sets a
//! cookie for that workbook; every request looks the link up again, so stopping it works at once.
//!
//! What a link gives is narrow on purpose. [`Principal::Link`] has no role in any space:
//! [`crate::state::AppState::require_workbook`] refuses it. Only the few routes in [`ROUTES`] let
//! it in, through [`crate::state::AppState::enter`], and only to its own workbook. There it never
//! runs SQL, publishes, decides, or sees who else works on the workbook.
//!
//! A link never outlives the space's rules. It stops working when the workbook moves to another
//! space or to the trash, and when whoever made it is disabled or no longer owns the space.

use anyhow::Result;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use super::{bad_request, not_found, now_ms, random_id, refused, secret, AuthMode, Cap, Denied, Principal, Space, SpaceRole, Store};
use crate::http::{blocking, ApiResult};
use crate::state::{AppState, Shared};

/// Longest a link may live.
pub const MAX_DAYS: u64 = 90;
/// Links of one workbook that work at a time.
const MAX_LINKS: usize = 50;
/// What comes after `/api/workbooks/<id>` on the routes a link opens (all `GET`), beside the
/// socket at `/ws/<id>`.
const ROUTES: &[&str] = &["", "/export.xlsx", "/export.ods"];

#[derive(Debug, Clone, Serialize, TS)]
pub struct ShareLink {
    pub id: String,
    /// `viewer`, `commenter` or `editor`.
    pub role: SpaceRole,
    /// Who made it, as the audit log names them.
    pub created_by: String,
    pub created_at: u64,
    pub expires_at: u64,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_at: Option<u64>,
    pub opens: u64,
    /// Whether it works now.
    pub works: bool,
    #[serde(skip)]
    #[ts(skip)]
    pub workbook: String,
    #[serde(skip)]
    #[ts(skip)]
    pub space_id: String,
    #[serde(skip)]
    #[ts(skip)]
    pub stopped: bool,
}

const COLS: &str = "id, role, created_by, created_at, expires_at, opened_at, opens, workbook, space_id, stopped_at IS NOT NULL";

fn row(r: &duckdb::Row) -> duckdb::Result<ShareLink> {
    Ok(ShareLink {
        id: r.get(0)?,
        role: SpaceRole::parse(&r.get::<_, String>(1)?).filter(|r| *r < SpaceRole::Owner).unwrap_or(SpaceRole::Viewer),
        created_by: r.get(2)?,
        created_at: r.get::<_, i64>(3)? as u64,
        expires_at: r.get::<_, i64>(4)? as u64,
        opened_at: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
        opens: r.get::<_, i64>(6)? as u64,
        workbook: r.get(7)?,
        space_id: r.get(8)?,
        stopped: r.get(9)?,
        works: false,
    })
}

impl Store {
    fn share_link(&self, id: &str) -> Result<Option<(ShareLink, String)>> {
        self.txn(|c| {
            let mut q = c.prepare(&format!("SELECT {COLS}, hash FROM share_links WHERE id = ?"))?;
            let mut rows = q.query_map([id], |r| Ok((row(r)?, r.get::<_, String>(10)?)))?;
            Ok(rows.next().transpose()?)
        })
    }

    fn share_links(&self, workbook: &str) -> Result<Vec<ShareLink>> {
        self.txn(|c| {
            let mut q = c.prepare(&format!("SELECT {COLS} FROM share_links WHERE workbook = ? AND stopped_at IS NULL AND expires_at > ? ORDER BY created_at DESC"))?;
            let rows = q.query_map(params![workbook, now_ms() as i64], row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }
}

/// What a request carries for `workbook`: `<link id>_<secret>`.
fn carried<'a>(headers: &'a HeaderMap, workbook: &str) -> Option<&'a str> {
    super::cookie(headers, &cookie_name(workbook)).filter(|v| !v.is_empty())
}

fn cookie_name(workbook: &str) -> String {
    format!("alephgrid_link_{workbook}")
}

/// The workbook a request is about, when a link may make it.
pub fn target(method: &axum::http::Method, path: &str) -> Option<String> {
    let (id, tail) = match path.strip_prefix("/ws/") {
        Some(id) => (id, ""),
        None => {
            let rest = path.strip_prefix("/api/workbooks/")?;
            rest.split_at(rest.find('/').unwrap_or(rest.len()))
        }
    };
    (method == axum::http::Method::GET && ROUTES.contains(&tail) && crate::state::valid_id(id)).then(|| id.to_string())
}

impl AppState {
    /// Whether a link works now: not stopped or over, its workbook is still where it was, and
    /// whoever made it still may share.
    fn link_works(&self, l: &ShareLink) -> Result<Option<Space>> {
        if l.stopped || l.expires_at <= now_ms() || self.auth.mode() != AuthMode::Accounts {
            return Ok(None);
        }
        if !self.workbook_is_here(&l.workbook) || self.workbook_space(&l.workbook).ok().as_deref() != Some(l.space_id.as_str()) {
            return Ok(None);
        }
        let Some(space) = self.auth.store.space(&l.space_id)? else { return Ok(None) };
        let maker = l.created_by.strip_prefix("user:").map(|u| self.auth.store.user(u)).transpose()?.flatten().filter(|u| !u.disabled);
        let Some(maker) = maker else { return Ok(None) };
        let maker = Principal::User { user: std::sync::Arc::new(maker), session: String::new(), expires_at: u64::MAX };
        let may = self.auth.space_role(&maker, &space)?.is_some_and(|r| space.allows(r, Cap::ManageMembers));
        Ok(may.then_some(space))
    }

    /// The link `text` (`<id>_<secret>`) names, if it works.
    fn link_of(&self, text: &str) -> Result<Option<ShareLink>> {
        let Some((id, secret)) = text.split_once('_') else { return Ok(None) };
        let Some((l, stored)) = self.auth.store.share_link(id)? else { return Ok(None) };
        if !self.auth.store.verify(secret, &stored) || self.link_works(&l)?.is_none() {
            return Ok(None);
        }
        Ok(Some(l))
    }

    /// Who a request on one of [`ROUTES`] is made as: its own principal when that one may see the
    /// workbook, or the link it carries.
    pub fn through_link(&self, headers: &HeaderMap, workbook: &str, own: Result<Principal>) -> Result<Principal> {
        let Some(text) = carried(headers, workbook) else { return own };
        if let Ok(p) = &own {
            if self.require_workbook(p, workbook, Cap::View).is_ok() {
                return own;
            }
        }
        // A bearer token stands for itself.
        if headers.contains_key(header::AUTHORIZATION) {
            return own;
        }
        match self.link_of(text)?.filter(|l| l.workbook == workbook) {
            Some(l) => {
                let user = match &own {
                    Ok(Principal::User { user, .. }) => Some(user.id.clone()),
                    _ => None,
                };
                Ok(Principal::Link { id: l.id, workbook: l.workbook, role: l.role, user, expires_at: l.expires_at })
            }
            None => own,
        }
    }

    /// [`AppState::require_workbook`], which also lets the holder of a link to this workbook in.
    /// Only for the routes in [`ROUTES`] and the socket behind one of them.
    pub fn enter(&self, p: &Principal, workbook: &str, cap: Cap) -> Result<(Space, SpaceRole)> {
        let Principal::Link { id, workbook: own, .. } = p else { return self.require_workbook(p, workbook, cap) };
        let missing = || not_found(format!("workbook {workbook} not found"));
        if own != workbook {
            return Err(missing());
        }
        let (link, _) = self.auth.store.share_link(id)?.filter(|(l, _)| l.workbook == workbook).ok_or_else(missing)?;
        let mut space = self.link_works(&link)?.ok_or_else(missing)?;
        // A link never publishes or decides, whatever the space lets its editors do.
        space.publish_role = SpaceRole::Owner;
        space.decide_role = SpaceRole::Owner;
        space.allow_self_approval = false;
        if !allows(link.role, cap) {
            return Err(super::forbidden(cap.describe()));
        }
        Ok((space, link.role))
    }
}

/// What the holder of a link may do in its workbook.
pub fn allows(role: SpaceRole, cap: Cap) -> bool {
    matches!(cap, Cap::View | Cap::Export | Cap::Comment | Cap::Edit) && role.allows(cap)
}

fn owned(state: &Shared, p: &Principal, id: &str) -> Result<Space> {
    let (space, _) = state.require_workbook(p, id, Cap::ManageMembers)?;
    if state.auth.mode() == AuthMode::Local {
        return Err(refused("sharing needs a server with accounts: this one is only for you. Start it with --auth accounts to share workbooks by link"));
    }
    Ok(space)
}

pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Vec<ShareLink>>> {
    Ok(Json(
        blocking(move || {
            owned(&state, &p, &id)?;
            let mut links = state.auth.store.share_links(&id)?;
            for l in &mut links {
                l.works = state.link_works(l)?.is_some();
            }
            Ok(links)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct NewLink {
    role: SpaceRole,
    days: u64,
}

pub async fn create(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<NewLink>) -> ApiResult<Response> {
    let made = blocking(move || {
        let space = owned(&state, &p, &id)?;
        let Principal::User { .. } = &p else { return Err(refused("only a signed-in owner shares by link")) };
        state.auth.require_recent_auth(&p, "share this workbook by link")?;
        if !matches!(b.role, SpaceRole::Viewer | SpaceRole::Commenter | SpaceRole::Editor) {
            return Err(bad_request("a link lets people view, comment or edit"));
        }
        if !(1..=MAX_DAYS).contains(&b.days) {
            return Err(bad_request(format!("a link lasts 1 to {MAX_DAYS} days")));
        }
        if !state.workbook_is_here(&id) {
            return Err(not_found(format!("workbook {id} not found")));
        }
        if state.auth.store.share_links(&id)?.len() >= MAX_LINKS {
            return Err(refused(format!("a workbook has at most {MAX_LINKS} links: stop one first")));
        }
        let (link, key, t) = (random_id(), secret(), now_ms());
        let expires = t + b.days * 86_400_000;
        state.auth.store.txn(|c| {
            c.execute(
                "INSERT INTO share_links VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, 0)",
                params![link, state.auth.store.hash(&key), id, space.id, b.role.as_str(), p.actor(), t as i64, expires as i64],
            )?;
            Ok(())
        })?;
        state.auth.audit_workbook(&p, "share_link_created", &space, &id, json!({ "link": link, "role": b.role, "expires_at": expires }));
        // The secret goes after `#`: a browser never sends that part to a server or a referrer.
        Ok(json!({ "id": link, "path": format!("/share#{id}/{link}_{key}"), "expires_at": expires }))
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(made)).into_response())
}

pub async fn stop(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>) -> ApiResult<StatusCode> {
    blocking(move || {
        let space = owned(&state, &p, &id)?;
        state.auth.store.share_link(&link)?.filter(|(l, _)| l.workbook == id).ok_or_else(|| not_found("link not found"))?;
        state.auth.store.txn(|c| Ok(c.execute("UPDATE share_links SET stopped_at = coalesce(stopped_at, ?) WHERE id = ?", params![now_ms() as i64, link])?))?;
        // Whoever has it open is out at once.
        state.auth.bump();
        state.auth.audit_workbook(&p, "share_link_stopped", &space, &id, json!({ "link": link }));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Opened {
    link: String,
}

/// Open a link: anyone may ask. A link that is unknown, stopped or over is "not found" alike.
pub async fn open(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap, Json(b): Json<Opened>) -> ApiResult<Response> {
    let (body, cookie) = blocking(move || {
        let missing = || not_found("this link does not work: it is over, or its owner stopped it");
        let l = state.link_of(b.link.trim())?.filter(|l| l.workbook == id).ok_or_else(missing)?;
        let space = state.auth.store.space(&l.space_id)?.ok_or_else(missing)?;
        let user = match state.auth.authenticate(&headers) {
            Ok(Principal::User { user, .. }) => Some(user.id.clone()),
            _ => None,
        };
        let p = Principal::Link { id: l.id.clone(), workbook: l.workbook.clone(), role: l.role, user: user.clone(), expires_at: l.expires_at };
        state.auth.store.txn_retry(|c| Ok(c.execute("UPDATE share_links SET opened_at = ?, opens = opens + 1 WHERE id = ?", params![now_ms() as i64, l.id])?))?;
        state.auth.audit_workbook(&p, "share_link_opened", &space, &l.workbook, json!({ "link": l.id, "role": l.role, "user": user }));
        let secure = state.auth.config.public_url.as_deref().is_some_and(|u| u.starts_with("https://"));
        let cookie = format!(
            "{}={}; Path=/; HttpOnly; SameSite=Lax{}; Max-Age={}",
            cookie_name(&l.workbook), b.link.trim(), if secure { "; Secure" } else { "" }, l.expires_at.saturating_sub(now_ms()) / 1000
        );
        Ok((json!({ "workbook": l.workbook, "role": l.role }), cookie))
    })
    .await?;
    Ok(([(header::SET_COOKIE, cookie), (header::CACHE_CONTROL, "no-store".to_string())], Json(body)).into_response())
}

/// Refusal of an operation that tells who works on the workbook, or is not for a link.
pub fn refuse_op(p: &Principal, op: &crate::ws::Op, caps: &[Cap]) -> Result<()> {
    use crate::ws::Op;
    let Principal::Link { role, .. } = p else { return Ok(()) };
    if let Some(c) = caps.iter().find(|c| !allows(*role, **c)) {
        return Err(super::forbidden(c.describe()));
    }
    if matches!(op, Op::History { .. } | Op::AgentFeed { .. } | Op::AgentStop { .. } | Op::AgentResume { .. } | Op::SourceDrafts { .. } | Op::SourceDraftsResolve { .. } | Op::SavedQueries | Op::QueryVersions { .. } | Op::RefreshFunctions | Op::CommentPeople | Op::AssignComment { .. }) {
        return Err(anyhow::Error::new(Denied::Refused("this is not part of what the link shares: ask an owner for access to the workbook".into())));
    }
    Ok(())
}

/// Comments as the holder of a link reads them: what they say, and not whose they are. Only
/// their own are named.
pub fn without_people(comments: &mut [alephgrid_core::CellComment], me: &str) {
    for c in comments {
        if c.author != me {
            c.author = "Someone else".into();
        }
        c.mentions.retain(|p| p == me);
        c.assignee = c.assignee.take().filter(|p| p == me);
    }
}

/// Whoever wrote through a link without an account has no name: say so in words, not by the id of
/// the link.
pub fn name_links(comments: &mut [alephgrid_core::CellComment], me: &str) {
    for c in comments.iter_mut().filter(|c| c.author.starts_with("link:")) {
        c.author = if c.author == me { "You" } else { "Someone with a link" }.into();
    }
}
