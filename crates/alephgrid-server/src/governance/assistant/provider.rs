//! The one place that talks to a model provider for the assistant. A [`Provider`] owns its
//! address (a constant here, never a setting and never something a person typed), the shape of
//! its requests and its words for errors; [`super`] owns the conversation, the tools and every
//! decision about what may be sent.

use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{json, Value};
use ts_rs::TS;

/// A model a person can choose.
#[derive(Debug, Clone, Copy, Serialize, TS)]
pub struct AssistantModel {
    pub id: &'static str,
    pub name: &'static str,
    /// What it is good for, in a few words.
    pub about: &'static str,
}

/// A tool as the provider is told about it.
#[derive(Debug, Clone)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// One request: the whole conversation so far. `messages` are in the provider's own format
/// (made by the functions of [`Provider`]) and are only ever added to.
pub struct Ask<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub tools: &'a [Tool],
    pub messages: &'a [Value],
    pub max_tokens: u32,
}

/// What arrives while an answer is being written.
#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// `None`: what arrived is not a JSON object.
    pub input: Option<Value>,
}

/// Why an answer ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// It is complete.
    Done,
    /// It wants tools run.
    Tools,
    /// It reached the length limit of one answer.
    Length,
    /// The provider declined to answer.
    Declined,
    Other(String),
}

#[derive(Debug, Clone)]
pub struct Reply {
    /// The provider's message, to send back unchanged with the next request.
    pub message: Value,
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub stop: Stop,
    /// Tokens of the conversation as sent, and of the answer.
    pub tokens_in: u64,
    pub tokens_out: u64,
}

/// What went wrong, in words for the person. Never holds the key.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderError(pub String);

/// The result of one tool, for [`Provider::tool_results`].
pub struct ToolOutput {
    pub id: String,
    pub text: String,
    pub failed: bool,
}

pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// The models offered, the default first.
    fn models(&self) -> &'static [AssistantModel];
    /// Where a person finds a key, for the settings page.
    fn key_page(&self) -> &'static str;
    /// Why this cannot be a key of this provider, if so.
    fn check_key(&self, key: &str) -> Result<(), String>;
    /// Add what a person wrote. After tool results that no answer followed (it was stopped, or
    /// the provider failed) it joins them, so that the turns alternate.
    fn add_user(&self, messages: &mut Vec<Value>, text: &str);
    /// An answer that was cut off: only its words.
    fn cut_message(&self, text: &str) -> Value;
    fn tool_results(&self, results: &[ToolOutput]) -> Value;
    /// Send the conversation and read the answer as it is written. Dropping the future ends
    /// the request.
    fn send<'a>(&'a self, key: &'a str, ask: Ask<'a>, on: &'a mut (dyn FnMut(Delta) + Send)) -> BoxFuture<'a, Result<Reply, ProviderError>>;
}

/// The providers a person can enter a key for.
pub fn all() -> Vec<std::sync::Arc<dyn Provider>> {
    vec![std::sync::Arc::new(Anthropic::new())]
}

// --------------------------------------------------------------- Anthropic

const ANTHROPIC: &str = "https://api.anthropic.com";
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Nothing arrives for this long: the connection is taken as lost.
const SILENCE: Duration = Duration::from_secs(180);
/// The longest one answer may take.
const LONGEST: Duration = Duration::from_secs(15 * 60);
/// The most bytes read of one answer.
const MOST_BYTES: usize = 32 << 20;
const TRIES: usize = 3;

const ANTHROPIC_MODELS: &[AssistantModel] = &[
    AssistantModel { id: "claude-opus-5-6", name: "Claude Opus 5.6", about: "Best for work with several steps" },
    AssistantModel { id: "claude-sonnet-5-6", name: "Claude Sonnet 5.6", about: "Quicker, and costs less" },
    AssistantModel { id: "claude-haiku-5-5", name: "Claude Haiku 5.5", about: "Quickest, for short questions" },
];

pub struct Anthropic {
    base: String,
}

impl Default for Anthropic {
    fn default() -> Self {
        Self::new()
    }
}

impl Anthropic {
    pub fn new() -> Anthropic {
        Anthropic { base: ANTHROPIC.into() }
    }

