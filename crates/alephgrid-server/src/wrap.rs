//! `alephgrid wrap -- <command>`: put any stdio MCP server under governance without changing
//! it (docs/INTEGRATIONS.md, "Wrap any MCP server").
//!
//! The agent's MCP client starts `alephgrid wrap` instead of the server. Wrap starts the
//! server as its child and relays MCP between them, line by line:
//!
//! * `tools/list`: the child's tools, each write tool's description with one more line, and
//!   `changeset_status` added;
//! * `tools/call`: wrap asks the Alephgrid server first (`POST /wrap/v1/call`, with a wrap
//!   hook's token). The hook's rules decide: a read runs in the child unchanged; a write the
//!   rules map becomes a changeset and the agent gets its id and review link, and the call
//!   never reaches the child; anything else is refused. When Alephgrid cannot be reached,
//!   nothing runs (fail closed);
//! * everything else (initialize, pings, resources, prompts, notifications, requests the
//!   child makes of the client and their answers) passes through.
//!
//! After a person approves, Alephgrid applies the change itself, through its own change path
//! (a workbook, or a linked table and its write-back), never through the child. For that to
//! be the only way in, give the wrapped server read-only database credentials.
//!
//! The relay handles JSON-RPC batches (one array back for each array in), cancellations
//! (`notifications/cancelled`, both ways), a time limit on each request to the child, the
//! child's stderr (passed through), and shutdown (stdin closes: the child's stdin closes, it
//! gets five seconds, then it is killed).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// The line added to the description of a tool whose calls become changesets.
pub const WRITE_NOTE: &str = "Writes become proposals that a person approves; you get a changeset id.";
/// The line added to the description of a tool Alephgrid refuses.
pub const DENY_NOTE: &str = "Alephgrid refuses calls to this tool here.";
/// The tool wrap adds.
pub const STATUS_TOOL: &str = "changeset_status";

/// `alephgrid wrap [--server URL] --token TOKEN [--dry-run] -- COMMAND [ARGS…]`.
#[derive(Parser, Debug)]
#[command(name = "alephgrid wrap", about = "Run a stdio MCP server under Alephgrid's governance: reads pass through, writes become changesets a person approves.")]
pub struct WrapCli {
    /// The Alephgrid server's address.
    #[arg(long, env = "ALEPHGRID_URL", default_value = "http://127.0.0.1:7878")]
    pub server: String,
    /// The wrap hook's token (agw_…), shown once when a space owner makes a hook with the
    /// adapter "wrap".
    #[arg(long, env = "ALEPHGRID_WRAP_TOKEN", hide_env_values = true)]
    pub token: String,
    /// Print how each of the server's tools would be treated, then exit.
    #[arg(long)]
    pub dry_run: bool,
    /// Seconds the wrapped server has to answer one request.
    #[arg(long, default_value_t = 120)]
    pub timeout: u64,
    /// The MCP server to run, after `--`.
    #[arg(last = true, required = true, num_args = 1..)]
    pub command: Vec<String>,
}

/// Entry point: `args` are the words after `wrap`.
pub async fn command(args: Vec<String>) -> Result<()> {
    let cli = WrapCli::parse_from(std::iter::once("alephgrid wrap".to_string()).chain(args));
    let gov = Gov::new(&cli)?;
    if cli.dry_run {
        return dry_run(&cli, &gov).await;
    }
    let code = relay(&cli, gov).await?;
    std::process::exit(code);
}

// ------------------------------------------------------------------ JSON-RPC

/// What one JSON-RPC message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Request,
    Notification,
    Response,
    Invalid,
}

pub fn kind(v: &Value) -> Kind {
    let Some(o) = v.as_object() else { return Kind::Invalid };
    match (o.get("method").map(Value::is_string), o.get("id")) {
        (Some(true), Some(id)) if id.is_string() || id.is_number() => Kind::Request,
        (Some(true), None) => Kind::Notification,
        (None, Some(_)) if o.contains_key("result") || o.contains_key("error") => Kind::Response,
        _ => Kind::Invalid,
    }
}

fn key(id: &Value) -> String {
    id.to_string()
}

