//! REST endpoints, auth and the embedded web UI.

use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State, WebSocketUpgrade};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use alephgrid_core::{ColumnType, ExportFormat, ImportProblem, UploadPreview, ViewSpec};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

use std::collections::HashMap;

use anyhow::bail;

use crate::auth::{Cap, Denied, Principal};
use crate::runtime::{FailureKind, RuntimeFailure};
use crate::sched::Class;
use crate::state::Work;
use crate::state::{Shared, WorkbookPatch};
use crate::ws;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
struct Assets;

/// An error reply: `{"error": message}`, plus `problem` when an import can say what to fix.
pub struct ApiError(pub(crate) StatusCode, pub(crate) String, pub(crate) Option<Box<ImportProblem>>);

impl ApiError {
    pub(crate) fn new(status: StatusCode, message: impl Into<String>) -> ApiError {
        ApiError(status, message.into(), None)
    }
}

/// A message as people read it: a sentence that starts with a capital letter. The server writes
/// messages in lower case so they compose (`context: cause`); the reply is where they become
/// sentences.
pub fn sentence(message: &str) -> String {
    let mut chars = message.chars();
    match chars.next() {
        Some(first) if first.is_lowercase() => first.to_uppercase().chain(chars).collect(),
        _ => message.to_string(),
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": sentence(&self.1) });
        if let Some(p) = self.2 {
            body["problem"] = json!(p);
        }
        (self.0, Json(body)).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        if let Some(q) = e.chain().find_map(|c| c.downcast_ref::<crate::quota::QuotaExceeded>()) {
            let status = match q.kind {
                crate::quota::QuotaKind::Storage | crate::quota::QuotaKind::Workbooks => StatusCode::INSUFFICIENT_STORAGE,
                crate::quota::QuotaKind::Jobs | crate::quota::QuotaKind::OpenWorkbooks => StatusCode::TOO_MANY_REQUESTS,
            };
            return ApiError::new(status, q.message.clone());
        }
        if let Some(d) = e.chain().find_map(|c| c.downcast_ref::<Denied>()) {
            let status = match d {
                Denied::Unauthenticated => StatusCode::UNAUTHORIZED,
                Denied::Forbidden(_) | Denied::Refused(_) => StatusCode::FORBIDDEN,
                Denied::NotFound(_) => StatusCode::NOT_FOUND,
                Denied::BadRequest(_) => StatusCode::BAD_REQUEST,
                Denied::Conflict(_) => StatusCode::CONFLICT,
                Denied::StepUp(_) => StatusCode::FORBIDDEN,
            };
            return ApiError::new(status, d.to_string());
        }
        if let Some(f) = e.chain().find_map(|c| c.downcast_ref::<RuntimeFailure>()) {
            return ApiError(runtime_status(f.kind), f.message.clone(), None);
        }
        if let Some(j) = e.chain().find_map(|c| c.downcast_ref::<crate::sched::JobError>()) {
            let status = match j {
                crate::sched::JobError::Overloaded(_) => StatusCode::SERVICE_UNAVAILABLE,
                crate::sched::JobError::DeadlineExceeded => StatusCode::GATEWAY_TIMEOUT,
                crate::sched::JobError::Cancelled => StatusCode::CONFLICT,
            };
            return ApiError::new(status, j.to_string());
        }
        if let Some(u) = e.chain().find_map(|c| c.downcast_ref::<alephgrid_core::sources::SourceUnavailable>()) {
            // A linked table's source cannot be reached now; nothing was changed.
            return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, sentence(&u.0));
        }
        if e.chain().any(|c| c.downcast_ref::<alephgrid_core::sources::SourceCommitted>().is_some()) {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, sentence(&format!("{e:#}")));
        }
        if e.chain().any(|c| c.downcast_ref::<alephgrid_core::limits::TooLarge>().is_some()) {
            return ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, format!("{e:#}"));
        }
        if let Some(t) = e.chain().find_map(|c| c.downcast_ref::<alephgrid_core::limits::TempSpace>()) {
            return ApiError::new(StatusCode::INSUFFICIENT_STORAGE, t.0.clone());
        }
        if e.chain().any(|c| c.downcast_ref::<alephgrid_core::Conflict>().is_some()) {
            return ApiError::new(StatusCode::CONFLICT, format!("{e:#}"));
        }
        let text = format!("{e:#}");
        if text.starts_with("workbook ") && text.contains(" not found") || text.contains("is not in the trash") {
            return ApiError::new(StatusCode::NOT_FOUND, text);
        }
        let problem = e.chain().find_map(|c| c.downcast_ref::<ImportProblem>()).cloned().map(Box::new);
        let message = match &problem {
            Some(p) => p.message.clone(),
            None if format!("{e:#}").contains("INTERRUPT") => "Cancelled.".to_string(),
            None => format!("{e:#}"),
        };
        ApiError(StatusCode::BAD_REQUEST, message, problem)
    }
}

/// Reply to a staged upload: its id and what importing it would produce.
#[derive(Serialize, TS)]
pub struct UploadCreated {
    pub upload_id: String,
    pub filename: String,
    pub size_bytes: u64,
    pub preview: UploadPreview,
    /// The encoding the preview was read in, when it is not UTF-8. The import has to name it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub encoding: Option<String>,
}

/// Body of a preview or import request for a staged upload.
#[derive(Deserialize, TS)]
#[ts(optional_fields)]
pub struct ImportRequest {
    /// Table name (tables only); defaults to the file name.
    pub table: Option<String>,
    #[serde(default)]
    pub types: Vec<ColumnType>,
    /// Client-chosen id for `GET/DELETE /api/workbooks/{id}/jobs/{job}` while it runs.
    pub job: Option<String>,
    /// CSV: the one character between fields; worked out when absent.
    pub delimiter: Option<String>,
    /// CSV: whether the first row holds the column names; worked out when absent.
    pub header: Option<bool>,
    /// CSV: `utf-8`, `utf-16` or `latin-1`.
    pub encoding: Option<String>,
    /// CSV: the mark before the decimals, `.` or `,`; worked out when absent.
    pub decimal: Option<String>,
    /// Excel: the names of the sheets to bring in; all when absent.
    pub sheets: Option<Vec<String>>,
}

impl ImportRequest {
    fn options(&self) -> alephgrid_core::ImportOptions {
        alephgrid_core::ImportOptions { delimiter: self.delimiter.clone(), header: self.header, encoding: self.encoding.clone(), decimal: self.decimal.clone(), sheets: self.sheets.clone() }
    }
}