    /// A stand-in on this machine that answers with recorded replies, for tests and for trying
    /// the screens. Not in release builds.
    #[cfg(debug_assertions)]
    pub fn stand_in(port: u16) -> Anthropic {
        Anthropic { base: format!("http://127.0.0.1:{port}") }
    }

    fn client() -> Result<&'static reqwest::Client, ProviderError> {
        static CLIENT: std::sync::OnceLock<Option<reqwest::Client>> = std::sync::OnceLock::new();
        CLIENT
            .get_or_init(|| {
                reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(10)).read_timeout(SILENCE).timeout(LONGEST).build().ok()
            })
            .as_ref()
            .ok_or_else(|| ProviderError("The server could not prepare a secure connection to Anthropic.".into()))
    }

    fn body(ask: &Ask) -> Value {
        let mut body = json!({
            "model": ask.model,
            "max_tokens": ask.max_tokens,
            "stream": true,
            "system": ask.system,
            "messages": ask.messages,
            "output_config": { "effort": "medium" },
            // The conversation so far is read from the provider's cache, not paid for again.
            "cache_control": { "type": "ephemeral" },
        });
        if !ask.tools.is_empty() {
            body["tools"] = ask.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.schema })).collect();
        }
        body
    }

    async fn open(&self, key: &str, ask: &Ask<'_>) -> Result<reqwest::Response, ProviderError> {
        let mut secret = reqwest::header::HeaderValue::from_str(key).map_err(|_| ProviderError("The saved key is not one Anthropic can read. Enter it again in the assistant’s settings.".into()))?;
        secret.set_sensitive(true);
        let body = Self::body(ask).to_string();
        let mut tried = 0;
        loop {
            tried += 1;
            let sent = Self::client()?
                .post(format!("{}/v1/messages", self.base))
                .header("x-api-key", secret.clone())
                .header("anthropic-version", ANTHROPIC_VERSION)
                .header("content-type", "application/json")
                .body(body.clone())
                .send()
                .await;
            let (wait, problem) = match sent {
                Ok(r) if r.status().is_success() => return Ok(r),
                Ok(r) => {
                    let status = r.status().as_u16();
                    let after = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
                    let text = crate::integrations::net::capped(r).await.unwrap_or_default();
                    let said = serde_json::from_slice::<Value>(&text).ok().and_then(|v| v["error"]["message"].as_str().map(str::to_string)).unwrap_or_default();
                    let problem = refused(status, &said, key);
                    if status != 429 && status < 500 || after.is_some_and(|s| s > 20) {
                        return Err(problem);
                    }
                    (after, problem)
                }
                Err(e) if e.is_connect() => (None, ProviderError("Anthropic could not be reached. Check this server’s internet connection.".into())),
                Err(_) => return Err(lost()),
            };
            if tried >= TRIES {
                return Err(problem);
            }
            tokio::time::sleep(Duration::from_secs(wait.unwrap_or(if tried == 1 { 1 } else { 4 }))).await;
        }
    }
}

fn lost() -> ProviderError {
    ProviderError("The connection to Anthropic was lost before the answer was complete. Send your message again.".into())
}

/// An answer that is not a success, in plain words.
fn refused(status: u16, said: &str, key: &str) -> ProviderError {
    // The provider's own words help only when the request itself was at fault.
    let said: String = said.replace(key, "(key)").chars().filter(|c| !c.is_control()).take(300).collect();
    ProviderError(match status {
        401 => "Anthropic does not accept this key. Enter a new one in the assistant’s settings.".into(),
        402 => "Your Anthropic account has no credit left for this. Add credit there, then send your message again.".into(),
        404 => "Your Anthropic account cannot use this model. Choose another one in the assistant’s settings.".into(),
        413 => "This chat is too long for Anthropic. Start a new one.".into(),
        429 => "Your Anthropic account reached its rate limit. Wait a minute, then send your message again.".into(),
        400 | 403 if !said.is_empty() => format!("Anthropic refused the request: {said}"),
        500.. => "Anthropic is busy or has a problem right now. Send your message again in a minute.".into(),
        _ => format!("Anthropic refused the request (HTTP {status})."),
    })
}

