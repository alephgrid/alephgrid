//! Cluster mode (backlog E11.1; checklist 11.01–11.03).
//!
//! **Access changes.** Nodes tell each other when access changed, so a revocation on one node
//! reaches the others' verified token caches at once instead of after their 30-second limit.
//! Each node is started with its own address (`--cluster-node URL`), its peers'
//! (`--cluster-peers URL,URL`) and the peers' ticket keys (`--cluster-trust FILE`, their
//! `/.well-known/alephgrid/keys.json` documents merged into `{"keys": [...]}`). When a change
//! of access happens here (`Auth::bump`), the node posts a ticket with scope `epoch` to every
//! peer's `/internal/cluster/epoch`; a peer that verifies it bumps its own epoch without
//! passing it on. A lost message delays a revocation by at most the cache limit (30 s).
//!
//! **One control database.** With `--control-db postgres://…` every node reads and writes the
//! same users, sessions, spaces, grants, OAuth tokens, receipts and replay sets, so a person
//! signed in on one node is signed in on all, behind any load balancer.
//!
//! **One node per workbook.** A workbook's files live on the node that made it, recorded in
//! `workbook_placement`. A request for a workbook another node holds (`/api/workbooks/{id}…`,
//! `/api/trash/{id}…`, `/ws/{id}`, and MCP calls that name it) is passed to that node
//! unchanged, which authenticates and authorizes it itself; the header `X-Alephgrid-Hop`
//! stops it from being passed on again. Workbook lists merge every node's.

use std::sync::OnceLock;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use crate::state::Shared;

/// Set on a request one node passes to another: it is never passed on again.
pub const HOP: &str = "x-alephgrid-hop";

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
    register_local(state);
    let tickets = state.auth.tickets.as_ref().ok_or_else(|| anyhow::anyhow!("cluster mode needs the ticket key"))?;
    if let Some(f) = &cluster.trust_file {
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(f)?)?;
        let n = tickets.trust(&doc)?;
        tracing::info!("cluster: trusting {} from {}", alephgrid_core::words::counted(n as u64, "peer ticket key"), f.display());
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

// ------------------------------------------------------------- workbook placement

/// Record every workbook on this node's disk as living here (at start).
fn register_local(state: &Shared) {
    if state.config.control_db.is_none() {
        return;
    }
    match state.list_all() {
        Ok(all) => {
            for w in &all {
                state.place_local(&w.meta.id);
            }
            if let Ok(trash) = state.trash() {
                for w in &trash {
                    state.place_local(&w.meta.id);
                }
            }
            tracing::info!("cluster: {} recorded on this node", alephgrid_core::words::counted(all.len() as u64, "workbook"));
        }
        Err(e) => tracing::warn!("cluster: could not list this node's workbooks: {e:#}"),
    }
}

/// Whether this server shares its control database with other nodes.
fn shared(state: &Shared) -> bool {
    state.config.cluster.is_some() && state.config.control_db.is_some()
}

/// The workbook a path names, if it is one of the workbook-scoped routes.
pub fn workbook_of(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/api/workbooks/").or_else(|| path.strip_prefix("/api/trash/")).or_else(|| path.strip_prefix("/ws/"))?;
    let id = rest.split('/').next()?;
    (!id.is_empty()).then_some(id)
}

/// The node that holds `workbook`, when it is another node; `None` means here (or nowhere).
pub fn owner(state: &Shared, workbook: &str) -> Option<String> {
    let me = &state.config.cluster.as_ref()?.node;
    if !shared(state) || !crate::state::valid_id(workbook) || state.workbook_space(workbook).is_ok() {
        return None;
    }
    let node = state.auth.store.placement(workbook).ok()??;
    (node != *me).then_some(node)
}

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| reqwest::Client::builder().connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(900)).redirect(reqwest::redirect::Policy::none()).build().expect("an HTTP client"))
}

fn hop_by_hop(name: &HeaderName) -> bool {
    // `Host` is kept: the owning node checks it against the public address, like here.
    matches!(name.as_str(), "connection" | "keep-alive" | "proxy-authenticate" | "proxy-authorization" | "te" | "trailer" | "transfer-encoding" | "upgrade" | "content-length")
}

/// Middleware: pass requests for a workbook another node holds to that node.
pub async fn route(State(state): State<Shared>, req: Request, next: Next) -> Response {
    if !shared(&state) || req.headers().contains_key(HOP) {
        return next.run(req).await;
    }
    let Some(id) = workbook_of(req.uri().path()).map(str::to_string) else { return next.run(req).await };
    let s = state.clone();
    let node = tokio::task::spawn_blocking(move || owner(&s, &id)).await.ok().flatten();
    match node {
        None => next.run(req).await,
        Some(node) if req.uri().path().starts_with("/ws/") => proxy_ws(state, node, req).await,
        Some(node) => proxy_http(&node, req).await,
    }
}