/// Progress of a running job.
#[derive(Serialize, TS)]
pub struct JobStatus {
    pub running: bool,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percentage: Option<f64>,
    pub rows_processed: u64,
    pub total_rows: u64,
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

/// HTTP status for a runtime failure.
fn runtime_status(kind: FailureKind) -> StatusCode {
    match kind {
        FailureKind::Incompatible => StatusCode::CONFLICT,
        FailureKind::Capacity | FailureKind::StartupFailed | FailureKind::Lost => StatusCode::SERVICE_UNAVAILABLE,
        FailureKind::Quota => StatusCode::TOO_MANY_REQUESTS,
        FailureKind::OwnedElsewhere => StatusCode::LOCKED,
        FailureKind::Cancelled => StatusCode::CONFLICT,
    }
}

/// `POST /api/workbooks/{id}/runtime`. Unknown fields are refused: a request names a
/// profile, never resource amounts (7.13).
#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRequest {
    pub action: RuntimeAction,
    /// Repeating an operation id that already moved this workbook's allocation returns the
    /// current status and does nothing.
    #[serde(default)]
    #[ts(optional, as = "Option<String>")]
    pub operation_id: Option<String>,
    /// `start`, `restart`: `false` replies once the start is under way (or over) instead of
    /// when it is ready; follow it with `GET`.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub wait: Option<bool>,
    /// `restart`: run with this profile from now on (7.15).
    #[serde(default)]
    #[ts(optional, as = "Option<String>")]
    pub profile: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeAction {
    Start,
    Stop,
    /// Cancel a start that has not reached `ready` (or is waiting in line).
    Cancel,
    /// Controlled restart, with `profile` to change size (7.15).
    Restart,
}

/// A compute profile as one caller may use it for one workbook (`GET …/profiles`).
#[derive(Debug, Clone, Serialize, TS)]
pub struct ProfileChoice {
    pub profile: crate::runtime::ComputeProfile,
    /// Granted to the workbook's space (`standard` always is).
    pub granted: bool,
    /// The caller may switch the workbook to it.
    pub allowed: bool,
    /// Why not, if not.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

pub fn router(state: Shared, web_dir: Option<PathBuf>) -> Router {
    let api = Router::new()
        .route("/api/me", get(crate::auth::routes::me))
        .route("/api/me/password", post(crate::auth::routes::change_password))
        .route("/api/me/sessions", get(crate::auth::routes::my_sessions).delete(crate::auth::routes::end_other_sessions))
        .route("/api/me/sessions/{id}", axum::routing::delete(crate::auth::routes::end_session))
        .route("/api/users/{id}/sessions", axum::routing::delete(crate::auth::routes::end_user_sessions))
        .route("/api/auth/reauth", post(crate::auth::routes::reauth))
        .route("/api/workbooks", get(list_workbooks).post(create_workbook))
        .route("/api/workbooks/{id}", get(get_workbook).patch(update_workbook).delete(delete_workbook))
        .route("/api/workbooks/{id}/versions", get(crate::kept::versions).post(crate::kept::save_version))
        .route("/api/workbooks/{id}/versions/{version}", axum::routing::delete(crate::kept::delete_version))
        .route("/api/workbooks/{id}/versions/{version}/restore", post(crate::kept::restore_version))
        .route("/api/workbooks/{id}/template", post(crate::kept::save_template))
        .route("/api/templates", get(crate::kept::templates))
        .route("/api/templates/{template}", axum::routing::delete(crate::kept::delete_template).post(crate::kept::use_template))
        .route("/api/workbooks/{id}/links", get(crate::auth::sharelinks::list).post(crate::auth::sharelinks::create))
        .route("/api/workbooks/{id}/links/{link}", axum::routing::delete(crate::auth::sharelinks::stop))
        .route("/api/workbooks/{id}/duplicate", post(duplicate_workbook))
        .route("/api/workbooks/{id}/thumbnail", get(workbook_thumbnail))
        .route("/api/workbooks/{id}/export.xlsx", get(export_xlsx))
        .route("/api/workbooks/{id}/export.ods", get(export_ods))
        .route("/api/trash", get(list_trash).delete(empty_trash))
        .route("/api/trash/{id}", axum::routing::delete(purge_workbook))
        .route("/api/trash/{id}/restore", post(restore_workbook))
        .route("/api/spaces", get(crate::auth::routes::list_spaces).post(crate::auth::routes::create_space))
        .route("/api/spaces/{id}", patch(crate::auth::routes::rename_space).delete(crate::auth::routes::delete_space))
        .route("/api/spaces/{id}/members", get(crate::auth::routes::space_members).put(crate::auth::routes::set_space_member))
        .route("/api/spaces/{id}/members/{kind}/{principal}", axum::routing::delete(crate::auth::routes::remove_space_member))
        .route("/api/spaces/{id}/tokens", get(crate::auth::routes::list_tokens).post(crate::auth::routes::create_token))
        .route("/api/spaces/{id}/tokens/{token}", axum::routing::delete(crate::auth::routes::revoke_token))
        .route("/api/spaces/{id}/lake", get(crate::governance::lake::routes::list).post(crate::governance::lake::routes::create))
        .route("/api/spaces/{id}/policy", get(crate::governance::policy::routes::get).put(crate::governance::policy::routes::put))
        .route("/api/spaces/{id}/trust", get(crate::governance::trust::routes::get).put(crate::governance::trust::routes::put))
        .route("/api/spaces/{id}/hooks", get(crate::integrations::hooks::list).post(crate::integrations::hooks::create))
        .route("/api/spaces/{id}/hooks/{hook}", axum::routing::put(crate::integrations::hooks::update).delete(crate::integrations::hooks::revoke))
        .route("/api/spaces/{id}/issuers", get(crate::integrations::issuers::list).post(crate::integrations::issuers::create))
        .route("/api/spaces/{id}/issuers/{issuer}", axum::routing::delete(crate::integrations::issuers::revoke))
        .route("/api/spaces/{id}/issuers/{issuer}/mappings", post(crate::integrations::issuers::add_mapping))
        .route("/api/spaces/{id}/issuers/{issuer}/mappings/{mapping}", axum::routing::delete(crate::integrations::issuers::remove_mapping))
        .route("/api/spaces/{id}/approvals", get(crate::integrations::approvals::get).put(crate::integrations::approvals::put))
        .route("/api/mentions", get(crate::integrations::mentions::list))
        .route("/api/mentions/seen", post(crate::integrations::mentions::seen))
        .route("/api/approval-requests", get(crate::integrations::approvals::mine))
        .route("/api/approval-requests/{id}", get(crate::integrations::approvals::one))
        .route("/api/approval-requests/{id}/decline", post(crate::integrations::approvals::decline))
        .route("/api/spaces/{id}/approvers", get(crate::governance::trust::routes::approvers))
        .route("/api/spaces/{id}/people/{user}/exposure", get(crate::governance::exposure::routes::person_get).put(crate::governance::exposure::routes::person_put))
        .route("/api/spaces/{id}/lake/test", post(crate::governance::lake::routes::test_settings))
        .route("/api/spaces/{id}/lake/{conn}", axum::routing::delete(crate::governance::lake::routes::revoke))
        .route("/api/spaces/{id}/lake/{conn}/test", post(crate::governance::lake::routes::test))
        .route("/api/spaces/{id}/lake/{conn}/labels", get(crate::governance::lakelabels::routes::get).put(crate::governance::lakelabels::routes::put))
        .route("/api/spaces/{id}/lake/{conn}/write-credential", axum::routing::put(crate::governance::lake::routes::set_write_credential))
        .route("/api/spaces/{id}/lake/{conn}/oauth/start", post(crate::governance::connectors::routes::oauth_start))
        .route("/api/lake/oauth/callback", get(crate::governance::connectors::routes::oauth_callback))
        .route("/api/workbooks/{id}/sources", get(crate::governance::sources::routes::list).post(crate::governance::sources::routes::link))
        .route("/api/workbooks/{id}/sources/connections", get(crate::governance::sources::routes::connections))
        .route("/api/workbooks/{id}/sources/browse", get(crate::governance::sources::routes::browse))
        .route("/api/workbooks/{id}/sources/preview", post(crate::governance::sources::routes::preview))
        .route("/api/workbooks/{id}/sources/{link}", axum::routing::delete(crate::governance::sources::routes::unlink))
        .route("/api/workbooks/{id}/sources/{link}/refresh", post(crate::governance::sources::routes::refresh))
        .route("/api/workbooks/{id}/sources/{link}/writeback", axum::routing::put(crate::governance::sources::routes::writeback).get(crate::governance::sources::routes::writeback_check))
        .route("/api/workbooks/{id}/sources/{link}/marker", post(crate::governance::sources::routes::marker))
        .route("/api/workbooks/{id}/sources/{link}/send", post(crate::governance::sources::routes::send))
        .route("/api/workbooks/{id}/sources/{link}/cancel", post(crate::governance::sources::routes::cancel))
        .route("/api/workbooks/{id}/sources/{link}/schedule", axum::routing::put(crate::governance::sources::routes::schedule))
        .route("/api/workbooks/{id}/sources/{link}/drift", axum::routing::delete(crate::governance::sources::routes::dismiss_drift))
        .route("/api/orgs", get(crate::auth::routes::list_orgs).post(crate::auth::routes::create_org))
        .route("/api/orgs/{id}", patch(crate::auth::routes::rename_org))
        .route("/api/orgs/{id}/members", get(crate::auth::routes::org_members))
        .route("/api/orgs/{id}/members/{user}", patch(crate::auth::routes::set_org_role).delete(crate::auth::routes::remove_org_member))
        .route("/api/orgs/{id}/invites", get(crate::auth::routes::list_invites).post(crate::auth::routes::create_invite))
        .route("/api/orgs/{id}/invites/{invite}", axum::routing::delete(crate::auth::routes::revoke_invite))
        .route("/api/orgs/{id}/audit", get(crate::auth::routes::org_audit))
        .route("/api/orgs/{id}/usage", get(crate::auth::routes::org_usage))
        .route("/api/spaces/{id}/quota", axum::routing::put(crate::auth::routes::set_space_quota))
        .route("/api/spaces/{id}/profiles", axum::routing::put(crate::auth::routes::set_space_profiles))
        .route("/api/workbooks/{id}/profiles", get(workbook_profiles))
        .route("/api/admin/usage", get(crate::auth::routes::instance_usage))
        .route("/api/spaces/{id}/library", get(crate::library::list).post(crate::library::publish_entry))
        .route("/api/spaces/{id}/library/{entry}", get(crate::library::entry).patch(crate::library::change_entry))
        .route("/api/workbooks/{id}/library", post(crate::library::use_entry))
        .route("/api/workbooks/{id}/shareable", get(shareable))
        .route("/api/users/{id}", patch(crate::auth::routes::update_user))
        .route(
            "/api/workbooks/{id}/import",
            post(import_file).layer(DefaultBodyLimit::disable()).layer(middleware::map_response(close_if_refused)),
        )
        .route("/api/workbooks/{id}/export", get(export))
        .route("/api/workbooks/{id}/downloads/{download}", get(download))
        .route(
            "/api/workbooks/{id}/uploads",
            post(stage_upload).layer(DefaultBodyLimit::disable()).layer(middleware::map_response(close_if_refused)),
        )
        .route("/api/workbooks/{id}/uploads/{upload}", axum::routing::delete(cancel_upload))
        .route("/api/workbooks/{id}/uploads/{upload}/preview", post(preview_upload))
        .route("/api/workbooks/{id}/uploads/{upload}/import", post(import_upload))
        .route("/api/workbooks/{id}/jobs/{job}", get(job_status).delete(cancel_job))
        .route("/api/workbooks/{id}/runtime", get(runtime_status_handler).post(runtime_action))
        .route("/api/admin/resources", get(resources))
        .route("/api/admin/sessions", get(sessions))
        .route("/api/admin/backups", post(create_backup).get(list_backups))
        .route("/api/admin/backups/status", get(backup_status))
        .route("/api/admin/backups/{name}", axum::routing::delete(delete_backup))
        .route("/api/admin/backups/{name}/verify", get(verify_backup))
        .route("/api/admin/controls", get(crate::controls_report::instance))
        .route("/api/orgs/{id}/controls", get(crate::controls_report::org))
        .route("/api/workbooks/{id}/evidence", get(crate::governance::evidence::workbook_pack))
        .route("/api/spaces/{id}/evidence", get(crate::governance::evidence::space_pack))
        .route("/api/spaces/{id}/assurance", get(crate::governance::assurance::space_report))
        .route("/api/admin/audit", get(crate::auth::routes::instance_audit))
        .route("/api/admin/diagnostics", get(crate::diagnostics::endpoint))
        .route("/api/agents", get(crate::mcp::list).post(crate::mcp::create))
        .route("/api/assistant", get(crate::governance::assistant::routes::get))
        .route("/api/assistant/model", axum::routing::put(crate::governance::assistant::routes::put_model))
        .route("/api/assistant/keys/{provider}", axum::routing::put(crate::governance::assistant::routes::put_key).delete(crate::governance::assistant::routes::delete_key))
        .route("/api/agents/key-clients", post(crate::auth::keyclient::create))
        .route("/api/agents/{id}", axum::routing::delete(crate::mcp::revoke).patch(crate::mcp::update))
        .route("/api/agents/{id}/activity", get(crate::mcp::activity))
        .route("/api/agents/{id}/usage", get(crate::mcp::usage))
        .route("/api/agents/{id}/exposure", get(crate::governance::exposure::routes::get).put(crate::governance::exposure::routes::put))
        .route("/api/agents/{id}/trust", get(crate::mcp::trust))
        .route("/api/agents/{id}/proposals", get(crate::mcp::proposals))
        .route("/api/agents/{id}/proposals/{proposal}", post(crate::mcp::decide))
        .route("/api/changesets", get(crate::governance::changesets::routes::inbox))
        .route("/api/tour/sample", post(crate::tour::sample))
        .route("/api/changesets/approve", post(crate::governance::changesets::routes::approve_batch))
        .route("/api/runs/revert/plan", post(crate::governance::changesets::routes::run_plan))
        .route("/api/runs/revert", post(crate::governance::changesets::routes::revert_run))
        .route("/api/publish/{id}", post(crate::governance::publish::routes::decide))
        .route("/api/oauth/requests/{id}", get(crate::auth::oauth::request_info))
        .route("/api/oauth/consent", post(crate::auth::oauth::consent))
        .route("/api/passkeys", get(crate::auth::passkeys::list))
        .route("/api/passkeys/{id}", axum::routing::delete(crate::auth::passkeys::remove))
        .route("/api/passkeys/register/start", post(crate::auth::passkeys::register_start))
        .route("/api/passkeys/register/finish", post(crate::auth::passkeys::register_finish))
        .route("/api/passkeys/decision-challenge", post(crate::auth::passkeys::decision_challenge))
        .route("/api/passkeys/batch-challenge", post(crate::auth::passkeys::batch_challenge))
        .route("/api/admin/receipts", get(admin_receipts))
        .route("/api/receipt-feeds", get(crate::integrations::feed::list).post(crate::integrations::feed::create))
        .route("/api/receipt-feeds/{id}", axum::routing::delete(crate::integrations::feed::revoke))
        .route("/api/admin/receipts/{seq}/proof", get(crate::governance::tlog::routes::admin_receipt))
        .route("/api/admin/log", get(crate::governance::tlog::routes::status))
        .route("/api/admin/log/verify", post(crate::governance::selfcheck::verify_now))
        .route("/api/admin/keys/rotate", post(rotate_key))
        .route("/api/admin/scim/token", post(crate::auth::scim::new_token))
        .route("/api/workbooks/{id}/changesets", get(crate::governance::changesets::routes::list))
        .route("/api/workbooks/{id}/checks", get(crate::governance::controls::list_checks).post(crate::governance::controls::add_check))
        .route("/api/workbooks/{id}/checks/run", post(crate::governance::controls::run_checks))
        .route("/api/workbooks/{id}/checks/{check}", axum::routing::put(crate::governance::controls::update_check).delete(crate::governance::controls::delete_check))
        .route("/api/workbooks/{id}/locks", get(crate::governance::controls::list_locks).post(crate::governance::controls::add_lock))
        .route("/api/workbooks/{id}/locks/{lock}", axum::routing::delete(crate::governance::controls::remove_lock))
        .route("/api/workbooks/{id}/locks/{lock}/verify", get(crate::governance::controls::verify_lock))
        .route("/api/workbooks/{id}/figures", get(crate::governance::figures::list).post(crate::governance::figures::add))
        .route("/api/workbooks/{id}/figures/ai-off", get(crate::governance::figures::ai_off))
        .route("/api/workbooks/{id}/figures/{figure}", axum::routing::put(crate::governance::figures::update).delete(crate::governance::figures::remove))
        .route("/api/workbooks/{id}/figures/{figure}/explain", get(crate::governance::figures::explain))
        .route("/api/workbooks/{id}/descriptions", get(crate::governance::changesets::descriptions::get).put(crate::governance::changesets::descriptions::put))
        .route("/api/workbooks/{id}/descriptions/dbt", post(crate::governance::changesets::descriptions::dbt))
        .route("/api/workbooks/{id}/labels", get(crate::governance::labels::get).put(crate::governance::labels::put))
        .route("/api/workbooks/{id}/sheet-labels", get(crate::governance::labels::sheet_get).put(crate::governance::labels::sheet_put))
        .route("/api/workbooks/{id}/regions", get(crate::governance::changesets::regions::list).post(crate::governance::changesets::regions::add))
        .route("/api/workbooks/{id}/regions/{region}", patch(crate::governance::changesets::regions::update).delete(crate::governance::changesets::regions::remove))
        .route("/api/workbooks/{id}/regions/{region}/rows", get(crate::governance::changesets::regions::rows))
        .route("/api/workbooks/{id}/regions/{region}/refresh", post(crate::governance::changesets::regions::refresh))
        .route("/api/workbooks/{id}/changesets/{changeset}", get(crate::governance::changesets::routes::get))
        .route("/api/workbooks/{id}/changesets/{changeset}/decide", post(crate::governance::changesets::routes::decide))
        .route("/api/workbooks/{id}/changesets/{changeset}/revert", post(crate::governance::changesets::routes::revert))
        .route("/api/workbooks/{id}/changesets/{changeset}/revert-plan", get(crate::governance::changesets::routes::revert_plan))
        .route("/api/workbooks/{id}/changesets/{changeset}/receipt", get(crate::governance::tlog::routes::changeset_receipt))
        .route("/api/workbooks/{id}/changesets/{changeset}/sample", post(crate::governance::sampling::routes::draw).put(crate::governance::sampling::routes::marks))
        .route("/api/workbooks/{id}/changesets/{changeset}/reads", get(crate::governance::readproof::route))
        .route("/api/workbooks/{id}/changesets/{changeset}/sample/expand", post(crate::governance::sampling::routes::expand))
        .route("/ws/{id}", get(websocket));
    // Single sign-on saved by an instance admin (EA.14.2), per server or per realm.
    let api = api.route("/api/admin/sso", get(crate::auth::oidc::admin::get).put(crate::auth::oidc::admin::put).delete(crate::auth::oidc::admin::delete));
    // Realms beyond `default` (EA.8, paid module): created by this realm's instance admins.
    #[cfg(feature = "realms")]
    let api = api
        .route("/api/admin/realms", get(crate::realms::list).post(crate::realms::create))
        .route("/api/admin/realms/{slug}/state", post(crate::realms::set_state))
        .route("/api/admin/realms/move-org", post(crate::realms::move_org));
    let api = api.route_layer(middleware::from_fn_with_state(state.clone(), authenticate));

    // Reachable without signing in.
    let public = Router::new()
        .route("/api/config", get(config))
        .route("/api/openapi.json", get(crate::openapi::endpoint))
        .route("/healthz", get(crate::health::healthz))
        .route("/readyz", get(crate::health::readyz))
        // Instance admins or the metrics token; checked by the handler (9.13).
        .route("/metrics", get(crate::metrics::endpoint))
        .route("/api/auth/setup", post(crate::auth::routes::setup))
        .route("/api/workbooks/{id}/links/open", post(crate::auth::sharelinks::open))
        .route("/api/auth/login", post(crate::auth::routes::login))
        .route("/api/auth/local/redeem", post(crate::auth::routes::redeem_local))
        .route("/.well-known/alephgrid/receipts.pub", get(receipts_pub))
        // Backup and recovery tools pull receipts with their feed token.
        .route("/feeds/receipts", get(crate::integrations::feed::pull))
        .route("/.well-known/alephgrid/log.pub", get(crate::governance::tlog::routes::log_pub))
        .route("/.well-known/alephgrid/evidence.pub", get(evidence_pub))
        .route("/.well-known/alephgrid/signing-keys.json", get(signing_keys))
        // The receipt log (C2SP checkpoint and tiles); hashes and signatures only.
        .route("/log/checkpoint", get(crate::governance::tlog::routes::checkpoint))
        // The public receipt page and its data: no sign-in (governance/verify.rs).
        .route("/api/verify/{hash}", get(crate::governance::verify::route))
        .route("/verify/r/{hash}", get({
            let dir = web_dir.clone();
            move || web_page(dir.clone(), "verify.html")
        }))
        .route("/log/tile/{*path}", get(crate::governance::tlog::routes::tile))
        .route("/log/proof/inclusion", get(crate::governance::tlog::routes::inclusion))
        .route("/log/proof/consistency", get(crate::governance::tlog::routes::consistency))
        // A polling witness posts its cosignature; only configured witness keys count.
        .route("/log/cosign", post(crate::governance::witness::cosign_route))
        .route("/.well-known/alephgrid/keys.json", get(ticket_keys))
        .route("/internal/cluster/epoch", post(crate::cluster::epoch))
        .route("/.well-known/jwks.json", get(jwks))
        .route("/.well-known/oauth-authorization-server", get(crate::auth::oauth::as_metadata))
        .route("/.well-known/oauth-protected-resource", get(crate::auth::oauth::resource_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(crate::auth::oauth::resource_metadata))
        .route("/oauth/authorize", get(crate::auth::oauth::authorize))
        .route("/oauth/token", post(crate::auth::oauth::token))
        .route("/oauth/revoke", post(crate::auth::oauth::revoke))
        .route("/oauth/bc-authorize", post(crate::integrations::approvals::bc_authorize))
        .route("/api/auth/logout", post(crate::auth::routes::logout))
        .route("/api/auth/oidc/start", get(crate::auth::routes::oidc_start))
        .route("/api/auth/oidc/callback", get(crate::auth::routes::oidc_callback))
        .route("/api/invites/lookup", post(crate::auth::routes::lookup_invite))
        .route("/api/invites/accept", post(crate::auth::routes::accept_invite))
        // SCIM 2.0 provisioning: the identity provider's SCIM token, checked by each handler.
        .route("/scim/v2/ServiceProviderConfig", get(crate::auth::scim::service_provider_config))
        .route("/scim/v2/ResourceTypes", get(crate::auth::scim::resource_types))
        .route("/scim/v2/Schemas", get(crate::auth::scim::schemas))
        .route("/scim/v2/Users", get(crate::auth::scim::list_users).post(crate::auth::scim::create_user))
        .route("/scim/v2/Users/{id}", get(crate::auth::scim::get_user).put(crate::auth::scim::replace_user).patch(crate::auth::scim::patch_user).delete(crate::auth::scim::delete_user))
        .route("/scim/v2/Groups", get(crate::auth::scim::list_groups).post(crate::auth::scim::create_group))
        .route("/scim/v2/Groups/{id}", get(crate::auth::scim::get_group).put(crate::auth::scim::replace_group).patch(crate::auth::scim::patch_group).delete(crate::auth::scim::delete_group))
        // L.04: agents authenticate with their own connection token, in every auth mode.
        .route("/mcp", post(crate::mcp::post).get(crate::mcp::get).delete(crate::mcp::delete))
        // Gateways ask before a tool runs; each hook checks its own credential (docs/INTEGRATIONS.md).
        .route("/hooks/{id}", post(crate::integrations::hooks::call))
        .route("/hooks/{id}/{phase}", post(crate::integrations::hooks::call_phase).get(crate::integrations::hooks::health))
        // `alephgrid wrap` asks with its wrap hook's token.
        .route("/wrap/v1/tools", post(crate::integrations::wrap::tools))
        .route("/wrap/v1/call", post(crate::integrations::wrap::call))
        .route("/wrap/v1/status", post(crate::integrations::wrap::status));
    // Each realm authenticates its own requests behind the dispatcher.
    #[cfg(feature = "realms")]
    let public = public
        .route("/realms/{slug}", axum::routing::any(crate::realms::dispatch))
        .route("/realms/{slug}/{*rest}", axum::routing::any(crate::realms::dispatch))
        .route("/.well-known/oauth-authorization-server/realms/{slug}", get(crate::realms::as_metadata))
        .route("/.well-known/oauth-protected-resource/realms/{slug}/mcp", get(crate::realms::resource_metadata));

    let app = public.merge(api);
    let app = match web_dir {
        Some(dir) => app.fallback_service(
            tower_http::services::ServeDir::new(&dir)
                .fallback(tower_http::services::ServeFile::new(dir.join("index.html"))),
        ),
        None => app.fallback(static_asset),
    };
    // Cluster mode: requests for a workbook another node holds go to that node (E11.1).
    app.layer(middleware::from_fn_with_state(state.clone(), crate::cluster::route))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .layer(middleware::from_fn(browser_headers))
        .with_state(state)
        .layer(tower_http::compression::CompressionLayer::new())
        .layer(tower_http::trace::TraceLayer::new_for_http().make_span_with(crate::health::request_span))
        .layer(middleware::from_fn(crate::health::request_id))
}

/// The browser boundary on every response (SEC.03): pages run only this server's own
/// scripts, connect only back to it, cannot be framed, and send no referrer.
async fn browser_headers(req: Request, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mut res = next.run(req).await;
    // WebSockets back to the page's own host; 'self' does not cover ws: in every browser.
    let sockets = if !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)) {
        format!(" ws://{host} wss://{host}")
    } else {
        String::new()
    };
    let csp = format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; \
         connect-src 'self'{sockets}; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    );
    let h = res.headers_mut();
    if let Ok(v) = axum::http::HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    h.insert(header::REFERRER_POLICY, axum::http::HeaderValue::from_static("no-referrer"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, axum::http::HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, axum::http::HeaderValue::from_static("DENY"));
    res
}

/// Host part of a `Host` header or URL authority, lower case, without the port.
fn host_name(authority: &str) -> String {
    let a = authority.trim().to_ascii_lowercase();
    if let Some(rest) = a.strip_prefix('[') {
        return format!("[{}]", rest.split(']').next().unwrap_or(""));
    }
    a.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map(|(h, _)| h.to_string()).unwrap_or(a)
}

/// Checks before anything else, for every request (7.06, 7.17):
///
/// * identity headers set by a proxy are refused: Alephgrid never trusts them;
/// * the `Host` must be one this server answers to (DNS rebinding);
/// * a request from a browser (`Origin`) that changes something or opens a WebSocket must
///   come from this server's own pages; with a session cookie, a change must say where it
///   comes from at all.
async fn guard(State(state): State<Shared>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    if let Some(h) = crate::auth::identity_header(headers) {
        return ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("this request carries the identity header {h}; Alephgrid does not accept identities asserted by proxies (configure OIDC instead)"),
        )
        .into_response();
    }
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if let Some(allowed) = &state.config.auth.allowed_hosts {
        let name = host_name(host);
        if !allowed.iter().any(|a| a == &name) {
            crate::auth::refused::host(host, allowed);
            return ApiError::new(StatusCode::MISDIRECTED_REQUEST, "this server does not answer to that host name. If it is your own server, its log says which names it answers to").into_response();
        }
    }
    // OAuth clients post to the token and revocation endpoints from their own origin, with no
    // cookies (EA.5.5).
    let oauth_client = matches!(req.uri().path(), "/oauth/token" | "/oauth/revoke") && crate::auth::session_secret(headers).is_none();
    if !oauth_client {
        if let Err(why) = crate::auth::csrf::check(headers, req.method(), state.config.auth.public_url.as_deref()) {
            if let crate::auth::csrf::Refused::OtherOrigin { origin, accepted } = &why {
                crate::auth::refused::origin(origin, accepted);
            }
            return ApiError::new(StatusCode::FORBIDDEN, why.message()).into_response();
        }
    }
    let res = next.run(req).await;
    if !(res.status().is_client_error() || res.status().is_server_error()) {
        return res;
    }
    // Error messages (DuckDB's included) can name files: never show where the data lives.
    let (mut parts, body) = res.into_parts();
    let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap_or_default();
    let text = crate::ws::redact(&String::from_utf8_lossy(&bytes), &state.config.data_dir);
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(text))
}

