//! Witnesses of the receipt log (docs/SECURITY.md, "Witnesses").
//!
//! A witness is a small service the customer runs (`alephgrid witness serve`). It keeps the
//! last checkpoint it saw of each log it watches and cosigns a new checkpoint only when a
//! consistency proof shows the old one is a prefix of it (C2SP tlog-witness, with
//! `cosignature/v1` signatures). A server that rewrote history, or showed different histories
//! to different people, cannot get its checkpoint cosigned; and with `--witness-quorum N`
//! the server publishes (at `/log/checkpoint`) only checkpoints N witnesses cosigned.
//!
//! The protocol: the server posts to `<witness>/add-checkpoint`
//!
//! ```text
//! old <size the witness last cosigned>
//! <consistency proof hash, base64>
//! ...
//! (blank line)
//! <the checkpoint as a signed note>
//! ```
//!
//! The witness answers 200 with its cosignature line, 409 with its own size when `old` is not
//! it (the server retries with a proof from there), 422 when the proof fails, 403 when the
//! log's signature does not verify, 404 for a log it does not watch, 400 for anything
//! malformed. A witness behind a firewall can poll instead (`alephgrid witness poll`): it
//! fetches the published checkpoint and a proof, checks them the same way, and posts its
//! cosignature to `<server>/log/cosign`.
//!
//! The server's anchor setting can point at a witness too: `--anchor-url <witness>/anchor`
//! sends the anchor's JSON with the checkpoint and a proof, and the witness answers with its
//! cosignature (see `plane.rs`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use alephgrid_auth::merkle::{self, Hash};
use alephgrid_auth::note::{self, Checkpoint, Note, NoteSigner, NoteVerifier};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::governance::tlog;
use crate::state::Shared;

/// A witness the server sends checkpoints to (`--witness "<verifier key> <url>"`).
#[derive(Debug, Clone)]
pub struct WitnessConfig {
    /// The witness's verifier key (`name+keyid+base64(0x04 || key)`).
    pub key: String,
    /// Its name (the key's name).
    pub name: String,
    /// Where it takes checkpoints (`…/add-checkpoint`).
    pub url: String,
}

impl WitnessConfig {
    /// Parse `"<verifier key> <url>"`. The URL comes from the server's configuration only.
    pub fn parse(s: &str) -> Result<WitnessConfig> {
        let (key, url) = s.trim().split_once(char::is_whitespace).ok_or_else(|| anyhow!("--witness takes \"<verifier key> <url>\""))?;
        let v = NoteVerifier::parse(key)?;
        if v.sig_type != note::TYPE_COSIGNATURE {
            bail!("{} is not a witness key (its type is not 0x04 cosignature)", v.name);
        }
        let url = url.trim().trim_end_matches('/').to_string();
        if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") && !url.starts_with("http://localhost") {
            bail!("a witness URL must be https (http only on this machine)");
        }
        let url = if url.ends_with("/add-checkpoint") { url } else { format!("{url}/add-checkpoint") };
        Ok(WitnessConfig { key: key.to_string(), name: v.name, url })
    }

    pub fn verifier(&self) -> Result<NoteVerifier> {
        NoteVerifier::parse(&self.key)
    }
}

/// The request body of `add-checkpoint`.
pub fn request_body(old: u64, proof: &[Hash], note: &str) -> String {
    let mut s = format!("old {old}\n");
    for h in proof {
        s.push_str(&merkle::b64(h));
        s.push('\n');
    }
    s.push('\n');
    s.push_str(note);
    s
}

/// Parse an `add-checkpoint` body: `(old size, proof, signed note)`.
pub fn parse_request(body: &str) -> Result<(u64, Vec<Hash>, String)> {
    let (head, note) = body.split_once("\n\n").ok_or_else(|| anyhow!("no blank line before the checkpoint"))?;
    let mut lines = head.split('\n');
    let old = lines.next().and_then(|l| l.strip_prefix("old ")).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).ok_or_else(|| anyhow!("the first line is \"old <size>\""))?;
    let old: u64 = old.parse().context("the old size")?;
    let proof = lines.map(merkle::unb64_hash).collect::<Result<Vec<_>>>()?;
    if proof.len() > 64 {
        bail!("the consistency proof is too long");
    }
    Ok((old, proof, note.to_string()))
}