/// The client's address, for the `X-Forwarded-For` the owning node sees.
fn client_ip(parts: &axum::http::request::Parts) -> Option<String> {
    parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip().to_string())
}

async fn proxy_http(node: &str, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let url = format!("{}{}", node.trim_end_matches('/'), parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/"));
    let mut rb = client().request(parts.method.clone(), &url);
    for (k, v) in parts.headers.iter() {
        if !hop_by_hop(k) {
            rb = rb.header(k, v);
        }
    }
    rb = rb.header(HOP, "1");
    if let Some(ip) = client_ip(&parts) {
        let prior = parts.headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()).map(|p| format!("{p}, ")).unwrap_or_default();
        rb = rb.header("x-forwarded-for", format!("{prior}{ip}"));
    }
    rb = rb.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    match rb.send().await {
        Ok(r) => {
            let mut out = Response::builder().status(r.status());
            for (k, v) in r.headers() {
                if !hop_by_hop(k) {
                    out = out.header(k, v);
                }
            }
            out.body(Body::from_stream(r.bytes_stream())).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Err(e) => {
            tracing::warn!("cluster: {node} unreachable for {}: {e}", parts.uri.path());
            (StatusCode::BAD_GATEWAY, axum::Json(serde_json::json!({ "error": "the server that holds this workbook is unreachable; try again shortly" }))).into_response()
        }
    }
}

async fn proxy_ws(state: Shared, node: String, req: Request) -> Response {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let (mut parts, _body) = req.into_parts();
    let upgrade = match axum::extract::ws::WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(u) => u,
        Err(e) => return e.into_response(),
    };
    let base = node.trim_end_matches('/').replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    let url = format!("{base}{}", parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/"));
    let Ok(mut up) = url.into_client_request() else { return StatusCode::BAD_GATEWAY.into_response() };
    for name in [header::COOKIE, header::AUTHORIZATION, header::ORIGIN, header::USER_AGENT, header::SEC_WEBSOCKET_PROTOCOL] {
        if let Some(v) = parts.headers.get(&name) {
            up.headers_mut().insert(name, v.clone());
        }
    }
    for (k, v) in parts.headers.iter() {
        if k.as_str().starts_with("x-alephgrid-") {
            up.headers_mut().insert(k.clone(), v.clone());
        }
    }
    up.headers_mut().insert(HeaderName::from_static(HOP), axum::http::HeaderValue::from_static("1"));
    if let Some(ip) = client_ip(&parts).and_then(|ip| axum::http::HeaderValue::from_str(&ip).ok()) {
        up.headers_mut().insert(HeaderName::from_static("x-forwarded-for"), ip);
    }
    let (upstream, resp) = match tokio_tungstenite::connect_async(up).await {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("cluster: WebSocket to {node} failed: {e}");
            return (StatusCode::BAD_GATEWAY, "the server that holds this workbook is unreachable").into_response();
        }
    };
    let upgrade = match resp.headers().get(header::SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok()) {
        Some(p) => upgrade.protocols([p.to_string()]),
        None => upgrade,
    };
    upgrade.on_upgrade(move |socket| pump(socket, upstream))
}

