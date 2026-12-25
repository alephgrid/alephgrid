//! Publishing to the lake through review (backlog E9, docs/TARGET_ARCHITECTURE.md §7, flow 5).
//!
//! An agent proposes publishing a workbook table to an Iceberg catalog (`propose_publish`). A
//! person approves: the table is exported to Parquet, and the reader writes it into the
//! connection's **staging** namespace; the receipt names the staged snapshot. A person then
//! **promotes** it: the reader creates the target table from the staged table at that exact
//! snapshot, and the receipt names both snapshots (write, audit, publish). Nothing reaches the
//! target namespace without both steps. The catalog commit comes first and the local record
//! second (one transaction cannot span two systems); a failure between them leaves a receipt
//! that says so.

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::auth::store::AgentConnection;
use crate::auth::{Cap, Principal};
use crate::state::Shared;

/// Record a publish proposal (kind `publish` in the proposals index).
#[allow(clippy::too_many_arguments)]
pub async fn propose(state: &Shared, conn: &AgentConnection, workbook: &str, table: &str, connection: &str, staging: &str, target: &str, title: &str) -> Result<Value> {
    for (what, v) in [("staging", staging), ("target", target)] {
        if v.rsplit_once('.').is_none() || !v.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
            bail!(crate::auth::bad_request(format!("{what} is namespace.table")));
        }
    }
    let (s, c, w, t, lc, st, tg, ti) = (state.clone(), conn.id.clone(), workbook.to_string(), table.to_string(), connection.to_string(), staging.to_string(), target.to_string(), title.to_string());
    let space = conn.space_id.clone();
    let p = tokio::task::spawn_blocking(move || -> Result<crate::auth::store::AgentProposal> {
        let lake = super::lake::get(&s.auth.store, &lc)?.filter(|x| x.space_id == space).ok_or_else(|| crate::auth::not_found("no such lake connection"))?;
        if !matches!(lake.config, super::lake::LakeConfig::IcebergRest { .. }) {
            bail!(crate::auth::bad_request("publishing needs an Iceberg catalog connection"));
        }
        let payload = json!({ "table": t, "connection": lc, "staging": st, "target": tg, "state": "proposed" });
        let rev = 0;
        s.auth.store.create_proposal(&crate::auth::random_id(), &c, None, &w, "publish", &ti, &payload, rev)
    })
    .await??;
    Ok(json!({ "proposal": p.id, "status": p.status, "note": "Nothing is written to the lake until a person approves (staging) and then promotes it." }))
}