pub fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// A tool result with a message.
pub fn tool_text(text: &str, structured: Value, is_error: bool) -> Value {
    let mut v = json!({ "content": [{ "type": "text", "text": text }], "isError": is_error });
    if !structured.is_null() {
        v["structuredContent"] = structured;
    }
    v
}

/// What a response from the child needs before it goes to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    Plain,
    Initialize,
    ToolsList,
}

struct Batch {
    open: usize,
    out: Vec<Value>,
}

/// Which requests wait for an answer, and the batches their answers go back in (pure).
#[derive(Default)]
pub struct Router {
    waiting: HashMap<String, (Value, Expect, Option<u64>, u64)>,
    batches: HashMap<u64, Batch>,
    next: u64,
}

impl Router {
    /// A batch of `n` messages that each get an answer.
    pub fn batch(&mut self, n: usize) -> u64 {
        self.next += 1;
        self.batches.insert(self.next, Batch { open: n, out: Vec::new() });
        self.next
    }

    /// A request went to the child; the number tells this request from a later one that
    /// reuses its id.
    pub fn expect(&mut self, id: &Value, expect: Expect, batch: Option<u64>) -> u64 {
        self.next += 1;
        self.waiting.insert(key(id), (id.clone(), expect, batch, self.next));
        self.next
    }

    /// The child answered `id`: what it was, if it was still waiting.
    pub fn take(&mut self, id: &Value) -> Option<(Expect, Option<u64>)> {
        self.waiting.remove(&key(id)).map(|(_, e, b, _)| (e, b))
    }

    /// Request `n` (from [`Router::expect`]) ran out of time: its batch, if it still waits.
    pub fn expire(&mut self, id: &Value, n: u64) -> Option<Option<u64>> {
        if self.waiting.get(&key(id)).is_some_and(|w| w.3 == n) {
            return self.waiting.remove(&key(id)).map(|w| w.2);
        }
        None
    }

    pub fn is_waiting(&self, id: &Value) -> bool {
        self.waiting.contains_key(&key(id))
    }

    /// An answer for the agent: sent now, or held until its batch is complete.
    pub fn emit(&mut self, answer: Value, batch: Option<u64>) -> Option<Value> {
        let Some(b) = batch else { return Some(answer) };
        let done = {
            let Some(x) = self.batches.get_mut(&b) else { return Some(answer) };
            x.out.push(answer);
            x.open = x.open.saturating_sub(1);
            x.open == 0
        };
        done.then(|| Value::Array(self.batches.remove(&b).map(|x| x.out).unwrap_or_default()))
    }

    /// A request of a batch ends with no answer (cancelled): the batch may be complete.
    pub fn settle(&mut self, batch: u64) -> Option<Value> {
        let x = self.batches.get_mut(&batch)?;
        x.open = x.open.saturating_sub(1);
        if x.open > 0 {
            return None;
        }
        let out = self.batches.remove(&batch).map(|x| x.out).unwrap_or_default();
        (!out.is_empty()).then_some(Value::Array(out))
    }

    /// Everything still waiting (the child stopped).
    pub fn drain(&mut self) -> Vec<(Value, Option<u64>)> {
        self.waiting.drain().map(|(_, (id, _, b, _))| (id, b)).collect()
    }
}

/// The child's tool listing for the agent: write tools say so, refused tools say so, and
/// `changeset_status` is added on the last page. `treatments` maps a tool to its treatment
/// (`POST /wrap/v1/tools`).
pub fn annotate_tools(result: &mut Value, treatments: &HashMap<String, Value>) {
    let last = result.get("nextCursor").is_none_or(Value::is_null);
    let Some(tools) = result.get_mut("tools").and_then(Value::as_array_mut) else { return };
    tools.retain(|t| t["name"] != STATUS_TOOL);
    for t in tools.iter_mut() {
        let Some(name) = t["name"].as_str() else { continue };
        let Some(tr) = treatments.get(name) else { continue };
        let line = if tr["writes"] == true {
            WRITE_NOTE
        } else if tr["treatment"] == "deny" {
            DENY_NOTE
        } else {
            continue;
        };
        let d = t["description"].as_str().unwrap_or("").trim_end().to_string();
        t["description"] = json!(if d.is_empty() { line.to_string() } else { format!("{d}\n\n{line}") });
    }
    if last {
        tools.push(status_tool());
    }
}