// ------------------------------------------------------------------ server side

fn record_try(state: &Shared, w: &WitnessConfig, ok: Option<u64>, error: Option<String>) -> Result<()> {
    let now = crate::auth::now_ms() as i64;
    state.auth.store.txn_retry(|c| {
        let have: Option<i64> = c.query_row("SELECT size FROM log_witnesses WHERE witness = ?", params![w.name], |r| r.get(0)).optional()?;
        if have.is_none() {
            c.execute("INSERT INTO log_witnesses (witness, size) VALUES (?, 0)", params![w.name])?;
        }
        match ok {
            Some(size) => c.execute("UPDATE log_witnesses SET size = ?, last_ok_ms = ?, last_try_ms = ?, last_error = NULL WHERE witness = ?", params![size as i64, now, now, w.name])?,
            None => c.execute("UPDATE log_witnesses SET last_try_ms = ?, last_error = ? WHERE witness = ?", params![now, error.as_deref().unwrap_or(""), w.name])?,
        };
        Ok(())
    })
}

/// Store a cosignature line of checkpoint `cp` when it verifies with a configured witness key.
/// Returns the witness's name.
pub fn accept_cosignature(state: &Shared, cp: &tlog::CheckpointRow, line: &str) -> Result<Option<String>> {
    let sig = note::Signature::parse(line.trim_end_matches('\n'))?;
    let text = Note::parse(&cp.note)?.text;
    for w in &state.config.witnesses {
        if let Some(time) = w.verifier()?.verify(&text, &sig) {
            let at = time.saturating_mul(1000) as i64;
            let line = sig.line();
            state.auth.store.txn_retry(|c| {
                let have: Option<String> = c.query_row("SELECT witness FROM log_cosignatures WHERE size = ? AND witness = ?", params![cp.size as i64, w.name], |r| r.get(0)).optional()?;
                if have.is_none() {
                    c.execute("INSERT INTO log_cosignatures (size, witness, line, at_ms) VALUES (?, ?, ?, ?)", params![cp.size as i64, w.name, line, at])?;
                }
                Ok(())
            })?;
            return Ok(Some(w.name.clone()));
        }
    }
    Ok(None)
}

fn witness_size(state: &Shared, name: &str) -> Result<u64> {
    let s: Option<i64> = state.auth.store.txn(|c| Ok(c.query_row("SELECT size FROM log_witnesses WHERE witness = ?", params![name], |r| r.get(0)).optional()?))?;
    Ok(s.unwrap_or(0).max(0) as u64)
}

fn http() -> Option<reqwest::Client> {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)).redirect(reqwest::redirect::Policy::none()).build().ok()
}

/// Send the newest checkpoint to every witness that has not cosigned it.
pub async fn push_all(state: &Shared) {
    if state.config.witnesses.is_empty() {
        return;
    }
    let st = state.clone();
    let Ok(Ok(Some(cp))) = tokio::task::spawn_blocking(move || tlog::latest(&st.auth.store)).await else { return };
    for w in state.config.witnesses.clone() {
        if cp.cosignatures.iter().any(|c| c.witness == w.name) {
            continue;
        }
        if let Err(e) = push_one(state, &w, &cp).await {
            tracing::warn!("witness {}: {e:#}", w.name);
            let (st, w2, msg) = (state.clone(), w.clone(), format!("{e:#}"));
            let _ = tokio::task::spawn_blocking(move || record_try(&st, &w2, None, Some(msg))).await;
        }
    }
}

