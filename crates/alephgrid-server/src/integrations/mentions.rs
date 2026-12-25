//! People in comments: who may be named, and telling them.
//!
//! * **Who:** the people who can open the workbook, as far as the one who writes may see them:
//!   those with a role of their own in the space (its members list shows them to everybody
//!   there) and those who are in it through a group both are in. An organization's admin sees
//!   everybody who can open it. Naming anyone else is "not found".
//! * **How they hear:** a line under Review → Mentions until they have looked, and an email when
//!   the space sends approval notices by email. Neither holds the words of the comment.
//! * On a server for one person there is nobody to name; `@name` is plain text.

use std::sync::Arc;

use anyhow::{bail, Result};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Extension, Json};
use duckdb::params;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::auth::{Cap, MemberKind, OrgRole, Principal, Space, User};
use crate::http::{blocking, ApiResult};
use crate::state::Shared;

/// Notices kept for one person; the oldest go first.
const MAX_NOTICES: i64 = 200;

/// Somebody a comment may name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Person {
    /// As comments keep it.
    pub id: String,
    pub name: String,
    /// The person who asks.
    pub me: bool,
}

/// A comment that names the person who asks, or a thread assigned to them.
#[derive(Debug, Clone, Serialize, TS)]
pub struct MentionNotice {
    pub workbook: String,
    pub workbook_name: String,
    pub comment: String,
    /// The sheet's place when it was written.
    pub sheet: u32,
    pub row: u32,
    pub column: u32,
    pub author: String,
    pub assigned: bool,
    #[ts(type = "number")]
    pub at: u64,
    pub seen: bool,
}

fn as_principal(user: User) -> Principal {
    Principal::User { user: Arc::new(user), session: String::new(), expires_at: u64::MAX }
}

/// The people `asks` may name in comments of a workbook in `space`.
pub fn people(state: &Shared, space: &Space, asks: &Principal) -> Result<Vec<Person>> {
    let Principal::User { user: me, .. } = asks else { return Ok(vec![]) };
    let grants = state.auth.store.space_grants(&space.id)?;
    let sees_all = matches!(state.auth.org_role(asks, &space.org_id)?, Some(OrgRole::Admin));
    let mut out = Vec::new();
    for m in state.auth.store.org_members(&space.org_id)? {
        let Some(user) = state.auth.store.user(&m.user.id)?.filter(|u| !u.disabled) else { continue };
        let seen = sees_all || user.id == me.id || grants.iter().any(|(kind, who, _)| match kind {
            MemberKind::User => *who == user.id,
            MemberKind::Group => user.groups.contains(who) && me.groups.contains(who),
        });
        if !seen {
            continue;
        }
        let (id, name) = (format!("user:{}", user.id), if user.name.trim().is_empty() { user.email.clone() } else { user.name.clone() });
        let mine = user.id == me.id;
        if state.auth.space_role(&as_principal(user), space)?.is_some_and(|r| space.allows(r, Cap::View)) {
            out.push(Person { id, name, me: mine });
        }
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    Ok(out)
}

/// Refuse to name somebody who is not among [`people`].
pub fn check(state: &Shared, space: &Space, asks: &Principal, named: &[String]) -> Result<()> {
    if named.is_empty() {
        return Ok(());
    }
    let known = people(state, space, asks)?;
    if !named.iter().all(|n| known.iter().any(|p| p.id == *n)) {
        bail!(crate::auth::not_found("that person was not found among the people who can open this workbook"));
    }
    Ok(())
}

/// What a finished change to comments means for people's notices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum After {
    /// The comment in the change's result names people.
    Named { sheet: u32 },
    /// The thread in the change's result was assigned.
    Assigned { sheet: u32 },
    Deleted { comment: String },
}

/// Tell the people a saved comment names. Fire and forget: the comment stands either way.
pub fn tell(state: &Shared, author: &Principal, space: &Space, workbook: &str, after: After, result: &serde_json::Value) {
    let (s, me, space, workbook, result) = (state.clone(), author.actor(), space.clone(), workbook.to_string(), result.clone());
    tokio::task::spawn_blocking(move || {
        if let Err(e) = told(&s, &me, &space, &workbook, after, &result) {
            tracing::warn!("telling people about a comment: {e:#}");
        }
    });
}

