//! Workbook controls of governed changes (docs/GOVERNED_SCALE_PLAN.md track B): tie-out
//! checks every changeset must pass (B1) and period locks no change may touch (B2). They live
//! in the workbook (`alephgrid_core::checks`, `alephgrid_core::locks`); this module is their
//! HTTP surface for people.
//!
//! Reading needs `view`. Changing checks needs `edit`; setting or removing a lock needs
//! `decide` and a recent sign-in, and leaves a receipt with the lock's proof. Only people
//! change controls: tokens and agents never do (`ops::authorize_risk`). Every change is
//! audited and recorded in the workbook's history.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{Cap, Principal, Space};
use crate::http::ApiResult;
use crate::ops::{Mode, Risk};
use crate::sched::Class;
use crate::state::Shared;

use super::changesets::on_workbook;

async fn allowed(state: &Shared, p: &Principal, id: &str, cap: Cap) -> ApiResult<Space> {
    let (s, pp, w) = (state.clone(), p.clone(), id.to_string());
    crate::http::blocking(move || {
        let (space, _) = s.require_workbook(&pp, &w, cap)?;
        if cap != Cap::View {
            crate::ops::authorize_risk(&pp, Risk::Write, Mode::Commit)?;
            if !pp.is_person() {
                anyhow::bail!(crate::auth::forbidden("change a workbook's controls: only a signed-in person can"));
            }
        }
        if cap == Cap::Decide {
            s.auth.require_recent_auth(&pp, "lock or unlock a period")?;
        }
        Ok(space)
    })
    .await
}

/// A check is a query someone writes: refused while `--disable-sql` is on (SEC.10). Checks
/// written before still run, like saved queries.
fn sql_allowed(state: &Shared) -> ApiResult<()> {
    if !state.config.allow_sql {
        return Err(crate::auth::bad_request("SQL is disabled on this server").into());
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct CheckBody {
    name: String,
    sql: String,
    #[serde(default)]
    description: String,
}

/// `GET /api/workbooks/{id}/checks`
pub async fn list_checks(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    allowed(&state, &p, &id, Cap::View).await?;
    Ok(Json(on_workbook(&state, &id, Class::Interactive, |wb| Ok(json!(wb.checks()?))).await?))
}

/// `POST /api/workbooks/{id}/checks {name, sql, description?}` (editors)
pub async fn add_check(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<CheckBody>) -> ApiResult<Json<Value>> {
    let space = allowed(&state, &p, &id, Cap::Edit).await?;
    sql_allowed(&state)?;
    let actor = p.actor();
    let check = on_workbook(&state, &id, Class::Interactive, move |wb| wb.acting_as(&actor.clone(), |wb| wb.save_check(None, &b.name, &b.sql, &b.description, &actor))).await?;
    state.auth.record(&p, "check_added", &space, &id, json!({ "check": check.id, "name": check.name, "sql": check.sql }));
    Ok(Json(json!(check)))
}

/// `PUT /api/workbooks/{id}/checks/{check} {name, sql, description?}` (editors)
pub async fn update_check(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, check)): Path<(String, String)>, Json(b): Json<CheckBody>) -> ApiResult<Json<Value>> {
    let space = allowed(&state, &p, &id, Cap::Edit).await?;
    sql_allowed(&state)?;
    let actor = p.actor();
    let c2 = check.clone();
    let saved = on_workbook(&state, &id, Class::Interactive, move |wb| {
        if !wb.checks()?.iter().any(|c| c.id == c2) {
            anyhow::bail!(crate::auth::not_found("check not found"));
        }
        wb.acting_as(&actor.clone(), |wb| wb.save_check(Some(&c2), &b.name, &b.sql, &b.description, &actor))
    })
    .await?;
    state.auth.record(&p, "check_changed", &space, &id, json!({ "check": saved.id, "name": saved.name, "sql": saved.sql }));
    Ok(Json(json!(saved)))
}

