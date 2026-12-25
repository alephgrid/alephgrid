//! OpenTelemetry spans for what agents do here (build list item 18): every agent tool call
//! (reads and proposals), every gateway hook decision, and every receipt of an applied change
//! or a decision. Off by default; `--otlp-endpoint` turns it on. Spans are sent as OTLP/HTTP
//! JSON (`POST <endpoint>/v1/traces`), batched, by one background task; if the collector is
//! down they are dropped, never queued without bound, and nothing an agent or a person does
//! waits for them.
//!
//! Names and attributes follow the OpenTelemetry semantic conventions for MCP and generative
//! AI (status: development): a tool call is a SERVER span named `tools/call <tool>` with
//! `mcp.method.name`, `gen_ai.operation.name = execute_tool`, `gen_ai.tool.name`,
//! `gen_ai.tool.call.id`, `gen_ai.agent.id` and `gen_ai.agent.name`. What the conventions do
//! not cover, the effect on data, goes in `alephgrid.*` attributes: the changeset id and state,
//! the effect digest, the receipt's sequence number and hash, the result hash of a read. No
//! values, SQL text or rows are put on spans.
//!
//! A call that carries a W3C `traceparent` continues the agent's trace, so a trace store shows
//! the agent's step and, under it, the changeset it proposed. The decision on that changeset,
//! hours later, is a span in the same trace while this process still remembers the link
//! (bounded, in memory); otherwise it starts a trace of its own and still carries the
//! changeset id.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// What the operator configured (`--otlp-endpoint`, `--otlp-header`, `--otlp-service-name`).
#[derive(Debug, Clone)]
pub struct OtlpConfig {
    /// The traces URL (`…/v1/traces`).
    pub endpoint: String,
    pub headers: Vec<(String, String)>,
    pub service: String,
}

impl OtlpConfig {
    /// The traces URL for a collector address: `…/v1/traces` is added when missing.
    pub fn traces_url(endpoint: &str) -> String {
        let e = endpoint.trim_end_matches('/');
        if e.ends_with("/v1/traces") {
            e.to_string()
        } else {
            format!("{e}/v1/traces")
        }
    }
}

/// Spans waiting to be sent (at most this many; more are dropped).
const QUEUE: usize = 4096;
/// Spans per request to the collector.
const BATCH: usize = 512;
/// How often the queue is sent.
const EVERY: Duration = Duration::from_secs(2);
/// Changesets whose proposing span is remembered (for the decision's span).
const LINKS: usize = 10_000;

/// A span's place in a trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpanContext {
    pub trace: [u8; 16],
    pub span: [u8; 8],
}

impl SpanContext {
    pub fn trace_hex(&self) -> String {
        alephgrid_auth::hex(&self.trace)
    }
    pub fn span_hex(&self) -> String {
        alephgrid_auth::hex(&self.span)
    }
    /// As a W3C `traceparent` value.
    pub fn traceparent(&self) -> String {
        format!("00-{}-{}-01", self.trace_hex(), self.span_hex())
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the operating system's random source");
    b
}

/// A W3C `traceparent` header (version 00): the caller's trace and span.
pub fn parse_traceparent(v: &str) -> Option<SpanContext> {
    let parts: Vec<&str> = v.trim().split('-').collect();
    if parts.len() < 4 || parts[0] != "00" || parts[1].len() != 32 || parts[2].len() != 16 || parts[3].len() != 2 {
        return None;
    }
    let trace: [u8; 16] = alephgrid_auth::unhex(&parts[1].to_ascii_lowercase())?.try_into().ok()?;
    let span: [u8; 8] = alephgrid_auth::unhex(&parts[2].to_ascii_lowercase())?.try_into().ok()?;
    if trace == [0; 16] || span == [0; 8] {
        return None;
    }
    Some(SpanContext { trace, span })
}

/// SERVER (a request from outside) or INTERNAL.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Internal = 1,
    Server = 2,
}

/// One finished span.
#[derive(Debug, Clone)]
pub struct Span {
    pub name: String,
    pub kind: Kind,
    pub ctx: SpanContext,
    pub parent: Option<[u8; 8]>,
    pub start_ns: u128,
    pub end_ns: u128,
    pub attrs: Vec<(String, Value)>,
    pub error: Option<String>,
}

fn now_ns() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

impl Span {
    /// A span starting now: a child of `parent` when given, else the root of a new trace.
    pub fn start(name: impl Into<String>, kind: Kind, parent: Option<SpanContext>) -> Span {
        let ctx = SpanContext { trace: parent.map(|p| p.trace).unwrap_or_else(random), span: random() };
        Span { name: name.into(), kind, ctx, parent: parent.map(|p| p.span), start_ns: now_ns(), end_ns: 0, attrs: Vec::new(), error: None }
    }