/// The blocks of an answer, put together from its events.
#[derive(Default)]
struct Building {
    blocks: Vec<Value>,
    /// The input of a tool call, which arrives as pieces of JSON.
    pieces: std::collections::HashMap<usize, String>,
    bad: std::collections::HashSet<usize>,
    stop: Option<String>,
    tokens_in: u64,
    tokens_out: u64,
    complete: bool,
}

impl Building {
    /// Take one event; `Some` is text to show.
    fn take(&mut self, v: &Value) -> Result<Option<String>, ProviderError> {
        let at = v["index"].as_u64().unwrap_or(0) as usize;
        match v["type"].as_str().unwrap_or("") {
            "message_start" => self.usage(&v["message"]["usage"]),
            "content_block_start" if at == self.blocks.len() => {
                self.blocks.push(v["content_block"].clone());
                if let Some(t) = v["content_block"]["text"].as_str().filter(|t| !t.is_empty()) {
                    return Ok(Some(t.to_string()));
                }
            }
            "content_block_delta" => {
                let Some(block) = self.blocks.get_mut(at) else { return Err(lost()) };
                let d = &v["delta"];
                let mut add = |key: &str| -> String {
                    let more = d[key].as_str().unwrap_or("").to_string();
                    block[key] = json!(format!("{}{more}", block[key].as_str().unwrap_or("")));
                    more
                };
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => return Ok(Some(add("text"))),
                    "thinking_delta" => drop(add("thinking")),
                    "signature_delta" => drop(add("signature")),
                    "input_json_delta" => self.pieces.entry(at).or_default().push_str(d["partial_json"].as_str().unwrap_or("")),
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(p) = self.pieces.remove(&at).filter(|p| !p.trim().is_empty()) {
                    match serde_json::from_str::<Value>(&p) {
                        Ok(input) if input.is_object() => self.blocks[at]["input"] = input,
                        _ => {
                            self.bad.insert(at);
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(s) = v["delta"]["stop_reason"].as_str() {
                    self.stop = Some(s.to_string());
                }
                self.usage(&v["usage"]);
            }
            "message_stop" => self.complete = true,
            "error" => return Err(refused(if v["error"]["type"] == "rate_limit_error" { 429 } else { 529 }, "", "\0")),
            // `ping`, and events added later.
            _ => {}
        }
        Ok(None)
    }

    fn usage(&mut self, u: &Value) {
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        self.tokens_in = self.tokens_in.max(n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens"));
        self.tokens_out = self.tokens_out.max(n("output_tokens"));
    }

    fn finish(self) -> Result<Reply, ProviderError> {
        if !self.complete {
            return Err(lost());
        }
        let calls: Vec<ToolCall> = self
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| b["type"] == "tool_use")
            .map(|(i, b)| ToolCall { id: b["id"].as_str().unwrap_or("").into(), name: b["name"].as_str().unwrap_or("").into(), input: (!self.bad.contains(&i) && b["input"].is_object()).then(|| b["input"].clone()) })
            .collect();
        let text = self.blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("");
        let stop = match self.stop.as_deref() {
            Some("tool_use") if !calls.is_empty() => Stop::Tools,
            Some("end_turn" | "stop_sequence") => Stop::Done,
            Some("max_tokens" | "model_context_window_exceeded") => Stop::Length,
            Some("refusal") => Stop::Declined,
            other => Stop::Other(other.unwrap_or("nothing").chars().take(40).collect()),
        };
        Ok(Reply { message: json!({ "role": "assistant", "content": self.blocks }), text, calls, stop, tokens_in: self.tokens_in, tokens_out: self.tokens_out })
    }
}

impl Provider for Anthropic {
    fn id(&self) -> &'static str {
        "anthropic"
    }

    fn name(&self) -> &'static str {
        "Anthropic"
    }

    fn models(&self) -> &'static [AssistantModel] {
        ANTHROPIC_MODELS
    }