/// Who is asking: the principal goes into the request's extensions for the handler.
async fn authenticate(State(state): State<Shared>, mut req: Request, next: Next) -> Response {
    let s = state.clone();
    let headers = req.headers().clone();
    let shared = crate::auth::sharelinks::target(req.method(), req.uri().path());
    match tokio::task::spawn_blocking(move || {
        let own = s.auth.authenticate(&headers);
        match shared {
            Some(workbook) => s.through_link(&headers, &workbook, own),
            None => own,
        }
    }).await {
        Ok(Ok(p)) => {
            req.extensions_mut().insert(p);
            next.run(req).await
        }
        Ok(Err(e)) => ApiError::from(e).into_response(),
        Err(e) => stopped(&e).into_response(),
    }
}

async fn config(State(state): State<Shared>) -> Json<serde_json::Value> {
    let auth = &state.auth;
    // Allowed ADBC drivers, by name and protocol; where their libraries are stays here.
    let adbc: Vec<_> = crate::governance::adbc::drivers().into_iter().map(|d| json!({ "name": d.name, "protocol": d.protocol })).collect();
    let mut features = state.config.features.clone();
    features.extend((!adbc.is_empty()).then(|| "adbc".to_string()));
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "auth": auth.mode(),
        "setup_required": auth.needs_setup(),
        "sso": auth.oidc().map(|o| json!({ "label": o.config.label })),
        "allow_sql": state.config.allow_sql,
        // The built-in assistant may be used on this server.
        "assistant": state.config.assistant,
        // Whether Python functions can run here at all, and if not, why. A space can still
        // turn them off (`python`), which `function_usage` tells for its workbooks.
        "python": python_config(&state),
        // Groups of screens the web client shows (features.ts). Hiding is not a security
        // control: every request is authorized as before.
        "features": features,
        "adbc_drivers": adbc,
        "sheet_copy_rows": state.config.sheet_copy_rows,
        "max_message_bytes": state.config.max_message_bytes,
        "max_upload_bytes": state.config.max_upload_bytes,
        "max_edit_cells": alephgrid_core::limits::MAX_EDIT_CELLS,
        "profiles": state.controller.policy.profiles,
        // Whether this server can host more than one realm (the paid `realms` module).
        "realms": cfg!(feature = "realms"),
    }))
}