async fn push_one(state: &Shared, w: &WitnessConfig, cp: &tlog::CheckpointRow) -> Result<()> {
    let client = http().ok_or_else(|| anyhow!("no HTTP client"))?;
    let mut old = witness_size(state, &w.name)?;
    for _ in 0..2 {
        if old > cp.size {
            bail!("the witness has seen {old} receipts, more than the newest checkpoint ({}): it may have seen another history", cp.size);
        }
        let (st, n) = (state.clone(), cp.size);
        let proof = tokio::task::spawn_blocking(move || st.auth.store.txn(|c| tlog::consistency(c, old, n))).await??;
        let res = client.post(&w.url).header("content-type", "text/plain; charset=utf-8").body(request_body(old, &proof, &cp.note)).send().await.context("unreachable")?;
        let status = res.status();
        let body = res.text().await.unwrap_or_default();
        match status.as_u16() {
            200 => {
                let mut cosigned = false;
                for line in body.lines().filter(|l| !l.trim().is_empty()) {
                    let (st, cp2, l) = (state.clone(), cp.clone(), line.to_string());
                    if tokio::task::spawn_blocking(move || accept_cosignature(&st, &cp2, &l)).await??.as_deref() == Some(w.name.as_str()) {
                        cosigned = true;
                    }
                }
                if !cosigned {
                    bail!("answered 200 without a valid cosignature from its key");
                }
                let (st, w2, n) = (state.clone(), w.clone(), cp.size);
                tokio::task::spawn_blocking(move || record_try(&st, &w2, Some(n), None)).await??;
                return Ok(());
            }
            409 => {
                let theirs: u64 = body.trim().parse().with_context(|| format!("answered 409 with {body:?}"))?;
                let (st, w2) = (state.clone(), w.clone());
                tokio::task::spawn_blocking(move || record_try(&st, &w2, Some(theirs), None)).await??;
                old = theirs;
            }
            code => bail!("answered {code}: {}", body.chars().take(200).collect::<String>()),
        }
    }
    bail!("the witness's size kept changing")
}

/// `POST /log/cosign`: a witness that polls posts the checkpoint it cosigned, as a signed note
/// carrying its cosignature line. Only configured witness keys count.
pub async fn cosign_route(axum::extract::State(state): axum::extract::State<Shared>, body: String) -> crate::http::ApiResult<axum::Json<Value>> {
    let out = crate::http::blocking(move || {
        if body.len() > 1 << 20 {
            bail!(crate::auth::bad_request("too large"));
        }
        let n = Note::parse(&body).map_err(|e| crate::auth::bad_request(format!("{e:#}")))?;
        let cp = Checkpoint::parse(&n.text).map_err(|e| crate::auth::bad_request(format!("{e:#}")))?;
        let row = tlog::at(&state.auth.store, cp.size)?.ok_or_else(|| crate::auth::not_found("no such checkpoint"))?;
        if Note::parse(&row.note)?.text != n.text {
            bail!(crate::auth::bad_request("this server signed another checkpoint at that size"));
        }
        let mut accepted = Vec::new();
        for s in &n.signatures {
            if let Some(name) = accept_cosignature(&state, &row, &s.line())? {
                accepted.push(name);
            }
        }
        if accepted.is_empty() {
            bail!(crate::auth::forbidden("no cosignature from a witness this server is configured with"));
        }
        Ok(json!({ "size": cp.size, "accepted": accepted }))
    })
    .await?;
    Ok(axum::Json(out))
}