fn status_tool() -> Value {
    json!({
        "name": STATUS_TOOL,
        "description": "The state of a changeset that a write through this server became (pending, applied, rejected, reverted), with its review link. Writes here become proposals that a person approves.",
        "inputSchema": { "type": "object", "properties": {
            "changeset": { "type": "string", "description": "The changeset id a write returned." },
            "workbook": { "type": "string", "description": "Its workbook, if known." },
        }, "required": ["changeset"] },
        "annotations": { "readOnlyHint": true, "title": "Changeset status" },
    })
}

/// What Alephgrid answered for a call: run it in the child, or this tool result.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Run,
    Answer(Value),
}

/// The server's answer (`decision`: allow, deny or pending) as a verdict.
pub fn verdict(answer: &Value) -> Verdict {
    let message = answer["message"].as_str().unwrap_or("").to_string();
    match answer["decision"].as_str() {
        Some("allow") => Verdict::Run,
        Some("pending") => {
            let mut s = json!({});
            for k in ["changeset", "workbook", "state", "review_url", "note"] {
                if let Some(x) = answer.get(k) {
                    s[k] = x.clone();
                }
            }
            Verdict::Answer(tool_text(&message, s, false))
        }
        Some("deny") => Verdict::Answer(tool_text(&message, json!({ "error": message }), true)),
        _ => Verdict::Answer(tool_text("Alephgrid gave no decision for this call, so it did not run.", Value::Null, true)),
    }
}

// ------------------------------------------------------------------ Alephgrid

struct Gov {
    http: reqwest::Client,
    base: String,
    token: String,
    session: String,
}

impl Gov {
    fn new(cli: &WrapCli) -> Result<Gov> {
        let base = cli.server.trim_end_matches('/').to_string();
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            bail!("--server is the Alephgrid server's http(s) address");
        }
        if !cli.token.starts_with(crate::integrations::wrap::TOKEN_PREFIX) {
            bail!("--token is a wrap hook's token (agw_…): a space owner makes a hook with the adapter \"wrap\"");
        }
        Ok(Gov {
            http: reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?,
            base,
            token: cli.token.clone(),
            session: format!("wrap-{}", crate::auth::random_id()),
        })
    }

    async fn post(&self, path: &str, body: &Value) -> Result<(u16, Value)> {
        let r = self.http.post(format!("{}{path}", self.base)).bearer_auth(&self.token).json(body).send().await.map_err(|e| anyhow!("Alephgrid at {} could not be reached: {e}", self.base))?;
        let status = r.status().as_u16();
        let text = r.text().await?;
        Ok((status, serde_json::from_str(&text).unwrap_or(json!({ "error": text }))))
    }

    async fn treatments(&self, tools: &[Value]) -> Result<Value> {
        let list: Vec<Value> = tools.iter().map(|t| json!({ "name": t["name"], "annotations": t.get("annotations").cloned().unwrap_or(Value::Null) })).collect();
        let (status, v) = self.post("/wrap/v1/tools", &json!({ "tools": list })).await?;
        if status != 200 {
            bail!("Alephgrid refused the tool listing ({status}): {}", v["error"].as_str().unwrap_or(""));
        }
        Ok(v)
    }
}

// ------------------------------------------------------------------ the relay

struct Relay {
    gov: Gov,
    router: Mutex<Router>,
    /// Each tool's annotations, from the child's listings.
    tools: Mutex<HashMap<String, Value>>,
    /// The workbook of each changeset this process got.
    changesets: Mutex<HashMap<String, String>>,
    /// Decisions in flight, by request id (so a cancellation stops them).
    local: Mutex<HashMap<String, (tokio::task::AbortHandle, Option<u64>)>>,
    to_agent: mpsc::UnboundedSender<Option<Value>>,
    to_child: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    server_name: Mutex<String>,
    timeout: Duration,
}

impl Relay {
    fn agent(&self, v: Value) {
        let _ = self.to_agent.send(Some(v));
    }

    fn child(&self, v: Value) {
        if let Some(tx) = self.to_child.lock().unwrap().as_ref() {
            let _ = tx.send(v);
        }
    }