/// The Python part of `/api/config`. Anyone may read the config, so it says that the runtime
/// did not start, never why in detail (that names folders); the server's log does.
fn python_config(state: &Shared) -> serde_json::Value {
    match &state.controller.function_runtime {
        Some(rt) => json!({ "available": true, "version": rt.identity().version }),
        None if state.python_problem.is_some() => json!({ "available": false, "reason": "failed" }),
        None => json!({ "available": false, "reason": "not_set_up" }),
    }
}

/// [`allowed`], on the few routes that the holder of a link to the workbook may use too.
async fn entered(state: &Shared, p: &Principal, id: &str, cap: Cap) -> ApiResult<(crate::auth::Space, crate::auth::SpaceRole)> {
    let (s, p, id) = (state.clone(), p.clone(), id.to_string());
    blocking(move || s.enter(&p, &id, cap)).await
}

/// The workbook's space, if `p` may do `cap` with it (off the async threads).
async fn allowed(state: &Shared, p: &Principal, id: &str, cap: Cap) -> ApiResult<(crate::auth::Space, crate::auth::SpaceRole)> {
    let (s, p, id) = (state.clone(), p.clone(), id.to_string());
    blocking(move || s.require_workbook(&p, &id, cap)).await
}

/// Workbooks in spaces the principal can see, each with its role there.
async fn list_workbooks(State(state): State<Shared>, Extension(p): Extension<Principal>, headers: HeaderMap) -> ApiResult<impl IntoResponse> {
    // Cluster mode: the other nodes' workbooks too (each node checks the principal itself).
    let others = crate::cluster::peer_workbooks(&state, &headers).await;
    let list = blocking(move || {
        let spaces: HashMap<String, crate::auth::SpaceRole> = state.auth.visible_spaces(&p)?.into_iter().map(|(s, r)| (s.id, r)).collect();
        Ok(state
            .list()?
            .into_iter()
            .filter_map(|mut w| {
                w.role = Some(*spaces.get(&w.meta.space)?);
                Some(w)
            })
            .collect::<Vec<_>>())
    })
    .await?;
    if others.is_empty() {
        return Ok(Json(serde_json::to_value(list).map_err(anyhow::Error::from)?));
    }
    let mut all: Vec<serde_json::Value> = serde_json::from_value(serde_json::to_value(list).map_err(anyhow::Error::from)?).map_err(anyhow::Error::from)?;
    let mut seen: std::collections::HashSet<String> = all.iter().filter_map(|w| w["meta"]["id"].as_str().map(str::to_string)).collect();
    for w in others {
        if w["meta"]["id"].as_str().is_some_and(|id| seen.insert(id.to_string())) {
            all.push(w);
        }
    }
    all.sort_by_key(|w| std::cmp::Reverse(w["meta"]["opened_at"].as_u64().unwrap_or(0).max(w["meta"]["created_at"].as_u64().unwrap_or(0))));
    Ok(Json(serde_json::Value::Array(all)))
}

#[derive(Deserialize)]
struct CreateBody {
    name: String,
    /// Space to create it in; by default the first space where the principal may.
    #[serde(default)]
    space: Option<String>,
}

/// The space a new workbook goes to: the one named, or the default one, or any the person may
/// add workbooks to.
pub(crate) fn space_for_new(state: &Shared, p: &Principal, named: Option<String>) -> anyhow::Result<crate::auth::Space> {
    Ok(match named.filter(|s| !s.is_empty()) {
        Some(s) => state.auth.require_space(p, &s, Cap::CreateWorkbook)?.0,
        None => {
            let default = state.auth.store.setting("default_space")?;
            let mut spaces = state.auth.visible_spaces(p)?.into_iter().filter(|(_, r)| r.allows(Cap::CreateWorkbook)).map(|(s, _)| s).collect::<Vec<_>>();
            spaces.sort_by_key(|s| Some(&s.id) != default.as_ref());
            spaces.into_iter().next().ok_or_else(|| crate::auth::forbidden("create workbooks: you are not an editor of any space"))?
        }
    })
}

async fn create_workbook(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(body): Json<CreateBody>) -> ApiResult<impl IntoResponse> {
    let name = if body.name.trim().is_empty() { "Untitled workbook".to_string() } else { body.name };
    let meta = blocking(move || {
        let space = space_for_new(&state, &p, body.space)?;
        let h = state.create(&name, &space.id)?;
        let meta = h.meta.lock().unwrap().clone();
        state.auth.audit_workbook(&p, "workbook_created", &space, &meta.id, json!({ "name": meta.name }));
        Ok(meta)
    })
    .await?;
    Ok(Json(meta))
}

async fn duplicate_workbook(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::View).await?;
    let s = state.clone();
    let (pp, sid) = (p.clone(), space.id.clone());
    blocking(move || s.auth.require_space(&pp, &sid, Cap::CreateWorkbook)).await?;
    let meta = blocking(move || {
        state.expect_as_protected(&id)?;
        let meta = state.duplicate(&id)?;
        state.auth.audit_workbook(&p, "workbook_duplicated", &space, &meta.id, json!({ "from": id }));
        Ok(meta)
    })
    .await?;
    Ok(Json(meta))
}

async fn get_workbook(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let (_, role) = entered(&state, &p, &id, Cap::View).await?;
    // The page does not ask again when this fails, so it may wait long. It keeps no thread
    // meanwhile, and so is never refused because too many wait.
    let read = crate::state::ReadFor::person(&state);
    let read = read.within(state.config.request_timeout.max(crate::state::PATIENT));
    let h = blocking(move || state.get(&id)).await?;
    let meta = h.meta.lock().unwrap().clone();
    let list = Work::Read(Box::new(|r: &alephgrid_core::Reader| Ok((r.list_tables()?, r.sheets().list()))));
    let (tables, sheets) = h.run(read.job(), None, None, list).await?;
    Ok(Json(json!({ "workbook": meta, "role": role, "tables": tables, "sheets": sheets })))
}

/// The first cells of the first sheet, for the home screen; `null` when there is none to show.
/// Asking never opens a workbook (`preview.rs`).
async fn workbook_thumbnail(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    allowed(&state, &p, &id, Cap::View).await?;
    // Saved copies are not on the home screen, and may show less than their preview has.
    if state.kept(&id).is_some() {
        return Ok(Json(None));
    }
    Ok(Json(crate::preview::of(&state, &id).await))
}

async fn runtime_status_handler(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    if !crate::state::valid_id(&id) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid workbook id"));
    }
    allowed(&state, &p, &id, Cap::View).await?;
    Ok(Json(blocking(move || Ok(redacted(state.controller.status(&id)?, &state.config.data_dir))).await?))
}

/// A status with the data directory taken out of its failure message, as HTTP errors are.
fn redacted(mut s: crate::runtime::controller::RuntimeStatus, data_dir: &std::path::Path) -> crate::runtime::controller::RuntimeStatus {
    if let Some(f) = s.allocation.as_mut().and_then(|a| a.failure.as_mut()) {
        f.message = crate::ws::redact(&f.message, data_dir);
    }
    s
}