/// A person approves a publish proposal: stage it. Or promotes a staged one.
pub async fn decide(state: &Shared, p: &Principal, proposal: &str, action: &str) -> Result<Value> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("publish to the lake: only a signed-in person decides"));
    }
    let (s, id) = (state.clone(), proposal.to_string());
    let prop = tokio::task::spawn_blocking(move || s.auth.store.proposal(&id)).await??.filter(|x| x.kind == "publish").ok_or_else(|| crate::auth::not_found("no such publish proposal"))?;
    let (s, pp, w) = (state.clone(), p.clone(), prop.workbook.clone());
    let space = tokio::task::spawn_blocking(move || -> Result<crate::auth::Space> {
        let (space, _) = s.require_workbook(&pp, &w, Cap::Decide)?;
        s.auth.require_recent_auth(&pp, "publish to the lake")?;
        Ok(space)
    })
    .await??;
    let pl = prop.payload.clone();
    let lc = pl["connection"].as_str().unwrap_or("").to_string();
    let (s, l, here) = (state.clone(), lc.clone(), space.id.clone());
    let (lake, secret) = tokio::task::spawn_blocking(move || -> Result<_> {
        // The connection belongs to the space the proposal was made in. After the workbook
        // moved, a role in its new space says nothing about that space's credential.
        let lake = super::lake::get(&s.auth.store, &l)?.filter(|x| x.space_id == here).ok_or_else(|| crate::auth::not_found("the lake connection is not in this workbook's space"))?;
        let secret = super::lake::secret(&s.auth.store, &l)?;
        Ok((lake, secret))
    })
    .await??;
    let job = |action: &str, source: &str, out: Option<std::path::PathBuf>, sql: Option<String>, snapshot: Option<String>| super::lake::ReaderJob {
        jti: crate::auth::random_id(),
        config: lake.config.clone(),
        secret: secret.clone(),
        action: action.into(),
        source: Some(source.into()),
        snapshot,
        sql,
        out,
        extension_dir: Some(state.config.data_dir.join("extensions")),
        limit: 0,
        masks: vec![],
        mask_key: None,
        tables: vec![],
    };
    let result = match (action, pl["state"].as_str()) {
        ("approve", Some("proposed")) => {
            let dir = state.config.data_dir.join(".exports").join(&prop.workbook);
            std::fs::create_dir_all(&dir)?;
            let file = dir.join(format!("publish-{}.parquet", prop.id));
            let (h, t, f) = ({ let (s, w) = (state.clone(), prop.workbook.clone()); tokio::task::spawn_blocking(move || s.get(&w)).await?? }, pl["table"].as_str().unwrap_or("").to_string(), file.clone());
            h.run(crate::http::http_job(crate::sched::Class::Bulk, state), None, None, crate::state::Work::Read(Box::new(move |r| r.export_table_parquet(&t, &f)))).await?;
            let r = super::lake::run_job(&job("publish", pl["staging"].as_str().unwrap_or(""), Some(file.clone()), None, None)).await;
            let _ = std::fs::remove_file(&file);
            let r = r?;
            json!({ "state": "staged", "staging_snapshot": r.snapshot, "rows": r.rows })
        }
        ("promote", Some("staged")) => {
            let r = super::lake::run_job(&job("promote", pl["target"].as_str().unwrap_or(""), None, pl["staging"].as_str().map(str::to_string), pl["staging_snapshot"].as_str().map(str::to_string))).await?;
            json!({ "state": "published", "target_snapshot": r.snapshot, "rows": r.rows })
        }
        ("reject", Some("proposed" | "staged")) => json!({ "state": "rejected" }),
        (a, st) => bail!(crate::auth::conflict(format!("cannot {a} a publish proposal that is {}", st.unwrap_or("unknown")))),
    };
    let mut payload = pl.clone();
    for (k, v) in result.as_object().cloned().unwrap_or_default() {
        payload[k] = v;
    }
    let status = match payload["state"].as_str() {
        Some("published") => "approved",
        Some("rejected") => "rejected",
        _ => "pending",
    };
    let (s, id, a, pay) = (state.clone(), prop.id.clone(), p.actor(), payload.clone());
    tokio::task::spawn_blocking(move || s.auth.store.update_proposal_payload(&id, status, &a, &pay)).await??;
    state.auth.receipt(
        if payload["state"] == "rejected" { "decision" } else { "change" },
        Some(&space.id),
        Some(&prop.workbook),
        &p.actor(),
        json!({ "publish": prop.id, "proposer": prop.connection_id, "decided_by": p.actor(), "table": payload["table"], "staging": payload["staging"], "target": payload["target"], "staging_snapshot": payload["staging_snapshot"], "target_snapshot": payload["target_snapshot"], "state": payload["state"] }),
    );
    state.auth.record(p, "lake_publish_decided", &space, &prop.workbook, payload.clone());
    Ok(payload)
}

pub mod routes {
    use axum::extract::{Path, State};
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::Value;

    use crate::auth::Principal;
    use crate::http::ApiResult;
    use crate::state::Shared;

    #[derive(Deserialize)]
    pub struct Body {
        /// `approve` (stage), `promote` or `reject`.
        action: String,
    }

    /// `POST /api/publish/{proposal}`
    pub async fn decide(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<Body>) -> ApiResult<Json<Value>> {
        Ok(Json(super::decide(&state, &p, &id, &b.action).await?))
    }
}

#[allow(dead_code)]
fn _unused() -> anyhow::Error {
    anyhow!("")
}