fn told(state: &Shared, author: &str, space: &Space, workbook: &str, after: After, result: &serde_json::Value) -> Result<()> {
    let (sheet, assigned) = match after {
        After::Deleted { comment } => {
            return state.auth.store.txn(|c| {
                c.execute("DELETE FROM comment_notices WHERE workbook = ? AND comment = ?", params![workbook, comment])?;
                Ok(())
            });
        }
        After::Named { sheet } => (sheet, false),
        After::Assigned { sheet } => (sheet, true),
    };
    let Ok(c) = serde_json::from_value::<alephgrid_core::CellComment>(result.clone()) else { return Ok(()) };
    let mut to = if assigned { c.assignee.into_iter().collect() } else { c.mentions };
    to.retain(|p| p != author);
    if to.is_empty() {
        return Ok(());
    }
    let now = crate::auth::now_ms() as i64;
    state.auth.store.txn(|db| {
        for p in &to {
            db.execute(
                "INSERT INTO comment_notices VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, false)",
                params![p, workbook, sheet as i64, c.row as i64, c.column as i64, c.id, author, assigned, now],
            )?;
            db.execute(
                "DELETE FROM comment_notices WHERE person = ? AND told_at < (SELECT coalesce(min(told_at), 0) FROM (SELECT told_at FROM comment_notices WHERE person = ? ORDER BY told_at DESC LIMIT ?))",
                params![p, p, MAX_NOTICES],
            )?;
        }
        Ok(())
    })?;
    for user in to.iter().filter_map(|p| state.auth.store.user(p.strip_prefix("user:")?).ok()?).filter(|u| !u.email.is_empty()) {
        let email = user.email.clone();
        let from = name_for(&people(state, space, &as_principal(user))?, author);
        super::approvals::comment_email(state, &space.id, workbook, &from, assigned, vec![email])?;
    }
    Ok(())
}

/// The writer's name, for a person who may see it: `known` is who that person sees.
fn name_for(known: &[Person], actor: &str) -> String {
    known.iter().find(|p| p.id == actor).map_or_else(|| "Someone".into(), |p| p.name.clone())
}

/// `GET /api/mentions`: the comments that name the person who asks, in workbooks they can still
/// open, the newest first.
pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Vec<MentionNotice>>> {
    Ok(Json(
        blocking(move || {
            let Principal::User { .. } = &p else { return Ok(vec![]) };
            let me = p.actor();
            let mut out = state.auth.store.txn(|c| {
                let mut s = c.prepare("SELECT workbook, comment, sheet, row_ix, col_ix, author, assigned, told_at, seen FROM comment_notices WHERE person = ? ORDER BY told_at DESC")?;
                let rows = s.query_map(params![me], |r| {
                    Ok(MentionNotice {
                        workbook: r.get(0)?, workbook_name: String::new(), comment: r.get(1)?, sheet: r.get::<_, i64>(2)? as u32, row: r.get::<_, i64>(3)? as u32,
                        column: r.get::<_, i64>(4)? as u32, author: r.get(5)?, assigned: r.get(6)?, at: r.get::<_, i64>(7)? as u64, seen: r.get(8)?,
                    })
                })?;
                Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
            })?;
            // Workbooks they can still open, with the people they see in each.
            let mut known = std::collections::HashMap::new();
            for n in &out {
                if !known.contains_key(&n.workbook) {
                    if let Ok((space, _)) = state.require_workbook(&p, &n.workbook, Cap::View) {
                        known.insert(n.workbook.clone(), people(&state, &space, &p)?);
                    }
                }
            }
            out.retain(|n| known.contains_key(&n.workbook));
            for n in &mut out {
                n.workbook_name = crate::state::read_meta(&state.workbook_dir(&n.workbook)).map(|m| m.name).unwrap_or_default();
                n.author = name_for(&known[&n.workbook], &n.author);
            }
            Ok(out)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct SeenBody {
    /// One comment, or all of them.
    #[serde(default)]
    comment: Option<String>,
}

/// `POST /api/mentions/seen`: the person has looked.
pub async fn seen(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<SeenBody>) -> ApiResult<impl IntoResponse> {
    blocking(move || {
        let Principal::User { .. } = &p else { return Ok(()) };
        state.auth.store.txn(|c| {
            c.execute("UPDATE comment_notices SET seen = true WHERE person = ? AND NOT seen AND (? IS NULL OR comment = ?)", params![p.actor(), b.comment, b.comment])?;
            Ok(())
        })
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