/// The witnesses as Administration shows them.
pub fn status(state: &Shared) -> Result<Value> {
    let mut out = Vec::new();
    for w in &state.config.witnesses {
        #[allow(clippy::type_complexity)]
        let row: Option<(i64, Option<i64>, Option<i64>, Option<String>)> = state.auth.store.txn(|c| {
            Ok(c.query_row("SELECT size, last_ok_ms, last_try_ms, last_error FROM log_witnesses WHERE witness = ?", params![w.name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?)
        })?;
        let (size, ok, tried, error) = row.unwrap_or((0, None, None, None));
        out.push(json!({ "name": w.name, "url": w.url, "key": w.key, "size": size, "last_ok_ms": ok, "last_try_ms": tried, "last_error": error }));
    }
    Ok(Value::Array(out))
}

// ------------------------------------------------------------------ the witness itself

/// What a witness keeps per log.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LogState {
    /// The log's verifier key.
    key: String,
    size: u64,
    /// Root of the last checkpoint cosigned (base64), and the checkpoint.
    root: Option<String>,
    checkpoint: Option<String>,
    at_ms: Option<u64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct WitnessState {
    name: String,
    logs: BTreeMap<String, LogState>,
}

struct Witness {
    dir: PathBuf,
    signer: NoteSigner,
    state: Mutex<WitnessState>,
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join("witness.json")
}

fn load(dir: &Path) -> Result<Witness> {
    let st: WitnessState = serde_json::from_slice(&std::fs::read(state_path(dir)).with_context(|| format!("{} is not a witness directory (run alephgrid witness init)", dir.display()))?)?;
    let seed = std::fs::read(dir.join("witness.key")).context("reading witness.key")?;
    let seed: [u8; 32] = seed.try_into().map_err(|_| anyhow!("witness.key must hold 32 bytes"))?;
    let signer = NoteSigner::new(&st.name, &seed)?;
    Ok(Witness { dir: dir.to_path_buf(), signer, state: Mutex::new(st) })
}

fn save(dir: &Path, st: &WitnessState) -> Result<()> {
    crate::runtime::write_durably(&state_path(dir), &serde_json::to_vec_pretty(st)?)
}

/// Why a witness refused: the HTTP status and a message (and, for 409, its size).
#[derive(Debug)]
pub struct Refusal(pub u16, pub String);

impl Witness {
    /// Check a checkpoint against what this witness saw and cosign it (persisting it first).
    fn add(&self, old: u64, proof: &[Hash], note_text: &str) -> std::result::Result<String, Refusal> {
        let bad = |code: u16, m: String| Refusal(code, m);
        let n = Note::parse(note_text).map_err(|e| bad(400, format!("{e:#}")))?;
        let cp = Checkpoint::parse(&n.text).map_err(|e| bad(400, format!("{e:#}")))?;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let log = st.logs.get(&cp.origin).cloned().ok_or_else(|| bad(404, format!("this witness does not watch {}", cp.origin)))?;
        let v = NoteVerifier::parse(&log.key).map_err(|e| bad(500, format!("{e:#}")))?;
        if v.verify_note(&n).is_none() {
            return Err(bad(403, "the checkpoint is not signed by the log's key".into()));
        }
        if old != log.size {
            return Err(bad(409, format!("{}\n", log.size)));
        }
        if old > cp.size {
            return Err(bad(400, "the checkpoint is smaller than the one already seen".into()));
        }
        let old_root = match &log.root {
            Some(r) => merkle::unb64_hash(r).map_err(|e| bad(500, format!("{e:#}")))?,
            None => merkle::empty_root(),
        };
        if let Err(e) = merkle::check_consistency(old, cp.size, &old_root, &cp.root, proof) {
            return Err(bad(422, format!("the consistency proof fails: {e:#}")));
        }
        let entry = st.logs.get_mut(&cp.origin).expect("present");
        entry.size = cp.size;
        entry.root = Some(merkle::b64(&cp.root));
        entry.checkpoint = Some(note_text.to_string());
        entry.at_ms = Some(crate::auth::now_ms());
        save(&self.dir, &st).map_err(|e| bad(500, format!("{e:#}")))?;
        let time = crate::auth::now_ms() / 1000;
        Ok(self.signer.cosign(&n.text, time).line())
    }
}

fn http_refusal(r: Refusal) -> axum::response::Response {
    use axum::response::IntoResponse;
    let status = axum::http::StatusCode::from_u16(r.0).unwrap_or(axum::http::StatusCode::BAD_REQUEST);
    let ctype = if r.0 == 409 { "text/x.tlog.size" } else { "text/plain; charset=utf-8" };
    (status, [(axum::http::header::CONTENT_TYPE, ctype)], r.1).into_response()
}

async fn serve(dir: PathBuf, listen: String) -> Result<()> {
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    let w = std::sync::Arc::new(load(&dir)?);
    let add = {
        let w = w.clone();
        move |body: String| {
            let w = w.clone();
            async move {
                let r = tokio::task::spawn_blocking(move || -> std::result::Result<String, Refusal> {
                    let (old, proof, note) = parse_request(&body).map_err(|e| Refusal(400, format!("{e:#}")))?;
                    w.add(old, &proof, &note)
                })
                .await;
                match r {
                    Ok(Ok(line)) => ([(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], line).into_response(),
                    Ok(Err(refused)) => http_refusal(refused),
                    Err(_) => http_refusal(Refusal(500, "the witness stopped".into())),
                }
            }
        }
    };
    let anchor = {
        let w = w.clone();
        move |axum::Json(v): axum::Json<Value>| {
            let w = w.clone();
            async move {
                let r = tokio::task::spawn_blocking(move || -> std::result::Result<String, Refusal> {
                    let note = v["checkpoint"].as_str().ok_or_else(|| Refusal(400, "the anchor carries no checkpoint".into()))?;
                    let old = v["old_size"].as_u64().unwrap_or(0);
                    let proof = v["consistency"].as_array().cloned().unwrap_or_default().iter().map(|h| merkle::unb64_hash(h.as_str().unwrap_or(""))).collect::<Result<Vec<_>>>().map_err(|e| Refusal(400, format!("{e:#}")))?;
                    w.add(old, &proof, note)
                })
                .await;
                match r {
                    Ok(Ok(line)) => axum::Json(json!({ "cosignature": line })).into_response(),
                    Ok(Err(refused)) if refused.0 == 409 => (axum::http::StatusCode::CONFLICT, axum::Json(json!({ "size": refused.1.trim().parse::<u64>().unwrap_or(0) }))).into_response(),
                    Ok(Err(refused)) => http_refusal(refused),
                    Err(_) => http_refusal(Refusal(500, "the witness stopped".into())),
                }
            }
        }
    };
    let info = {
        let w = w.clone();
        move || {
            let w = w.clone();
            async move {
                let st = w.state.lock().unwrap_or_else(|e| e.into_inner());
                axum::Json(json!({ "witness": st.name, "verifier_key": w.signer.witness_key(), "logs": st.logs.iter().map(|(o, l)| json!({ "origin": o, "size": l.size, "at_ms": l.at_ms })).collect::<Vec<_>>() }))
            }
        }
    };
    let app = axum::Router::new()
        .route("/add-checkpoint", post(add))
        .route("/anchor", post(anchor))
        .route("/", get(info))
        .layer(axum::extract::DefaultBodyLimit::max(1 << 20));
    let listener = tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("binding {listen}"))?;
    println!("witness {} listening on {listen}; its key: {}", w.signer.name, w.signer.witness_key());
    axum::serve(listener, app).await?;
    Ok(())
}

/// Poll a server: fetch its published checkpoint and a consistency proof from what this
/// witness saw, check and cosign them, and post the cosignature back.
async fn poll_once(w: &Witness, server: &str) -> Result<String> {
    let client = http().ok_or_else(|| anyhow!("no HTTP client"))?;
    let base = server.trim_end_matches('/');
    let note_text = client.get(format!("{base}/log/checkpoint")).send().await?.error_for_status()?.text().await?;
    let n = Note::parse(&note_text)?;
    let cp = Checkpoint::parse(&n.text)?;
    let old = w.state.lock().unwrap_or_else(|e| e.into_inner()).logs.get(&cp.origin).map(|l| l.size).ok_or_else(|| anyhow!("this witness does not watch {}", cp.origin))?;
    if old == cp.size {
        return Ok(format!("{}: still at {old}", cp.origin));
    }
    let proof = if old == 0 || old > cp.size {
        Vec::new()
    } else {
        let p: Value = client.get(format!("{base}/log/proof/consistency?old={old}&new={}", cp.size)).send().await?.error_for_status()?.json().await?;
        p["proof"].as_array().cloned().unwrap_or_default().iter().map(|h| merkle::unb64_hash(h.as_str().unwrap_or(""))).collect::<Result<Vec<_>>>()?
    };
    // Only the log's own signatures go into the record; cosignatures of others are dropped.
    let line = w.add(old, &proof, &note_text).map_err(|r| anyhow!("refused ({}): {}", r.0, r.1.trim()))?;
    let mut back = n.clone();
    back.signatures = vec![note::Signature::parse(line.trim_end())?];
    let res = client.post(format!("{base}/log/cosign")).header("content-type", "text/plain; charset=utf-8").body(back.render()).send().await?;
    if !res.status().is_success() {
        bail!("the server did not take the cosignature: {} {}", res.status(), res.text().await.unwrap_or_default());
    }
    Ok(format!("{}: cosigned {} (was {old})", cp.origin, cp.size))
}

/// `alephgrid witness …`.
pub async fn command(args: Vec<String>) -> Result<()> {
    let usage = "usage:\n  alephgrid witness init --dir DIR --name NAME           make a witness key; prints the verifier key for --witness\n  alephgrid witness watch --dir DIR --log LOG_KEY         watch a log (its key: /.well-known/alephgrid/log.pub, verifier_key)\n  alephgrid witness serve --dir DIR [--listen ADDR]       take checkpoints (POST /add-checkpoint, /anchor); default 127.0.0.1:7880\n  alephgrid witness poll --dir DIR --server URL [--every SECONDS]   fetch, check and cosign; post the cosignature back\n  alephgrid witness show --dir DIR";
    let mut it = args.into_iter();
    let sub = it.next().ok_or_else(|| anyhow!(usage))?;
    let rest: Vec<String> = it.collect();
    let flag = |name: &str| rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1)).cloned();
    let dir = PathBuf::from(flag("--dir").ok_or_else(|| anyhow!("--dir is required\n{usage}"))?);
    match sub.as_str() {
        "init" => {
            let name = flag("--name").ok_or_else(|| anyhow!("--name is required (e.g. witness.example.com)"))?;
            if !note::valid_name(&name) {
                bail!("a witness name has no spaces and no +");
            }
            if state_path(&dir).exists() {
                bail!("{} is already a witness", dir.display());
            }
            let mut seed = zeroize::Zeroizing::new([0u8; 32]);
            getrandom::fill(&mut seed[..]).map_err(|e| anyhow!("random source: {e}"))?;
            crate::governance::ledger::write_private(&dir.join("witness.key"), &seed[..])?;
            save(&dir, &WitnessState { name: name.clone(), logs: BTreeMap::new() })?;
            let signer = NoteSigner::new(&name, &seed)?;
            println!("{}", signer.witness_key());
            eprintln!("give the line above to the server's operator: --witness \"{} https://<this witness>/\"", signer.witness_key());
            Ok(())
        }
        "watch" => {
            let key = crate::governance::ledger::log_key_text(&flag("--log").ok_or_else(|| anyhow!("--log is required"))?)?;
            let v = NoteVerifier::parse(&key)?;
            if v.sig_type != note::TYPE_ED25519 {
                bail!("a log key has type 0x01");
            }
            let w = load(&dir)?;
            let mut st = w.state.lock().unwrap();
            st.logs.entry(v.name.clone()).or_default().key = key;
            save(&dir, &st)?;
            println!("watching {}", v.name);
            Ok(())
        }
        "serve" => {
            let listen = flag("--listen").unwrap_or_else(|| "127.0.0.1:7880".into());
            serve(dir, listen).await
        }
        "poll" => {
            let server = flag("--server").ok_or_else(|| anyhow!("--server is required"))?;
            let every: u64 = flag("--every").map(|s| s.parse()).transpose().context("--every is seconds")?.unwrap_or(0);
            let w = load(&dir)?;
            {
                loop {
                    match poll_once(&w, &server).await {
                        Ok(m) => println!("{m}"),
                        Err(e) if every == 0 => return Err(e),
                        Err(e) => eprintln!("{e:#}"),
                    }
                    if every == 0 {
                        return Ok(());
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(every.max(10))).await;
                }
            }
        }
        "show" => {
            let w = load(&dir)?;
            let st = w.state.lock().unwrap();
            println!("witness {} ({})", st.name, w.signer.witness_key());
            for (o, l) in &st.logs {
                println!("  {o}: size {}{}", l.size, l.at_ms.map(|t| format!(", last cosigned {}", crate::governance::ledger::chrono_like(t))).unwrap_or_default());
            }
            Ok(())
        }
        _ => bail!(usage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_witness_cosigns_only_consistent_checkpoints() {
        let dir = tempfile::tempdir().unwrap();
        let log = NoteSigner::new("example.com/receipts", &[9u8; 32]).unwrap();
        let ws = NoteSigner::new("witness.example", &[8u8; 32]).unwrap();
        let mut logs = BTreeMap::new();
        logs.insert("example.com/receipts".to_string(), LogState { key: log.verifier_key(), ..Default::default() });
        let w = Witness { dir: dir.path().to_path_buf(), signer: NoteSigner::new("witness.example", &[8u8; 32]).unwrap(), state: Mutex::new(WitnessState { name: "witness.example".into(), logs }) };
        let leaves: Vec<Hash> = (0..9u8).map(|i| merkle::leaf_hash(&[i])).collect();
        let mut nodes = |l: u32, i: u64| -> Result<Hash> {
            let mut b = merkle::Builder::new();
            for h in &leaves[(i << l) as usize..((i + 1) << l) as usize] {
                b.push_hash(*h);
            }
            Ok(b.root())
        };
        let signed = |size: u64, root: Hash| {
            let text = Checkpoint { origin: "example.com/receipts".into(), size, root, extensions: vec![] }.body();
            Note { signatures: vec![log.sign(&text)], text }.render()
        };
        let r5 = merkle::root(&mut nodes, 5).unwrap();
        let line = w.add(0, &[], &signed(5, r5)).unwrap();
        let v = NoteVerifier::parse(&ws.witness_key()).unwrap();
        let text = Checkpoint { origin: "example.com/receipts".into(), size: 5, root: r5, extensions: vec![] }.body();
        assert!(v.verify(&text, &note::Signature::parse(line.trim_end()).unwrap()).is_some());
        // A stale old size: 409 with the witness's size.
        let r9 = merkle::root(&mut nodes, 9).unwrap();
        let e = w.add(0, &[], &signed(9, r9)).unwrap_err();
        assert_eq!((e.0, e.1.as_str()), (409, "5\n"));
        // A bad proof: 422; a good one: cosigned.
        assert_eq!(w.add(5, &[], &signed(9, r9)).unwrap_err().0, 422);
        let proof = merkle::consistency_proof(&mut nodes, 5, 9).unwrap();
        assert!(w.add(5, &proof, &signed(9, r9)).is_ok());
        // Another history of the same size is refused, and so is an unknown log or key.
        assert_eq!(w.add(9, &[], &signed(9, merkle::leaf_hash(b"x"))).unwrap_err().0, 422);
        let other = NoteSigner::new("example.com/receipts", &[7u8; 32]).unwrap();
        let text = Checkpoint { origin: "example.com/receipts".into(), size: 9, root: r9, extensions: vec![] }.body();
        assert_eq!(w.add(9, &[], &Note { signatures: vec![other.sign(&text)], text }.render()).unwrap_err().0, 403);
        let (old, p, n) = parse_request(&request_body(5, &proof, &signed(9, r9))).unwrap();
        assert_eq!((old, p, n), (5, proof, signed(9, r9)));
    }
}