/// `DELETE /api/workbooks/{id}/checks/{check}` (editors)
pub async fn delete_check(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, check)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
    let space = allowed(&state, &p, &id, Cap::Edit).await?;
    let actor = p.actor();
    let c2 = check.clone();
    let removed = on_workbook(&state, &id, Class::Interactive, move |wb| wb.acting_as(&actor, |wb| wb.delete_check(&c2))).await?;
    if !removed {
        return Err(crate::auth::not_found("check not found").into());
    }
    state.auth.record(&p, "check_removed", &space, &id, json!({ "check": check }));
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/workbooks/{id}/checks/run`: what every check says about the data now.
pub async fn run_checks(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    allowed(&state, &p, &id, Cap::View).await?;
    Ok(Json(on_workbook(&state, &id, Class::Interactive, |wb| Ok(json!(wb.run_checks()?))).await?))
}

// ------------------------------------------------------------------ period locks (B2)

#[derive(Deserialize)]
pub struct LockBody {
    table: String,
    date_column: String,
    /// The last locked day, `YYYY-MM-DD`.
    through: String,
    #[serde(default)]
    note: String,
}

/// `GET /api/workbooks/{id}/locks`
pub async fn list_locks(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    allowed(&state, &p, &id, Cap::View).await?;
    Ok(Json(on_workbook(&state, &id, Class::Interactive, |wb| Ok(json!(wb.period_locks()?))).await?))
}

/// `POST /api/workbooks/{id}/locks {table, date_column, through, note?}` (people who decide,
/// recent sign-in): lock the period and record its proof in a receipt.
pub async fn add_lock(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<LockBody>) -> ApiResult<Json<Value>> {
    let space = allowed(&state, &p, &id, Cap::Decide).await?;
    let actor = p.actor();
    let lock = on_workbook(&state, &id, Class::Bulk, move |wb| wb.acting_as(&actor.clone(), |wb| wb.lock_period(&b.table, &b.date_column, &b.through, &b.note, &actor))).await?;
    let body = json!({ "action": "period_locked", "lock": lock.id, "table": lock.table, "date_column": lock.date_column, "through": lock.through,
        "rows": lock.rows, "digest": lock.digest, "note": lock.note, "verify": "GET /api/workbooks/{id}/locks/{lock}/verify recomputes the digest" });
    state.auth.record(&p, "period_locked", &space, &id, body.clone());
    let mut v = json!(lock);
    if let Some(r) = state.auth.receipt("decision", Some(&space.id), Some(&id), &p.actor(), body) {
        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
    }
    if let Ok(h) = state.get(&id) {
        let _ = h.events.send(crate::ws::Event::Resync { revision: None });
    }
    Ok(Json(v))
}

/// `DELETE /api/workbooks/{id}/locks/{lock}` (people who decide, recent sign-in), with a receipt.
pub async fn remove_lock(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, lock)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
    let space = allowed(&state, &p, &id, Cap::Decide).await?;
    let actor = p.actor();
    let l2 = lock.clone();
    let removed = on_workbook(&state, &id, Class::Interactive, move |wb| wb.acting_as(&actor, |wb| wb.unlock_period(&l2))).await?;
    let Some(l) = removed else { return Err(crate::auth::not_found("lock not found").into()) };
    let body = json!({ "action": "period_unlocked", "lock": l.id, "table": l.table, "date_column": l.date_column, "through": l.through, "digest": l.digest });
    state.auth.record(&p, "period_unlocked", &space, &id, body.clone());
    state.auth.receipt("decision", Some(&space.id), Some(&id), &p.actor(), body);
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/workbooks/{id}/locks/{lock}/verify`: recompute the proof; `intact` says whether
/// the locked rows are as they were when the lock was set.
pub async fn verify_lock(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, lock)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    allowed(&state, &p, &id, Cap::View).await?;
    let v = on_workbook(&state, &id, Class::Bulk, move |wb| wb.verify_period_lock(&lock)).await?;
    match v {
        Some(v) => Ok(Json(json!(v))),
        None => Err(crate::auth::not_found("lock not found").into()),
    }
}