    fn emit(&self, answer: Value, batch: Option<u64>) {
        let out = self.router.lock().unwrap().emit(answer, batch);
        if let Some(v) = out {
            self.agent(v);
        }
    }

    /// A request goes to the child, with its time limit.
    fn forward(self: &Arc<Self>, msg: Value, expect: Expect, batch: Option<u64>) {
        let id = msg["id"].clone();
        let n = self.router.lock().unwrap().expect(&id, expect, batch);
        self.child(msg);
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(me.timeout).await;
            let late = me.router.lock().unwrap().expire(&id, n);
            if let Some(b) = late {
                me.child(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id, "reason": "timed out" } }));
                me.emit(error(id, -32001, &format!("the wrapped server did not answer within {} seconds", me.timeout.as_secs())), b);
            }
        });
    }

    fn on_agent(self: &Arc<Self>, v: Value) {
        match v {
            Value::Array(items) if items.is_empty() => self.agent(error(Value::Null, -32600, "an empty batch")),
            Value::Array(items) => {
                let n = items.iter().filter(|m| matches!(kind(m), Kind::Request | Kind::Invalid)).count();
                let batch = (n > 0).then(|| self.router.lock().unwrap().batch(n));
                for m in items {
                    self.on_agent_one(m, batch);
                }
            }
            m => self.on_agent_one(m, None),
        }
    }

    fn on_agent_one(self: &Arc<Self>, m: Value, batch: Option<u64>) {
        match kind(&m) {
            Kind::Invalid => self.emit(error(m.get("id").cloned().unwrap_or(Value::Null), -32600, "not a JSON-RPC 2.0 message"), batch),
            // Answers to the child's own requests, and notifications, pass through.
            Kind::Response => self.child(m),
            Kind::Notification if m["method"] == "notifications/cancelled" => self.cancel(m),
            Kind::Notification => self.child(m),
            Kind::Request => match m["method"].as_str().unwrap_or("") {
                "initialize" => self.forward(m, Expect::Initialize, batch),
                "tools/list" => self.forward(m, Expect::ToolsList, batch),
                "tools/call" => self.decide(m, batch),
                _ => self.forward(m, Expect::Plain, batch),
            },
        }
    }

    fn cancel(self: &Arc<Self>, m: Value) {
        let id = m["params"]["requestId"].clone();
        if let Some((task, batch)) = self.local.lock().unwrap().remove(&key(&id)) {
            // Asking Alephgrid: stop waiting (a proposal already recorded stays a proposal).
            task.abort();
            if let Some(b) = batch {
                if let Some(v) = self.router.lock().unwrap().settle(b) {
                    self.agent(v);
                }
            }
            return;
        }
        let waiting = self.router.lock().unwrap().take(&id);
        if let Some((_, Some(b))) = waiting {
            if let Some(v) = self.router.lock().unwrap().settle(b) {
                self.agent(v);
            }
        }
        self.child(m);
    }

    /// A tool call: ask Alephgrid, then run it in the child or answer it here.
    fn decide(self: &Arc<Self>, m: Value, batch: Option<u64>) {
        let id = m["id"].clone();
        let me = self.clone();
        let mut local = self.local.lock().unwrap();
        let task = tokio::spawn(async move {
            let name = m["params"]["name"].as_str().unwrap_or("").to_string();
            let args = m["params"].get("arguments").cloned().unwrap_or(json!({}));
            let answer = if name == STATUS_TOOL {
                Some(me.status(&args).await)
            } else {
                let annotations = me.tools.lock().unwrap().get(&name).cloned().unwrap_or(Value::Null);
                let server = me.server_name.lock().unwrap().clone();
                let body = json!({ "tool": name, "arguments": args, "annotations": annotations, "session": me.gov.session, "server": server });
                match me.gov.post("/wrap/v1/call", &body).await {
                    Ok((200, v)) => match verdict(&v) {
                        Verdict::Run => None,
                        Verdict::Answer(r) => {
                            if let (Some(cs), Some(wb)) = (v["changeset"].as_str(), v["workbook"].as_str()) {
                                me.changesets.lock().unwrap().insert(cs.to_string(), wb.to_string());
                            }
                            Some(r)
                        }
                    },
                    Ok((status, v)) => Some(tool_text(&format!("Alephgrid refused to decide on this call ({status}: {}), so it did not run.", v["error"].as_str().unwrap_or("no reason given")), Value::Null, true)),
                    Err(e) => Some(tool_text(&format!("{e:#}. The call did not run."), Value::Null, true)),
                }
            };
            // Still wanted (not cancelled while Alephgrid answered)?
            if me.local.lock().unwrap().remove(&key(&m["id"])).is_none() {
                return;
            }
            match answer {
                Some(r) => me.emit(result(m["id"].clone(), r), batch),
                None => me.forward(m, Expect::Plain, batch),
            }
        });
        local.insert(key(&id), (task.abort_handle(), batch));
    }

    async fn status(&self, args: &Value) -> Value {
        let Some(cs) = args["changeset"].as_str().filter(|s| !s.trim().is_empty()) else {
            return tool_text("Name the changeset (its id, from the write's answer).", Value::Null, true);
        };
        let wb = args["workbook"].as_str().map(str::to_string).or_else(|| self.changesets.lock().unwrap().get(cs).cloned());
        let mut body = json!({ "changeset": cs });
        if let Some(w) = wb {
            body["workbook"] = json!(w);
        }
        match self.gov.post("/wrap/v1/status", &body).await {
            Ok((200, v)) => {
                let state = v["state"].as_str().unwrap_or("unknown");
                let mut text = format!("Changeset {cs} is {state}.");
                if let Some(u) = v["review_url"].as_str() {
                    text.push_str(&format!(" Review: {u}"));
                }
                if let Some(n) = v["note"].as_str() {
                    text.push_str(&format!(" {n}"));
                }
                tool_text(&text, v, false)
            }
            Ok((404, _)) => tool_text(&format!("No changeset {cs} was proposed through this server."), Value::Null, true),
            Ok((status, v)) => tool_text(&format!("Alephgrid did not answer ({status}): {}", v["error"].as_str().unwrap_or("")), Value::Null, true),
            Err(e) => tool_text(&format!("{e:#}"), Value::Null, true),
        }
    }

    fn on_child(self: &Arc<Self>, v: Value) {
        match v {
            Value::Array(items) => {
                for m in items {
                    self.on_child_one(m);
                }
            }
            m => self.on_child_one(m),
        }
    }

    fn on_child_one(self: &Arc<Self>, mut m: Value) {
        match kind(&m) {
            Kind::Response => {
                let Some((expect, batch)) = self.router.lock().unwrap().take(&m["id"]) else { return };
                match expect {
                    Expect::Plain => self.emit(m, batch),
                    Expect::Initialize => {
                        if let Some(n) = m["result"]["serverInfo"]["name"].as_str() {
                            *self.server_name.lock().unwrap() = crate::integrations::one_line(n, 80);
                        }
                        if let Some(r) = m.get_mut("result").filter(|r| r.is_object()) {
                            let line = "Alephgrid governs this server: reads run here; writes become changesets that a person approves, and changeset_status reports on them.";
                            let had = r["instructions"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                            r["instructions"] = json!(match had {
                                Some(h) => format!("{h}\n\n{line}"),
                                None => line.to_string(),
                            });
                        }
                        self.emit(m, batch)
                    }
                    Expect::ToolsList => {
                        let me = self.clone();
                        tokio::spawn(async move {
                            let tools = m["result"]["tools"].as_array().cloned().unwrap_or_default();
                            {
                                let mut cache = me.tools.lock().unwrap();
                                for t in &tools {
                                    if let Some(n) = t["name"].as_str() {
                                        cache.insert(n.to_string(), t.get("annotations").cloned().unwrap_or(Value::Null));
                                    }
                                }
                            }
                            let mut treatments = HashMap::new();
                            match me.gov.treatments(&tools).await {
                                Ok(v) => {
                                    for t in v["tools"].as_array().into_iter().flatten() {
                                        if let Some(n) = t["name"].as_str() {
                                            treatments.insert(n.to_string(), t.clone());
                                        }
                                    }
                                }
                                // Only the descriptions suffer: every call still asks first.
                                Err(e) => eprintln!("alephgrid wrap: {e:#}"),
                            }
                            if let Some(r) = m.get_mut("result") {
                                annotate_tools(r, &treatments);
                            }
                            me.emit(m, batch);
                        });
                    }
                }
            }
            Kind::Notification => {
                if m["method"] == "notifications/tools/list_changed" {
                    self.tools.lock().unwrap().clear();
                }
                self.agent(m)
            }
            // The child's own requests of the client (sampling, roots, elicitation).
            Kind::Request => self.agent(m),
            Kind::Invalid => eprintln!("alephgrid wrap: the wrapped server sent something that is not JSON-RPC; dropped"),
        }
    }
}