    pub fn str(&mut self, k: &str, v: impl Into<String>) -> &mut Self {
        self.attrs.push((k.to_string(), Value::String(v.into())));
        self
    }

    pub fn int(&mut self, k: &str, v: i64) -> &mut Self {
        self.attrs.push((k.to_string(), json!(v)));
        self
    }

    pub fn bool(&mut self, k: &str, v: bool) -> &mut Self {
        self.attrs.push((k.to_string(), Value::Bool(v)));
        self
    }

    pub fn fail(&mut self, message: impl Into<String>) -> &mut Self {
        self.error = Some(message.into());
        self
    }

    /// End the span now and queue it for the collector.
    pub fn end(mut self) {
        self.end_ns = now_ns().max(self.start_ns);
        if let Some(tx) = EXPORTER.get() {
            // A full queue drops the span: tracing never slows the work down.
            let _ = tx.try_send(self);
        }
    }

    /// The span as OTLP JSON.
    pub fn to_otlp(&self) -> Value {
        let attrs: Vec<Value> = self.attrs.iter().map(|(k, v)| json!({ "key": k, "value": any_value(v) })).collect();
        let mut s = json!({
            "traceId": self.ctx.trace_hex(),
            "spanId": self.ctx.span_hex(),
            "name": self.name,
            "kind": self.kind as i32,
            "startTimeUnixNano": self.start_ns.to_string(),
            "endTimeUnixNano": self.end_ns.to_string(),
            "attributes": attrs,
            "status": match &self.error { Some(m) => json!({ "code": 2, "message": m }), None => json!({ "code": 1 }) },
        });
        if let Some(p) = self.parent {
            s["parentSpanId"] = json!(alephgrid_auth::hex(&p));
        }
        s
    }
}

/// An attribute value in OTLP JSON (`intValue` is a string, as int64 is in proto3 JSON).
fn any_value(v: &Value) -> Value {
    match v {
        Value::Bool(b) => json!({ "boolValue": b }),
        Value::Number(n) if n.is_i64() || n.is_u64() => json!({ "intValue": n.to_string() }),
        Value::Number(n) => json!({ "doubleValue": n.as_f64().unwrap_or(0.0) }),
        Value::String(s) => json!({ "stringValue": s }),
        other => json!({ "stringValue": other.to_string() }),
    }
}

/// One export request for `spans`.
pub fn request(service: &str, spans: &[Span]) -> Value {
    json!({ "resourceSpans": [{
        "resource": { "attributes": [
            { "key": "service.name", "value": { "stringValue": service } },
            { "key": "service.version", "value": { "stringValue": env!("CARGO_PKG_VERSION") } },
        ] },
        "scopeSpans": [{ "scope": { "name": "alephgrid", "version": env!("CARGO_PKG_VERSION") }, "spans": spans.iter().map(Span::to_otlp).collect::<Vec<_>>() }],
    }] })
}

static EXPORTER: OnceLock<tokio::sync::mpsc::Sender<Span>> = OnceLock::new();

/// Whether spans are being exported.
pub fn enabled() -> bool {
    EXPORTER.get().is_some()
}

/// Start the exporter (once per process). Returns its task.
pub fn start(cfg: OtlpConfig) -> Option<tokio::task::JoinHandle<()>> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Span>(QUEUE);
    EXPORTER.set(tx).ok()?;
    Some(tokio::spawn(async move {
        let http = match reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(10)).build() {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("OpenTelemetry export is off: {e}");
                return;
            }
        };
        let mut warned = false;
        let mut batch: Vec<Span> = Vec::new();
        loop {
            let deadline = tokio::time::sleep(EVERY);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    s = rx.recv() => match s {
                        Some(s) => { batch.push(s); if batch.len() >= BATCH { break; } }
                        None => return,
                    },
                    _ = &mut deadline => break,
                }
            }
            if batch.is_empty() {
                continue;
            }
            let body = request(&cfg.service, &batch).to_string();
            batch.clear();
            let mut req = http.post(&cfg.endpoint).header("content-type", "application/json").body(body);
            for (k, v) in &cfg.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            match req.send().await {
                Ok(r) if r.status().is_success() => warned = false,
                Ok(r) if !warned => {
                    warned = true;
                    tracing::warn!("the OpenTelemetry collector answered {}; spans are dropped until it accepts them", r.status());
                }
                Err(e) if !warned => {
                    warned = true;
                    tracing::warn!("the OpenTelemetry collector is unreachable ({e}); spans are dropped until it is back");
                }
                _ => {}
            }
        }
    }))
}

// ------------------------------------------------------------- links

struct Links {
    by_key: HashMap<String, SpanContext>,
    order: VecDeque<String>,
}

fn links() -> &'static Mutex<Links> {
    static L: OnceLock<Mutex<Links>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(Links { by_key: HashMap::new(), order: VecDeque::new() }))
}