/// Why `p` (with `role` in `space`) may not run a workbook with `profile`, if not.
fn profile_refusal(state: &Shared, p: &Principal, space: &crate::auth::Space, role: crate::auth::SpaceRole, profile: &crate::runtime::ComputeProfile) -> anyhow::Result<Option<anyhow::Error>> {
    if profile.id != crate::runtime::STANDARD && !state.auth.store.space_profiles(&space.id)?.contains(&profile.id) {
        return Ok(Some(crate::auth::refused(format!("the {} profile is not granted to this space; an organization admin can grant it", profile.id))));
    }
    if !space.allows(role, Cap::ChooseCompute) {
        return Ok(Some(crate::auth::forbidden(Cap::ChooseCompute.describe())));
    }
    if profile.dedicated && state.auth.org_role(p, &space.org_id)? != Some(crate::auth::OrgRole::Admin) {
        return Ok(Some(crate::auth::forbidden("request dedicated compute; ask an organization admin")));
    }
    Ok(None)
}

/// The profiles of this server, as the caller may use them for this workbook.
async fn workbook_profiles(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let (space, role) = allowed(&state, &p, &id, Cap::View).await?;
    let choices = blocking(move || {
        let granted = state.auth.store.space_profiles(&space.id)?;
        state
            .controller
            .policy
            .profiles
            .iter()
            .map(|profile| {
                let refusal = profile_refusal(&state, &p, &space, role, profile)?;
                Ok(ProfileChoice {
                    granted: profile.id == crate::runtime::STANDARD || granted.contains(&profile.id),
                    allowed: refusal.is_none(),
                    reason: refusal.map(|e| e.to_string()),
                    profile: profile.clone(),
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()
    })
    .await?;
    Ok(Json(choices))
}

/// Start, stop, cancel or restart a workbook's allocation. The workbook's data is unaffected.
async fn runtime_action(
    State(state): State<Shared>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult<impl IntoResponse> {
    if !crate::state::valid_id(&id) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid workbook id"));
    }
    let req: RuntimeRequest = serde_json::from_slice(&body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid request: {e}")))?;
    // Opening is part of viewing; stopping, cancelling or restarting affects everyone using it.
    let cap = if req.action == RuntimeAction::Start { Cap::View } else { Cap::Edit };
    let (space, role) = allowed(&state, &p, &id, cap).await?;
    if req.profile.is_some() && req.action != RuntimeAction::Restart {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "a profile is chosen with the restart action"));
    }
    let status = blocking(move || {
        let c = &state.controller;
        if let Some(name) = &req.profile {
            let profile = c.policy.profile(name).ok_or_else(|| crate::auth::bad_request(format!("unknown compute profile {name:?}")))?;
            let current = state.admission(&id, None)?.profile.id;
            if profile.id != current {
                if let Some(refusal) = profile_refusal(&state, &p, &space, role, profile)? {
                    return Err(refusal);
                }
            }
        }
        let op = req.operation_id.filter(|o| !o.is_empty()).unwrap_or_else(|| crate::runtime::controller::operation_id("api"));
        if !c.seen(&id, &op) {
            let wait = req.wait.unwrap_or(true);
            match req.action {
                RuntimeAction::Start | RuntimeAction::Restart => {
                    let (s, wb, o, profile, restart) = (state.clone(), id.clone(), op.clone(), req.profile.clone(), req.action == RuntimeAction::Restart);
                    let run = move || -> anyhow::Result<()> {
                        if restart {
                            s.restart(&wb, &o, profile.as_deref())?;
                        } else {
                            s.get_with(&wb, &o)?;
                        }
                        Ok(())
                    };
                    if wait {
                        run()?;
                    } else {
                        // Reply once the start is visible (its record is live) or over.
                        let (tx, rx) = std::sync::mpsc::channel();
                        // The workbook's background tasks start on the server's runtime.
                        let runtime = tokio::runtime::Handle::try_current().ok();
                        std::thread::spawn(move || {
                            let _runtime = runtime.as_ref().map(|r| r.enter());
                            let _ = tx.send(run());
                        });
                        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
                        loop {
                            match rx.recv_timeout(std::time::Duration::from_millis(20)) {
                                Ok(r) => {
                                    r?;
                                    break;
                                }
                                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            }
                            let live = c.status(&id)?.allocation.is_some_and(|a| a.state.is_live() && a.state != crate::runtime::AllocationState::Draining);
                            if live || std::time::Instant::now() >= until {
                                break;
                            }
                        }
                    }
                }
                RuntimeAction::Stop => c.stop(&id, &op, crate::runtime::controller::StopReason::Requested)?,
                RuntimeAction::Cancel => {
                    c.cancel(&id);
                }
            }
        }
        Ok(redacted(c.status(&id)?, &state.config.data_dir))
    })
    .await?;
    Ok(Json(status))
}

/// Back up every workbook into `<backup dir>/backup-<time>/`, each from one snapshot while
/// work continues. The path is chosen by the server, never by the client. One at a time, not
/// too often, only with room for it, and only the newest few kept (SEC.11).
async fn create_backup(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<impl IntoResponse> {
    state.auth.require_instance_admin(&p)?;
    let out = blocking(move || {
        let made = crate::backup::run_online(&state, "manual", Some(&p))?;
        Ok(json!({ "path": made.path, "name": made.name, "manifest": made.manifest }))
    })
    .await?;
    Ok(Json(out))
}

/// Where online backups go: `--backup-dir`, or `<data-dir>/.backups`.
fn backups_root(state: &Shared) -> std::path::PathBuf {
    crate::backup::root(&state.config)
}

/// `GET /api/admin/backups/status`: the schedule and the last attempt.
async fn backup_status(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<crate::backup::BackupStatus>> {
    state.auth.require_instance_admin(&p)?;
    let status = state.backup_status.lock().unwrap().clone();
    Ok(Json(status))
}

/// `GET /api/admin/backups/{name}/verify`: check one backup against its manifest.
async fn verify_backup(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(name): Path<String>) -> ApiResult<Json<crate::backup::Verified>> {
    state.auth.require_instance_admin(&p)?;
    Ok(Json(
        blocking(move || {
            if !name.starts_with("backup-") || !crate::state::valid_id(&name) {
                bail!(crate::auth::not_found("backup not found"));
            }
            let dir = backups_root(&state).join(&name);
            if !dir.join("manifest.json").exists() {
                bail!(crate::auth::not_found("backup not found"));
            }
            let key = state.auth.ledger.as_ref().map(|l| l.evidence_public());
            crate::backup::verify_with(&dir, false, key.as_ref())
        })
        .await?,
    ))
}

/// The online backups in the backup directory, newest first.
async fn list_backups(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<impl IntoResponse> {
    state.auth.require_instance_admin(&p)?;
    Ok(Json(blocking(move || crate::backup::list(&backups_root(&state))).await?))
}

async fn delete_backup(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(name): Path<String>) -> ApiResult<impl IntoResponse> {
    state.auth.require_instance_admin(&p)?;
    blocking(move || {
        if !name.starts_with("backup-") || !crate::state::valid_id(&name) {
            bail!(crate::auth::not_found("backup not found"));
        }
        let dir = backups_root(&state).join(&name);
        if !dir.join("manifest.json").exists() {
            bail!(crate::auth::not_found("backup not found"));
        }
        std::fs::remove_dir_all(&dir)?;
        state.auth.audit(&p, "backup_deleted", None, None, None, json!({ "name": name }));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Open connections with their unsent bytes (to see slow clients).
async fn sessions(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<impl IntoResponse> {
    state.auth.require_instance_admin(&p)?;
    let list: Vec<serde_json::Value> = state
        .sessions
        .lock()
        .unwrap()
        .iter()
        .map(|(id, s)| json!({ "session": id, "workbook": s.workbook, "outbox_bytes": s.outbox.bytes(), "peak_outbox_bytes": s.outbox.peak() }))
        .collect();
    Ok(Json(list))
}

async fn resources(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<impl IntoResponse> {
    state.auth.require_instance_admin(&p)?;
    Ok(Json(blocking(move || {
        let mut usage = state.controller.usage();
        usage.workbook_size_limit = state.config.max_workbook_bytes;
        Ok(usage)
    })
    .await?))
}

/// Rename, star or move a workbook. Moving needs an owner of the space it leaves, and `create`
/// where it goes: locks and other owner-only settings answer to the space the workbook is in, so
/// an editor who could take it to a space of their own could take them off there.
async fn update_workbook(
    State(state): State<Shared>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<WorkbookPatch>,
) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::CreateWorkbook).await?;
    let meta = blocking(move || {
        let to = match body.space.as_deref().filter(|s| *s != space.id) {
            Some(to) => {
                let (_, role) = state.require_workbook(&p, &id, Cap::DeleteWorkbook)?;
                if !role.allows(Cap::ManageSpace) {
                    return Err(crate::auth::forbidden("move workbooks out of this space: only its owners can"));
                }
                let (dest, _) = state.auth.require_space(&p, to, Cap::CreateWorkbook)?;
                if dest.org_id != space.org_id {
                    return Err(crate::auth::bad_request("a workbook can move only between spaces of one organization"));
                }
                Some(dest)
            }
            None => None,
        };
        let meta = state.update(&id, body)?;
        if let Some(dest) = to {
            state.auth.audit(&p, "workbook_moved", Some(&space.org_id), Some(&dest.id), Some(&id), json!({ "from": space.id }));
        }
        Ok(meta)
    })
    .await?;
    Ok(Json(meta))
}

async fn delete_workbook(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::DeleteWorkbook).await?;
    blocking(move || {
        state.delete(&id)?;
        state.auth.audit_workbook(&p, "workbook_deleted", &space, &id, json!({}));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What a workbook could publish to its space's library: its saved queries, views and
/// functions (readers of the workbook may see them).
async fn shareable(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    allowed(&state, &p, &id, Cap::View).await?;
    let h = open(&state, &id).await?;
    let out = h
        .run(
            http_job(Class::Interactive, &state),
            None,
            None,
            Work::Read(Box::new(|r: &alephgrid_core::Reader| {
                Ok(json!({ "queries": r.saved_queries()?, "views": r.saved_views(None)?, "functions": r.functions()? }))
            })),
        )
        .await?;
    Ok(Json(out))
}

/// Trashed workbooks of the spaces where the principal may restore them.
async fn list_trash(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        blocking(move || {
            let spaces: HashMap<String, crate::auth::SpaceRole> = state.auth.visible_spaces(&p)?.into_iter().map(|(s, r)| (s.id, r)).collect();
            Ok(state.trash()?.into_iter().filter(|w| spaces.get(&w.meta.space).is_some_and(|r| r.allows(Cap::DeleteWorkbook))).collect::<Vec<_>>())
        })
        .await?,
    ))
}

async fn restore_workbook(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::DeleteWorkbook).await?;
    Ok(Json(
        blocking(move || {
            let meta = state.restore(&id)?;
            state.auth.audit_workbook(&p, "workbook_restored", &space, &id, json!({}));
            Ok(meta)
        })
        .await?,
    ))
}

async fn purge_workbook(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::Purge).await?;
    blocking(move || {
        state.purge(Some(&id))?;
        state.auth.audit_workbook(&p, "workbook_purged", &space, &id, json!({}));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove for good every trashed workbook the principal may purge.
async fn empty_trash(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<impl IntoResponse> {
    blocking(move || {
        let spaces: HashMap<String, crate::auth::Space> =
            state.auth.visible_spaces(&p)?.into_iter().filter(|(_, r)| r.allows(Cap::Purge)).map(|(s, _)| (s.id.clone(), s)).collect();
        for w in state.trash()? {
            if let Some(space) = spaces.get(&w.meta.space) {
                state.purge(Some(&w.meta.id))?;
                state.auth.audit_workbook(&p, "workbook_purged", space, &w.meta.id, json!({}));
            }
        }
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ImportQuery {
    filename: String,
    table: Option<String>,
}

/// Stream the request body to disk, then let DuckDB ingest it.
async fn import_file(
    State(state): State<Shared>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<ImportQuery>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::Edit).await?;
    // One of the space's bulk-job slots while this runs (7.07).
    let _slot = state.job_slot(&space.id).map_err(ApiError::from)?;
    let h = open(&state, &id).await?;
    state.check_workbook_size(&id)?;
    let file_name = upload_name(&q.filename)?;
    let (files, path, size) = receive(&state, &id, &file_name, &headers, body).await?;
    {
        let (st, wb, sp, file) = (state.clone(), id.clone(), space.id.clone(), path.clone());
        blocking(move || st.check_expanded(&wb, &sp, &file)).await?;
    }
    let import_path = path.clone();
    // The job holds the file too: it may outlive a request that is cut off.
    let held = files.clone();
    let (actor, sent) = (p.actor(), file_name.clone());
    let events = h.events.clone();
    let result = h
        .run(
            http_job(Class::Bulk, &state),
            None,
            None,
            Work::Write(Box::new(move |wb| {
                let _held = held;
                let imported = wb.acting_as(&actor, |wb| wb.reading_as(&sent, |wb| wb.import_any(&import_path, q.table.as_deref())))?;
                let revision = wb.revision()?;
                // On the writer, so events go out in revision order.
                let _ = events.send(ws::Event::TablesChanged { origin: 0, revision });
                Ok((imported, revision))
            })),
        )
        .await;
    drop(files);
    count_import(&state, result.is_ok(), size);
    let (imported, revision) = result?;
    state.auth.record(&p, "data_imported", &space, &id, json!({ "file": file_name, "bytes": size, "revision": revision }));
    state.quota.forget(&space.id);
    let _ = h.renew_summary().await;
    Ok(Json(imported))
}

/// Count a file import (`GET /metrics`).
fn count_import(state: &Shared, ok: bool, bytes: u64) {
    state.metrics.inc("alephgrid_imports_total", &[("result", if ok { "ok" } else { "failed" })]);
    if ok {
        state.metrics.add("alephgrid_import_bytes_total", &[], bytes);
    }
}

/// A scheduler job for an HTTP request (session 0, a request number of its own).
pub(crate) fn http_job(class: Class, state: &Shared) -> crate::state::Job {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    let timeout = if class == Class::Bulk { state.config.job_timeout } else { state.config.request_timeout };
    crate::state::Job { key: (0, N.fetch_add(1, Ordering::Relaxed)), class, deadline: std::time::Instant::now() + timeout }
}

/// The name of an uploaded file as the person sent it. [`receive`] decides what it is on disk.
fn upload_name(filename: &str) -> ApiResult<String> {
    let name = crate::names::sent_name(filename, cfg!(windows))
        .filter(|s| !s.starts_with('.'))
        .map(str::to_string)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid filename"))?;
    if crate::names::is_too_long(&name) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, crate::names::TOO_LONG));
    }
    Ok(name)
}

/// A refused upload can leave part of its body unread, and the server then closes the
/// connection. Without `Connection: close` in the reply, a client may already have put the
/// connection back in its pool and send its next request into the closed socket.
async fn close_if_refused(mut res: Response) -> Response {
    if !res.status().is_success() {
        res.headers_mut().insert(header::CONNECTION, header::HeaderValue::from_static("close"));
    }
    res
}

/// Stream a request body into its own scratch directory. Same-name uploads cannot
/// collide, the file keeps its name, or at least its ending (DuckDB picks the reader from it;
/// see [`crate::names::stored_name`]), and a broken
/// upload leaves nothing behind. The size is checked against `--max-upload-bytes` before
/// reading (from `Content-Length`) and while streaming, and every byte is reserved from
/// the temporary-disk budget as it arrives. The directory and the reservation go when the
/// returned [`crate::state::UploadFiles`] is dropped, also when the request is cut off.
async fn receive(state: &Shared, workbook: &str, file_name: &str, headers: &HeaderMap, body: Body) -> ApiResult<(std::sync::Arc<crate::state::UploadFiles>, PathBuf, u64)> {
    let max = state.config.max_upload_bytes;
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if let Some(n) = declared.filter(|&n| n > max) {
        return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, too_big(n, max)));
    }
    // The space's storage: what the file would add, before and while it arrives.
    let space = {
        let (s, w) = (state.clone(), workbook.to_string());
        blocking(move || s.workbook_space(&w)).await?
    };
    let quota = {
        let (s, sp) = (state.clone(), space.clone());
        blocking(move || s.limits(&sp)).await?.storage_bytes
    };
    let used = match quota {
        Some(_) => {
            let (s, sp) = (state.clone(), space.clone());
            Some(blocking(move || s.storage_used(&sp)).await?)
        }
        None => None,
    };
    if let Some(u) = used {
        crate::quota::check_storage(u, declared.unwrap_or(0), quota).map_err(ApiError::from)?;
    }
    let files = crate::state::UploadFiles::new(state, state.scratch_dir(crate::state::UPLOADS, workbook)?);
    let path = files.dir.join(&*crate::names::stored_name(file_name));
    let mut reserved = 0u64;
    let received = async {
        let mut file = tokio::fs::File::create(&path).await.map_err(io_error)?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("upload interrupted: {e}")))?;
            let len = chunk.len() as u64;
            if reserved + len > max {
                return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, too_big(reserved + len, max)));
            }
            if let Some(u) = used {
                crate::quota::check_storage(u, reserved + len, quota).map_err(ApiError::from)?;
            }
            if let Err(left) = files.reserve(len) {
                return Err(ApiError::new(
                    StatusCode::INSUFFICIENT_STORAGE,
                    format!("the server's space for uploads is full ({} MiB left); try again later or ask the administrator to raise --temp-budget", left >> 20),
                ));
            }
            reserved += len;
            crate::state::fault_at("upload_write", &path).map_err(|e| ApiError::new(StatusCode::INSUFFICIENT_STORAGE, format!("{e:#}")))?;
            file.write_all(&chunk).await.map_err(io_error)?;
        }
        file.flush().await.map_err(io_error)?;
        file.sync_all().await.map_err(io_error)?;
        drop(file);
        // Arrow files are decoded in a process of their own; the engine reads its Parquet copy.
        if alephgrid_core::import::Format::from_path(&path) == alephgrid_core::import::Format::Arrow {
            crate::governance::adbc::copy_arrow_file(&path).await.map_err(|e| {
                let mut e = ApiError::from(e);
                e.1 = alephgrid_core::import::without_folder(&e.1, &path, file_name);
                e
            })?;
        }
        Ok::<(), ApiError>(())
    }
    .await;
    received.map(|()| (files, path, reserved))
}

fn too_big(n: u64, max: u64) -> String {
    format!("the file is too large ({} MiB; the limit is {} MiB)", n.div_ceil(1 << 20), max >> 20)
}

fn io_error(e: std::io::Error) -> ApiError {
    let status = if e.raw_os_error() == Some(28) { StatusCode::INSUFFICIENT_STORAGE } else { StatusCode::BAD_REQUEST };
    ApiError::new(status, format!("upload interrupted: {e}"))
}

#[derive(Deserialize)]
struct UploadQuery {
    filename: String,
}

/// Stage a file and preview it; nothing is imported until `/import`.
async fn stage_upload(
    State(state): State<Shared>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::Edit).await?;
    // One of the space's bulk-job slots while this runs (7.07).
    let _slot = state.job_slot(&space.id).map_err(ApiError::from)?;
    let h = open(&state, &id).await?;
    state.check_workbook_size(&id)?;
    let file_name = upload_name(&q.filename)?;
    let (files, path, size_bytes) = receive(&state, &id, &file_name, &headers, body).await?;
    let p = path.clone();
    let xlsx = alephgrid_core::Workbook::is_xlsx(&path);
    let mut encoding = None;
    let preview = if xlsx {
        preview_xlsx(path.clone()).await
    } else {
        let read = |encoding: Option<&'static str>| {
            let (p, sent) = (p.clone(), file_name.clone());
            let options = alephgrid_core::ImportOptions { encoding: encoding.map(str::to_string), ..Default::default() };
            h.run(http_job(Class::Bulk, &state), None, None, Work::Write(Box::new(move |wb| wb.reading_as(&sent, |wb| wb.preview_any_as(&p, &[], &options)))))
        };
        encoding = alephgrid_core::guess_encoding(&path, false);
        let mut first = read(encoding).await;
        // A file in another encoding would be refused here, before anyone could say so.
        if first.is_err() && encoding.is_none() {
            if let Some(other) = alephgrid_core::guess_encoding(&path, true) {
                if let Ok(preview) = read(Some(other)).await {
                    (first, encoding) = (Ok(preview), Some(other));
                }
            }
        }
        first.map_err(ApiError::from)
    };
    match preview {
        Ok(preview) => {
            let upload_id = state.add_upload(crate::state::Upload {
                workbook: id,
                name: file_name.clone(),
                path,
                files,
                size_bytes,
                touched: std::time::Instant::now(),
                preview: xlsx.then(|| preview.clone()),
            });
            Ok(Json(UploadCreated { upload_id, filename: file_name, size_bytes, preview, encoding: encoding.map(str::to_string) }))
        }
        Err(e) => Err(e),
    }
}

async fn preview_upload(
    State(state): State<Shared>,
    Extension(p): Extension<Principal>,
    Path((id, upload)): Path<(String, String)>,
    Json(req): Json<ImportRequest>,
) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::Edit).await?;
    // One of the space's bulk-job slots while this runs (7.07).
    let _slot = state.job_slot(&space.id).map_err(ApiError::from)?;
    let h = open(&state, &id).await?;
    let u = state.upload(&id, &upload)?;
    if let Some(preview) = u.preview {
        return Ok(Json(preview));
    }
    let work = Work::Write(Box::new(move |wb: &mut alephgrid_core::Workbook| {
        let _held = u.files;
        wb.reading_as(&u.name, |wb| wb.preview_any_as(&u.path, &req.types, &req.options()))
    }));
    Ok(Json(h.run(http_job(Class::Bulk, &state), None, None, work).await?))
}

