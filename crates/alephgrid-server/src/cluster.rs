//! Cluster mode, first part (backlog E11.1.2, E11.1.4): nodes tell each other when access
//! changed, so a revocation on one node reaches the others' verified token caches at once
//! instead of after their 30-second limit.
//!
//! Each node is started with its own address (`--cluster-node URL`), its peers'
//! (`--cluster-peers URL,URL`) and the peers' ticket keys (`--cluster-trust FILE`, their
//! `/.well-known/alephgrid/keys.json` documents merged into `{"keys": [...]}`). When a change
//! of access happens here (`Auth::bump`), the node posts a ticket with scope `epoch` to every
//! peer's `/internal/cluster/epoch`; a peer that verifies it bumps its own epoch without
//! passing it on. A lost message delays a revocation by at most the cache limit (30 s).

use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;

use crate::state::Shared;

/// This node and its peers.
#[derive(Debug, Clone, Default)]
pub struct ClusterConfig {
    /// This node's address, as peers reach it (the audience of tickets it accepts).
    pub node: String,
    pub peers: Vec<String>,
    pub trust_file: Option<std::path::PathBuf>,
}

/// Load trusted peer keys and start telling peers about local changes of access.
pub fn start(state: &Shared) -> anyhow::Result<Option<tokio::task::JoinHandle<()>>> {
    let Some(cluster) = state.config.cluster.clone() else { return Ok(None) };
    let tickets = state.auth.tickets.as_ref().ok_or_else(|| anyhow::anyhow!("cluster mode needs the ticket key"))?;
    if let Some(f) = &cluster.trust_file {
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(f)?)?;
        let n = tickets.trust(&doc)?;
        tracing::info!("cluster: trusting {n} peer ticket key(s) from {}", f.display());
    }
    let s = state.clone();
    Ok(Some(tokio::spawn(async move {
        let http = match reqwest::Client::builder().timeout(Duration::from_secs(5)).build() {
            Ok(h) => h,
            Err(e) => return tracing::error!("cluster: no HTTP client: {e}"),
        };
        let mut rx = s.auth.subscribe();
        let mut last = s.auth.local_bumps();
        while rx.changed().await.is_ok() {
            let now = s.auth.local_bumps();
            if now == last {
                // A peer's change, already applied here: not passed on.
                continue;
            }
            last = now;
            let Some(t) = s.auth.tickets.as_ref() else { continue };
            for peer in &cluster.peers {
                let ticket = t.issue(&cluster.node, peer, "epoch", "epoch", 60, serde_json::json!({ "epoch": now }));
                let url = format!("{}/internal/cluster/epoch", peer.trim_end_matches('/'));
                match http.post(&url).bearer_auth(ticket).send().await {
                    Ok(r) if r.status().is_success() => {}
                    Ok(r) => tracing::warn!("cluster: {peer} refused the epoch ({})", r.status()),
                    Err(e) => tracing::warn!("cluster: {peer} unreachable: {e}"),
                }
            }
        }
    })))
}

/// `POST /internal/cluster/epoch` with a ticket from a trusted peer.
pub async fn epoch(State(state): State<Shared>, headers: HeaderMap) -> impl IntoResponse {
    let (Some(cluster), Some(tickets)) = (state.config.cluster.as_ref(), state.auth.tickets.as_ref()) else { return StatusCode::NOT_FOUND };
    let Ok(Some(token)) = crate::auth::bearer(&headers) else { return StatusCode::UNAUTHORIZED };
    match tickets.verify(token, &cluster.node, "epoch") {
        Ok(_) => {
            state.auth.bump_from_peer();
            StatusCode::NO_CONTENT
        }
        Err(e) => {
            tracing::warn!("cluster: refused an epoch ticket: {e:#}");
            StatusCode::UNAUTHORIZED
        }
    }
}
