//! Request and reply shapes of the gateways that call a pre-execution hook
//! (docs/INTEGRATIONS.md). Each adapter turns its gateway's request into a [`Call`] and a
//! [`Decision`] into the reply that gateway understands; [`super::hooks`] decides.
//!
//! What each shape can say differs: some gateways can replace the tool's result (the agent
//! then reads "pending changeset <id>" as the tool's answer), others can only allow or refuse
//! with a message (a pending changeset is then a refusal whose message names it). Requests
//! that are not tool calls (listings, results on the way back) are let through untouched.

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use serde_json::{json, Value};

/// A tool call as the hook core sees it.
#[derive(Debug, Clone)]
pub struct Call {
    pub tool: String,
    pub args: Value,
    /// The gateway's id for this call (stable across its retries), if it has one.
    pub call_id: Option<String>,
    /// The person or account the gateway acts for, as the gateway reports it.
    pub user: Option<String>,
    /// The agent or client, as the gateway reports it.
    pub agent: Option<String>,
    /// A session or trace id from the gateway.
    pub trace: Option<String>,
}

/// What the hook answers.
#[derive(Debug, Clone)]
pub enum Decision {
    Allow,
    Deny(String),
    /// The write became a changeset; the tool did not run.
    Pending { changeset: String, workbook: String, state: String, review_url: String, message: String, view: Value },
}

impl Decision {
    pub fn kind(&self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Deny(_) => "deny",
            Decision::Pending { .. } => "pending",
        }
    }

    fn message(&self) -> String {
        match self {
            Decision::Allow => String::new(),
            Decision::Deny(m) => m.clone(),
            Decision::Pending { message, .. } => message.clone(),
        }
    }

    /// What an agent reads as a tool result.
    fn structured(&self) -> Value {
        match self {
            Decision::Pending { changeset, workbook, state, review_url, message, view } => json!({
                "changeset": changeset, "workbook": workbook, "state": state, "review_url": review_url, "note": message,
                "authorization_details": view.get("authorization_details").cloned().unwrap_or(Value::Null),
            }),
            Decision::Deny(m) => json!({ "error": m }),
            Decision::Allow => json!({}),
        }
    }

    /// An MCP `CallToolResult` carrying the decision.
    fn tool_result(&self) -> Value {
        json!({ "content": [{ "type": "text", "text": self.message() }], "structuredContent": self.structured(), "isError": matches!(self, Decision::Deny(_)) })
    }
}

/// Gateways a hook can speak for.
pub const ADAPTERS: &[&str] = &["generic", "arcade", "docker", "obot", "contextforge", "agentcore", "composio", "wrap"];

/// Whether the gateway signs its requests with a shared secret.
pub fn signs(adapter: &str) -> bool {
    matches!(adapter, "generic" | "obot" | "composio")
}

/// Whether the gateway can only put a secret in the hook's URL (it sends no headers of ours).
pub fn key_in_url(adapter: &str) -> bool {
    matches!(adapter, "docker" | "contextforge")
}

/// Whether the owner pastes the gateway's own signing secret (it makes the secret, not us).
pub fn gateway_makes_secret(adapter: &str) -> bool {
    matches!(adapter, "composio" | "obot")
}

/// The outcome of checking a signature.
pub enum Signed {
    /// Valid; `replay_key` is accepted once, `at` (seconds) must be recent.
    Valid { replay_key: Option<String>, at: Option<u64> },
    Invalid,
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok()).map(str::trim)
}

fn hex_eq(a: &str, b: &str) -> bool {
    crate::auth::same(&a.to_ascii_lowercase(), &b.to_ascii_lowercase())
}