/// Parse an .xlsx for its preview off every workbook's writer, a few at a time across the
/// server, so a large or hostile file cannot hold a workbook's lock (SEC.08).
async fn preview_xlsx(path: std::path::PathBuf) -> ApiResult<alephgrid_core::UploadPreview> {
    static PARSERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _permit = PARSERS.acquire().await.map_err(|e| ApiError::from(anyhow::anyhow!(e)))?;
    tokio::task::spawn_blocking(move || alephgrid_core::Workbook::preview_xlsx_file(&path))
        .await
        .map_err(|e| stopped(&e))?
        .map_err(ApiError::from)
}

/// Import a staged upload. On failure the upload is kept, so the user can change column
/// types and try again without uploading the file again.
async fn import_upload(
    State(state): State<Shared>,
    Extension(p): Extension<Principal>,
    Path((id, upload)): Path<(String, String)>,
    Json(req): Json<ImportRequest>,
) -> ApiResult<impl IntoResponse> {
    let (space, _) = allowed(&state, &p, &id, Cap::Edit).await?;
    // One of the space's bulk-job slots while this runs (7.07).
    let _slot = state.job_slot(&space.id).map_err(ApiError::from)?;
    let h = open(&state, &id).await?;
    // From here on it can be stopped, also while it waits for its turn.
    let named = h.name_job(req.job.clone());
    state.check_workbook_size(&id)?;
    let u = state.upload(&id, &upload)?;
    {
        let (st, sp, n) = (state.clone(), space.id.clone(), u.size_bytes);
        let (wb, file) = (id.clone(), u.path.clone());
        blocking(move || {
            st.check_storage(&sp, n)?;
            st.check_expanded(&wb, &sp, &file)
        })
        .await?;
    }
    let h2 = h.clone();
    let job = req.job.clone();
    let actor = p.actor();
    let running = named.clone();
    let (file, bytes) = (u.name.clone(), u.size_bytes);
    let work = Work::Write(Box::new(move |wb: &mut alephgrid_core::Workbook| {
        let _held = u.files;
        *h2.job.lock().unwrap() = job;
        let out = wb.acting_as(&actor, |wb| wb.stoppable(&running.stop.import, |wb| wb.reading_as(&u.name, |wb| wb.import_any_as(&u.path, req.table.as_deref(), &req.types, &req.options())))).and_then(|i| Ok((i, wb.revision()?)));
        *h2.job.lock().unwrap() = None;
        // On the writer, so events go out in revision order.
        if let Ok((_, revision)) = &out {
            let _ = h2.events.send(ws::Event::TablesChanged { origin: 0, revision: *revision });
        }
        out
    }));
    let result = h.run(http_job(Class::Bulk, &state), Some(named.stop.cancel.subscribe()), None, work).await;
    count_import(&state, result.is_ok(), bytes);
    // Whatever the interrupt hit, a stopped import says that it was stopped.
    let (imported, revision) = result.map_err(|e| if named.stop.import.stopped() { alephgrid_core::import::cancelled() } else { e })?;
    state.auth.record(&p, "data_imported", &space, &id, json!({ "file": file, "bytes": bytes, "revision": revision }));
    state.quota.forget(&space.id);
    state.remove_upload(&upload);
    let _ = h.renew_summary().await;
    Ok(Json(imported))
}