    fn key_page(&self) -> &'static str {
        "platform.claude.com"
    }

    fn check_key(&self, key: &str) -> Result<(), String> {
        if !key.starts_with("sk-ant-") || key.len() < 20 || key.len() > 400 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("this is not an Anthropic API key; they start with sk-ant-".into());
        }
        Ok(())
    }

    fn add_user(&self, messages: &mut Vec<Value>, text: &str) {
        let block = json!({ "type": "text", "text": text });
        if let Some(blocks) = messages.last_mut().filter(|m| m["role"] == "user").and_then(|m| m["content"].as_array_mut()) {
            blocks.push(block);
        } else {
            messages.push(json!({ "role": "user", "content": [block] }));
        }
    }

    fn cut_message(&self, text: &str) -> Value {
        json!({ "role": "assistant", "content": [{ "type": "text", "text": text }] })
    }

    fn tool_results(&self, results: &[ToolOutput]) -> Value {
        json!({ "role": "user", "content": results.iter().map(|r| json!({ "type": "tool_result", "tool_use_id": r.id, "content": r.text, "is_error": r.failed })).collect::<Vec<_>>() })
    }

    fn send<'a>(&'a self, key: &'a str, ask: Ask<'a>, on: &'a mut (dyn FnMut(Delta) + Send)) -> BoxFuture<'a, Result<Reply, ProviderError>> {
        Box::pin(async move {
            let mut r = self.open(key, &ask).await?;
            let (mut built, mut buffer, mut read) = (Building::default(), Vec::<u8>::new(), 0usize);
            while let Some(chunk) = r.chunk().await.map_err(|_| lost())? {
                read += chunk.len();
                if read > MOST_BYTES {
                    return Err(ProviderError("The answer was too long to read.".into()));
                }
                buffer.extend_from_slice(&chunk);
                // Events are lines; only `data:` lines matter, and each holds one whole event.
                while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=end).collect();
                    let line = String::from_utf8_lossy(&line);
                    let Some(data) = line.trim_end().strip_prefix("data:") else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(data.trim_start()) else { continue };
                    if let Some(text) = built.take(&v)? {
                        on(Delta::Text(text));
                    }
                }
                if built.complete {
                    break;
                }
            }
            built.finish()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built(events: &[Value]) -> Result<Reply, ProviderError> {
        let mut b = Building::default();
        for e in events {
            b.take(e)?;
        }
        b.finish()
    }

    /// Thinking, words and a tool call in one answer: all three go back unchanged.
    #[test]
    fn an_answer_is_put_together_from_its_events() {
        let r = built(&[
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 1 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "", "signature": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "abc" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "ping" }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "Let me " } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "look." } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "read_range", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"sheet\":\"Or" } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "ders\"}" } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 25 } }),
            json!({ "type": "message_stop" }),
        ])
        .unwrap();
        assert_eq!((r.text.as_str(), r.stop, r.tokens_in, r.tokens_out), ("Let me look.", Stop::Tools, 100, 25));
        assert_eq!(r.calls, vec![ToolCall { id: "toolu_1".into(), name: "read_range".into(), input: Some(json!({ "sheet": "Orders" })) }]);
        assert_eq!(r.message["content"][0], json!({ "type": "thinking", "thinking": "", "signature": "abc" }));
        assert_eq!(r.message["content"][2]["input"], json!({ "sheet": "Orders" }));
    }

    #[test]
    fn a_broken_answer_is_not_an_answer() {
        let start = json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t", "name": "add_sheet", "input": {} } });
        let half = json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"name\": \"A" } });
        let (stop, end) = (json!({ "type": "content_block_stop", "index": 0 }), json!({ "type": "message_stop" }));
        let why = json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } });
        // The stream ended early.
        assert_eq!(built(&[start.clone(), half.clone(), stop.clone(), why.clone()]).unwrap_err(), lost());
        // The input is not JSON: the call is known, its input is not.
        assert_eq!(built(&[start, half, stop, why, end]).unwrap().calls[0].input, None);
        assert!(built(&[json!({ "type": "error", "error": { "type": "overloaded_error", "message": "x" } })]).unwrap_err().0.contains("busy"));
    }

    #[test]
    fn errors_never_hold_the_key() {
        let key = "sk-ant-secret-secret-secret";
        for status in [400, 401, 402, 403, 404, 413, 418, 429, 500, 529] {
            let e = refused(status, &format!("bad key {key} here"), key);
            assert!(!e.0.contains("secret"), "{status}: {}", e.0);
        }
    }
}