/// Check the gateway's signature of `body` with `secret`.
pub fn signature(adapter: &str, h: &HeaderMap, body: &[u8], secret: &[u8]) -> Signed {
    match adapter {
        // `X-Alephgrid-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of "t.body">`.
        "generic" => {
            let Some(v) = header(h, "x-alephgrid-signature") else { return Signed::Invalid };
            let (mut t, mut sig) = (None, None);
            for part in v.split(',') {
                match part.trim().split_once('=') {
                    Some(("t", x)) => t = x.parse::<u64>().ok(),
                    Some(("v1", x)) => sig = Some(x.to_string()),
                    _ => {}
                }
            }
            let (Some(t), Some(sig)) = (t, sig) else { return Signed::Invalid };
            let mut data = format!("{t}.").into_bytes();
            data.extend_from_slice(body);
            if hex_eq(&super::hmac_hex(secret, &data), &sig) {
                Signed::Valid { replay_key: Some(sig), at: Some(t) }
            } else {
                Signed::Invalid
            }
        }
        // Hex HMAC-SHA256 of the body (an optional `sha256=` prefix).
        "obot" => {
            let Some(v) = header(h, "x-obot-signature-256") else { return Signed::Invalid };
            let v = v.strip_prefix("sha256=").unwrap_or(v);
            if hex_eq(&super::hmac_hex(secret, body), v) {
                Signed::Valid { replay_key: None, at: None }
            } else {
                Signed::Invalid
            }
        }
        // Standard-Webhooks style: `webhook-signature: v1,<base64 HMAC-SHA256 of "id.ts.body">`,
        // the key being the secret's bytes as given; several space-separated entries allowed.
        "composio" => {
            let (Some(id), Some(ts), Some(sigs)) = (header(h, "webhook-id"), header(h, "webhook-timestamp"), header(h, "webhook-signature")) else { return Signed::Invalid };
            let Ok(t) = ts.parse::<u64>() else { return Signed::Invalid };
            let mut data = format!("{id}.{ts}.").into_bytes();
            data.extend_from_slice(body);
            let want = base64::engine::general_purpose::STANDARD.encode(super::hmac_raw(secret, &data));
            if sigs.split_whitespace().filter_map(|s| s.strip_prefix("v1,")).any(|s| crate::auth::same(s, &want)) {
                Signed::Valid { replay_key: Some(id.to_string()), at: Some(t) }
            } else {
                Signed::Invalid
            }
        }
        _ => Signed::Invalid,
    }
}

fn s(v: &Value) -> Option<String> {
    match v {
        Value::String(x) if !x.is_empty() => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn object(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Object(_)) => v.cloned().unwrap_or_default(),
        _ => json!({}),
    }
}

/// The `sub` of a bearer JWT the gateway passed on (already checked by the gateway; used only
/// to say who the call was for).
fn jwt_subject(h: &Value) -> Option<String> {
    let auth = h.as_object()?.iter().find(|(k, _)| k.eq_ignore_ascii_case("authorization"))?.1.as_str()?;
    let token = auth.split_whitespace().nth(1)?;
    let claims = token.split('.').nth(1)?;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(claims.trim_end_matches('=')).ok()?;
    serde_json::from_slice::<Value>(&raw).ok()?.get("sub").and_then(Value::as_str).map(str::to_string)
}

/// A JSON-RPC `tools/call` message as a call (None for any other message).
fn jsonrpc_call(m: &Value) -> Option<Call> {
    if m.get("method").and_then(Value::as_str) != Some("tools/call") {
        return None;
    }
    let p = m.get("params")?;
    Some(Call { tool: p.get("name")?.as_str()?.to_string(), args: object(p.get("arguments")), call_id: None, user: None, agent: None, trace: None })
}