/// The program to start. Windows itself finds only `.exe` files by a bare name, while npx, uvx
/// and the like are `.cmd` files: look for those where a console would.
fn program(name: &str) -> std::ffi::OsString {
    #[cfg(windows)]
    if std::path::Path::new(name).components().count() == 1 && std::path::Path::new(name).extension().is_none() {
        for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            for ext in ["exe", "cmd", "bat"] {
                let p = dir.join(format!("{name}.{ext}"));
                if p.is_file() {
                    return p.into();
                }
            }
        }
    }
    name.into()
}

fn spawn_child(cli: &WrapCli) -> Result<tokio::process::Child> {
    tokio::process::Command::new(program(&cli.command[0]))
        .args(&cli.command[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {}", cli.command[0]))
}

async fn relay(cli: &WrapCli, gov: Gov) -> Result<i32> {
    let mut child = spawn_child(cli)?;
    let mut child_in = child.stdin.take().context("the child's stdin")?;
    let child_out = child.stdout.take().context("the child's stdout")?;
    let (agent_tx, mut agent_rx) = mpsc::unbounded_channel::<Option<Value>>();
    let (child_tx, mut child_rx) = mpsc::unbounded_channel::<Value>();
    let name = std::path::Path::new(&cli.command[0]).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let me = Arc::new(Relay {
        gov,
        router: Mutex::new(Router::default()),
        tools: Mutex::new(HashMap::new()),
        changesets: Mutex::new(HashMap::new()),
        local: Mutex::new(HashMap::new()),
        to_agent: agent_tx,
        to_child: Mutex::new(Some(child_tx)),
        server_name: Mutex::new(name),
        timeout: Duration::from_secs(cli.timeout.max(1)),
    });
    // One writer each way, so lines never interleave.
    let agent_writer = tokio::spawn(async move {
        let mut out = tokio::io::stdout();
        while let Some(Some(v)) = agent_rx.recv().await {
            if out.write_all(format!("{v}\n").as_bytes()).await.is_err() || out.flush().await.is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(v) = child_rx.recv().await {
            if child_in.write_all(format!("{v}\n").as_bytes()).await.is_err() || child_in.flush().await.is_err() {
                break;
            }
        }
        // Dropping stdin here closes it: the child sees the end of its input.
    });
    let from_agent = {
        let me = me.clone();
        async move {
            let mut lines = BufReader::new(tokio::io::stdin()).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(&line) {
                    Ok(v) => me.on_agent(v),
                    Err(_) => me.agent(error(Value::Null, -32700, "not JSON")),
                }
            }
        }
    };
    let from_child = {
        let me = me.clone();
        async move {
            let mut lines = BufReader::new(child_out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(&line) {
                    Ok(v) => me.on_child(v),
                    // A server that logs to stdout: keep it out of the protocol.
                    Err(_) => eprintln!("{line}"),
                }
            }
        }
    };
    let code = tokio::select! {
        _ = async { tokio::select! { _ = from_agent => {}, _ = terminated() => {} } } => {
            // The client is done: close the child's stdin, give it five seconds, then stop it.
            me.to_child.lock().unwrap().take();
            match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
                Ok(Ok(s)) => s.code().unwrap_or(0),
                _ => {
                    let _ = child.kill().await;
                    0
                }
            }
        }
        _ = from_child => {
            let left = me.router.lock().unwrap().drain();
            for (id, b) in left {
                me.emit(error(id, -32002, "the wrapped server stopped before it answered"), b);
            }
            match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
                Ok(Ok(s)) => s.code().unwrap_or(1),
                _ => {
                    let _ = child.kill().await;
                    1
                }
            }
        }
    };
    let _ = me.to_agent.send(None);
    let _ = tokio::time::timeout(Duration::from_secs(2), agent_writer).await;
    Ok(code)
}

