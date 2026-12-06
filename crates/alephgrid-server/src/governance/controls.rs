//! Workbook controls of governed changes (docs/GOVERNED_SCALE_PLAN.md track B): tie-out
//! checks every changeset must pass (B1). They live in the workbook (`alephgrid_core::checks`);
//! this module is their HTTP surface for people.
//!
//! Reading needs `view`. Changing needs `edit` and a person: tokens and agents never change
//! controls (`ops::authorize_risk`). Every change is audited and recorded in the workbook's
//! history.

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
        Ok(space)
    })
    .await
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
    let actor = p.actor();
    let check = on_workbook(&state, &id, Class::Interactive, move |wb| wb.acting_as(&actor.clone(), |wb| wb.save_check(None, &b.name, &b.sql, &b.description, &actor))).await?;
    state.auth.record(&p, "check_added", &space, &id, json!({ "check": check.id, "name": check.name, "sql": check.sql }));
    Ok(Json(json!(check)))
}

/// `PUT /api/workbooks/{id}/checks/{check} {name, sql, description?}` (editors)
pub async fn update_check(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, check)): Path<(String, String)>, Json(b): Json<CheckBody>) -> ApiResult<Json<Value>> {
    let space = allowed(&state, &p, &id, Cap::Edit).await?;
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