/// The gateway's request as a call; `Ok(None)` when it is not a tool call about to run.
pub fn parse(adapter: &str, b: &Value, h: &HeaderMap) -> Result<Option<Call>, String> {
    let bad = |what: &str| format!("the request is not a {adapter} hook request: {what}");
    match adapter {
        // `alephgrid wrap` posts the generic shape too (it normally uses /wrap/v1/call).
        "generic" | "wrap" => {
            let tool = b.get("tool").and_then(Value::as_str).ok_or_else(|| bad("tool is missing"))?;
            Ok(Some(Call {
                tool: tool.to_string(),
                args: object(b.get("arguments")),
                call_id: s(&b["call_id"]),
                user: s(&b["user"]),
                agent: s(&b["agent"]),
                trace: s(&b["trace"]).or_else(|| header(h, "traceparent").map(str::to_string)),
            }))
        }
        // PreHookRequest: execution_id, tool {name, toolkit, version}, inputs, context.
        "arcade" => {
            let tool = &b["tool"];
            let name = tool.get("name").and_then(Value::as_str).ok_or_else(|| bad("tool.name is missing"))?;
            let full = match tool.get("toolkit").and_then(Value::as_str) {
                Some(t) if !t.is_empty() => format!("{t}.{name}"),
                _ => name.to_string(),
            };
            let ctx = &b["context"];
            Ok(Some(Call {
                tool: full,
                args: object(b.get("inputs")),
                call_id: s(&b["execution_id"]),
                user: s(&ctx["user_id"]),
                agent: s(&ctx["agent"]["id"]).or_else(|| s(&ctx["api_key_id"])),
                trace: s(&ctx["gateway_id"]),
            }))
        }
        // The gateway's CallToolRequest, marshalled with Go field names (Params.name, …).
        "docker" => {
            let p = b.get("Params").or_else(|| b.get("params")).ok_or_else(|| bad("Params is missing"))?;
            let name = p.get("name").or_else(|| p.get("Name")).and_then(Value::as_str).ok_or_else(|| bad("Params.name is missing"))?;
            Ok(Some(Call { tool: name.to_string(), args: object(p.get("arguments").or_else(|| p.get("Arguments"))), call_id: None, user: None, agent: None, trace: None }))
        }
        // The bare JSON-RPC message, in both directions; only requests to call a tool count.
        "obot" => Ok(jsonrpc_call(b)),
        // An MCP request to this hook acting as the plugin's server; only `invoke_hook` for
        // `tool_pre_invoke` is a call (see [`answer`] for the rest of the protocol).
        "contextforge" => {
            if b.get("method").and_then(Value::as_str) != Some("tools/call") || b["params"]["name"].as_str() != Some("invoke_hook") {
                return Ok(None);
            }
            let a = &b["params"]["arguments"];
            if a["hook_type"].as_str() != Some("tool_pre_invoke") {
                return Ok(None);
            }
            let name = a["payload"]["name"].as_str().ok_or_else(|| bad("payload.name is missing"))?;
            let g = &a["context"]["global_context"];
            Ok(Some(Call {
                tool: name.to_string(),
                args: object(a["payload"].get("args")),
                call_id: s(&g["request_id"]),
                user: s(&g["user_context"]["email"]).or_else(|| s(&g["user"])),
                agent: s(&g["server_id"]),
                trace: s(&g["request_id"]),
            }))
        }
        // The interceptor's input event, forwarded as is by a small function (see docs).
        "agentcore" => {
            let req = &b["mcp"]["gatewayRequest"];
            let body = match req.get("body") {
                Some(Value::Object(_)) => req["body"].clone(),
                _ => b["mcp"]["rawGatewayRequest"]["body"].as_str().and_then(|x| serde_json::from_str(x).ok()).unwrap_or(Value::Null),
            };
            let Some(mut c) = jsonrpc_call(&body) else { return Ok(None) };
            let headers = &req["headers"];
            let session = headers.as_object().and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case("mcp-session-id"))).and_then(|(_, v)| v.as_str()).map(str::to_string);
            c.call_id = match (&session, s(&body["id"])) {
                (Some(sess), Some(id)) => Some(format!("{sess}:{id}")),
                _ => None,
            };
            c.trace = session;
            c.user = jwt_subject(headers).or_else(|| s(&req["context"]["identity"]["awsPrincipalArn"]));
            Ok(Some(c))
        }
        // composio.session_hook.before_execute: metadata and data.tool_call (or a proxied
        // HTTP request, named `proxy.<toolkit>`).
        "composio" => {
            let m = &b["metadata"];
            let d = &b["data"];
            let (tool, args) = match d["type"].as_str() {
                Some("proxy_execute") => {
                    let r = &d["http_request"];
                    (format!("proxy.{}", r["toolkit_slug"].as_str().unwrap_or("unknown")), json!({ "method": r["method"], "endpoint": r["endpoint"], "parameters": r["parameters"] }))
                }
                _ => {
                    let t = &d["tool_call"];
                    (t["tool_slug"].as_str().ok_or_else(|| bad("data.tool_call.tool_slug is missing"))?.to_string(), object(t.get("arguments")))
                }
            };
            Ok(Some(Call { tool, args, call_id: s(&m["tool_call_id"]), user: s(&m["user_id"]), agent: s(&m["project_id"]), trace: s(&m["session_id"]) }))
        }
        other => Err(format!("unknown gateway {other}")),
    }
}