/// Remember the span that proposed a changeset (or produced a result), by key.
pub fn remember(key: &str, ctx: SpanContext) {
    if !enabled() {
        return;
    }
    let mut l = links().lock().unwrap();
    if l.by_key.insert(key.to_string(), ctx).is_none() {
        l.order.push_back(key.to_string());
        while l.order.len() > LINKS {
            if let Some(old) = l.order.pop_front() {
                l.by_key.remove(&old);
            }
        }
    }
}

pub fn recall(key: &str) -> Option<SpanContext> {
    links().lock().unwrap().by_key.get(key).copied()
}

/// Receipts of reads, by result handle, until the tool call's span picks them up.
fn read_receipts() -> &'static Mutex<HashMap<String, (u64, String)>> {
    static R: OnceLock<Mutex<HashMap<String, (u64, String)>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Note the ledger receipt of a read's result (no-op when export is off).
pub fn note_read_receipt(handle: &str, seq: u64, hash: &str) {
    if !enabled() {
        return;
    }
    let mut m = read_receipts().lock().unwrap();
    if m.len() > LINKS {
        m.clear();
    }
    m.insert(handle.to_string(), (seq, hash.to_string()));
}

fn take_read_receipt(handle: &str) -> Option<(u64, String)> {
    read_receipts().lock().unwrap().remove(handle)
}

// ------------------------------------------------------------- spans of agent work

/// The span of an agent's tool call, started before the call (None when export is off).
pub fn tool_span(headers: &axum::http::HeaderMap, tool: &str, call_id: &Value, connection: &str, agent_name: &str) -> Option<Span> {
    if !enabled() {
        return None;
    }
    let parent = headers.get("traceparent").and_then(|v| v.to_str().ok()).and_then(parse_traceparent);
    let mut s = Span::start(format!("tools/call {tool}"), Kind::Server, parent);
    s.str("mcp.method.name", "tools/call").str("gen_ai.operation.name", "execute_tool").str("gen_ai.tool.name", tool).str("gen_ai.tool.type", "function").str("gen_ai.agent.id", connection).str("gen_ai.agent.name", agent_name);
    match call_id {
        Value::String(x) => {
            s.str("gen_ai.tool.call.id", x.clone()).str("jsonrpc.request.id", x.clone());
        }
        Value::Number(n) => {
            s.str("gen_ai.tool.call.id", n.to_string()).str("jsonrpc.request.id", n.to_string());
        }
        _ => {}
    }
    Some(s)
}

/// What kind of error a tool call ended with. The message itself stays here: an engine error can
/// quote a cell, a parameter or the SQL, and spans carry none of these.
fn error_class(message: &str) -> &'static str {
    const ENGINE: [(&str, &str); 11] = [
        ("Conversion Error", "conversion_error"),
        ("Invalid Input Error", "invalid_input"),
        ("Out of Range Error", "out_of_range"),
        ("Parser Error", "parser_error"),
        ("Binder Error", "binder_error"),
        ("Catalog Error", "catalog_error"),
        ("Constraint Error", "constraint_error"),
        ("Out of Memory Error", "out_of_memory"),
        ("INTERRUPT Error", "interrupted"),
        ("IO Error", "io_error"),
        ("INTERNAL Error", "internal_error"),
    ];
    // The class stands before what it quotes, so the first one named is the engine's.
    ENGINE.iter().filter_map(|(text, class)| Some((message.find(text)?, *class))).min().map_or("tool_error", |(_, class)| class)
}

fn fail_with_class(s: &mut Span, message: &str) {
    let class = error_class(message);
    s.str("error.type", class).fail(class);
}

/// End a tool call's span with what came of it: a result (its handle, rows, result hash and
/// receipt), a changeset (id, state, digest, receipt), or the class of the error.
pub fn finish_tool_span(mut s: Span, workbook: Option<&str>, out: Result<&Value, &str>) {
    if let Some(w) = workbook {
        s.str("alephgrid.workbook.id", w);
    }
    match out {
        Ok(v) => {
            annotate(&mut s, v);
            if let Some(cs) = v["changeset"].as_str() {
                remember(&format!("changeset:{cs}"), s.ctx);
            }
        }
        Err(e) => {
            fail_with_class(&mut s, e)
        }
    }
    s.end();
}