/// Copy messages both ways until either side closes.
async fn pump(client: axum::extract::ws::WebSocket, upstream: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>) {
    use axum::extract::ws::Message as A;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    use tokio_tungstenite::tungstenite::protocol::CloseFrame as UpClose;
    use tokio_tungstenite::tungstenite::Message as U;
    let (mut cs, mut cr) = client.split();
    let (mut us, mut ur) = upstream.split();
    let up = async {
        while let Some(Ok(m)) = cr.next().await {
            let m = match m {
                A::Text(t) => U::Text(t.as_str().to_string().into()),
                A::Binary(b) => U::Binary(b),
                A::Ping(b) => U::Ping(b),
                A::Pong(b) => U::Pong(b),
                A::Close(f) => U::Close(f.map(|f| UpClose { code: CloseCode::from(f.code), reason: f.reason.as_str().to_string().into() })),
            };
            if us.send(m).await.is_err() {
                break;
            }
        }
        let _ = us.close().await;
    };
    let down = async {
        while let Some(Ok(m)) = ur.next().await {
            let m = match m {
                U::Text(t) => A::Text(t.as_str().to_string().into()),
                U::Binary(b) => A::Binary(b),
                U::Ping(b) => A::Ping(b),
                U::Pong(b) => A::Pong(b),
                U::Close(f) => A::Close(f.map(|f| axum::extract::ws::CloseFrame { code: u16::from(f.code), reason: f.reason.as_str().to_string().into() })),
                U::Frame(_) => continue,
            };
            if cs.send(m).await.is_err() {
                break;
            }
        }
        let _ = cs.close().await;
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

/// The workbook an MCP request names (a tool's `workbook` argument, or a workbook resource).
fn mcp_workbook(msg: &Value) -> Option<String> {
    let params = msg.get("params")?;
    if let Some(w) = params.get("arguments").and_then(|a| a.get("workbook")).and_then(Value::as_str) {
        return Some(w.to_string());
    }
    params.get("uri").and_then(Value::as_str).and_then(|u| u.strip_prefix("alephgrid://workbooks/")).map(str::to_string)
}

/// Pass an MCP request to the node that holds the workbook it names, if another node does.
/// Called before the request is authenticated, so the owning node checks the token (and any
/// DPoP proof) exactly once.
pub async fn forward_mcp(state: &Shared, headers: &HeaderMap, body: &axum::body::Bytes) -> Option<Response> {
    if !shared(state) || headers.contains_key(HOP) {
        return None;
    }
    let msg: Value = serde_json::from_slice(body).ok()?;
    let id = mcp_workbook(&msg)?;
    let s = state.clone();
    let node = tokio::task::spawn_blocking(move || owner(&s, &id)).await.ok().flatten()?;
    let mut rb = client().post(format!("{}/mcp", node.trim_end_matches('/')));
    for (k, v) in headers.iter() {
        if !hop_by_hop(k) {
            rb = rb.header(k, v);
        }
    }
    let r = match rb.header(HOP, "1").body(body.clone()).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("cluster: MCP request for {node} failed: {e}");
            return Some((StatusCode::BAD_GATEWAY, axum::Json(serde_json::json!({ "jsonrpc": "2.0", "id": msg.get("id"), "error": { "code": -32603, "message": "the server that holds this workbook is unreachable" } }))).into_response());
        }
    };
    let mut out = Response::builder().status(r.status());
    for (k, v) in r.headers() {
        if !hop_by_hop(k) {
            out = out.header(k, v);
        }
    }
    Some(out.body(Body::from_stream(r.bytes_stream())).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response()))
}

/// The workbooks the other nodes hold that this request's principal may see: each peer's
/// `GET /api/workbooks`, with the same credentials, merged. A peer that does not answer is
/// left out (and logged).
pub async fn peer_workbooks(state: &Shared, headers: &HeaderMap) -> Vec<Value> {
    let Some(c) = state.config.cluster.as_ref().filter(|_| shared(state) && !headers.contains_key(HOP)) else { return Vec::new() };
    let calls = c.peers.iter().map(|peer| {
        let mut rb = client().get(format!("{}/api/workbooks", peer.trim_end_matches('/'))).timeout(Duration::from_secs(5));
        for name in [header::COOKIE, header::AUTHORIZATION, header::ORIGIN, header::HOST] {
            if let Some(v) = headers.get(&name) {
                rb = rb.header(name, v);
            }
        }
        for (k, v) in headers.iter() {
            if k.as_str().starts_with("x-alephgrid-") {
                rb = rb.header(k, v);
            }
        }
        let peer = peer.clone();
        async move {
            match rb.header(HOP, "1").send().await {
                Ok(r) if r.status().is_success() => r.json::<Vec<Value>>().await.unwrap_or_default(),
                Ok(r) => {
                    tracing::warn!("cluster: {peer} refused the workbook list ({})", r.status());
                    Vec::new()
                }
                Err(e) => {
                    tracing::warn!("cluster: {peer} unreachable for the workbook list: {e}");
                    Vec::new()
                }
            }
        }
    });
    futures_util::future::join_all(calls).await.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workbook_routes_name_their_workbook() {
        assert_eq!(workbook_of("/api/workbooks/wb1/changesets"), Some("wb1"));
        assert_eq!(workbook_of("/api/workbooks/wb1"), Some("wb1"));
        assert_eq!(workbook_of("/ws/wb2"), Some("wb2"));
        assert_eq!(workbook_of("/api/trash/wb3/restore"), Some("wb3"));
        assert_eq!(workbook_of("/api/workbooks"), None);
        assert_eq!(workbook_of("/api/spaces/s1"), None);
    }

    #[test]
    fn mcp_requests_name_their_workbook() {
        let m = serde_json::json!({ "method": "tools/call", "params": { "name": "query", "arguments": { "workbook": "wb9" } } });
        assert_eq!(mcp_workbook(&m).as_deref(), Some("wb9"));
        let r = serde_json::json!({ "method": "resources/read", "params": { "uri": "alephgrid://workbooks/wb8" } });
        assert_eq!(mcp_workbook(&r).as_deref(), Some("wb8"));
        assert_eq!(mcp_workbook(&serde_json::json!({ "method": "tools/list" })), None);
    }
}