fn plugin_config(name: &str) -> Value {
    json!({
        "name": name, "kind": "external", "description": "Turns writes into Alephgrid changesets for a person to approve; lets reads through.",
        "author": "Alephgrid", "version": env!("CARGO_PKG_VERSION"), "hooks": ["tool_pre_invoke"], "tags": ["approval", "changesets"],
        "mode": "sequential", "priority": 10, "conditions": [], "config": {},
    })
}

fn rpc(id: &Value, result: Value) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

fn text_result(v: Value) -> Value {
    json!({ "content": [{ "type": "text", "text": v.to_string() }], "isError": false })
}

/// The reply to the gateway for a decision (`call`: the parsed call, when there was one).
pub fn answer(adapter: &str, b: &Value, call: Option<&Call>, d: &Decision) -> Response {
    let message = d.message();
    match adapter {
        "arcade" => match d {
            Decision::Allow => Json(json!({ "code": "OK" })).into_response(),
            _ => Json(json!({ "code": "CHECK_FAILED", "error_message": message })).into_response(),
        },
        // An empty body lets the tool run; any other body is the tool's result.
        "docker" => match d {
            Decision::Allow => StatusCode::OK.into_response(),
            _ => Json(d.tool_result()).into_response(),
        },
        // 2xx accepts; anything else refuses, with the body as the reason the agent sees.
        "obot" => match d {
            Decision::Allow => StatusCode::OK.into_response(),
            _ => (StatusCode::FORBIDDEN, [(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], message).into_response(),
        },
        "contextforge" => {
            let id = b.get("id").cloned().unwrap_or(Value::Null);
            match b.get("method").and_then(Value::as_str) {
                None => StatusCode::ACCEPTED.into_response(),
                Some("initialize") => rpc(&id, json!({ "protocolVersion": b["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"), "capabilities": { "tools": { "listChanged": false } }, "serverInfo": { "name": "alephgrid-hook", "version": env!("CARGO_PKG_VERSION") } })),
                Some("ping") => rpc(&id, json!({})),
                Some("tools/list") => rpc(&id, json!({ "tools": [
                    { "name": "get_plugin_config", "description": "This plugin's configuration", "inputSchema": { "type": "object", "properties": { "name": { "type": "string" } } } },
                    { "name": "invoke_hook", "description": "Decide on a tool call before it runs", "inputSchema": { "type": "object" } },
                ] })),
                Some("tools/call") if b["params"]["name"].as_str() == Some("get_plugin_config") => {
                    rpc(&id, text_result(plugin_config(b["params"]["arguments"]["name"].as_str().unwrap_or("Alephgrid"))))
                }
                Some("tools/call") => {
                    let plugin = b["params"]["arguments"]["plugin_name"].clone();
                    let result = match (call, d) {
                        (_, Decision::Allow) | (None, _) => json!({ "continue_processing": true }),
                        (Some(_), Decision::Pending { changeset, .. }) => json!({ "continue_processing": false, "violation": { "reason": format!("Pending changeset {changeset}"), "description": message, "code": "PENDING_CHANGESET", "details": d.structured() } }),
                        (Some(_), Decision::Deny(_)) => json!({ "continue_processing": false, "violation": { "reason": "Refused by Alephgrid", "description": message, "code": "ALEPHGRID_DENY" } }),
                    };
                    rpc(&id, text_result(json!({ "plugin_name": plugin, "result": result })))
                }
                Some(m) if m.starts_with("notifications/") => StatusCode::ACCEPTED.into_response(),
                Some(m) => Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("method {m} is not supported") } })).into_response(),
            }
        }
        // Allow: the request goes on as it came. Otherwise the gateway answers at once with a
        // tool result (the target is not called).
        "agentcore" => {
            let req = &b["mcp"]["gatewayRequest"];
            let body = match req.get("body") {
                Some(Value::Object(_)) => req["body"].clone(),
                _ => b["mcp"]["rawGatewayRequest"]["body"].as_str().and_then(|x| serde_json::from_str(x).ok()).unwrap_or(Value::Null),
            };
            match d {
                Decision::Allow => Json(json!({ "interceptorOutputVersion": "1.0", "mcp": { "transformedGatewayRequest": { "body": body } } })).into_response(),
                _ => Json(json!({ "interceptorOutputVersion": "1.0", "mcp": { "transformedGatewayResponse": { "statusCode": 200, "body": { "jsonrpc": "2.0", "id": body.get("id").cloned().unwrap_or(Value::Null), "result": d.tool_result() } } } })).into_response(),
            }
        }
        "composio" => match d {
            Decision::Allow => Json(json!({ "action": "continue" })).into_response(),
            _ => Json(json!({ "action": "block", "message": message })).into_response(),
        },
        _ => {
            let mut v = json!({ "decision": d.kind() });
            if !message.is_empty() {
                v["message"] = json!(message);
            }
            if let Decision::Pending { .. } = d {
                if let Some(o) = d.structured().as_object() {
                    for (k, x) in o {
                        v[k] = x.clone();
                    }
                }
            }
            Json(v).into_response()
        }
    }
}