/// The `alephgrid.*` attributes of a reply (a result or a changeset view).
pub fn annotate(s: &mut Span, v: &Value) {
    if let Some(h) = v["handle"].as_str() {
        s.str("alephgrid.result.handle", h);
        if let Some(r) = v.pointer("/receipt/result_sha256").and_then(Value::as_str) {
            s.str("alephgrid.result.sha256", r);
        }
        if let Some(n) = v["rows_in_result"].as_u64() {
            s.int("alephgrid.result.rows", n as i64);
        }
        if let Some((seq, hash)) = take_read_receipt(h) {
            s.int("alephgrid.receipt.seq", seq as i64).str("alephgrid.receipt.hash", hash);
        }
    }
    if let Some(cs) = v["changeset"].as_str() {
        s.str("alephgrid.changeset.id", cs);
        if let Some(st) = v["state"].as_str() {
            s.str("alephgrid.changeset.state", st);
        }
        if let Some(d) = v["digest"].as_str() {
            s.str("alephgrid.effect.digest", d);
        }
        if let Some(w) = v["workbook"].as_str() {
            s.str("alephgrid.workbook.id", w);
        }
    }
    if let (Some(seq), Some(hash)) = (v.pointer("/receipt/seq").and_then(Value::as_u64), v.pointer("/receipt/hash").and_then(Value::as_str)) {
        s.int("alephgrid.receipt.seq", seq as i64).str("alephgrid.receipt.hash", hash);
    }
}

/// The span of a receipt for an applied change or a decision: in the proposing trace when it
/// is remembered.
pub fn receipt_span(r: &crate::governance::ledger::Receipt) {
    if !enabled() || !matches!(r.kind.as_str(), "change" | "decision") {
        return;
    }
    let body: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
    let cs = body["changeset"].as_str();
    let parent = cs.and_then(|c| recall(&format!("changeset:{c}")));
    let name = match (r.kind.as_str(), body["state"].as_str()) {
        ("change", _) => "alephgrid.changeset.apply".to_string(),
        (_, Some(st)) => format!("alephgrid.changeset.{st}"),
        _ => "alephgrid.changeset.decision".to_string(),
    };
    let mut s = Span::start(name, Kind::Internal, parent);
    s.str("alephgrid.receipt.kind", r.kind.clone()).int("alephgrid.receipt.seq", r.seq as i64).str("alephgrid.receipt.hash", r.hash.clone()).str("alephgrid.receipt.kid", r.kid.clone()).str("alephgrid.actor", r.actor.clone());
    if let Some(c) = cs {
        s.str("alephgrid.changeset.id", c);
    }
    if let Some(st) = body["state"].as_str() {
        s.str("alephgrid.changeset.state", st);
    }
    if let Some(d) = body["digest"].as_str() {
        s.str("alephgrid.effect.digest", d);
    }
    if let Some(w) = &r.workbook {
        s.str("alephgrid.workbook.id", w.clone());
    }
    if let Some(p) = body["proposer"].as_str() {
        if let Some(conn) = p.strip_prefix("agent:") {
            s.str("gen_ai.agent.id", conn);
        }
    }
    s.end();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traceparent_round_trips_and_rejects_bad_values() {
        let v = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let c = parse_traceparent(v).unwrap();
        assert_eq!(c.traceparent(), v);
        assert!(parse_traceparent("00-00000000000000000000000000000000-00f067aa0ba902b7-01").is_none());
        assert!(parse_traceparent("01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7").is_none());
        assert!(parse_traceparent("garbage").is_none());
    }

    #[test]
    fn spans_encode_as_otlp_json() {
        let parent = parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01");
        let mut s = Span::start("tools/call run_query", Kind::Server, parent);
        s.str("gen_ai.tool.name", "run_query").int("alephgrid.result.rows", 3).bool("x", true);
        s.end_ns = s.start_ns + 5;
        let v = request("alephgrid", &[s]);
        let span = &v["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
        assert_eq!(span["traceId"], "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(span["parentSpanId"], "00f067aa0ba902b7");
        assert_eq!(span["kind"], 2);
        assert_eq!(span["attributes"][1]["value"]["intValue"], "3");
        assert_eq!(span["status"]["code"], 1);
    }

    #[test]
    fn a_failed_call_sends_the_class_of_its_error_only() {
        let e = "Conversion Error: Could not convert string 'Ann Smith, 12 High St' to INT32\nLINE 1: SELECT secret::INT FROM people";
        assert_eq!(error_class(e), "conversion_error");
        assert_eq!(error_class("unknown table \"people\""), "tool_error");
        assert_eq!(error_class("Conversion Error: Could not convert string 'Parser Error'"), "conversion_error");
        let mut s = Span::start("tools/call run_query".to_string(), Kind::Server, None);
        fail_with_class(&mut s, e);
        let sent = request("alephgrid", &[s]).to_string();
        assert!(sent.contains("conversion_error") && !sent.contains("Ann Smith") && !sent.contains("SELECT"), "{sent}");
    }

    #[test]
    fn traces_urls_get_their_path() {
        assert_eq!(OtlpConfig::traces_url("http://localhost:4318"), "http://localhost:4318/v1/traces");
        assert_eq!(OtlpConfig::traces_url("https://otel.example/v1/traces/"), "https://otel.example/v1/traces");
    }
}