async fn cancel_upload(State(state): State<Shared>,
    Extension(p): Extension<Principal>, Path((id, upload)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
    allowed(&state, &p, &id, Cap::Edit).await?;
    state.upload(&id, &upload)?;
    state.remove_upload(&upload);
    Ok(StatusCode::NO_CONTENT)
}

async fn job_status(State(state): State<Shared>,
    Extension(p): Extension<Principal>, Path((id, job)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
    allowed(&state, &p, &id, Cap::View).await?;
    let h = open(&state, &id).await?;
    let running = h.job.lock().unwrap().as_deref() == Some(job.as_str());
    let p = h.progress.query_progress();
    Ok(Json(if running {
        JobStatus { running, percentage: p.percentage(), rows_processed: p.rows_processed(), total_rows: p.total_rows_to_process() }
    } else {
        JobStatus { running, percentage: None, rows_processed: 0, total_rows: 0 }
    }))
}

/// Cancel a job, running or waiting for its turn. Only the named job is stopped, never someone
/// else's work. Once accepted (202) the job leaves nothing behind.
async fn cancel_job(State(state): State<Shared>,
    Extension(p): Extension<Principal>, Path((id, job)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
    allowed(&state, &p, &id, Cap::Edit).await?;
    let h = open(&state, &id).await?;
    match h.stop_job(&job) {
        Some(true) => Ok(StatusCode::ACCEPTED),
        Some(false) => Err(ApiError::new(StatusCode::CONFLICT, "that job is already finishing")),
        None => Err(ApiError::new(StatusCode::CONFLICT, "that job is not running")),
    }
}

#[derive(Deserialize)]
struct ExportQuery {
    /// JSON-encoded ViewSpec, so downloads respect the current sort and filters.
    spec: String,
    #[serde(default = "default_format")]
    format: ExportFormat,
    /// `1`: write the file and answer with [`SheetsExported`], as the export of all sheets does:
    /// a refusal is an answer then, and not a download that fails.
    #[serde(default)]
    prepare: Option<String>,
}

fn yes(v: &Option<String>) -> bool {
    matches!(v.as_deref(), Some("1") | Some("true"))
}

/// Keep the exported file at `path` until it is fetched: its new directory (the job's own goes
/// with the request, as for query exports), its place there and its length.
fn kept_file(state: &Shared, id: &str, path: &std::path::Path) -> ApiResult<(std::path::PathBuf, std::path::PathBuf, u64)> {
    let dir = state.scratch_dir(crate::state::EXPORTS, id)?;
    let to = dir.join(path.file_name().unwrap_or_default());
    match std::fs::rename(path, &to).and_then(|()| std::fs::metadata(&to)) {
        Ok(m) => Ok((dir, to, m.len())),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(ApiError::from(anyhow::Error::from(e)))
        }
    }
}

fn default_format() -> ExportFormat {
    ExportFormat::Csv
}

async fn export(
    State(state): State<Shared>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<ExportQuery>,
) -> ApiResult<Response> {
    let (space, _) = allowed(&state, &p, &id, Cap::Export).await?;
    // One of the space's bulk-job slots while this runs (7.07).
    let _slot = state.job_slot(&space.id).map_err(ApiError::from)?;
    let spec: ViewSpec = serde_json::from_str(&q.spec).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let h = open(&state, &id).await?;
    let file_name = crate::names::download_name(&spec.table, q.format.extension());
    let table = spec.table.clone();
    let scratch = state.scratch_dir(crate::state::EXPORTS, &id)?;
    // Removed with the request and its job, also when the request is cut off.
    let held = crate::state::UploadFiles::new(&state, scratch.clone());
    let path = scratch.join("export");
    let out = path.clone();
    let job_holds = held.clone();
    let format = q.format;
    let written = h
        .run(
            http_job(Class::Bulk, &state),
            None,
            None,
            Work::Read(Box::new(move |r: &alephgrid_core::Reader| {
                let _held = job_holds;
                // Opening a sorted view sorts it, which can take as much room as writing the file.
                let written = r.open_view_again(spec).and_then(|view| {
                    let done = r.export_view(view.view_id, &out, format);
                    r.close_view(view.view_id);
                    done
                });
                written.map_err(|e| alephgrid_core::limits::temp_space(e, "this export"))
            })),
        )
        .await
        .map_err(ApiError::from);
    let audit = |len: u64| state.auth.record(&p, "data_exported", &space, &id, json!({ "kind": "table", "table": table, "format": format.extension(), "bytes": len }));
    if yes(&q.prepare) {
        written?;
        let (dir, file, bytes) = kept_file(&state, &id, &path)?;
        drop(held);
        audit(bytes);
        let download = state.downloads.register(&id, dir, file, &file_name);
        return Ok(Json(SheetsExported { download, file_name, bytes, tables: Vec::new(), rows_left_out: 0, notes: Vec::new() }).into_response());
    }
    let (file, len) = open_then_unlink(written, &path, &scratch).await?;
    drop(held);
    audit(len);
    Ok(file_response(file, len, "application/octet-stream", &file_name))
}

/// Open the file a job `written` (when it succeeded), then remove its scratch `dir`: the
/// open handle keeps the bytes readable after unlinking. Returns the file and its length.
async fn open_then_unlink(written: ApiResult<()>, path: &std::path::Path, dir: &std::path::Path) -> ApiResult<(tokio::fs::File, u64)> {
    let opened = match written {
        Ok(()) => tokio::fs::File::open(path).await.map_err(|e| ApiError::from(anyhow::Error::from(e))),
        Err(e) => Err(e),
    };
    let _ = tokio::fs::remove_dir_all(dir).await;
    let file = opened?;
    let len = file.metadata().await.map_err(anyhow::Error::from)?.len();
    Ok((file, len))
}

/// Stream `file` (`len` bytes) as a download named `file_name`.
fn file_response(file: tokio::fs::File, len: u64, content_type: &'static str, file_name: &str) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, content_type.parse().unwrap());
    headers.insert(header::CONTENT_LENGTH, len.to_string().parse().unwrap());
    headers.insert(header::CONTENT_DISPOSITION, attachment(file_name));
    (headers, Body::from_stream(ReaderStream::new(file))).into_response()
}

/// Stream a finished query export (`export_query`) once; the file is removed afterwards.
async fn download(State(state): State<Shared>,
    Extension(p): Extension<Principal>, Path((id, download)): Path<(String, String)>) -> ApiResult<Response> {
    let (space, _) = allowed(&state, &p, &id, Cap::Export).await?;
    let d = state
        .downloads
        .take(&id, &download)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "this export was already downloaded or has expired; export again"))?;
    let (file, len) = open_then_unlink(Ok(()), &d.path, &d.dir).await?;
    state.auth.record(&p, "export_downloaded", &space, &id, json!({ "download": download, "bytes": len }));
    Ok(file_response(file, len, "application/octet-stream", &d.file_name))
}

/// Download all sheets of a workbook as one .xlsx file.
#[derive(Deserialize, Default)]
struct XlsxQuery {
    /// `python`: cells calling Python functions are written as their current values (8.11).
    #[serde(default)]
    values: Option<String>,
    /// `1`: every table becomes a sheet too, up to the export's size limits, with live
    /// formulas where a calculated column reads only its own row (`alephgrid_core::xlsx`).
    #[serde(default)]
    tables: Option<String>,
    /// `1`: write the file and answer with [`SheetsExported`] instead of the file, which is
    /// then fetched once from `/api/workbooks/{id}/downloads/{download}`.
    #[serde(default)]
    prepare: Option<String>,
}

/// An exported file waiting to be fetched, and what it holds.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct SheetsExported {
    /// Fetch it once, soon, from `/api/workbooks/{id}/downloads/{download}`.
    pub download: String,
    pub file_name: String,
    pub bytes: u64,
    /// The tables that have a sheet in the file, with the rows written of each.
    pub tables: Vec<alephgrid_core::xlsx::ExportedTable>,
    /// Rows of those tables that are not in the file.
    pub rows_left_out: u64,
    /// What was cut, left out or written as values.
    pub notes: Vec<String>,
}