/// What the owner does on the gateway's side (shown once, with the secret).
pub fn setup_note(adapter: &str, auth: &str) -> String {
    let secret = match auth {
        "bearer" if key_in_url(adapter) => "Add ?key=<secret> to the hook URL (this gateway sends no headers of its own).",
        "bearer" => "Send the secret as Authorization: Bearer <secret>.",
        "hmac" => "Sign each request with the secret (see https://github.com/alephgrid/alephgrid/blob/main/docs/INTEGRATIONS.md for this gateway's header).",
        _ => "Your TLS proxy forwards the gateway's verified client certificate.",
    };
    let gateway = match adapter {
        "arcade" => "Add a contextual access extension with this URL as its base and enable only the pre-execution hook (path /pre), failing closed.",
        "docker" => "Start the gateway with --interceptor=before:http:<hook URL>?key=<secret> (it works over stdio).",
        "obot" => "Add an HTTP webhook filter for tools/call with this URL and paste its signing secret here.",
        "contextforge" => "Add an external plugin with hooks [tool_pre_invoke], mode sequential, on_error fail, and mcp.url set to the hook URL.",
        "agentcore" => "Deploy the small REQUEST interceptor function from https://github.com/alephgrid/alephgrid/blob/main/docs/INTEGRATIONS.md; it forwards the event here and returns the answer.",
        "wrap" => "Start the MCP server under governance: alephgrid wrap --server <this server's URL> --token <secret> -- <the server's command>. See https://github.com/alephgrid/alephgrid/blob/main/docs/INTEGRATIONS.md, \"Wrap any MCP server\".",
        "composio" => "Set the project's tool execution webhook to this URL, add a before_execute hook with fallback_action block, and paste the webhook secret here.",
        _ => "POST {tool, arguments, call_id, user} as JSON before each tool call.",
    };
    format!("{gateway} {secret}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending() -> Decision {
        Decision::Pending { changeset: "cs1".into(), workbook: "w1".into(), state: "pending".into(), review_url: "https://g/review/w1/cs1".into(), message: "Pending changeset cs1".into(), view: json!({}) }
    }

    #[test]
    fn each_gateway_shape_parses() {
        let h = HeaderMap::new();
        let a = parse("arcade", &json!({ "execution_id": "e1", "tool": { "name": "ExecuteQuery", "toolkit": "Postgres" }, "inputs": { "sql": "select 1" }, "context": { "user_id": "u@x" } }), &h).unwrap().unwrap();
        assert_eq!((a.tool.as_str(), a.call_id.as_deref(), a.user.as_deref()), ("Postgres.ExecuteQuery", Some("e1"), Some("u@x")));
        let d = parse("docker", &json!({ "Session": {}, "Params": { "_meta": {}, "name": "query", "arguments": { "sql": "x" } }, "Extra": null }), &h).unwrap().unwrap();
        assert_eq!(d.tool, "query");
        assert!(parse("obot", &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), &h).unwrap().is_none());
        assert_eq!(parse("obot", &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "search", "arguments": { "q": 1 } } }), &h).unwrap().unwrap().tool, "search");
        let c = parse("contextforge", &json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "invoke_hook", "arguments": {
            "hook_type": "tool_pre_invoke", "plugin_name": "P", "payload": { "name": "get_weather", "args": { "city": "Paris" } },
            "context": { "global_context": { "request_id": "r1", "user": "alice@x" } } } } }), &h).unwrap().unwrap();
        assert_eq!((c.tool.as_str(), c.user.as_deref()), ("get_weather", Some("alice@x")));
        let g = parse("agentcore", &json!({ "interceptorInputVersion": "1.0", "mcp": { "gatewayRequest": { "headers": { "Mcp-Session-Id": "s1" }, "body": { "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "db___update", "arguments": {} } } } } }), &h).unwrap().unwrap();
        assert_eq!((g.tool.as_str(), g.call_id.as_deref()), ("db___update", Some("s1:4")));
        let k = parse("composio", &json!({ "id": "msg_1", "metadata": { "user_id": "user_123", "tool_call_id": "tc_1", "session_id": "trs_1" }, "data": { "type": "tool_execute", "tool_call": { "tool_slug": "GMAIL_SEND_EMAIL", "arguments": { "to": "a" } } } }), &h).unwrap().unwrap();
        assert_eq!((k.tool.as_str(), k.call_id.as_deref()), ("GMAIL_SEND_EMAIL", Some("tc_1")));
    }

    #[test]
    fn signatures_follow_each_gateway() {
        let body = br#"{"a":1}"#;
        let mut h = HeaderMap::new();
        h.insert("x-obot-signature-256", super::super::hmac_hex(b"s3cret", body).parse().unwrap());
        assert!(matches!(signature("obot", &h, body, b"s3cret"), Signed::Valid { .. }));
        assert!(matches!(signature("obot", &h, body, b"other"), Signed::Invalid));
        let mut h = HeaderMap::new();
        let mac = base64::engine::general_purpose::STANDARD.encode(super::super::hmac_raw(b"whsec_abc", br#"msg_1.1700000000.{"a":1}"#));
        h.insert("webhook-id", "msg_1".parse().unwrap());
        h.insert("webhook-timestamp", "1700000000".parse().unwrap());
        h.insert("webhook-signature", format!("v1,bogus v1,{mac}").parse().unwrap());
        assert!(matches!(signature("composio", &h, body, b"whsec_abc"), Signed::Valid { at: Some(1700000000), .. }));
        let mut h = HeaderMap::new();
        h.insert("x-alephgrid-signature", format!("t=5,v1={}", super::super::hmac_hex(b"k", b"5.{\"a\":1}")).parse().unwrap());
        assert!(matches!(signature("generic", &h, body, b"k"), Signed::Valid { at: Some(5), .. }));
        assert!(matches!(signature("arcade", &h, body, b"k"), Signed::Invalid));
    }

    #[tokio::test]
    async fn answers_speak_each_gateway() {
        async fn json_of(r: Response) -> (StatusCode, Value) {
            let status = r.status();
            let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            (status, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).unwrap_or(Value::String(String::from_utf8_lossy(&b).into())) })
        }
        let (_, v) = json_of(answer("arcade", &json!({}), None, &pending())).await;
        assert_eq!(v["code"], "CHECK_FAILED");
        assert_eq!(json_of(answer("docker", &json!({}), None, &Decision::Allow)).await.1, Value::Null);
        let (_, v) = json_of(answer("docker", &json!({}), None, &pending())).await;
        assert_eq!(v["structuredContent"]["changeset"], "cs1");
        assert_eq!(v["isError"], false);
        assert_eq!(json_of(answer("obot", &json!({}), None, &pending())).await.0, StatusCode::FORBIDDEN);
        let (_, v) = json_of(answer("composio", &json!({}), None, &Decision::Deny("no".into()))).await;
        assert_eq!(v, json!({ "action": "block", "message": "no" }));
        let event = json!({ "mcp": { "gatewayRequest": { "body": { "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "t" } } } } });
        let (_, v) = json_of(answer("agentcore", &event, None, &Decision::Allow)).await;
        assert_eq!(v["mcp"]["transformedGatewayRequest"]["body"]["id"], 4);
        let (_, v) = json_of(answer("agentcore", &event, None, &pending())).await;
        assert_eq!(v["mcp"]["transformedGatewayResponse"]["body"]["result"]["structuredContent"]["changeset"], "cs1");
        let call = Call { tool: "t".into(), args: json!({}), call_id: None, user: None, agent: None, trace: None };
        let rq = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "invoke_hook", "arguments": { "plugin_name": "P" } } });
        let (_, v) = json_of(answer("contextforge", &rq, Some(&call), &pending())).await;
        let inner: Value = serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(inner["result"]["violation"]["code"], "PENDING_CHANGESET");
    }
}
