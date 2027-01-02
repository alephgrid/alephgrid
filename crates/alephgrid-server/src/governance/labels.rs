//! Column labels over HTTP (docs/MCP.md). Anyone who may read a workbook
//! sees its labels; people who may edit it set them, as a change in its history. Tokens never
//! set them (`ops::authorize_risk`), and agents never reach this API at all: an agent
//! connection's token works only at `/mcp`.
//!
//! The labels live in the workbook (see `alephgrid_core::labels`); what an agent may read is
//! decided per read from them and the connection's highest label.

use axum::extract::{Path, State};
use axum::{Extension, Json};
use serde_json::json;

use alephgrid_core::ColumnLabel;

use crate::auth::{Cap, Principal};
use crate::http::{blocking, ApiResult};
use crate::state::{ReadFor, Shared, Work};

/// `GET /api/workbooks/{id}/labels`: every column label of the workbook.
pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Vec<ColumnLabel>>> {
    Ok(Json(
        blocking(move || {
            state.require_workbook(&p, &id, Cap::View)?;
            state.get(&id)?.read_blocking(ReadFor::person(&state), |r| r.labels())
        })
        .await?,
    ))
}

/// `PUT /api/workbooks/{id}/labels [{table, column, label, mask}]` (people who edit). A column
/// set to `internal` with the `null` mask goes back to having no label. Returns every label.
pub async fn put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(items): Json<Vec<ColumnLabel>>) -> ApiResult<Json<Vec<ColumnLabel>>> {
    crate::ops::authorize_risk(&p, crate::ops::Risk::Write, crate::ops::Mode::Commit)?;
    let (space, _) = {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        blocking(move || s.require_workbook(&pp, &w, Cap::Edit)).await?
    };
    if items.is_empty() || items.len() > alephgrid_core::labels::MAX_LABELS {
        return Err(crate::auth::bad_request(format!("send 1 to {} column labels", alephgrid_core::labels::MAX_LABELS)).into());
    }
    // The workbook's masking key the first time a label is set (the engine has no random
    // source of its own).
    let salt = {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
        crate::runtime::hex(&b)
    };
    let actor = p.actor();
    let lease = {
        let (s, w) = (state.clone(), id.clone());
        blocking(move || s.get(&w)).await?
    };
    let set = items.clone();
    let labels = lease
        .run(
            crate::http::http_job(crate::sched::Class::Interactive, &state),
            None,
            None,
            Work::Write(Box::new(move |wb: &mut alephgrid_core::Workbook| {
                wb.acting_as(&actor, |wb| wb.set_labels(&set, &actor, &salt))?;
                wb.labels()
            })),
        )
        .await?;
    let summary: Vec<_> = items.iter().map(|l| json!({ "table": l.table, "column": l.column, "label": l.label, "mask": l.mask })).collect();
    state.auth.record(&p, "column_labels_set", &space, &id, json!({ "labels": summary }));
    Ok(Json(labels))
}

/// `GET /api/workbooks/{id}/sheet-labels`: the labelled sheet ranges (`sheetlabels.rs`).
pub async fn sheet_get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Vec<alephgrid_core::sheetlabels::SheetLabel>>> {
    Ok(Json(
        blocking(move || {
            state.require_workbook(&p, &id, Cap::View)?;
            state.get(&id)?.read_blocking(ReadFor::person(&state), |r| r.sheet_labels())
        })
        .await?,
    ))
}

#[derive(serde::Deserialize)]
pub struct SheetLabelBody {
    sheet: String,
    /// `A1:D20` (or one cell).
    range: String,
    label: alephgrid_core::Label,
    #[serde(default)]
    mask: alephgrid_core::Mask,
}

/// `PUT /api/workbooks/{id}/sheet-labels {sheet, range, label, mask}` (people who edit): label
/// a sheet range; `internal` with the `null` mask clears what it covers. Returns every range.
pub async fn sheet_put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<SheetLabelBody>) -> ApiResult<Json<Vec<alephgrid_core::sheetlabels::SheetLabel>>> {
    crate::ops::authorize_risk(&p, crate::ops::Risk::Write, crate::ops::Mode::Commit)?;
    let (space, _) = {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        blocking(move || s.require_workbook(&pp, &w, Cap::Edit)).await?
    };
    let area = crate::mcp::range_area(&b.range).ok_or_else(|| crate::auth::bad_request("write the range as A1:D20"))?;
    let salt = {
        let mut x = [0u8; 32];
        getrandom::fill(&mut x).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
        crate::runtime::hex(&x)
    };
    let actor = p.actor();
    let lease = {
        let (s, w) = (state.clone(), id.clone());
        blocking(move || s.get(&w)).await?
    };
    let (sheet, label, mask) = (b.sheet.clone(), b.label, b.mask);
    let out = lease
        .run(
            crate::http::http_job(crate::sched::Class::Interactive, &state),
            None,
            None,
            Work::Write(Box::new(move |wb: &mut alephgrid_core::Workbook| {
                wb.acting_as(&actor, |wb| wb.label_sheet_range(&sheet, area, label, mask, "set by a person", &actor, &salt))?;
                wb.sheet_labels()
            })),
        )
        .await?;
    state.auth.record(&p, "sheet_labels_set", &space, &id, json!({ "sheet": b.sheet, "range": b.range, "label": b.label, "mask": b.mask }));
    Ok(Json(out))
}