/// SIGTERM or Ctrl-C: stop the way the end of stdin does.
async fn terminated() {
    #[cfg(unix)]
    {
        if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_close};
        if let (Ok(mut brk), Ok(mut close)) = (ctrl_break(), ctrl_close()) {
            tokio::select! {
                _ = brk.recv() => {}
                _ = close.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

// ------------------------------------------------------------------ --dry-run

async fn dry_run(cli: &WrapCli, gov: &Gov) -> Result<()> {
    let mut child = spawn_child(cli)?;
    let mut stdin = child.stdin.take().context("the child's stdin")?;
    let mut lines = BufReader::new(child.stdout.take().context("the child's stdout")?).lines();
    let limit = Duration::from_secs(cli.timeout.max(1));
    let mut ask = async |id: u64, method: &str, params: Value| -> Result<Value> {
        stdin.write_all(format!("{}\n", json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).as_bytes()).await?;
        stdin.flush().await?;
        loop {
            let line = tokio::time::timeout(limit, lines.next_line()).await.map_err(|_| anyhow!("the server did not answer {method} within {} seconds", limit.as_secs()))??.ok_or_else(|| anyhow!("the server stopped before it answered {method}"))?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if v["id"] == id && kind(&v) == Kind::Response {
                if let Some(e) = v.get("error") {
                    bail!("the server refused {method}: {}", e["message"].as_str().unwrap_or(""));
                }
                return Ok(v["result"].clone());
            }
        }
    };
    let init = ask(1, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "alephgrid-wrap", "version": env!("CARGO_PKG_VERSION") } })).await?;
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for page in 0..50u64 {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let r = ask(2 + page, "tools/list", params).await?;
        tools.extend(r["tools"].as_array().cloned().unwrap_or_default());
        cursor = r["nextCursor"].as_str().map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    drop(stdin);
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    let _ = child.kill().await;
    let v = gov.treatments(&tools).await?;
    let server = init["serverInfo"]["name"].as_str().unwrap_or(&cli.command[0]).to_string();
    println!("{server}: {} tools, under the wrap hook \"{}\"", tools.len(), v["hook"].as_str().unwrap_or(""));
    let width = v["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).map(|n| n.chars().count()).max().unwrap_or(4).max(STATUS_TOOL.len());
    for t in v["tools"].as_array().into_iter().flatten() {
        let mut note = t["note"].as_str().unwrap_or("").to_string();
        if let Some(w) = t["workbook"].as_str() {
            note = format!("{note} (changesets in workbook {w})");
        }
        println!("  {:<width$}  {:<6}  {note}", t["name"].as_str().unwrap_or(""), t["treatment"].as_str().unwrap_or(""));
        if let Some(w) = t["warning"].as_str() {
            println!("  {:<width$}  {:<6}  warning: {w}", "", "");
        }
    }
    println!("  {STATUS_TOOL:<width$}  {:<6}  added by wrap: the state of a changeset a write became", "read");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_told_apart() {
        assert_eq!(kind(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })), Kind::Request);
        assert_eq!(kind(&json!({ "jsonrpc": "2.0", "id": "a", "method": "ping" })), Kind::Request);
        assert_eq!(kind(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })), Kind::Notification);
        assert_eq!(kind(&json!({ "jsonrpc": "2.0", "id": 1, "result": {} })), Kind::Response);
        assert_eq!(kind(&json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": 1 } })), Kind::Response);
        assert_eq!(kind(&json!({ "jsonrpc": "2.0", "id": null, "method": "x" })), Kind::Invalid);
        assert_eq!(kind(&json!({ "jsonrpc": "2.0", "id": 1 })), Kind::Invalid);
        assert_eq!(kind(&json!(5)), Kind::Invalid);
    }

    #[test]
    fn batches_go_back_as_one_array() {
        let mut r = Router::default();
        let b = r.batch(3);
        r.expect(&json!(1), Expect::Plain, Some(b));
        let two = r.expect(&json!("two"), Expect::ToolsList, Some(b));
        // A timer for another request with the same id does nothing.
        assert_eq!(r.expire(&json!("two"), two + 100), None);
        // A local answer waits for the rest of its batch.
        assert_eq!(r.emit(json!({ "id": 3 }), Some(b)), None);
        assert_eq!(r.take(&json!("two")), Some((Expect::ToolsList, Some(b))));
        assert_eq!(r.take(&json!("two")), None, "an answer is taken once");
        assert_eq!(r.emit(json!({ "id": "two" }), Some(b)), None);
        assert_eq!(r.take(&json!(1)), Some((Expect::Plain, Some(b))));
        let out = r.emit(json!({ "id": 1 }), Some(b)).unwrap();
        assert_eq!(out.as_array().unwrap().len(), 3);
        // Outside a batch, an answer goes now.
        assert_eq!(r.emit(json!({ "id": 9 }), None), Some(json!({ "id": 9 })));
        // A cancelled request settles its batch without an answer.
        let b = r.batch(2);
        r.expect(&json!(5), Expect::Plain, Some(b));
        assert_eq!(r.emit(json!({ "id": 6 }), Some(b)), None);
        assert!(r.take(&json!(5)).is_some());
        assert_eq!(r.settle(b), Some(json!([{ "id": 6 }])));
        // A request runs out of time once.
        let n = r.expect(&json!(8), Expect::Plain, None);
        assert_eq!(r.expire(&json!(8), n), Some(None));
        assert_eq!(r.expire(&json!(8), n), None);
        // What is left when the child stops.
        r.expect(&json!(7), Expect::Plain, None);
        assert!(r.is_waiting(&json!(7)));
        assert_eq!(r.drain(), vec![(json!(7), None)]);
    }

    #[test]
    fn listings_mark_writes_and_add_changeset_status() {
        let mut res = json!({ "tools": [
            { "name": "query", "description": "Run a read-only query", "annotations": { "readOnlyHint": true } },
            { "name": "execute_sql", "description": "Run SQL" },
            { "name": "drop_everything" },
            { "name": "changeset_status", "description": "the child's own" },
        ] });
        let t: HashMap<String, Value> = [
            ("query".to_string(), json!({ "treatment": "read", "writes": false })),
            ("execute_sql".to_string(), json!({ "treatment": "sql", "writes": true })),
            ("drop_everything".to_string(), json!({ "treatment": "deny", "writes": false })),
        ]
        .into_iter()
        .collect();
        annotate_tools(&mut res, &t);
        let tools = res["tools"].as_array().unwrap();
        assert_eq!(tools[0]["description"], "Run a read-only query", "reads pass unchanged");
        assert_eq!(tools[1]["description"], format!("Run SQL\n\n{WRITE_NOTE}"));
        assert_eq!(tools[2]["description"], DENY_NOTE);
        assert_eq!(tools.len(), 4);
        assert_eq!(tools[3]["name"], STATUS_TOOL);
        assert_eq!(tools[3]["annotations"]["readOnlyHint"], true);
        // Not the last page: no tool added yet.
        let mut page = json!({ "tools": [], "nextCursor": "p2" });
        annotate_tools(&mut page, &HashMap::new());
        assert_eq!(page["tools"], json!([]));
    }

    #[test]
    fn decisions_become_tool_results() {
        assert_eq!(verdict(&json!({ "decision": "allow" })), Verdict::Run);
        let Verdict::Answer(p) = verdict(&json!({ "decision": "pending", "message": "Pending changeset c1", "changeset": "c1", "workbook": "w", "state": "pending", "review_url": "http://x/review/w/c1" })) else { panic!() };
        assert_eq!((p["isError"].as_bool(), p["structuredContent"]["changeset"].as_str()), (Some(false), Some("c1")));
        assert_eq!(p["content"][0]["text"], "Pending changeset c1");
        let Verdict::Answer(d) = verdict(&json!({ "decision": "deny", "message": "No." })) else { panic!() };
        assert_eq!(d["isError"], true);
        // Anything else fails closed.
        let Verdict::Answer(x) = verdict(&json!({})) else { panic!() };
        assert_eq!(x["isError"], true);
    }
}