/// On an exported file: how many rows of its tables are not in it.
const ROWS_LEFT_OUT: &str = "x-alephgrid-rows-left-out";

async fn export_xlsx(state: State<Shared>, p: Extension<Principal>, id: Path<String>, q: Query<XlsxQuery>) -> ApiResult<Response> {
    export_sheets(state, p, id, q, false).await
}

/// The same as an OpenDocument spreadsheet.
async fn export_ods(state: State<Shared>, p: Extension<Principal>, id: Path<String>, q: Query<XlsxQuery>) -> ApiResult<Response> {
    export_sheets(state, p, id, q, true).await
}

async fn export_sheets(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Query(q): Query<XlsxQuery>, ods: bool) -> ApiResult<Response> {
    let cached = match q.values.as_deref() {
        None | Some("") => false,
        Some("python") => true,
        Some(other) => return Err(ApiError::new(StatusCode::BAD_REQUEST, format!("values is \"python\" or absent, not {other:?}"))),
    };
    let (tables, prepare) = (yes(&q.tables), yes(&q.prepare));
    let (space, role) = entered(&state, &p, &id, Cap::Export).await?;
    // One of the space's bulk-job slots while this runs (7.07).
    let _slot = state.job_slot(&space.id).map_err(ApiError::from)?;
    let h = open(&state, &id).await?;
    let file_name = crate::names::download_name(&h.meta.lock().unwrap().name, if ods { "ods" } else { "xlsx" });
    let scratch = state.scratch_dir(crate::state::EXPORTS, &id)?;
    let held = crate::state::UploadFiles::new(&state, scratch.clone());
    let path = scratch.join(if ods { "sheets.ods" } else { "sheets.xlsx" });
    let out = path.clone();
    let job_holds = held.clone();
    let (s, pp, w) = (state.clone(), p.clone(), id.clone());
    let written = h
        .run(http_job(Class::Bulk, &state), None, None, Work::Read(Box::new(move |r: &alephgrid_core::Reader| {
            let _held = job_holds;
            let names = if cached { r.shared().function_results().worker_names() } else { Vec::new() };
            s.read_as(&pp, &w, role, r, |r| if ods { r.export_ods_report(&out, &names, tables) } else { r.export_xlsx_report(&out, &names, tables) })
        })))
        .await
        .map_err(ApiError::from);
    let report = written?;
    let rows_left_out: u64 = report.tables.iter().map(|t| t.left_out()).sum();
    let kept = if prepare { Some(kept_file(&state, &id, &path)?) } else { None };
    let audit = |len: u64| state.auth.record(&p, "data_exported", &space, &id, json!({ "kind": if ods { "ods" } else { "xlsx" }, "bytes": len, "tables": tables, "rows_left_out": rows_left_out }));
    if let Some((dir, file, bytes)) = kept {
        drop(held);
        audit(bytes);
        let download = state.downloads.register(&id, dir, file, &file_name);
        return Ok(Json(SheetsExported { download, file_name, bytes, tables: report.tables, rows_left_out, notes: report.notes }).into_response());
    }
    let (file, len) = open_then_unlink(Ok(()), &path, &scratch).await?;
    drop(held);
    audit(len);
    let kind = if ods { "application/vnd.oasis.opendocument.spreadsheet" } else { "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" };
    let mut res = file_response(file, len, kind, &file_name);
    res.headers_mut().insert(ROWS_LEFT_OUT, rows_left_out.into());
    Ok(res)
}

async fn websocket(
    State(state): State<Shared>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
    let (space, role) = entered(&state, &p, &id, Cap::View).await?;
    let handle = open(&state, &id).await?;
    // A local session offered as a subprotocol is echoed back, as the protocol requires.
    let offered: Vec<String> = crate::auth::local::presented(&headers).map(|s| format!("{}{s}", crate::auth::local::SUBPROTOCOL)).into_iter().collect();
    Ok(upgrade
        .protocols(offered)
        .max_message_size(state.config.max_message_bytes)
        .on_upgrade(move |socket| ws::serve_socket(socket, state, handle, p, role, space)))
}

/// One page of the web client by file name, from `web_dir` or the embedded build.
async fn web_page(web_dir: Option<PathBuf>, name: &'static str) -> Response {
    let bytes = match web_dir {
        Some(dir) => tokio::fs::read(dir.join(name)).await.ok().map(std::borrow::Cow::Owned),
        None => Assets::get(name).map(|f| f.data),
    };
    match bytes {
        Some(b) => ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], b.into_owned()).into_response(),
        None => (StatusCode::NOT_FOUND, "Web UI not built. Run `npm install && npm run build` in web/, then rebuild.").into_response(),
    }
}

async fn static_asset(uri: axum::http::Uri) -> Response {
    // An unknown API address is "not found", never the web app's page with 200. The consent page
    // is the one page of the web client under such a prefix (`web/src/main.ts`).
    if uri.path() != "/oauth/consent" && ["/api/", "/oauth/", "/scim/", "/internal/", "/.well-known/", "/mcp/", "/log/"].iter().any(|p| uri.path().starts_with(p)) {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response();
    }
    let path = uri.path().trim_start_matches('/');
    let (path, file) = match Assets::get(path) {
        Some(f) if !path.is_empty() => (path, f),
        _ => match Assets::get("index.html") {
            Some(f) => ("index.html", f),
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    "Web UI not built. Run `npm install && npm run build` in web/, then rebuild.",
                )
                    .into_response()
            }
        },
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, cache.to_string())], file.data)
        .into_response()
}

/// `Content-Disposition: attachment` for any file name: an ASCII fallback plus the exact
/// UTF-8 name (RFC 6266 / 5987), so non-ASCII names never break the header.
pub fn attachment(name: &str) -> axum::http::HeaderValue {
    let ascii: String = name
        .chars()
        .map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' })
        .collect();
    let encoded = percent_encode(name);
    axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"))
        .unwrap_or_else(|_| axum::http::HeaderValue::from_static("attachment"))
}

/// Percent-encode every byte but the RFC 3986 unreserved ones (`A-Z a-z 0-9 - . _ ~`).
pub(crate) fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Open (or find) a workbook off the async threads: starting an allocation can migrate files.
async fn open(state: &Shared, id: &str) -> ApiResult<crate::state::Lease> {
    let (state, id) = (state.clone(), id.to_string());
    blocking(move || state.get(&id)).await
}

pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> ApiResult<T> {
    // Logs from the blocking work keep the request's span (its correlation id).
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || span.in_scope(f))
        .await
        .map_err(|e| stopped(&e))?
        .map_err(ApiError::from)
}

/// Work that ended without an answer. What a panic says is for the log, not for a person.
fn stopped(e: &tokio::task::JoinError) -> ApiError {
    tracing::error!("work for a request stopped: {e}");
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "This could not be finished because of a fault in the server; its log has the details.")
}

/// `/.well-known/alephgrid/receipts.pub`: the receipt public key (alg, kid, hex).
/// `/.well-known/alephgrid/keys.json`: the ticket key other nodes trust (EA.14.4).
async fn ticket_keys(State(state): State<Shared>) -> ApiResult<Json<serde_json::Value>> {
    let t = state.auth.tickets.as_ref().ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no ticket key"))?;
    let issuer = state.config.cluster.as_ref().map(|c| c.node.clone()).or_else(|| state.auth.config.public_url.clone()).unwrap_or_default();
    Ok(Json(t.keys_json(&issuer)))
}

async fn receipts_pub(State(state): State<Shared>) -> ApiResult<Json<serde_json::Value>> {
    let l = state.auth.ledger.as_ref().ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no receipt ledger"))?;
    Ok(Json(l.public()))
}

/// `/.well-known/alephgrid/evidence.pub`: the key that signs evidence pack and backup manifests.
async fn evidence_pub(State(state): State<Shared>) -> ApiResult<Json<serde_json::Value>> {
    let l = state.auth.ledger.as_ref().ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no receipt ledger"))?;
    Ok(Json(l.evidence_public()))
}

/// `/.well-known/alephgrid/signing-keys.json`: every signing key and its use, signed by the
/// root key (SLH-DSA), with retired keys.
async fn signing_keys(State(state): State<Shared>) -> ApiResult<Json<serde_json::Value>> {
    let doc = blocking(move || {
        let l = state.auth.ledger.as_ref().ok_or_else(|| crate::auth::not_found("no receipt ledger"))?;
        l.manifest()
    })
    .await?;
    Ok(Json(doc))
}

#[derive(Deserialize)]
struct ReceiptsQuery {
    #[serde(default)]
    after: Option<u64>,
    #[serde(default)]
    format: Option<String>,
}

/// `GET /api/admin/receipts[?after=SEQ&format=jsonl|openlineage]`: the ledger as JSON lines
/// (instance admins), for `alephgrid receipts verify` or a SIEM.
async fn admin_receipts(State(state): State<Shared>, Extension(p): Extension<Principal>, Query(q): Query<ReceiptsQuery>) -> ApiResult<Response> {
    let body = blocking(move || {
        state.auth.require_instance_admin(&p)?;
        let entries = crate::governance::ledger::entries(&state.auth.store, q.after.unwrap_or(0), 100_000)?;
        let mut out = String::new();
        for e in &entries {
            let line = match q.format.as_deref() {
                Some("openlineage") => crate::governance::ledger::openlineage(e, concat!("https://alephgrid.dev/", env!("CARGO_PKG_VERSION"))).to_string(),
                _ => serde_json::to_string(e)?,
            };
            out.push_str(&line);
            out.push('\n');
        }
        Ok(out)
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "application/x-ndjson")], body).into_response())
}

#[derive(serde::Deserialize)]
struct RotateBody {
    purpose: String,
}

/// `POST /api/admin/keys/rotate {purpose}` (instance admins, recent sign-in; EA.12.1): a new
/// version of `mac` (ends sign-ins in progress), `enc` (seals every stored secret again) or
/// `wid` (the previous key stays published). Writes an audit event and bumps the epoch.
async fn rotate_key(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<RotateBody>) -> ApiResult<Json<serde_json::Value>> {
    let r = blocking(move || {
        state.auth.require_instance_admin(&p)?;
        state.auth.require_recent_auth(&p, "rotating keys")?;
        let rotated = if b.purpose == "wid" {
            let w = state.auth.wid.as_ref().ok_or_else(|| anyhow::anyhow!(crate::auth::Denied::BadRequest("this server has no workload identity key".into())))?;
            let kid = w.rotate()?;
            serde_json::json!({ "purpose": "wid", "kid": kid })
        } else {
            serde_json::to_value(state.auth.store.rotate(&b.purpose)?)?
        };
        state.auth.tokens.clear();
        state.auth.bump();
        state.auth.audit(&p, "key_rotated", None, None, None, rotated.clone());
        Ok(rotated)
    })
    .await?;
    Ok(Json(r))
}

/// `/.well-known/jwks.json`: the workload identity key that third parties (AWS STS, catalogs)
/// trust for on-behalf-of reads.
async fn jwks(State(state): State<Shared>) -> ApiResult<Json<serde_json::Value>> {
    let w = state.auth.wid.as_ref().ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no workload identity key"))?;
    Ok(Json(w.jwks()))
}
